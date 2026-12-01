//! SQL code actions, each written in the document's own dialect.
//! (EDIT-005)
//!
//! - expand `*` (or `t.*`) into the columns it stands for;
//! - qualify the column names of a query that reads several tables;
//! - add a row limit to a query that has none (`LIMIT 100`, or `FETCH
//!   FIRST 100 ROWS ONLY` where that is the dialect's way);
//! - quote a name in the dialect's quotes;
//! - write a query's `LIMIT n` as `FETCH FIRST n ROWS ONLY` or back, where
//!   the dialect accepts both.
//!
//! The ones that depend on how a dialect writes things are offered only
//! for dialects with a profile of their own.

use std::ops::Range;

use super::catalog::Lookup;
use super::model::{self, Model, Resolved};
use super::navigate::{as_written, catalog_name, quote, quote_as_read, quote_local};
use super::profile::{Profile, RowLimit};
use super::service::{Stmt, statement_at};
use super::syntax::*;
use crate::lsp::service::{CodeAction, Edit, Query};
use crate::lsp::syntax::{Bias, Element, Node, SyntaxKind};
use crate::lsp::words;

/// The rows a query is cut to by "Add a row limit".
pub const ROW_LIMIT: usize = 100;

pub fn code_actions(profile: &'static Profile, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
    let Some(statement) = statement_at(q, range.start) else {
        return Vec::new();
    };
    let rel = range.start - statement.start;
    let model = statement.model();
    let lookup = Lookup::cached_or_local(q.catalog);
    let mut out = Vec::new();
    expand_star(profile, &statement, &model, &lookup, rel, &mut out);
    qualify(profile, &statement, &model, &lookup, rel, &mut out);
    if profile.checked {
        quote_name(profile, &statement, rel, &mut out);
        add_limit(profile, &statement, rel, &mut out);
        convert_limit(profile, &statement, rel, &mut out);
        profile.grammar.code_actions(q, &statement, rel, &mut out);
    }
    out
}

pub fn action(title: String, edits: Vec<Edit>) -> CodeAction {
    CodeAction {
        title,
        kind: "refactor.rewrite",
        edits,
        command: None,
    }
}

/// `*` or `t.*` under the cursor, written out as its columns.
fn expand_star(
    profile: &Profile,
    statement: &Stmt<'_>,
    model: &Model,
    lookup: &Lookup<'_>,
    rel: usize,
    out: &mut Vec<CodeAction>,
) {
    for (s, scope) in model.scopes.iter().enumerate() {
        for output in &scope.outputs {
            let Some(qualifier) = &output.star else { continue };
            if !model::contains(&output.expr, rel) {
                continue;
            }
            let columns = model.star_columns(s, qualifier, lookup);
            if !columns.complete || columns.list.is_empty() {
                continue;
            }
            // Qualify each column when the star reads more than one table.
            let several = qualifier.is_empty() && scope.relations.len() > 1;
            let mut written = Vec::new();
            for relation in &scope.relations {
                if !qualifier.is_empty()
                    && !relation
                        .name()
                        .is_some_and(|n| qualifier.last().is_some_and(|q| q.is(n)))
                {
                    continue;
                }
                let names = model.star_columns(s, &star_of(relation), lookup);
                for column in names.list {
                    // A column the catalog lists is written as the dialect
                    // reads its stored name (Snowflake quotes `total`,
                    // Oracle `"Created At"` and `"archive"`); one the
                    // statement names, as the statement writes it.
                    let name = if column.def.is_none() {
                        catalog_name(profile, &column.name)
                    } else {
                        quote_local(profile, &column.name)
                    };
                    match (several, qualifier_of(relation)) {
                        (true, Some(table)) => written.push(format!("{}.{name}", as_written(profile, table))),
                        _ if !qualifier.is_empty() => {
                            // The qualifier as written: quoted if it was.
                            let shown: Vec<String> = qualifier
                                .iter()
                                .map(|n| {
                                    if n.quoted {
                                        quote(profile, &n.text)
                                    } else {
                                        n.text.clone()
                                    }
                                })
                                .collect();
                            written.push(format!("{}.{name}", shown.join(".")));
                        }
                        _ => written.push(name),
                    }
                }
            }
            if written.is_empty() {
                continue;
            }
            out.push(action(
                format!("Expand `*` into {}", words::count(written.len(), "column", "columns")),
                vec![Edit {
                    range: statement.doc(output.expr.clone()),
                    new_text: written.join(", "),
                }],
            ));
            return;
        }
    }
}

/// The qualifier that picks out one relation in `star_columns`.
fn star_of(relation: &model::Relation) -> Vec<model::Name> {
    relation
        .name()
        .map(|name| {
            vec![model::Name {
                text: name.to_string(),
                range: 0..0,
                quoted: false,
            }]
        })
        .unwrap_or_default()
}

/// What a column of `relation` is qualified with (its alias, or the last
/// part of its table's name), as the statement writes it.
fn qualifier_of(relation: &model::Relation) -> Option<&model::Name> {
    relation.alias.as_ref().or(relation.table.last())
}

/// Prefix each unqualified column of the query at the cursor with its
/// table's alias or name, when the query reads several tables.
fn qualify(
    profile: &Profile,
    statement: &Stmt<'_>,
    model: &Model,
    lookup: &Lookup<'_>,
    rel: usize,
    out: &mut Vec<CodeAction>,
) {
    let Some(scope) = model.scope_at(rel) else { return };
    if model.scopes[scope].relations.len() < 2 {
        return;
    }
    let mut edits = Vec::new();
    for column in model
        .columns
        .iter()
        .filter(|c| c.scope == Some(scope) && c.parts.len() == 1)
    {
        if let Resolved::Column {
            scope: found, relation, ..
        } = model.resolve(column.scope, &column.parts, lookup)
            && found == scope
            && let Some(name) = qualifier_of(&model.scopes[found].relations[relation])
        {
            edits.push(Edit {
                range: statement.doc(column.range.start..column.range.start),
                new_text: format!("{}.", as_written(profile, name)),
            });
        }
    }
    if !edits.is_empty() {
        out.push(action(
            format!("Qualify {}", words::count(edits.len(), "column name", "column names")),
            edits,
        ));
    }
}

/// The unquoted name under the cursor, in the dialect's quotes.
fn quote_name(profile: &Profile, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let Some(cover) = statement.tree.covering(rel, Bias::Right) else {
        return;
    };
    if cover.token.item.kind != IDENT {
        return;
    }
    let text = &cover.token.item.text;
    out.push(action(
        format!("Quote `{text}`"),
        vec![Edit {
            range: statement.doc(cover.token_range()),
            new_text: quote_as_read(profile, text),
        }],
    ));
}

/// The query of the statement the cursor at `rel` is in, and where it
/// starts: the statement's own query, or in a batch or block the query
/// holding the cursor (else the first one).
pub fn query_at(tree: &Node, rel: usize) -> Option<(&Node, usize)> {
    let mut first = None;
    let mut at = 0;
    for child in tree.children() {
        if let Element::Node(node) = child {
            let holds = at <= rel && rel <= at + node.len();
            match node.kind {
                QUERY if holds => return Some((node, at)),
                QUERY => {
                    first.get_or_insert((&**node, at));
                }
                BLOCK | CONTROL_STMT if holds => {
                    if let Some((inner, inner_at)) = query_at(node, rel - at) {
                        return Some((inner, at + inner_at));
                    }
                }
                _ => {}
            }
        }
        at += child.len();
    }
    first
}

/// `LIMIT 100` (or the dialect's way) at the end of a query that has no
/// limit of its own.
fn add_limit(profile: &Profile, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let Some((query, at)) = query_at(statement.tree, rel) else {
        return;
    };
    let limited = super::syntax::nodes(query).any(|n| matches!(n.kind, LIMIT_CLAUSE | FETCH_CLAUSE)) || has_top(query);
    if limited {
        return;
    }
    let end = model::trimmed(query, at).end;
    let (range, text) = match profile.style.row_limit {
        RowLimit::Limit => (end..end, format!(" LIMIT {ROW_LIMIT}")),
        RowLimit::Fetch => (end..end, format!(" FETCH FIRST {ROW_LIMIT} ROWS ONLY")),
        RowLimit::Top => {
            let Some(select) = select_keyword_end(query, at) else {
                return;
            };
            (select..select, format!(" TOP {ROW_LIMIT}"))
        }
    };
    out.push(action(
        format!("Limit to {ROW_LIMIT} rows"),
        vec![Edit {
            range: statement.doc(range),
            new_text: text,
        }],
    ));
}

pub fn has_top(query: &Node) -> bool {
    query
        .tokens(0)
        .iter()
        .any(|t| t.item.kind == KEYWORD && t.item.text.eq_ignore_ascii_case("TOP"))
}

/// Where the `SELECT` (and its `DISTINCT`) of a query's first body ends,
/// past its `WITH`; `None` when that body is not one `SELECT` (a `UNION`,
/// whose rows a `TOP` would not cut as a whole).
pub fn select_keyword_end(query: &Node, start: usize) -> Option<usize> {
    let (core, core_at) = first_select(query, start)?;
    let (clause, clause_at) = child_at(core, core_at, SELECT_CLAUSE)?;
    let tokens = clause.tokens(clause_at);
    let mut significant = tokens.iter().filter(|t| !t.item.kind.is_trivia());
    // The clause's first token is its keyword: `SELECT`, or Teradata's `SEL`.
    let select = significant.next()?;
    let mut end = select.start + select.item.len();
    if let Some(next) = significant.next()
        && next.item.kind == KEYWORD
        && (next.item.text.eq_ignore_ascii_case("DISTINCT") || next.item.text.eq_ignore_ascii_case("ALL"))
    {
        end = next.start + next.item.len();
    }
    Some(end)
}

/// The `SELECT_CORE` that is a query's first body, past its `WITH`.
pub fn first_select(query: &Node, start: usize) -> Option<(&Node, usize)> {
    let mut at = start;
    for child in query.children() {
        if let Element::Node(node) = child {
            match node.kind {
                WITH_CLAUSE => {}
                SELECT_CORE => return Some((node, at)),
                _ => return None,
            }
        }
        at += child.len();
    }
    None
}

/// The first child of `node` (which starts at `start`) of `kind`, and
/// where it starts.
pub fn child_at(node: &Node, start: usize, kind: SyntaxKind) -> Option<(&Node, usize)> {
    let mut at = start;
    for child in node.children() {
        if let Element::Node(inner) = child
            && inner.kind == kind
        {
            return Some((inner, at));
        }
        at += child.len();
    }
    None
}

/// `LIMIT n` as `FETCH FIRST n ROWS ONLY` and back, where both are the
/// dialect's.
fn convert_limit(profile: &Profile, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let forms = profile.style.limit_forms;
    if !(forms.contains(&RowLimit::Limit) && forms.contains(&RowLimit::Fetch)) {
        return;
    }
    let Some((query, at)) = query_at(statement.tree, rel) else {
        return;
    };
    let mut offset = at;
    for child in query.children() {
        if let Element::Node(clause) = child {
            let range = model::trimmed(clause, offset);
            let count = clause_count(clause, offset, statement.text);
            match (clause.kind, count) {
                (LIMIT_CLAUSE, Some(count)) => out.push(action(
                    "Write the limit as `FETCH FIRST`".into(),
                    vec![Edit {
                        range: statement.doc(range),
                        new_text: format!("FETCH FIRST {count} ROWS ONLY"),
                    }],
                )),
                (FETCH_CLAUSE, Some(count)) => out.push(action(
                    "Write the limit as `LIMIT`".into(),
                    vec![Edit {
                        range: statement.doc(range),
                        new_text: format!("LIMIT {count}"),
                    }],
                )),
                _ => {}
            }
        }
        offset += child.len();
    }
}

/// The row count of `LIMIT n` or `FETCH FIRST n ROWS ONLY`, when that is
/// all the clause says.
pub fn clause_count(clause: &Node, start: usize, text: &str) -> Option<String> {
    let words: Vec<String> = clause
        .tokens(start)
        .iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| t.item.text.to_ascii_uppercase())
        .collect();
    let count = |node: &Node| -> Option<String> {
        let mut at = start;
        for child in node.children() {
            if let Element::Node(expr) = child {
                let range = model::trimmed(expr, at);
                return Some(text[range].to_string());
            }
            at += child.len();
        }
        None
    };
    let simple = match clause.kind {
        // `LIMIT n`
        LIMIT_CLAUSE => words.len() == 2 && words[1] != "ALL",
        // `FETCH FIRST n ROWS ONLY`
        FETCH_CLAUSE => words.len() == 5 && words[4] == "ONLY",
        _ => false,
    };
    if !simple {
        return None;
    }
    count(clause).filter(|count| {
        !count.is_empty()
            && count
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '$' | '?' | ':' | '_' | '@'))
    })
}
