//! Completion that knows where the cursor is. (EDIT-003, EDIT-005,
//! EDIT-008, EDIT-009)
//!
//! The statement is parsed up to the word being typed, and the grammar
//! notes every keyword it would accept there and what kind of name
//! (`parser::Expected`): so `FROM ` offers tables, `WHERE ` columns and
//! functions, `GROUP ` offers `BY`, and each dialect offers its own words
//! with no table of its own. The whole statement's model says which tables
//! are in scope; their columns come from the catalog, fetched as before
//! M5. With a name or prefix wanted, keywords wait for the first letter,
//! so `FROM ` lists only tables.

use std::collections::HashMap;
use std::ops::Range;

use super::catalog::{self, Lookup, Write, name_candidate};
use super::grammar;
use super::model::{self, Model, Source};
use super::navigate::{as_written, catalog_name, quote_local};
use super::parser::{Expected, Role};
use super::profile::{Case, Profile};
use super::service::{Stmt, statement_before};
use crate::lsp::catalog::Fetch;
use crate::lsp::complete::{candidate, completion_list, match_rank};
use crate::lsp::functions::{Function, FunctionList};
use crate::lsp::service::{Completion, CompletionKind, CompletionList, Query};
use crate::lsp::syntax::{Bias, SyntaxKind};

/// Keywords that start a clause: offered before operators and modifiers.
const CLAUSES: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "GROUP BY",
    "HAVING",
    "ORDER BY",
    "LIMIT",
    "OFFSET",
    "WINDOW",
    "QUALIFY",
    "UNION",
    "UNION ALL",
    "JOIN",
    "LEFT JOIN",
    "INNER JOIN",
    "ON",
    "SET",
    "VALUES",
    "RETURNING",
    "WITH",
    "INSERT",
    "UPDATE",
    "DELETE",
    "CREATE",
    "INTO",
    "AS",
];

pub fn completion(profile: &'static Profile, q: &Query<'_>, at: usize) -> CompletionList {
    if at < q.context.body_start || at > q.text().len() {
        return CompletionList::default();
    }
    let statement = statement_before(q, at);
    let start = statement.as_ref().map_or(at, |s| s.start);
    let rel = at - start;
    if !q.text().is_char_boundary(at) {
        return CompletionList::default();
    }
    if let Some(s) = &statement
        && rel <= s.text.len()
        && inside_comment_or_string(s, rel)
    {
        return CompletionList::default();
    }
    // The statement as typed up to the cursor (with the spaces after its
    // last token), and the text after it.
    let before = &q.text()[start..at];
    // Whether a name may start with `#` (T-SQL's temporary tables).
    let hash_names = profile.grammar.bare_name("#t") == Some(true);
    // Inside a name begun with the dialect's quote (`"my c`), the name so
    // far is what to match, and what is wanted is what was before the
    // quote; only names are offered there.
    let opened = range(profile, q, at)
        .and_then(|quoted| quoted.start.checked_sub(start))
        .filter(|&open| open < before.len());
    let (prefix, word_start) = match opened {
        Some(open) => {
            let quote = before[open..].chars().next().map_or(0, char::len_utf8);
            (before[open + quote..].to_string(), open)
        }
        None => word_before(before, hash_names),
    };
    let chain = qualifier_chain(&before[..word_start], hash_names);
    let expected = grammar::expected_at_end(&before[..word_start], profile);
    let model = statement.as_ref().map(Stmt::model).unwrap_or_default();
    let scope = scope_for(&model, before, word_start);
    let next_is_paren = q.text()[at..].trim_start_matches(is_word_char).starts_with('(');

    let mut cx = Cx {
        q,
        profile,
        model: &model,
        scope,
        prefix: &prefix,
        lookup: Lookup::new(q.catalog, Fetch::Always),
        out: Vec::new(),
        incomplete: false,
        at,
    };
    let roles: Vec<Role> = expected
        .iter()
        .filter_map(|e| match e {
            Expected::Name(role) => Some(*role),
            Expected::Keyword(_) => None,
        })
        .collect();
    if !chain.is_empty() {
        cx.qualified(&chain, &roles);
    } else {
        for role in &roles {
            cx.role(*role, word_start, next_is_paren);
        }
        // Keywords wait for a letter where a name is wanted.
        let wants_name = roles.iter().any(|r| *r != Role::NewName);
        if opened.is_none() && (!wants_name || !prefix.is_empty()) {
            let shift = if wants_name { 3 } else { 0 };
            for e in &expected {
                if let Expected::Keyword(phrase) = e {
                    cx.keyword(phrase, shift);
                }
            }
        }
    }
    let mut list = completion_list(cx.out);
    list.incomplete |= cx.incomplete;
    list
}

struct Cx<'a> {
    q: &'a Query<'a>,
    profile: &'static Profile,
    model: &'a Model,
    scope: Option<usize>,
    prefix: &'a str,
    lookup: Lookup<'a>,
    out: Vec<Completion>,
    incomplete: bool,
    /// The cursor, in the document.
    at: usize,
}

impl Cx<'_> {
    fn push(&mut self, item: Option<Completion>) {
        self.out.extend(item);
    }

    fn role(&mut self, role: Role, word_start: usize, next_is_paren: bool) {
        match role {
            Role::Table => self.tables(word_start),
            Role::Column => {
                self.columns();
                if !self.prefix.is_empty() {
                    self.functions(next_is_paren);
                }
                // The variables procedural code declared before the cursor.
                if self.profile.checked {
                    for variable in super::variables::in_scope(self.q, self.at) {
                        if let Some(rank) = match_rank(&variable.label, self.prefix)
                            .or_else(|| match_rank(variable.label.trim_start_matches('@'), self.prefix))
                        {
                            self.out.push(Completion { rank, ..variable });
                        }
                    }
                }
            }
            Role::TargetColumn => self.target_columns(),
            Role::Function => self.functions(next_is_paren),
            Role::Type => {
                for name in self.profile.types {
                    // A type written in mixed case (ClickHouse's `UInt64`)
                    // must be written so.
                    let mixed = name.chars().any(char::is_uppercase) && name.chars().any(char::is_lowercase);
                    let label = if mixed { name.to_string() } else { self.case(name) };
                    self.push(candidate(
                        &label,
                        CompletionKind::Class,
                        "type".into(),
                        None,
                        self.prefix,
                    ));
                }
            }
            Role::Setting => {
                for name in self.profile.settings {
                    self.push(candidate(
                        name,
                        CompletionKind::Variable,
                        "setting".into(),
                        None,
                        self.prefix,
                    ));
                }
            }
            Role::Schema => {
                let write = writer(self.profile);
                catalog::complete_root(&self.lookup, self.prefix, &write, &mut self.out)
            }
            Role::Window => {
                let windows: Vec<(String, String)> = self
                    .model
                    .chain(self.scope)
                    .iter()
                    .flat_map(|&id| self.model.scopes[id].windows.iter())
                    .map(|w| (w.text.clone(), written(self.profile, w)))
                    .collect();
                for (window, window_written) in windows {
                    self.push(name_candidate(
                        &window,
                        CompletionKind::Variable,
                        "window".into(),
                        self.prefix,
                        &|_: &str| window_written.clone(),
                    ));
                }
            }
            Role::NewName => {}
        }
    }

    /// A keyword or phrase, ranked after names where names are wanted.
    fn keyword(&mut self, phrase: &str, shift: u8) {
        let label = self.case(phrase);
        let Some(rank) = match_rank(&label, self.prefix) else {
            return;
        };
        let clause = CLAUSES.contains(&phrase);
        self.out.push(Completion {
            label,
            kind: CompletionKind::Keyword,
            detail: "keyword".into(),
            filter_text: None,
            rank: rank + shift + u8::from(!clause),
            snippet: None,
        });
    }

    /// A word in the case the user is typing in: lower case after a lower
    /// case prefix, the profile's case otherwise.
    fn case(&self, word: &str) -> String {
        let typed_lower = !self.prefix.is_empty() && !self.prefix.chars().any(char::is_uppercase);
        if typed_lower || self.profile.style.keyword_case == Case::Lower {
            word.to_lowercase()
        } else {
            word.to_uppercase()
        }
    }

    /// Tables, views and CTEs for `FROM`, `JOIN`, `UPDATE`, `INTO`, ...
    fn tables(&mut self, word_start: usize) {
        let ctes: Vec<(String, String)> = self
            .model
            .ctes
            .iter()
            .filter(|c| c.name.range.start < word_start)
            .map(|c| (c.name.text.clone(), written(self.profile, &c.name)))
            .collect();
        for (cte, cte_written) in ctes {
            self.push(name_candidate(
                &cte,
                CompletionKind::Interface,
                "CTE".into(),
                self.prefix,
                &|_: &str| cte_written.clone(),
            ));
        }
        let write = writer(self.profile);
        self.incomplete |= catalog::complete_tables(&self.lookup, self.prefix, &write, &mut self.out);
        // The engine's own tables and views (`svv_table_info`).
        for (name, about) in self.profile.grammar.system_relations() {
            self.push(candidate(
                name,
                CompletionKind::Interface,
                about.to_string(),
                None,
                self.prefix,
            ));
        }
    }

    /// The columns of the tables in scope, qualified by their alias where
    /// two tables have a column of one name, and the aliases themselves.
    fn columns(&mut self) {
        let write = writer(self.profile);
        let local = local_writer(self.profile);
        let chain = self.model.chain(self.scope);
        let mut found: Vec<(String, model::Column, String)> = Vec::new();
        let mut any_relation = false;
        for &id in &chain {
            for (index, relation) in self.model.scopes[id].relations.iter().enumerate() {
                any_relation = true;
                let tag = relation_tag(relation);
                if let Some(alias) = &relation.alias {
                    let alias_written = written(self.profile, alias);
                    self.push(name_candidate(
                        &alias.text,
                        CompletionKind::Variable,
                        tag.clone(),
                        self.prefix,
                        &|_: &str| alias_written.clone(),
                    ));
                }
                let columns = self.model.relation_columns(id, index, &self.lookup);
                // What its columns are qualified with, as the statement
                // writes it.
                let qualifier = relation
                    .alias
                    .as_ref()
                    .or(relation.table.last())
                    .map(|name| written(self.profile, name))
                    .unwrap_or_default();
                let tag = match &relation.source {
                    Source::Cte(_) => format!("CTE column ({tag})"),
                    _ => tag,
                };
                for column in columns.list {
                    found.push((qualifier.clone(), column, tag.clone()));
                }
            }
            // Only the innermost scope's own tables are offered bare; outer
            // ones (for a correlated subquery) are offered too, as they can
            // be named.
        }
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (_, column, _) in &found {
            *seen.entry(column.name.to_lowercase()).or_default() += 1;
        }
        for (qualifier, column, tag) in &found {
            let shared = seen.get(&column.name.to_lowercase()).copied().unwrap_or(0) > 1;
            // A column the catalog lists has no place in the statement.
            let column_writer: Write<'_> = if column.def.is_none() { &write } else { &local };
            if shared && !qualifier.is_empty() {
                let label = format!("{qualifier}.{}", column_writer(&column.name));
                if let Some(rank) = match_rank(&column.name, self.prefix) {
                    self.out.push(Completion {
                        label,
                        kind: CompletionKind::Field,
                        detail: detail(column, tag),
                        filter_text: Some(column.name.clone()),
                        rank,
                        snippet: None,
                    });
                }
            } else {
                self.push(catalog::column_completion(column, tag, self.prefix, column_writer));
            }
        }
        // With no table in scope yet, offer the catalog's top level.
        if !any_relation && self.model.ctes.is_empty() {
            catalog::complete_root(&self.lookup, self.prefix, &write, &mut self.out);
        }
    }

    /// The columns of the table an `INSERT`, `UPDATE` or `MERGE` writes.
    fn target_columns(&mut self) {
        let write = writer(self.profile);
        let local = local_writer(self.profile);
        for id in self.model.chain(self.scope) {
            if let Some(index) = self.model.scopes[id].relations.iter().position(|r| r.target) {
                let relation = &self.model.scopes[id].relations[index];
                let tag = relation_tag(relation);
                for column in self.model.relation_columns(id, index, &self.lookup).list {
                    let column_writer: Write<'_> = if column.def.is_none() { &write } else { &local };
                    self.push(catalog::column_completion(&column, &tag, self.prefix, column_writer));
                }
                return;
            }
        }
    }

    fn functions(&mut self, next_is_paren: bool) {
        let functions = self.q.functions();
        let from = self.out.len();
        complete_functions(&functions, self.prefix, next_is_paren, &mut self.out);
        // `CURRENT_DATE` and its like go in without brackets: Trino and
        // Redshift reject `current_date()`, and every engine that lists
        // them as bare accepts the name alone.
        for item in &mut self.out[from..] {
            if self.profile.is_bare_function(&item.label) {
                item.snippet = None;
            }
        }
    }

    /// After `name.`: the columns of a table, CTE or alias in scope, or
    /// the names under a catalog path.
    fn qualified(&mut self, chain: &[String], roles: &[Role]) {
        let write = writer(self.profile);
        let local = local_writer(self.profile);
        let wants_columns = roles.is_empty()
            || roles
                .iter()
                .any(|r| matches!(r, Role::Column | Role::TargetColumn | Role::Function));
        if wants_columns {
            let names: Vec<model::Name> = chain
                .iter()
                .map(|text| model::Name {
                    text: text.clone(),
                    range: 0..0,
                    quoted: false,
                })
                .collect();
            if let Some((id, index)) = self.model.relation_for(self.scope, &names) {
                let relation = &self.model.scopes[id].relations[index];
                let tag = match &relation.source {
                    Source::Cte(cte) => format!("CTE column ({})", self.model.ctes[*cte].name.text),
                    _ => relation_tag(relation),
                };
                let columns = self.model.relation_columns(id, index, &self.lookup);
                let before = self.out.len();
                for column in columns.list {
                    let column_writer: Write<'_> = if column.def.is_none() { &write } else { &local };
                    self.push(catalog::column_completion(&column, &tag, self.prefix, column_writer));
                }
                if self.out.len() > before || !matches!(relation.source, Source::Table(_)) {
                    return;
                }
            }
        }
        // Otherwise walk the catalog (`catalog.schema.table`).
        self.incomplete |= catalog::complete_path(&self.lookup, chain, self.prefix, &write, &mut self.out);
        // And the engine's own tables under that path (`system.` gives
        // `query_log`).
        if roles.contains(&Role::Table) {
            let path = format!("{}.", chain.join(".")).to_lowercase();
            for (name, about) in self.profile.grammar.system_relations() {
                if let Some(rest) = name.to_lowercase().strip_prefix(&path) {
                    let rest = &name[name.len() - rest.len()..];
                    self.push(candidate(
                        rest,
                        CompletionKind::Interface,
                        about.to_string(),
                        None,
                        self.prefix,
                    ));
                }
            }
        }
    }
}

/// How the catalog's names are written in completions: the dialect's way
/// for a dialect with a profile of its own (`"sales-2026"`, `` `travel-
/// sample` ``; quoted for their case where the dialect folds bare names,
/// as Oracle's `"archive"`), as they are for one read with the generic
/// grammar, whose quotes are not known.
pub fn writer(profile: &'static Profile) -> impl Fn(&str) -> String {
    move |name: &str| {
        if profile.checked {
            catalog_name(profile, name)
        } else {
            name.to_string()
        }
    }
}

/// A name the statement gives, as it writes it, for a dialect whose quotes
/// are known; as it is otherwise.
fn written(profile: &'static Profile, name: &model::Name) -> String {
    if profile.checked {
        as_written(profile, name)
    } else {
        name.text.clone()
    }
}

/// How a name the statement itself gives (a CTE, an alias, a window, a
/// column it names) is written in completions: as the statement writes
/// it (`quote_local`), where a catalog name may need quotes for its case.
pub fn local_writer(profile: &'static Profile) -> impl Fn(&str) -> String {
    move |name: &str| {
        if profile.checked {
            quote_local(profile, name)
        } else {
            name.to_string()
        }
    }
}

fn detail(column: &model::Column, tag: &str) -> String {
    if column.detail.is_empty() {
        tag.to_string()
    } else {
        format!("{} ({tag})", column.detail)
    }
}

/// How a relation is shown beside its columns: its alias, or its table.
fn relation_tag(relation: &model::Relation) -> String {
    if let Some(alias) = &relation.alias {
        return alias.text.clone();
    }
    let path: Vec<&str> = relation.table.iter().map(|n| n.text.as_str()).collect();
    if path.is_empty() {
        "subquery".into()
    } else {
        path.join(".")
    }
}

/// Functions whose names match `prefix`, after the columns. A function
/// is inserted with its brackets and parameters as a snippet, unless a
/// bracket follows already.
pub fn complete_functions(functions: &FunctionList, prefix: &str, next_is_paren: bool, out: &mut Vec<Completion>) {
    for function in &functions.functions {
        if let Some(rank) = match_rank(&function.name, prefix) {
            let detail = function
                .signatures
                .first()
                .map_or_else(|| function.name.clone(), |s| function.label(s));
            out.push(Completion {
                label: function.name.clone(),
                kind: CompletionKind::Function,
                detail,
                filter_text: None,
                // After the columns of the tables in scope.
                rank: rank + 2,
                snippet: (!next_is_paren).then(|| snippet(function)),
            });
        }
    }
}

/// `name(${1:a}, ${2:b})` from a function's one signature; `name($1)`
/// when it has several or takes any number of arguments.
pub fn snippet(function: &Function) -> String {
    let name = &function.name;
    match function.signatures.as_slice() {
        [only] if only.parameters.is_empty() => format!("{name}()"),
        [only] if !only.parameters.iter().any(|p| p.contains("...")) => {
            let parameters: Vec<String> = only
                .parameters
                .iter()
                .enumerate()
                .map(|(i, p)| format!("${{{}:{}}}", i + 1, escape(parameter_name(p))))
                .collect();
            format!("{name}({})", parameters.join(", "))
        }
        _ => format!("{name}($1)"),
    }
}

/// The name of a parameter written `name type` (or just a name).
pub fn parameter_name(parameter: &str) -> &str {
    let parameter = parameter.trim();
    let first = parameter.split_whitespace().next().unwrap_or(parameter);
    // `VARIADIC x`, `IN x`, `OUT x`: the mode is not the name.
    match first.to_ascii_uppercase().as_str() {
        "IN" | "OUT" | "INOUT" | "VARIADIC" => parameter.split_whitespace().nth(1).unwrap_or(first),
        // `INTERVAL n unit`, `TABLE t`, `MODEL m`: the argument is written
        // with its keyword, so the whole of it is what to show.
        _ if matches!(first, "INTERVAL" | "TABLE" | "MODEL") => parameter,
        _ => first,
    }
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('}', "\\}").replace('$', "\\$")
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The word being typed just before the end of `before`, and where it
/// starts. Inside an unfinished quoted name, the text after the quote.
/// With `hash_names`, the `#` or `##` a name may start with is part of it
/// (T-SQL's `#recent`).
fn word_before(before: &str, hash_names: bool) -> (String, usize) {
    let mut start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word_char(*c))
        .last()
        .map_or(before.len(), |(i, _)| i);
    if hash_names {
        let hashes = start - before[..start].trim_end_matches('#').len();
        start -= hashes.min(2);
    }
    (before[start..].to_string(), start)
}

/// The names before the dots just before the word: `main.sales.` gives
/// `["main", "sales"]`, `"My Schema".` gives `["My Schema"]`.
fn qualifier_chain(before: &str, hash_names: bool) -> Vec<String> {
    let mut chain = Vec::new();
    let mut rest = before;
    while let Some(head) = rest.strip_suffix('.') {
        let (name, left) = match head.chars().last() {
            Some(close @ ('"' | '`' | ']')) => {
                let open = if close == ']' { '[' } else { close };
                let inner = &head[..head.len() - 1];
                match inner.rfind(open) {
                    Some(at) => (model::unquote(&head[at..]), &head[..at]),
                    None => break,
                }
            }
            _ => {
                let (word, start) = word_before(head, hash_names);
                if word.is_empty() {
                    break;
                }
                (word, &head[..start])
            }
        };
        chain.push(name);
        rest = left;
    }
    chain.reverse();
    chain
}

/// The scope the cursor is in: the innermost one holding the last thing
/// typed before the word.
fn scope_for(model: &Model, before: &str, word_start: usize) -> Option<usize> {
    let last = before[..word_start].trim_end().len();
    model
        .scope_at(last.saturating_sub(1))
        .or_else(|| model.scope_at(word_start))
}

/// What a completion at `at` replaces when the name being typed opened
/// with the dialect's quote: from the quote (to the closing one, if it is
/// there), so a name written quoted or bare replaces it whole. `None`
/// elsewhere: the editor's own word is right.
pub fn range(profile: &'static Profile, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
    if !profile.checked {
        return None;
    }
    let statement = statement_before(q, at)?;
    let rel = at.checked_sub(statement.start)?;
    let cover = statement.tree.covering(rel, Bias::Left)?;
    let token = cover.token_range();
    let text = &cover.token.item.text;
    let quoted = match cover.token.item.kind {
        // Inside it: right after its closing quote is past it.
        SyntaxKind::QUOTED_NAME => rel < token.end,
        // An opening quote with nothing closing it yet.
        SyntaxKind::UNTERMINATED => text.starts_with(['"', '`', '[']),
        _ => false,
    };
    if !quoted || rel <= token.start {
        return None;
    }
    let end = if cover.token.item.kind == SyntaxKind::QUOTED_NAME {
        token.end
    } else {
        let after = q.text().get(at..).unwrap_or("");
        rel + after.find(|c: char| !is_word_char(c)).unwrap_or(after.len())
    };
    Some(statement.doc(token.start..end))
}

/// What a completion at `at` replaces when the name being typed holds a
/// `$` or `#` (`RDB$RELATIONS`, `V$SESSION`, T-SQL's `#orders`): the whole
/// name, which is more than the word an editor sees. `None` for any other
/// word.
pub fn name_range(profile: &'static Profile, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
    if !profile.checked {
        return None;
    }
    let before = q.text().get(..at)?;
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | '$' | '#'))
        .last()
        .map_or(at, |(i, _)| i);
    let word = &before[start..];
    // `$1` is a parameter, not a name.
    let named = word.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '#');
    (named && word.contains(['$', '#'])).then_some(start..at)
}

/// Whether `rel` falls inside a comment or a string of the statement.
fn inside_comment_or_string(statement: &Stmt<'_>, rel: usize) -> bool {
    let Some(cover) = statement.tree.covering(rel, Bias::Left) else {
        return false;
    };
    let range = cover.token_range();
    match cover.token.item.kind {
        SyntaxKind::LINE_COMMENT => rel > range.start,
        SyntaxKind::BLOCK_COMMENT | SyntaxKind::STRING => rel > range.start && rel < range.end,
        SyntaxKind::UNTERMINATED => rel > range.start && !cover.token.item.text.starts_with(['"', '`', '[']),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_qualifiers_before_the_cursor() {
        assert_eq!(word_before("SELECT o.tot", false), ("tot".to_string(), 9));
        assert_eq!(word_before("SELECT ", false), (String::new(), 7));
        assert_eq!(word_before("SELECT a #b", false), ("b".to_string(), 10));
        assert_eq!(word_before("FROM #rec", true), ("#rec".to_string(), 5));
        assert_eq!(word_before("FROM ##g", true), ("##g".to_string(), 5));
        assert_eq!(qualifier_chain("SELECT * FROM main.sales.", false), ["main", "sales"]);
        assert_eq!(qualifier_chain("SELECT \"My Schema\".`t`.", false), ["My Schema", "t"]);
        assert_eq!(qualifier_chain("SELECT #recent.", true), ["#recent"]);
        assert!(qualifier_chain("SELECT a", false).is_empty());
    }

    #[test]
    fn snippets_name_their_parameters() {
        let function = |parameters: &[&str]| Function {
            name: "substr".into(),
            schema: None,
            kind: crate::lsp::functions::FunctionKind::Scalar,
            signatures: vec![crate::lsp::functions::Signature {
                parameters: parameters.iter().map(|p| p.to_string()).collect(),
                returns: String::new(),
            }],
            description: String::new(),
            user_defined: false,
        };
        assert_eq!(snippet(&function(&["text", "start"])), "substr(${1:text}, ${2:start})");
        assert_eq!(snippet(&function(&["amount numeric"])), "substr(${1:amount})");
        assert_eq!(snippet(&function(&[])), "substr()");
        assert_eq!(snippet(&function(&["value, ..."])), "substr($1)");
        assert_eq!(
            snippet(&function(&["d", "INTERVAL n unit"])),
            "substr(${1:d}, ${2:INTERVAL n unit})"
        );
    }
}
