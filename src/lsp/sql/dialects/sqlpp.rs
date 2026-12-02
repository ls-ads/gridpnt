//! SQL++ (N1QL), Couchbase's SQL for JSON documents.
//!
//! Names go in backticks (`` `travel-sample`.inventory.airline ``) and
//! strings in single or double quotes. Beyond the shared grammar it has
//! `SELECT RAW` (and `VALUE`, `ELEMENT`), `USE KEYS` and `USE INDEX` hints
//! after a keyspace, joins `ON KEYS` and `ON KEY ... FOR`, `NEST`,
//! `UNNEST`, `LET` and `LETTING` bindings, `MISSING` and `IS [NOT]
//! MISSING | VALUED | KNOWN`, the collection operators `ANY | SOME | EVERY
//! x IN list SATISFIES condition END` and `ARRAY | FIRST | OBJECT ... FOR x
//! IN list [WHEN condition] END`, `x WITHIN list`, array and object
//! literals, `$name` and `$1` parameters, and keyspaces of a namespace
//! (`system:keyspaces`).

use super::tailored::{Hooks, Tailored, sampled_fields};
use crate::lsp::sql::grammar::{expr, query};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::SqlService;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::CompletedMarker;

pub static SQLPP: Profile = Profile {
    id: "sqlpp",
    // SQL++ names are JSON field names, matched case for case, in backticks
    // or not.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: true,
        bracket_names: false,
        double_quote_strings: true,
        backslash_escapes: true,
        dollar_quotes: false,
        string_prefixes: &[],
        params: Params {
            dollar_number: true,
            dollar_name: true,
            question: true,
            colon_name: false,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["||", "==", "!=", "<>", "<=", ">="],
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
    system_names: &["system"],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('`', '`'),
    },
    grammar: &SqlppGrammar,
};

/// The fields a collection's catalog lists are learnt from a sample of
/// documents, so a field missing from it is not reported unknown.
pub static SERVICE: Tailored = Tailored {
    sql: SqlService { profile: &SQLPP },
    hooks: Hooks {
        diagnostics: Some(sampled_fields),
        ..Hooks::NONE
    },
};

/// SQL++'s reserved words, but for `SYSTEM` and `DEFAULT`, which name
/// namespaces (`system:keyspaces`, `default:bucket`).
const RESERVED: &[&str] = &[
    "ADVISE",
    "ALL",
    "ALTER",
    "ANALYZE",
    "AND",
    "ANY",
    "ARRAY",
    "AS",
    "ASC",
    "AT",
    "BEGIN",
    "BETWEEN",
    "BINARY",
    "BOOLEAN",
    "BREAK",
    "BUCKET",
    "BUILD",
    "BY",
    "CALL",
    "CASE",
    "CAST",
    "CLUSTER",
    "COLLATE",
    "COLLECTION",
    "COMMIT",
    "COMMITTED",
    "CONNECT",
    "CONTINUE",
    "CORRELATED",
    "COVER",
    "CREATE",
    "CURRENT",
    "DATABASE",
    "DATASET",
    "DATASTORE",
    "DECLARE",
    "DECREMENT",
    "DELETE",
    "DERIVED",
    "DESC",
    "DESCRIBE",
    "DISTINCT",
    "DO",
    "DROP",
    "EACH",
    "ELEMENT",
    "ELSE",
    "END",
    "EVERY",
    "EXCEPT",
    "EXCLUDE",
    "EXECUTE",
    "EXISTS",
    "EXPLAIN",
    "FALSE",
    "FETCH",
    "FILTER",
    "FIRST",
    "FLATTEN",
    "FLATTEN_KEYS",
    "FLUSH",
    "FOLLOWING",
    "FOR",
    "FORCE",
    "FROM",
    "FTS",
    "FUNCTION",
    "GOLANG",
    "GRANT",
    "GROUP",
    "GROUPS",
    "GSI",
    "HASH",
    "HAVING",
    "IF",
    "IGNORE",
    "ILIKE",
    "IN",
    "INCLUDE",
    "INCREMENT",
    "INDEX",
    "INFER",
    "INLINE",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "ISOLATION",
    "JAVASCRIPT",
    "JOIN",
    "KEY",
    "KEYS",
    "KEYSPACE",
    "KNOWN",
    "LANGUAGE",
    "LAST",
    "LATERAL",
    "LEFT",
    "LET",
    "LETTING",
    "LEVEL",
    "LIKE",
    "LIMIT",
    "LSM",
    "MAP",
    "MAPPING",
    "MATCHED",
    "MATERIALIZED",
    "MERGE",
    "MINUS",
    "MISSING",
    "NAMESPACE",
    "NEST",
    "NL",
    "NO",
    "NOT",
    "NTH_VALUE",
    "NULL",
    "NULLS",
    "NUMBER",
    "OBJECT",
    "OFFSET",
    "ON",
    "OPTION",
    "OPTIONS",
    "OR",
    "ORDER",
    "OTHERS",
    "OUTER",
    "OVER",
    "PARSE",
    "PARTITION",
    "PASSWORD",
    "PATH",
    "POOL",
    "PRECEDING",
    "PREPARE",
    "PRIMARY",
    "PRIVATE",
    "PRIVILEGE",
    "PROBE",
    "PROCEDURE",
    "PUBLIC",
    "RANGE",
    "RAW",
    "REALM",
    "REDUCE",
    "RENAME",
    "RESPECT",
    "RETURN",
    "RETURNING",
    "REVOKE",
    "RIGHT",
    "ROLE",
    "ROLLBACK",
    "ROW",
    "ROWS",
    "SATISFIES",
    "SAVEPOINT",
    "SCHEMA",
    "SCOPE",
    "SELECT",
    "SELF",
    "SEMI",
    "SET",
    "SHOW",
    "SOME",
    "START",
    "STATISTICS",
    "STRING",
    "THEN",
    "TIES",
    "TO",
    "TRAN",
    "TRANSACTION",
    "TRIGGER",
    "TRUE",
    "TRUNCATE",
    "UNBOUNDED",
    "UNDER",
    "UNION",
    "UNIQUE",
    "UNKNOWN",
    "UNNEST",
    "UNSET",
    "UPDATE",
    "UPSERT",
    "USE",
    "USER",
    "USERS",
    "USING",
    "VALIDATE",
    "VALUE",
    "VALUED",
    "VALUES",
    "VIA",
    "VIEW",
    "WHEN",
    "WHERE",
    "WHILE",
    "WINDOW",
    "WITH",
    "WITHIN",
    "WORK",
    "XOR",
];

pub struct SqlppGrammar;

impl Grammar for SqlppGrammar {
    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        if p.at_any_kw(&["RAW", "VALUE", "ELEMENT"]) {
            p.bump_kw();
            return true;
        }
        false
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        site == Site::AfterGroupBy && letting(p)
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        namespace(p) || use_hint(p)
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        let_clause(p) || join(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        if p.at_cursor() {
            p.at_any_kw(&["MISSING", "ANY", "EVERY", "ARRAY", "FIRST", "OBJECT"]);
            return None;
        }
        if p.at_any_kw(&["MISSING", "VALUED", "KNOWN"]) {
            let m = p.start();
            p.bump_kw();
            return Some(p.done(m, LITERAL));
        }
        if p.nth_kw(0, "EXISTS") && p.nth(1) != L_PAREN {
            let m = p.start();
            p.bump_kw();
            expr::expr_bp(p, expr::power::UNARY);
            return Some(p.done(m, EXISTS_EXPR));
        }
        collection(p)
    }

    fn infix(&self, p: &P<'_>) -> Option<(usize, u8)> {
        if p.nth_kw(0, "WITHIN") {
            Some((1, expr::power::LIKE))
        } else if p.nth_kw(0, "NOT") && p.nth_kw(1, "WITHIN") {
            Some((2, expr::power::LIKE))
        } else {
            None
        }
    }
}

/// A keyspace in a namespace: `system:keyspaces`, `default:bucket`. The
/// namespace is read as the table's first name; the rest as words.
fn namespace(p: &mut P<'_>) -> bool {
    if !p.at_op(":") || !matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
        return false;
    }
    let m = p.start();
    p.bump();
    p.bump_as(IDENT);
    while p.at(DOT) && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
        p.bump();
        p.bump_as(IDENT);
    }
    p.done(m, OPTIONS);
    true
}

/// `USE [PRIMARY] KEYS expr`, `USE INDEX (name [USING GSI | FTS], ...)`,
/// `USE HASH(BUILD | PROBE)` and `USE NL` after a keyspace.
fn use_hint(p: &mut P<'_>) -> bool {
    if !p.at_kw("USE") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.eat_kw("PRIMARY");
    if p.eat_kw("KEYS") {
        expr::expr(p);
    } else if p.at_any_kw(&["INDEX", "HASH"]) {
        p.bump_kw();
        if p.at(L_PAREN) {
            p.bump_balanced();
        }
    } else if !p.eat_kw("NL") {
        p.error(format!(
            "expected `KEYS`, `INDEX`, `HASH` or `NL`, found {}",
            p.describe()
        ));
    }
    p.done(m, OPTIONS);
    true
}

/// `LET name = expr, ...` after the `FROM` items: each binding as a
/// relation of the query named by it, so the names it binds are known.
fn let_clause(p: &mut P<'_>) -> bool {
    if !p.at_kw("LET") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    bindings(p);
    p.done(m, JOIN_CLAUSE);
    true
}

/// `LETTING name = expr, ...` after `GROUP BY`.
fn letting(p: &mut P<'_>) -> bool {
    if !p.at_kw("LETTING") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    bindings(p);
    p.done(m, DIALECT_CLAUSE);
    true
}

fn bindings(p: &mut P<'_>) {
    loop {
        let binding = p.start();
        let alias = p.start();
        if p.name(Role::NewName) {
            p.done(alias, ALIAS);
        } else {
            p.abandon(alias);
            p.error(format!("expected a name, found {}", p.describe()));
        }
        if p.eat_op("=") || p.eat_op("==") {
            expr::expr(p);
        } else {
            p.error(format!("expected `=`, found {}", p.describe()));
        }
        p.done(binding, TABLE_REF);
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// A join: `[INNER | LEFT [OUTER] | RIGHT [OUTER]] {JOIN | NEST} keyspace
/// [alias] {ON KEYS expr | ON [PRIMARY] KEY expr FOR alias | ON
/// condition}`, or `[INNER | LEFT [OUTER]] {UNNEST | FLATTEN} expr
/// [alias]`.
fn join(p: &mut P<'_>) -> bool {
    if p.at_cursor() {
        for phrase in [
            &["NEST"][..],
            &["UNNEST"],
            &["LEFT", "NEST"],
            &["LEFT", "UNNEST"],
            &["LET"],
        ] {
            p.at_kws(phrase);
        }
    }
    let mut n = 0;
    if p.nth_kw(0, "INNER") {
        n = 1;
    } else if p.nth_kw(0, "LEFT") || p.nth_kw(0, "RIGHT") {
        n = if p.nth_kw(1, "OUTER") { 2 } else { 1 };
    }
    let unnest = p.nth_kw(n, "UNNEST") || p.nth_kw(n, "FLATTEN");
    if !(unnest || p.nth_kw(n, "JOIN") || p.nth_kw(n, "NEST")) {
        return false;
    }
    let m = p.start();
    for _ in 0..=n {
        p.bump_kw();
    }
    if unnest {
        let source = p.start();
        expr::expr(p);
        query::alias(p, true);
        p.done(source, TABLE_REF);
    } else {
        query::table_ref(p);
        if p.at_kws(&["ON", "KEYS"]) || p.at_kws(&["ON", "PRIMARY", "KEYS"]) {
            let condition = p.start();
            while !p.at_kw("KEYS") {
                p.bump_kw();
            }
            p.bump_kw();
            expr::expr(p);
            p.done(condition, JOIN_CONDITION);
        } else if p.at_kws(&["ON", "KEY"]) || p.at_kws(&["ON", "PRIMARY", "KEY"]) {
            let condition = p.start();
            while !p.at_kw("KEY") {
                p.bump_kw();
            }
            p.bump_kw();
            expr::expr(p);
            if p.expect_kw("FOR") {
                p.expect_name(Role::Table, "the keyspace's alias");
            }
            p.done(condition, JOIN_CONDITION);
        } else {
            query::join_condition(p);
        }
    }
    p.done(m, JOIN_CLAUSE);
    true
}

/// `ANY | SOME | EVERY | ANY AND EVERY x IN list [, y IN list] SATISFIES
/// condition END`, and `ARRAY | FIRST expr` or `OBJECT name : value`
/// `FOR x IN list [, ...] [WHEN condition] END`, as an `ARRAY_EXPR` whose
/// names after the opening word or `FOR` are bound in it.
fn collection(p: &mut P<'_>) -> Option<CompletedMarker> {
    let quantifier = ["ANY", "SOME", "EVERY"].iter().any(|kw| p.nth_kw(0, kw))
        && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME);
    let builder = ["ARRAY", "FIRST", "OBJECT"].iter().any(|kw| p.nth_kw(0, kw))
        && !matches!(p.nth(1), L_BRACK | L_PAREN | COMMA | R_PAREN | DOT | SyntaxKind::EOF);
    if !quantifier && !builder {
        return None;
    }
    let m = p.start();
    let object = p.nth_kw(0, "OBJECT");
    p.bump_kw();
    if !p.enter() {
        return Some(p.done(m, ARRAY_EXPR));
    }
    if quantifier {
        // `ANY AND EVERY` and `SOME AND EVERY`.
        if p.nth_kw(0, "AND") && p.nth_kw(1, "EVERY") {
            p.bump_kw();
            p.bump_kw();
        }
        variables(p);
        if p.expect_kw("SATISFIES") {
            expr::expr(p);
        }
    } else {
        let was = p.no_in;
        p.no_in = true;
        expr::expr(p);
        if object && p.eat_op(":") {
            expr::expr(p);
        }
        p.no_in = was;
        if p.expect_kw("FOR") {
            variables(p);
            if p.eat_kw("WHEN") {
                expr::expr(p);
            }
        }
    }
    p.leave();
    p.expect_kw("END");
    Some(p.done(m, ARRAY_EXPR))
}

/// `x IN list, y WITHIN list, ...`: each name bound to the elements of its
/// list.
fn variables(p: &mut P<'_>) {
    loop {
        let variable = p.start();
        if p.at_name(Role::NewName) {
            p.bump_as(IDENT);
            p.done(variable, COLUMN_REF);
        } else {
            p.abandon(variable);
            p.error(format!("expected a variable, found {}", p.describe()));
            return;
        }
        if !(p.eat_kw("IN") || p.eat_kw("WITHIN")) {
            p.error(format!("expected `IN` or `WITHIN`, found {}", p.describe()));
            return;
        }
        let was = p.no_in;
        p.no_in = true;
        expr::expr(p);
        p.no_in = was;
        if !p.eat(COMMA) {
            break;
        }
    }
}
