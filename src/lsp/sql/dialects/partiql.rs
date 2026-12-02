//! PartiQL, as DynamoDB reads it.
//!
//! A read is `SELECT ... FROM "Table"[."Index"] [WHERE ...] [ORDER BY
//! ...]`: one table, or one of its indexes, no joins, no `LIMIT`. Names go
//! in double quotes, strings in single quotes; attribute paths are
//! `a.b[0]`, values may be lists (`[1, 2]`), structs (`{'a': 1}`), bags
//! (`<<1, 2>>`) and `?` parameters, and a condition may ask whether an
//! attribute `IS [NOT] MISSING`, or call `begins_with`, `contains`,
//! `attribute_type`, `size` and `exists`. The writes (`INSERT INTO t
//! VALUE {...}`, `UPDATE t SET ... REMOVE ...`, `DELETE FROM t`) and a
//! transaction's `EXISTS(...)` are read too, though gridpnt runs reads
//! only.
//!
//! The table's attributes are its keys and what a sample of its items
//! held, so an attribute missing from them is never reported; an index's
//! name completes after `"Table".`, from the keys the catalog marks as an
//! index's.

use std::ops::Range;

use super::forms;
use super::tailored::{Hooks, Tailored, child_at, sampled_fields};
use crate::backend::NodeKind;
use crate::lsp::catalog::Fetch;
use crate::lsp::complete::{completion_list, match_rank};
use crate::lsp::service::{CodeAction, Completion, CompletionKind, CompletionList, Edit, Hover, Query};
use crate::lsp::sql::catalog::Lookup;
use crate::lsp::sql::grammar::{self, expr, query};
use crate::lsp::sql::info;
use crate::lsp::sql::model;
use crate::lsp::sql::navigate::{quote, quote_if_needed};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Style, Syntax};
use crate::lsp::sql::service::{SqlService, statement_at, statement_before};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};

pub static PARTIQL: Profile = Profile {
    id: "partiql",
    // DynamoDB matches table and attribute names case for case; quotes only
    // let them hold other characters.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: false,
        string_prefixes: &[],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: false,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["<<", ">>", "||", "<=", ">=", "<>", "!="],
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
    reserved: RESERVED,
    clause_words: &[],
    types: &[],
    bare_functions: &[],
    pseudo_columns: &[],
    system_names: &[],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[],
        quote: ('"', '"'),
    },
    grammar: &PartiqlGrammar,
};

pub static SERVICE: Tailored = Tailored {
    sql: SqlService { profile: &PARTIQL },
    hooks: Hooks {
        completion: Some(completion),
        hover: Some(hover),
        actions: Some(actions),
        diagnostics: Some(sampled_fields),
        ..Hooks::NONE
    },
};

/// DynamoDB's reserved words, which an attribute must be quoted to be
/// named by.
const RESERVED: &[&str] = &[
    "ABSOLUTE",
    "ACTION",
    "ADD",
    "ALL",
    "ALLOCATE",
    "ALTER",
    "AND",
    "ANY",
    "ARE",
    "AS",
    "ASC",
    "ASSERTION",
    "AT",
    "AUTHORIZATION",
    "AVG",
    "BAG",
    "BEGIN",
    "BETWEEN",
    "BIGINT",
    "BIT",
    "BIT_LENGTH",
    "BLOB",
    "BOOL",
    "BOOLEAN",
    "BOTH",
    "BY",
    "CASCADE",
    "CASCADED",
    "CASE",
    "CAST",
    "CATALOG",
    "CHAR",
    "CHARACTER",
    "CHARACTER_LENGTH",
    "CHAR_LENGTH",
    "CHECK",
    "CLOB",
    "CLOSE",
    "COALESCE",
    "COLLATE",
    "COLLATION",
    "COLUMN",
    "COMMIT",
    "CONNECT",
    "CONNECTION",
    "CONSTRAINT",
    "CONSTRAINTS",
    "CONTINUE",
    "CONVERT",
    "CORRESPONDING",
    "COUNT",
    "CREATE",
    "CROSS",
    "CURRENT",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "CURSOR",
    "DATE",
    "DATE_ADD",
    "DATE_DIFF",
    "DAY",
    "DEALLOCATE",
    "DEC",
    "DECIMAL",
    "DECLARE",
    "DEFAULT",
    "DEFERRABLE",
    "DEFERRED",
    "DELETE",
    "DESC",
    "DESCRIBE",
    "DESCRIPTOR",
    "DIAGNOSTICS",
    "DISCONNECT",
    "DISTINCT",
    "DOMAIN",
    "DOUBLE",
    "DROP",
    "ELSE",
    "END",
    "ESCAPE",
    "EXCEPT",
    "EXCEPTION",
    "EXEC",
    "EXECUTE",
    "EXISTS",
    "EXTERNAL",
    "EXTRACT",
    "FALSE",
    "FETCH",
    "FIRST",
    "FLOAT",
    "FOR",
    "FOREIGN",
    "FOUND",
    "FROM",
    "FULL",
    "GET",
    "GLOBAL",
    "GO",
    "GOTO",
    "GRANT",
    "GROUP",
    "HAVING",
    "HOUR",
    "IDENTITY",
    "IMMEDIATE",
    "IN",
    "INDEX",
    "INDICATOR",
    "INITIALLY",
    "INNER",
    "INPUT",
    "INSENSITIVE",
    "INSERT",
    "INT",
    "INTEGER",
    "INTEGER4",
    "INTEGER8",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "IS",
    "ISOLATION",
    "JOIN",
    "KEY",
    "LANGUAGE",
    "LAST",
    "LEADING",
    "LEFT",
    "LEVEL",
    "LIKE",
    "LIMIT",
    "LIST",
    "LOCAL",
    "LOWER",
    "MATCH",
    "MAX",
    "MIN",
    "MINUTE",
    "MISSING",
    "MODULE",
    "MONTH",
    "NAMES",
    "NATIONAL",
    "NATURAL",
    "NCHAR",
    "NEXT",
    "NO",
    "NOT",
    "NULL",
    "NULLIF",
    "NUMERIC",
    "OCTET_LENGTH",
    "OF",
    "ON",
    "ONLY",
    "OPEN",
    "OPTION",
    "OR",
    "ORDER",
    "OUTER",
    "OUTPUT",
    "OVERLAPS",
    "PAD",
    "PARTIAL",
    "PIVOT",
    "POSITION",
    "PRECISION",
    "PREPARE",
    "PRESERVE",
    "PRIMARY",
    "PRIOR",
    "PRIVILEGES",
    "PROCEDURE",
    "PUBLIC",
    "READ",
    "REAL",
    "REFERENCES",
    "RELATIVE",
    "REMOVE",
    "RESTRICT",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROWS",
    "SCHEMA",
    "SCROLL",
    "SECOND",
    "SECTION",
    "SELECT",
    "SESSION",
    "SESSION_USER",
    "SET",
    "SEXP",
    "SIZE",
    "SMALLINT",
    "SOME",
    "SPACE",
    "SQL",
    "SQLCODE",
    "SQLERROR",
    "SQLSTATE",
    "STRING",
    "STRUCT",
    "SUBSTRING",
    "SUM",
    "SYMBOL",
    "SYSTEM_USER",
    "TABLE",
    "TEMPORARY",
    "THEN",
    "TIME",
    "TIMESTAMP",
    "TIMEZONE_HOUR",
    "TIMEZONE_MINUTE",
    "TO",
    "TO_STRING",
    "TO_TIMESTAMP",
    "TRAILING",
    "TRANSACTION",
    "TRANSLATE",
    "TRANSLATION",
    "TRIM",
    "TRUE",
    "TUPLE",
    "TXID",
    "UNDROP",
    "UNION",
    "UNIQUE",
    "UNKNOWN",
    "UNPIVOT",
    "UPDATE",
    "UPPER",
    "USAGE",
    "USER",
    "USING",
    "UTCNOW",
    "VALUE",
    "VALUES",
    "VARCHAR",
    "VARYING",
    "VIEW",
    "WHEN",
    "WHENEVER",
    "WHERE",
    "WITH",
    "WORK",
    "WRITE",
    "YEAR",
    "ZONE",
];

pub struct PartiqlGrammar;

impl Grammar for PartiqlGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        // Only PartiQL's own statements start one.
        if p.at_cursor() {
            p.at_any_kw(&["SELECT", "INSERT", "UPDATE", "DELETE", "EXISTS"]);
            return true;
        }
        select(p) || insert(p) || update(p) || delete(p) || exists(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        if p.at_kw("MISSING") {
            let m = p.start();
            p.bump_kw();
            return Some(p.done(m, LITERAL));
        }
        if p.at_op("<<") {
            return Some(bag(p));
        }
        None
    }

    fn lex(&self, text: &str, rules: &Lexing) -> Option<Vec<Lexeme>> {
        // An Ion literal in backticks is a value of its own.
        Some(forms::lex_with(text, rules, |rest, _| {
            let body = rest.strip_prefix('`')?;
            let len = body.find('`').map_or(rest.len(), |at| at + 2);
            Some((SyntaxKind::STRING, len))
        }))
    }
}

/// `<<value, ...>>`, a bag. Its values are read tighter than `>>`, which
/// closes it.
fn bag(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat_op(">>");
        return p.done(m, ARRAY_EXPR);
    }
    while !p.at_end() && !p.at_op(">>") {
        if expr::expr_bp(p, expr::power::OTHER + 1).is_none() {
            p.recover("", |p| p.at(COMMA) || p.at_op(">>"));
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.leave();
    if !p.eat_op(">>") {
        p.error(format!("expected `>>`, found {}", p.describe()));
    }
    p.done(m, ARRAY_EXPR)
}

/// `SELECT [DISTINCT] items FROM "Table"[."Index"] [AS alias] [WHERE
/// condition] [ORDER BY ...]`
fn select(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "SELECT") {
        return false;
    }
    let m = p.start();
    let core = p.start();
    let items = p.start();
    p.bump_kw();
    p.eat_kw("DISTINCT");
    loop {
        let item = p.start();
        if p.at_op("*") {
            let star = p.start();
            p.bump();
            p.done(star, STAR);
        } else if expr::expr(p).is_some() {
            query::alias(p, false);
        }
        p.done(item, SELECT_ITEM);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(items, SELECT_CLAUSE);
    if p.at_kw("FROM") {
        from(p);
    } else {
        p.error(format!("expected `FROM`, found {}", p.describe()));
    }
    where_clause(p);
    p.done(core, SELECT_CORE);
    if p.at_kws(&["ORDER", "BY"]) {
        query::order_by(p);
    }
    p.done(m, QUERY);
    true
}

/// `FROM "Table"` or `FROM "Table"."Index"`: the index is named apart
/// from the table, whose attributes it reads.
fn from(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    let source = p.start();
    let table = p.start();
    if p.name(Role::Table) {
        p.done(table, OBJECT_NAME);
        if p.at(DOT) {
            p.bump();
            p.any_name(Role::Table);
        }
    } else {
        p.abandon(table);
        p.error(format!("expected a table, found {}", p.describe()));
    }
    // DynamoDB names a table by its name alone. An alias (as the shared
    // grammar would read one) is reported, then read as usual, so the rest
    // of the statement still makes sense.
    if !p.at_cursor() && (p.at_kw("AS") || (p.nth_is_name(0) && !p.profile.ends_alias(p.text()))) {
        p.error("DynamoDB's PartiQL has no table aliases");
    }
    query::alias(p, true);
    p.done(source, TABLE_REF);
    p.done(m, FROM_CLAUSE);
}

fn where_clause(p: &mut P<'_>) {
    if p.at_kw("WHERE") {
        let m = p.start();
        p.bump_kw();
        expr::expr(p);
        p.done(m, WHERE_CLAUSE);
    }
}

fn target(p: &mut P<'_>) {
    let m = p.start();
    if !grammar::object_path(p, Role::Table) {
        p.error(format!("expected a table, found {}", p.describe()));
    }
    p.done(m, TABLE_REF);
}

/// `INSERT INTO "Table" VALUE {...}`
fn insert(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "INSERT") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.expect_kw("INTO");
    target(p);
    if p.at_kw("VALUE") {
        let value = p.start();
        p.bump_kw();
        expr::expr(p);
        p.done(value, VALUES_CLAUSE);
    } else {
        p.error(format!("expected `VALUE`, found {}", p.describe()));
    }
    p.done(m, INSERT_STMT);
    true
}

/// `UPDATE "Table" {SET path = value | REMOVE path} ... WHERE condition
/// [RETURNING ...]`
fn update(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "UPDATE") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    target(p);
    loop {
        if p.at_kw("SET") {
            let set = p.start();
            p.bump_kw();
            loop {
                let assignment = p.start();
                expr::expr_bp(p, expr::power::COMPARE + 1);
                if !p.eat_op("=") {
                    p.error(format!("expected `=`, found {}", p.describe()));
                }
                expr::expr(p);
                p.done(assignment, ASSIGNMENT);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.done(set, SET_CLAUSE);
        } else if p.at_kw("REMOVE") {
            let remove = p.start();
            p.bump_kw();
            expr::expr(p);
            p.done(remove, OPTIONS);
        } else {
            break;
        }
    }
    where_clause(p);
    returning(p);
    p.done(m, UPDATE_STMT);
    true
}

/// `DELETE FROM "Table" WHERE condition [RETURNING ALL OLD *]`
fn delete(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "DELETE") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.expect_kw("FROM");
    target(p);
    where_clause(p);
    returning(p);
    p.done(m, DELETE_STMT);
    true
}

/// `RETURNING {ALL | MODIFIED} {OLD | NEW} *`
fn returning(p: &mut P<'_>) {
    if !p.at_kw("RETURNING") {
        return;
    }
    let m = p.start();
    p.bump_kw();
    while p.at_any_kw(&["ALL", "MODIFIED", "OLD", "NEW"]) {
        p.bump_kw();
    }
    p.eat_op("*");
    p.done(m, OPTIONS);
}

/// `EXISTS(SELECT ...)`, a transaction's condition.
fn exists(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "EXISTS") || p.nth(1) != L_PAREN {
        return false;
    }
    expr::expr(p);
    true
}

// ---------------------------------------------------------------------------
// Indexes
// ---------------------------------------------------------------------------

/// The indexes of a table, by name, with the attributes that are their
/// keys, from the catalog's notes on its attributes.
fn indexes(lookup: &Lookup<'_>, table: &[String]) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for node in lookup.children(table) {
        if node.kind != NodeKind::Column {
            continue;
        }
        let Some((_, index)) = node.detail.split_once("key of index ") else {
            continue;
        };
        match out.iter_mut().find(|(name, _)| name == index) {
            Some((_, keys)) => keys.push(node.name),
            None => out.push((index.to_string(), vec![node.name])),
        }
    }
    out
}

/// After `FROM "Table".`, the table's indexes; anything else as the SQL
/// service answers it.
fn completion(sql: &SqlService, q: &Query<'_>, at: usize) -> CompletionList {
    use crate::lsp::service::LanguageService;
    match index_typed(q, at) {
        Some((table, prefix)) => {
            let lookup = Lookup::new(q.catalog, Fetch::Always);
            let mut out = Vec::new();
            for (name, keys) in indexes(&lookup, &table) {
                let Some(rank) = match_rank(&name, &prefix) else {
                    continue;
                };
                let label = quote_if_needed(&PARTIQL, &name);
                out.push(Completion {
                    filter_text: (label != name).then(|| name.clone()),
                    label,
                    kind: CompletionKind::Interface,
                    detail: format!("index, keyed by {}", keys.join(", ")),
                    rank,
                    snippet: None,
                });
            }
            completion_list(out)
        }
        None => sql.completion(q, at),
    }
}

/// The table, as the catalog names it, when an index of it is being typed
/// after `FROM "Table".`, and what is typed of the index.
fn index_typed(q: &Query<'_>, at: usize) -> Option<(Vec<String>, String)> {
    let statement = statement_before(q, at)?;
    let before = q.text().get(statement.start..at)?;
    let prefix_len: usize = before
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .map(char::len_utf8)
        .sum();
    let mut head = &before[..before.len() - prefix_len];
    // Inside an opening quote: `"orders"."by_`.
    head = head.strip_suffix('"').unwrap_or(head);
    let head = head.strip_suffix('.')?;
    let (table, rest) = match head.strip_suffix('"') {
        Some(quoted) => {
            let open = quoted.rfind('"')?;
            (quoted[open + 1..].to_string(), &quoted[..open])
        }
        None => {
            let len: usize = head
                .chars()
                .rev()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .map(char::len_utf8)
                .sum();
            (head[head.len() - len..].to_string(), &head[..head.len() - len])
        }
    };
    if table.is_empty() || !rest.trim_end().to_ascii_uppercase().ends_with("FROM") {
        return None;
    }
    let lookup = Lookup::new(q.catalog, Fetch::Never);
    let path = lookup.table_path(&[table]);
    Some((path, before[before.len() - prefix_len..].to_string()))
}

/// An index named after its table: its keys.
fn hover(sql: &SqlService, q: &Query<'_>, at: usize) -> Option<Hover> {
    use crate::lsp::service::LanguageService;
    index_hover(q, at).or_else(|| sql.hover(q, at))
}

fn index_hover(q: &Query<'_>, at: usize) -> Option<Hover> {
    let statement = statement_at(q, at)?;
    let rel = at - statement.start;
    let cover = info::name_at(statement.tree, rel)?;
    // The index is the name in a source that is not the table's.
    let source = cover.ancestors().find(|a| a.item.kind == TABLE_REF)?;
    let in_name = cover.ancestors().any(|a| a.item.kind == OBJECT_NAME);
    let index_name = cover.ancestors().any(|a| a.item.kind == NAME);
    if in_name || !index_name {
        return None;
    }
    let table = crate::lsp::sql::syntax::child(source.item, OBJECT_NAME)?;
    let written: Vec<String> = model::names(table, 0).into_iter().map(|n| n.text).collect();
    let name = model::name_of(
        &cover.token.item.text,
        0,
        cover.token.item.kind == SyntaxKind::QUOTED_NAME,
    )
    .text;
    let lookup = Lookup::new(q.catalog, Fetch::Always);
    let path = lookup.table_path(&written);
    let (_, keys) = indexes(&lookup, &path).into_iter().find(|(n, _)| *n == name)?;
    Some(Hover {
        markdown: format!(
            "**index** `{name}` of `{}`\n\nkeyed by `{}`",
            path.join("."),
            keys.join("`, `")
        ),
        range: Some(statement.doc(cover.token_range())),
    })
}

/// DynamoDB's PartiQL has no row limit to add; a read whose condition is
/// on an index's key can read through that index.
fn actions(q: &Query<'_>, range: Range<usize>, out: &mut Vec<CodeAction>) {
    out.retain(|a| !a.title.starts_with("Limit to"));
    let Some(statement) = statement_at(q, range.start) else {
        return;
    };
    let Some((core, at)) = super::tailored::first_select(statement.tree) else {
        return;
    };
    let Some((from, from_at)) = child_at(core, at, FROM_CLAUSE) else {
        return;
    };
    let Some((source, source_at)) = child_at(from, from_at, TABLE_REF) else {
        return;
    };
    // Already through an index.
    if child_at(source, source_at, NAME).is_some() {
        return;
    }
    let Some((table, table_at)) = child_at(source, source_at, OBJECT_NAME) else {
        return;
    };
    let written: Vec<String> = model::names(table, table_at).into_iter().map(|n| n.text).collect();
    let lookup = Lookup::cached_or_local(q.catalog);
    let path = lookup.table_path(&written);
    let model = statement.model();
    let Some(scope) = model.scope_at(model::trimmed(core, at).start) else {
        return;
    };
    let filtered: Vec<String> = model
        .columns
        .iter()
        .filter(|c| c.scope == Some(scope) && c.parts.len() == 1 && !c.after_select)
        .map(|c| c.parts[0].text.clone())
        .collect();
    let table_key = lookup
        .children(&path)
        .into_iter()
        .any(|n| n.detail.ends_with("partition key") && filtered.contains(&n.name));
    if table_key {
        return;
    }
    let end = model::trimmed(table, table_at).end;
    for (index, keys) in indexes(&lookup, &path) {
        if keys.iter().any(|key| filtered.contains(key)) {
            out.push(CodeAction {
                title: format!("Read through the index `{index}`"),
                kind: "refactor.rewrite",
                edits: vec![Edit {
                    range: statement.doc(end..end),
                    new_text: format!(".{}", quote(&PARTIQL, &index)),
                }],
                command: None,
            });
        }
    }
}
