//! Db2 (for Linux, UNIX and Windows; much of it holds on z/OS and i too).
//!
//! `?` and `:host` are parameters; `X'..'`, `G'..'`, `N'..'`, `GX'..'`,
//! `UX'..'` and `BX'..'` are strings of their own kinds; unquoted names are
//! stored in upper case. Special registers are two words (`CURRENT DATE`),
//! durations are labelled (`CURRENT DATE - 30 DAYS`), and `CONCAT` is an
//! operator too. The grammar adds `FETCH FIRST`, `LIMIT` and `OFFSET`, the
//! isolation clause (`WITH UR`), `OPTIMIZE FOR n ROWS`, `FOR READ ONLY`,
//! `VALUES` as a statement, data-change tables (`FINAL TABLE (INSERT
//! ...)`), `MERGE ... ELSE IGNORE`, and SQL PL: compound statements,
//! declarations, handlers, `IF`, loops, `SIGNAL`, and a script's `@`
//! terminator (`--#SET TERMINATOR @`).

use super::procedural;
use crate::lsp::service::{CodeAction, Edit, Query};
use crate::lsp::sql::actions::{self, action};
use crate::lsp::sql::grammar::{self, expr, query};
use crate::lsp::sql::model;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::CompletedMarker;

pub static DB2: Profile = Profile {
    id: "db2",
    // Db2 folds a bare name to upper case; a quoted one keeps its letters.
    unquoted_case: Case::Upper,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: true,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: false,
        string_prefixes: &["BX", "G", "GX", "N", "UX", "X"],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: true,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["||", "<=", ">=", "<>", "!=", "^=", "^<", "^>", "=>"],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: true,
        fetch_first: true,
        pipes_are_or: false,
        qualify: false,
        from_first: false,
        trailing_comma: false,
        struct_literals: false,
        list_literals: false,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: &[
        "DO",
        "EXCEPT",
        "LIMIT",
        "MINUS",
        "NATURAL",
        "OFFSET",
        "OPTIMIZE",
        "SKIP",
        "TABLESAMPLE",
        "UNTIL",
    ],
    types: TYPES,
    bare_functions: &[
        "CURRENT_DATE",
        "CURRENT_PATH",
        "CURRENT_SCHEMA",
        "CURRENT_SERVER",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_TIMEZONE",
        "CURRENT_USER",
        "SESSION_USER",
        "SYSTEM_USER",
        "USER",
    ],
    pseudo_columns: &[],
    system_names: &[
        "session",
        "sysfun",
        "sysibm",
        "sysibmadm",
        "syscat",
        "sysproc",
        "sysstat",
        "systools",
    ],
    settings: &[
        "CURRENT DEGREE",
        "CURRENT EXPLAIN MODE",
        "CURRENT ISOLATION",
        "CURRENT LOCK TIMEOUT",
        "CURRENT PATH",
        "CURRENT QUERY OPTIMIZATION",
        "CURRENT SCHEMA",
        "INTEGRITY",
        "PATH",
        "SCHEMA",
    ],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Fetch,
        limit_forms: &[RowLimit::Fetch, RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &Db2Grammar,
};

/// The words Db2 never takes as a bare name. Db2 for LUW reserves few
/// words in the strict sense, so this is the core no statement could read
/// otherwise.
const RESERVED: &[&str] = &[
    "ALL",
    "AND",
    "ANY",
    "AS",
    "BETWEEN",
    "BY",
    "CASE",
    "CAST",
    "CHECK",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CURRENT",
    "DEFAULT",
    "DELETE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "END",
    "EXISTS",
    "FETCH",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "GROUP",
    "HAVING",
    "IN",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "NOT",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "PRIMARY",
    "REFERENCES",
    "RIGHT",
    "SELECT",
    "SET",
    "SOME",
    "TABLE",
    "THEN",
    "TO",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "WITH",
];

const TYPES: &[&str] = &[
    "BIGINT",
    "BINARY",
    "BLOB",
    "BOOLEAN",
    "CHAR",
    "CHAR FOR BIT DATA",
    "CLOB",
    "DATE",
    "DBCLOB",
    "DECFLOAT",
    "DECIMAL",
    "DOUBLE",
    "FLOAT",
    "GRAPHIC",
    "INTEGER",
    "NUMERIC",
    "REAL",
    "SMALLINT",
    "TIME",
    "TIMESTAMP",
    "VARBINARY",
    "VARCHAR",
    "VARGRAPHIC",
    "XML",
];

/// Labelled durations: `30 DAYS`, `1 MONTH`.
const DURATIONS: &[&str] = &[
    "DAY",
    "DAYS",
    "HOUR",
    "HOURS",
    "MICROSECOND",
    "MICROSECONDS",
    "MINUTE",
    "MINUTES",
    "MONTH",
    "MONTHS",
    "SECOND",
    "SECONDS",
    "YEAR",
    "YEARS",
];

/// What a special register (`CURRENT DATE`) may name after `CURRENT`.
const REGISTERS: &[&str] = &[
    "CLIENT_ACCTNG",
    "CLIENT_APPLNAME",
    "CLIENT_USERID",
    "CLIENT_WRKSTNNAME",
    "DATE",
    "DBPARTITIONNUM",
    "DEFAULT",
    "DEGREE",
    "EXPLAIN",
    "ISOLATION",
    "LOCK",
    "MEMBER",
    "PATH",
    "QUERY",
    "SCHEMA",
    "SERVER",
    "SQLID",
    "TIME",
    "TIMESTAMP",
    "TIMEZONE",
    "USER",
];

pub struct Db2Grammar;

impl Grammar for Db2Grammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        statement(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::Into => procedural::select_into(p),
            Site::QueryEnd => query_end(p),
            _ => false,
        }
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        period(p)
    }

    fn table(&self, p: &mut P<'_>) -> bool {
        // `FINAL TABLE (INSERT ...)`, `NEW TABLE (...)`, `OLD TABLE (...)`:
        // the rows a change makes, read in a query.
        if ["FINAL", "NEW", "OLD"].iter().any(|w| p.nth_kw(0, w)) && p.nth_kw(1, "TABLE") && p.nth(2) == L_PAREN {
            p.bump_kw();
            p.bump_kw();
            grammar::subquery(p);
            return true;
        }
        false
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        primary(p)
    }

    fn at_postfix(&self, p: &P<'_>) -> bool {
        // A labeled duration: `30 DAYS`, `1 MONTH`.
        p.at(IDENT) && crate::lsp::sql::profile::contains(DURATIONS, p.text()) && p.nth(1) != L_PAREN
    }

    fn postfix(&self, p: &mut P<'_>) {
        p.bump_kw();
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        word.eq_ignore_ascii_case("CONCAT").then_some(expr::power::OTHER)
    }

    fn arguments(&self, p: &mut P<'_>, name: &str) -> bool {
        super::oracle::arguments(p, name)
    }

    fn ends_statement(&self, p: &P<'_>) -> bool {
        if p.at_cursor() {
            return false;
        }
        // A script's `@` terminator, and what follows one.
        p.at_op("@") || (p.prev_text() == "@" && !p.at_end())
    }

    fn control_ends(&self) -> bool {
        true
    }

    fn bare_name(&self, name: &str) -> Option<bool> {
        // Db2 counts `$`, `#` and `@` as letters in a name.
        Some(crate::lsp::sql::profile::plain_name(name, "$#@") && !DB2.is_reserved(name))
    }

    fn code_actions(&self, _q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
        isolation_action(statement, rel, out);
    }
}

fn statement(p: &mut P<'_>) -> bool {
    if p.at_cursor() {
        p.at_any_kw(procedural::PSM_STATEMENTS);
        return false;
    }
    if p.at_op("@") {
        let m = p.start();
        p.bump();
        p.done(m, BATCH_SEPARATOR);
        return true;
    }
    if p.at_kw("VALUES") && values_into_ahead(p) {
        // SQL PL's `VALUES expr INTO variable`.
        let m = p.start();
        query::values(p);
        procedural::select_into(p);
        p.done(m, QUERY);
        return true;
    }
    if (p.at_kw("CREATE") || p.at_kw("ALTER")) && routine_ahead(p) {
        routine(p);
        return true;
    }
    procedural::psm_statement(p)
}

/// Whether `VALUES ...` here ends in `INTO`, at the top level.
fn values_into_ahead(p: &P<'_>) -> bool {
    let mut depth = 0usize;
    let mut n = 1;
    loop {
        match p.nth(n) {
            L_PAREN => depth += 1,
            R_PAREN => depth = depth.saturating_sub(1),
            SyntaxKind::EOF => return false,
            IDENT if depth == 0 && p.nth_kw(n, "INTO") => return true,
            _ => {}
        }
        n += 1;
        if n > 256 {
            return false;
        }
    }
}

/// Whether `CREATE` here makes a procedure, function or trigger.
fn routine_ahead(p: &P<'_>) -> bool {
    let n = if p.nth_kw(1, "OR") { 3 } else { 1 };
    ["PROCEDURE", "FUNCTION", "TRIGGER"].iter().any(|w| p.nth_kw(n, w))
}

/// `CREATE [OR REPLACE] {PROCEDURE | FUNCTION | TRIGGER} name ...`: the
/// name, the parameters (each a `VARIABLE`), the options, and the body in
/// this piece (a compound statement, or `RETURN ...`).
pub fn routine(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_kw("OR") {
        p.bump_kw();
        p.bump_kw();
    }
    let trigger = p.at_kw("TRIGGER");
    p.bump_kw();
    if !grammar::object_path(p, Role::NewName) {
        p.error(format!("expected a name, found {}", p.describe()));
    }
    if p.at(L_PAREN) && !trigger {
        procedural::parameters(p);
    }
    // Options and a trigger's events, up to the body.
    while !p.at_end() && !p.at_kw("BEGIN") && !p.at_kw("RETURN") && !label_ahead(p) {
        if p.at_kw("RETURNS") && p.nth_kw(1, "TABLE") && p.nth(2) == L_PAREN {
            p.bump_kw();
            p.bump_kw();
            grammar::ddl::elements(p);
        } else if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    if !p.at_end() {
        procedural::one_statement(p);
    }
    p.done(m, CREATE_OTHER);
}

fn label_ahead(p: &P<'_>) -> bool {
    matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && p.nth_op(1, ":") && p.nth_kw(2, "BEGIN")
}

/// The isolation clause (`WITH UR`), `OPTIMIZE FOR n ROWS`, `FOR READ
/// ONLY`, `FOR FETCH ONLY` and `SKIP LOCKED DATA`.
fn query_end(p: &mut P<'_>) -> bool {
    if p.nth_kw(0, "WITH") && ["UR", "CS", "RS", "RR"].iter().any(|w| p.nth_kw(1, w)) {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        // `WITH RS USE AND KEEP EXCLUSIVE LOCKS`
        if p.at_kws(&["USE", "AND", "KEEP"]) {
            while p.at(IDENT) && !p.profile.grammar.ends_statement(p) {
                p.bump_kw();
            }
        }
        p.done(m, DIALECT_CLAUSE);
        return true;
    }
    if p.at_kws(&["OPTIMIZE", "FOR"]) {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        expr::expr_bp(p, expr::power::ADD);
        if p.at_any_kw(&["ROW", "ROWS"]) {
            p.bump_kw();
        }
        p.done(m, DIALECT_CLAUSE);
        return true;
    }
    if p.nth_kw(0, "FOR") && (p.nth_kw(1, "READ") || p.nth_kw(1, "FETCH")) && p.nth_kw(2, "ONLY") {
        let m = p.start();
        for _ in 0..3 {
            p.bump_kw();
        }
        p.done(m, LOCK_CLAUSE);
        return true;
    }
    if p.at_kws(&["SKIP", "LOCKED", "DATA"]) {
        let m = p.start();
        for _ in 0..3 {
            p.bump_kw();
        }
        p.done(m, DIALECT_CLAUSE);
        return true;
    }
    false
}

/// `FOR SYSTEM_TIME AS OF ...` and `FOR BUSINESS_TIME ...` after a
/// temporal table.
pub fn period(p: &mut P<'_>) -> bool {
    if !(p.nth_kw(0, "FOR") && (p.nth_kw(1, "SYSTEM_TIME") || p.nth_kw(1, "BUSINESS_TIME"))) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    if p.at_kws(&["AS", "OF"]) {
        p.bump_kw();
        p.bump_kw();
        expr::expr(p);
    } else if p.eat_kw("FROM") {
        expr::expr_bp(p, expr::power::ADD);
        p.expect_kw("TO");
        expr::expr_bp(p, expr::power::ADD);
    } else if p.eat_kw("BETWEEN") {
        let was = p.no_and;
        p.no_and = true;
        expr::expr(p);
        p.no_and = was;
        p.expect_kw("AND");
        expr::expr(p);
    }
    p.done(m, OPTIONS);
    true
}

/// Special registers (`CURRENT DATE`, `CURRENT SCHEMA`), `NEXT VALUE FOR`
/// and `PREVIOUS VALUE FOR` a sequence.
fn primary(p: &mut P<'_>) -> Option<CompletedMarker> {
    if p.nth_kw(0, "CURRENT") && REGISTERS.iter().any(|w| p.nth_kw(1, w)) {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        // `CURRENT QUERY OPTIMIZATION`, `CURRENT LOCK TIMEOUT`, `CURRENT
        // EXPLAIN MODE`, `CURRENT DEFAULT TRANSFORM GROUP`.
        while ["OPTIMIZATION", "TIMEOUT", "MODE", "TRANSFORM", "GROUP"]
            .iter()
            .any(|w| p.nth_kw(0, w))
        {
            p.bump_kw();
        }
        return Some(p.done(m, LITERAL));
    }
    if (p.nth_kw(0, "NEXT") || p.nth_kw(0, "PREVIOUS")) && p.nth_kw(1, "VALUE") && p.nth_kw(2, "FOR") {
        let m = p.start();
        for _ in 0..3 {
            p.bump_kw();
        }
        grammar::object_path(p, Role::NewName);
        return Some(p.done(m, CALL_EXPR));
    }
    None
}

/// "Read uncommitted rows (WITH UR)": the isolation clause Db2 reports
/// often take, for a query that has none.
fn isolation_action(statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let Some((query, at)) = actions::query_at(statement.tree, rel) else {
        return;
    };
    let has_isolation = query.children().iter().any(|child| match child {
        crate::lsp::syntax::Element::Node(n) => {
            n.kind == DIALECT_CLAUSE
                && n.tokens(0)
                    .iter()
                    .find(|t| !t.item.kind.is_trivia())
                    .is_some_and(|t| t.item.text.eq_ignore_ascii_case("WITH"))
        }
        _ => false,
    });
    if has_isolation {
        return;
    }
    let end = model::trimmed(query, at).end;
    out.push(action(
        "Read without waiting for locks (`WITH UR`)".into(),
        vec![Edit {
            range: statement.doc(end..end),
            new_text: " WITH UR".into(),
        }],
    ));
}
