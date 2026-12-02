//! Azure Cosmos DB's NoSQL query language.
//!
//! A query runs in one container, which its first line names (`--
//! container: shop/orders`): `FROM c` only names the container's documents
//! `c`, and every property is read through that name (`c.status`,
//! `c.address.city`, `c.tags[0]`, `c["first-name"]`). Strings take single
//! or double quotes and names are never quoted. Beyond the shared grammar
//! it has `SELECT VALUE`, `SELECT TOP n`, `OFFSET n LIMIT m`, `JOIN t IN
//! c.tags` (a join within one document), `FROM t IN c.tags`, object and
//! array literals, `undefined`, `x ?? y`, `c ? a : b`, `@parameters`,
//! user-defined functions (`udf.tax(c.price)`) and `ORDER BY RANK`.
//!
//! The container's properties are what the catalog sampled from some
//! documents, so they complete after `c.` and show on hover, but a
//! property missing from them is never reported.

use std::ops::Range;

use super::tailored::{self, Hooks, Tailored, child_at, is_plain};
use crate::backend::NodeKind;
use crate::lsp::catalog::Fetch;
use crate::lsp::complete::{completion_list, match_rank};
use crate::lsp::service::{CodeAction, Completion, CompletionKind, CompletionList, Diagnostic, Edit, Hover, Query};
use crate::lsp::sql::catalog::Lookup;
use crate::lsp::sql::grammar::expr;
use crate::lsp::sql::info;
use crate::lsp::sql::model;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Style, Syntax};
use crate::lsp::sql::service::{SqlService, Stmt, statement_at, statement_before};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::CompletedMarker;
use crate::lsp::syntax::{Element, Node, SyntaxKind};

pub static COSMOS: Profile = Profile {
    id: "cosmos",
    // Cosmos DB matches property names case for case and never folds them;
    // it has no quoted names.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: true,
        backslash_escapes: true,
        dollar_quotes: false,
        string_prefixes: &[],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: false,
            colon_name: false,
            at_name: true,
            colon_quoted: false,
            percent: false,
        },
        operators: &[">>>", "??", "||", "!=", "<>", "<=", ">=", "<<", ">>"],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: false,
        pipes_are_or: false,
        qualify: false,
        from_first: false,
        trailing_comma: false,
        struct_literals: true,
        list_literals: true,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: &[
        "AND",
        "ARRAY",
        "AS",
        "ASC",
        "BETWEEN",
        "BY",
        "DESC",
        "DISTINCT",
        "ESCAPE",
        "EXISTS",
        "FALSE",
        "FROM",
        "GROUP",
        "IN",
        "JOIN",
        "LIKE",
        "LIMIT",
        "NOT",
        "NULL",
        "OFFSET",
        "OR",
        "ORDER",
        "SELECT",
        "TOP",
        "TRUE",
        "UNDEFINED",
        "VALUE",
        "WHERE",
    ],
    clause_words: &[],
    types: &[],
    bare_functions: &[],
    pseudo_columns: &[],
    system_names: &[],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Top,
        limit_forms: &[RowLimit::Top, RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &CosmosGrammar,
};

pub static SERVICE: Tailored = Tailored {
    sql: SqlService { profile: &COSMOS },
    hooks: Hooks {
        completion: Some(completion),
        completion_range: Some(completion_range),
        hover: Some(hover),
        actions: Some(actions),
        diagnostics: Some(diagnostics),
        rename: Some(plain_name),
        ..Hooks::NONE
    },
};

pub struct CosmosGrammar;

impl Grammar for CosmosGrammar {
    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        if p.at_kw("TOP") && matches!(p.nth(1), SyntaxKind::NUMBER | PARAMETER) {
            p.bump_kw();
            p.bump();
            return true;
        }
        if p.at_kw("VALUE") {
            p.bump_kw();
            return true;
        }
        false
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        // `FROM t IN c.tags`: the name, then what it ranges over.
        if !p.at_kw("IN") {
            return false;
        }
        let m = p.start();
        p.bump_kw();
        expr::expr(p);
        p.done(m, OPTIONS);
        true
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        // `JOIN t IN c.tags`: each element of a list in the document.
        if !p.nth_kw(0, "JOIN") || !p.nth_is_name(1) || !p.nth_kw(2, "IN") {
            return false;
        }
        let m = p.start();
        p.bump_kw();
        let source = p.start();
        let alias = p.start();
        p.name(Role::NewName);
        p.done(alias, ALIAS);
        p.bump_kw();
        expr::expr(p);
        p.done(source, TABLE_REF);
        p.done(m, JOIN_CLAUSE);
        true
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        if p.at_kw("UNDEFINED") {
            let m = p.start();
            p.bump_kw();
            return Some(p.done(m, LITERAL));
        }
        // `ORDER BY RANK FullTextScore(...)`: rank by a score.
        if p.nth_kw(0, "RANK") && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
            let m = p.start();
            p.bump_kw();
            expr::expr_bp(p, expr::power::UNARY);
            return Some(p.done(m, UNARY_EXPR));
        }
        None
    }

    fn infix(&self, p: &P<'_>) -> Option<(usize, u8)> {
        // `a ?? b`, and `c ? a : b`, the loosest of all.
        if p.at_op("??") {
            Some((1, expr::power::OR))
        } else if p.at_op("?") || p.at_op(":") {
            Some((1, expr::power::ASSIGN))
        } else {
            None
        }
    }
}

/// A new name must be one Cosmos DB SQL can write bare.
fn plain_name(name: &str) -> Result<(), String> {
    if is_plain(name) && !COSMOS.is_reserved(name) {
        Ok(())
    } else {
        Err("Cosmos DB SQL names an alias with letters, digits and `_` only, and not with a keyword".into())
    }
}

/// How a property is read through `alias`: `c.status`, or `c["first-name"]`
/// when its name is not one SQL can write bare.
pub fn property(alias: &str, name: &str) -> String {
    if is_plain(name) && !COSMOS.is_reserved(name) {
        format!("{alias}.{name}")
    } else {
        format!("{alias}[{}]", json_string(name))
    }
}

fn json_string(text: &str) -> String {
    serde_json::Value::String(text.to_string()).to_string()
}

// ---------------------------------------------------------------------------
// The container a query runs in
// ---------------------------------------------------------------------------

/// The container a statement's first line names (`-- container: db/c`,
/// `/* container: db/c */`, or `-- container: c` with the connection's
/// database), as written: one part or two.
pub fn container_line(text: &str) -> Option<Vec<String>> {
    let rest = text.trim_start();
    let comment = match rest.strip_prefix("--") {
        Some(line) => line.lines().next().unwrap_or(""),
        None => rest.strip_prefix("/*")?.split("*/").next().unwrap_or(""),
    };
    let named = comment.trim().strip_prefix("container:")?.trim();
    if named.is_empty() {
        return None;
    }
    Some(named.split('/').map(str::to_string).collect())
}

/// The catalog path of a statement's container: its database and name.
fn container_path(lookup: &Lookup<'_>, statement: &Stmt<'_>) -> Option<Vec<String>> {
    let written = container_line(statement.text)?;
    match written.as_slice() {
        [_, _] => Some(lookup.view.canonical(&written)),
        [name] => lookup
            .view
            .relation_paths(name)
            .into_iter()
            .find(|path| path.len() == 2),
        _ => None,
    }
}

/// A container's properties, as the catalog sampled them.
fn properties(lookup: &Lookup<'_>, container: &[String]) -> Vec<(String, String)> {
    lookup
        .children(container)
        .into_iter()
        .filter(|n| n.kind == NodeKind::Column)
        .map(|n| (n.name, n.detail))
        .collect()
}

// ---------------------------------------------------------------------------
// Completion and hover of properties
// ---------------------------------------------------------------------------

/// Where a property of a document is being typed: right after `alias.`,
/// `alias` naming a source of the statement.
struct Typing {
    /// Where the `.` is, in the document.
    dot: usize,
    prefix: String,
    container: Vec<String>,
}

fn typing(q: &Query<'_>, at: usize) -> Option<Typing> {
    let statement = statement_before(q, at)?;
    let before = q.text().get(statement.start..at)?;
    let prefix_len: usize = before
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .map(char::len_utf8)
        .sum();
    let head = &before[..before.len() - prefix_len];
    let head = head.strip_suffix('.')?;
    let alias_len: usize = head
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .map(char::len_utf8)
        .sum();
    let alias = &head[head.len() - alias_len..];
    let before_alias = head[..head.len() - alias_len].chars().last();
    // `c.address.` is a nested object: the catalog knows the top only.
    if alias.is_empty() || matches!(before_alias, Some('.' | ']')) {
        return None;
    }
    let model = statement.model();
    let scope = model.scope_at(head.len().saturating_sub(1));
    let (s, r) = model.relation_named(scope.or_else(|| model.scope_at(before.len())), alias)?;
    // The documents of the container, not the elements of a list in them.
    if !matches!(model.scopes[s].relations[r].source, model::Source::Table(_)) {
        return None;
    }
    let lookup = Lookup::new(q.catalog, Fetch::Always);
    let container = container_path(&lookup, &statement)?;
    Some(Typing {
        dot: statement.start + head.len(),
        prefix: before[before.len() - prefix_len..].to_string(),
        container,
    })
}

/// Whether a property must be read in brackets, which then replace the dot.
fn needs_brackets(name: &str) -> bool {
    !is_plain(name) || COSMOS.is_reserved(name)
}

fn completion(sql: &SqlService, q: &Query<'_>, at: usize) -> CompletionList {
    use crate::lsp::service::LanguageService;
    let Some(typing) = typing(q, at) else {
        return sql.completion(q, at);
    };
    let lookup = Lookup::new(q.catalog, Fetch::Always);
    let found = properties(&lookup, &typing.container);
    let bracketed = found.iter().any(|(name, _)| needs_brackets(name));
    let mut out = Vec::new();
    for (name, detail) in found {
        let Some(rank) = match_rank(&name, &typing.prefix) else {
            continue;
        };
        // Once one property needs brackets, every label replaces the dot
        // too, so each is written whole: `.status`, `["first-name"]`.
        let (label, filter) = if bracketed {
            let written = if needs_brackets(&name) {
                format!("[{}]", json_string(&name))
            } else {
                format!(".{name}")
            };
            (written, Some(format!(".{name}")))
        } else {
            (name.clone(), None)
        };
        out.push(Completion {
            label,
            kind: CompletionKind::Field,
            detail: format!("{detail} ({})", typing.container.join("/")),
            filter_text: filter,
            rank,
            snippet: None,
        });
    }
    completion_list(out)
}

fn completion_range(sql: &SqlService, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
    use crate::lsp::service::LanguageService;
    let Some(typing) = typing(q, at) else {
        return sql.completion_range(q, at);
    };
    let lookup = Lookup::new(q.catalog, Fetch::Always);
    let bracketed = properties(&lookup, &typing.container)
        .iter()
        .any(|(name, _)| needs_brackets(name));
    bracketed.then_some(typing.dot..at)
}

/// A property read through a source's name (`c.status`, `c["a b"]`): its
/// type as sampled, and its container.
fn hover(sql: &SqlService, q: &Query<'_>, at: usize) -> Option<Hover> {
    use crate::lsp::service::LanguageService;
    property_hover(q, at).or_else(|| sql.hover(q, at))
}

fn property_hover(q: &Query<'_>, at: usize) -> Option<Hover> {
    let statement = statement_at(q, at)?;
    let rel = at - statement.start;
    let cover = info::name_at(statement.tree, rel)?;
    let place = info::place(&cover)?;
    if place.holder != COLUMN_REF || place.index != 1 {
        return None;
    }
    let model = statement.model();
    let alias = &place.parts[0];
    model.relation_named(model.scope_at(rel), &alias.text)?;
    let lookup = Lookup::new(q.catalog, Fetch::Always);
    let container = container_path(&lookup, &statement)?;
    let name = &place.parts[1];
    let (found, detail) = properties(&lookup, &container)
        .into_iter()
        .find(|(n, _)| n == &name.text)?;
    let kind = if detail.is_empty() {
        String::new()
    } else {
        format!(" (`{detail}`)")
    };
    Some(Hover {
        markdown: format!(
            "**property** `{found}`{kind} — in container `{}`\n\n*sampled from the container's documents*",
            container.join("/")
        ),
        range: Some(statement.doc(name.range.clone())),
    })
}

// ---------------------------------------------------------------------------
// Diagnostics and code actions
// ---------------------------------------------------------------------------

/// `FROM c` names no table, and properties are only sampled: neither is
/// ever reported unknown.
fn diagnostics(_q: &Query<'_>, found: &mut Vec<Diagnostic>) {
    found.retain(|d| !matches!(d.code.as_deref(), Some("unknown-column" | "unknown-table")));
}

/// The shared actions that write SQL Cosmos DB does not read (a name in
/// quotes, a bare column for `*`) give way to its own: `*` written out as
/// `c.property`, and the row limit as `TOP n` or `OFFSET 0 LIMIT n`.
fn actions(q: &Query<'_>, range: Range<usize>, out: &mut Vec<CodeAction>) {
    out.retain(|a| !a.title.starts_with("Quote") && !a.title.starts_with("Expand `*`"));
    let Some(statement) = statement_at(q, range.start) else {
        return;
    };
    expand_star(q, &statement, range.start - statement.start, out);
    convert_limit(&statement, out);
}

fn action(title: String, edits: Vec<Edit>) -> CodeAction {
    CodeAction {
        title,
        kind: "refactor.rewrite",
        edits,
        command: None,
    }
}

/// `*` under the cursor, written out as the sampled properties of the
/// container, each read through the query's source.
fn expand_star(q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let model = statement.model();
    let lookup = Lookup::cached_or_local(q.catalog);
    let Some(container) = container_path(&lookup, statement) else {
        return;
    };
    for scope in &model.scopes {
        let [relation] = scope.relations.as_slice() else {
            continue;
        };
        let Some(alias) = relation.name() else { continue };
        for output in &scope.outputs {
            if output.star.as_ref().is_none_or(|q| !q.is_empty()) || !model::contains(&output.expr, rel) {
                continue;
            }
            let written: Vec<String> = properties(&lookup, &container)
                .into_iter()
                .map(|(name, _)| property(alias, &name))
                .collect();
            if written.is_empty() {
                return;
            }
            out.push(action(
                format!(
                    "Expand `*` into {}",
                    crate::lsp::words::count(written.len(), "property", "properties")
                ),
                vec![Edit {
                    range: statement.doc(output.expr.clone()),
                    new_text: written.join(", "),
                }],
            ));
            return;
        }
    }
}

/// `SELECT TOP n ...` as `... OFFSET 0 LIMIT n`, and back when the offset
/// is 0.
fn convert_limit(statement: &Stmt<'_>, out: &mut Vec<CodeAction>) {
    let Some((query, start)) = tailored::top_query(statement.tree) else {
        return;
    };
    let Some((core, core_at)) = tailored::first_select(statement.tree) else {
        return;
    };
    let query_end = model::trimmed(query, start).end;
    let mut offset_clause = None;
    let mut limit_clause = None;
    let mut at = start;
    for child in query.children() {
        if let Element::Node(clause) = child {
            match clause.kind {
                OFFSET_CLAUSE => offset_clause = Some((clause, at)),
                LIMIT_CLAUSE => limit_clause = Some((clause, at)),
                _ => {}
            }
        }
        at += child.len();
    }
    let select = child_at(core, core_at, SELECT_CLAUSE);
    let top = select.and_then(|(clause, clause_at)| top_tokens(clause, clause_at));
    match (top, offset_clause, limit_clause) {
        (Some((top_range, count)), None, None) => {
            let after = &statement.text[top_range.end..];
            let space = after.len() - after.trim_start_matches([' ', '\t']).len();
            let removed = top_range.start..top_range.end + space;
            out.push(action(
                "Write the limit as `OFFSET 0 LIMIT`".into(),
                vec![
                    Edit {
                        range: statement.doc(removed),
                        new_text: String::new(),
                    },
                    Edit {
                        range: statement.doc(query_end..query_end),
                        new_text: format!(" OFFSET 0 LIMIT {count}"),
                    },
                ],
            ));
        }
        (None, Some((offset, offset_at)), Some((limit, limit_at))) => {
            let zero = only_value(offset, offset_at, statement.text).is_some_and(|v| v == "0");
            let count = only_value(limit, limit_at, statement.text);
            let (Some(count), true, Some((select, select_at))) = (count, zero, select) else {
                return;
            };
            let Some(after_select) = keyword_end(select, select_at) else {
                return;
            };
            let first = model::trimmed(offset, offset_at)
                .start
                .min(model::trimmed(limit, limit_at).start);
            let last = model::trimmed(offset, offset_at)
                .end
                .max(model::trimmed(limit, limit_at).end);
            // The space before the first clause goes with them.
            let from = statement.text[..first].trim_end().len();
            out.push(action(
                "Write the limit as `TOP`".into(),
                vec![
                    Edit {
                        range: statement.doc(after_select..after_select),
                        new_text: format!(" TOP {count}"),
                    },
                    Edit {
                        range: statement.doc(from..last),
                        new_text: String::new(),
                    },
                ],
            ));
        }
        _ => {}
    }
}

/// `TOP n` in a select clause: where it is, and `n`.
fn top_tokens(select: &Node, start: usize) -> Option<(Range<usize>, String)> {
    let tokens = select.tokens(start);
    let significant: Vec<_> = tokens.iter().filter(|t| !t.item.kind.is_trivia()).collect();
    let at = significant
        .iter()
        .position(|t| t.item.kind == KEYWORD && t.item.text.eq_ignore_ascii_case("TOP"))?;
    let count = significant.get(at + 1)?;
    let range = significant[at].start..count.start + count.item.len();
    Some((range, count.item.text.to_string()))
}

/// Where `SELECT` (and its `DISTINCT`) ends.
fn keyword_end(select: &Node, start: usize) -> Option<usize> {
    let tokens = select.tokens(start);
    let significant: Vec<_> = tokens.iter().filter(|t| !t.item.kind.is_trivia()).collect();
    let mut end = significant.first()?.start + significant.first()?.item.len();
    if let Some(next) = significant.get(1)
        && next.item.kind == KEYWORD
        && next.item.text.eq_ignore_ascii_case("DISTINCT")
    {
        end = next.start + next.item.len();
    }
    Some(end)
}

/// The value of `OFFSET n` or `LIMIT n`, when that is all it says.
fn only_value(clause: &Node, start: usize, text: &str) -> Option<String> {
    let significant: Vec<_> = clause
        .tokens(start)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia())
        .collect();
    match significant.as_slice() {
        [_, value] if matches!(value.item.kind, SyntaxKind::NUMBER | PARAMETER) => {
            Some(text[value.start..value.start + value.item.len()].to_string())
        }
        _ => None,
    }
}
