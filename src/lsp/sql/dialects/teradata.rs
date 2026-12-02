//! Teradata SQL (Vantage).
//!
//! `SEL`, `INS`, `UPD` and `DEL` are short for `SELECT`, `INSERT`,
//! `UPDATE` and `DELETE`; `EQ`, `NE`, `LT`, `LE`, `GT` and `GE` compare, and
//! `MOD` and `**` are operators. Names compare in any case. The grammar adds
//! `TOP n`, `SAMPLE`, `QUALIFY`, `LOCKING ... FOR ACCESS` before a
//! statement, a value's attributes in brackets after it (`col (FORMAT
//! 'YYYY-MM-DD')`, `(TITLE 'x')`, `(NAMED x)`, `(CASESPECIFIC)`, a type),
//! `UPDATE t FROM u SET`, `DELETE t ALL`, macros, stored procedures, and
//! BTEQ's commands on lines of their own (`.LOGON`, `.SET WIDTH 200`).

use super::procedural;
use crate::lsp::service::{CodeAction, Edit, Query};
use crate::lsp::sql::actions::{self, action, child_at, first_select};
use crate::lsp::sql::grammar::{self, expr, other, query, types};
use crate::lsp::sql::model;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::{CompletedMarker, Marker};
use crate::lsp::syntax::{Element, SyntaxKind};

pub static TERADATA: Profile = Profile {
    id: "teradata",
    // Teradata matches object names in any case, quoted ones too.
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
            colon_name: true,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["||", "<=", ">=", "<>", "^=", "!=", "**"],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: false,
        pipes_are_or: false,
        qualify: true,
        from_first: false,
        trailing_comma: false,
        struct_literals: false,
        list_literals: false,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: &["DO", "EXPAND", "UNTIL"],
    types: TYPES,
    bare_functions: &[
        "ACCOUNT",
        "CURRENT_DATE",
        "CURRENT_ROLE",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_USER",
        "DATABASE",
        "DATE",
        "PROFILE",
        "ROLE",
        "SESSION",
        "TIME",
        "USER",
    ],
    pseudo_columns: &["rowid"],
    system_names: &[
        "dbc",
        "sys_calendar",
        "sysbar",
        "syslib",
        "sysspatial",
        "sysudtlib",
        "td_analytics_db",
        "td_sysfnlib",
        "td_sysxml",
        "tdstats",
    ],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Top,
        limit_forms: &[RowLimit::Top],
        quote: ('"', '"'),
    },
    grammar: &TeradataGrammar,
};

/// The Teradata reserved words no statement could take as a bare name.
const RESERVED: &[&str] = &[
    "ABORT",
    "ALL",
    "ALTER",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "BETWEEN",
    "BT",
    "BY",
    "CASE",
    "CASESPECIFIC",
    "CAST",
    "CHAR",
    "CHARACTER",
    "CHECK",
    "COLLECT",
    "COLUMN",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CS",
    "CT",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "DATABASE",
    "DATE",
    "DECIMAL",
    "DEFAULT",
    "DEL",
    "DELETE",
    "DESC",
    "DISTINCT",
    "DROP",
    "ELSE",
    "END",
    "EQ",
    "ET",
    "EXCEPT",
    "EXEC",
    "EXECUTE",
    "EXISTS",
    "FLOAT",
    "FOR",
    "FORMAT",
    "FROM",
    "FULL",
    "GE",
    "GRANT",
    "GROUP",
    "GT",
    "HAVING",
    "HELP",
    "IN",
    "INNER",
    "INS",
    "INSERT",
    "INTEGER",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "LE",
    "LEFT",
    "LIKE",
    "LOCK",
    "LOCKING",
    "LT",
    "MACRO",
    "MINUS",
    "MOD",
    "NAMED",
    "NE",
    "NOT",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PRIMARY",
    "QUALIFY",
    "REFERENCES",
    "REPLACE",
    "RIGHT",
    "SAMPLE",
    "SEL",
    "SELECT",
    "SET",
    "SHOW",
    "SMALLINT",
    "SOME",
    "TABLE",
    "THEN",
    "TIME",
    "TIMESTAMP",
    "TITLE",
    "TO",
    "TOP",
    "UNION",
    "UNIQUE",
    "UPD",
    "UPDATE",
    "USER",
    "USING",
    "VALUES",
    "VARCHAR",
    "VIEW",
    "WHEN",
    "WHERE",
    "WITH",
];

const TYPES: &[&str] = &[
    "BIGINT",
    "BLOB",
    "BYTE",
    "BYTEINT",
    "CHAR",
    "CLOB",
    "DATE",
    "DECIMAL",
    "DOUBLE PRECISION",
    "FLOAT",
    "INTEGER",
    "INTERVAL DAY",
    "JSON",
    "NUMBER",
    "NUMERIC",
    "PERIOD(DATE)",
    "REAL",
    "SMALLINT",
    "ST_GEOMETRY",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMP WITH TIME ZONE",
    "VARBYTE",
    "VARCHAR",
    "XML",
];

/// Words that open a value's attributes in brackets after it: `x (FORMAT
/// 'YYYY')`, `x (NOT CASESPECIFIC)`.
const ATTRIBUTES: &[&str] = &[
    "CASESPECIFIC",
    "CHARACTER",
    "CS",
    "FORMAT",
    "NAMED",
    "NOT",
    "TITLE",
    "UC",
    "UPPERCASE",
];

pub struct TeradataGrammar;

impl Grammar for TeradataGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        statement(p)
    }

    fn control_ends(&self) -> bool {
        true
    }

    fn bare_name(&self, name: &str) -> Option<bool> {
        // Teradata compares names in any case and keeps them as written,
        // so only characters and keywords call for quotes.
        Some(crate::lsp::sql::profile::plain_name(name, "$#") && !TERADATA.is_reserved(name))
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        top(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::Into => procedural::select_into(p),
            Site::InSelect | Site::QueryEnd => sample(p) || expand(p),
            _ => false,
        }
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        attributed_column(p)
    }

    fn at_postfix(&self, p: &P<'_>) -> bool {
        // A value's attributes after it: `x (FORMAT 'DDMMMYYYY') (CHAR(9))`.
        p.at(L_PAREN) && attributes_at(p, 1)
    }

    fn postfix(&self, p: &mut P<'_>) {
        attribute_group(p)
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        match word.to_ascii_uppercase().as_str() {
            "EQ" | "NE" | "LT" | "LE" | "GT" | "GE" => Some(expr::power::COMPARE),
            "MOD" => Some(expr::power::MUL),
            _ => None,
        }
    }

    fn keyword_alias(&self, word: &str) -> Option<&'static str> {
        match word.len() {
            3 if word.eq_ignore_ascii_case("SEL") => Some("SELECT"),
            3 if word.eq_ignore_ascii_case("INS") => Some("INSERT"),
            3 if word.eq_ignore_ascii_case("UPD") => Some("UPDATE"),
            3 if word.eq_ignore_ascii_case("DEL") => Some("DELETE"),
            _ => None,
        }
    }

    fn arguments(&self, p: &mut P<'_>, name: &str) -> bool {
        if matches!(name, "RANGE_N" | "CASE_N" | "TRANSLATE") {
            // `RANGE_N(d BETWEEN DATE '2024-01-01' AND DATE '2024-12-31'
            // EACH INTERVAL '1' MONTH)`, `CASE_N(x < 1, NO CASE)`,
            // `TRANSLATE(s USING LATIN_TO_UNICODE)`: kept as they are.
            let m = p.start();
            p.bump_balanced();
            p.done(m, ARG_LIST);
            return true;
        }
        super::oracle::arguments(p, name)
    }

    fn ends_statement(&self, p: &P<'_>) -> bool {
        // BTEQ's commands, each on a line of its own.
        !p.at_cursor() && p.starts_line(0) && p.at(DOT) && p.nth(1) == IDENT
    }

    fn code_actions(&self, _q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
        limit_actions(statement, rel, out);
        abbreviation_action(statement, rel, out);
    }
}

fn statement(p: &mut P<'_>) -> bool {
    if p.at_cursor() {
        p.at_any_kw(procedural::PSM_STATEMENTS);
        p.at_any_kw(&["SEL", "LOCKING", "HELP", "COLLECT", "DATABASE"]);
        return false;
    }
    // BTEQ's commands, a line each (`.LOGON ...`, `.IF ERRORCODE <> 0 THEN
    // .QUIT 8`), and the statement after them: BTEQ ends that one with `;`.
    if p.at(DOT) && p.nth(1) == IDENT && p.starts_line(0) {
        while p.at(DOT) && p.nth(1) == IDENT && p.starts_line(0) {
            let m = p.start();
            p.bump();
            p.bump_token();
            while !p.at_end() && !p.starts_line(0) {
                p.bump_token();
            }
            p.done(m, OTHER_STMT);
        }
        if !p.at_end() {
            procedural::one_statement(p);
        }
        return true;
    }
    // The `)` that ends a macro's body, after its last statement's `;`.
    if p.at(R_PAREN) {
        let m = p.start();
        p.bump();
        p.done(m, BLOCK);
        return true;
    }
    if p.current() != IDENT {
        return false;
    }
    if p.at_kw("LOCKING") || (p.at_kw("LOCK") && lock_modifier_ahead(p)) {
        let m = p.start();
        while p.at_kw("LOCKING") || p.at_kw("LOCK") {
            lock_modifier(p);
        }
        if !p.at_end() {
            procedural::one_statement(p);
        }
        p.done(m, OTHER_STMT);
        return true;
    }
    if p.nth_kw(0, "BT") || p.nth_kw(0, "ET") {
        let m = p.start();
        p.bump_kw();
        p.done(m, TRANSACTION_STMT);
        return true;
    }
    if p.at_kw("UPDATE") && update_from_ahead(p) {
        let m = p.start();
        update_from(p, m);
        return true;
    }
    if p.at_kw("DELETE") {
        let m = p.start();
        delete(p, m);
        return true;
    }
    if (p.at_kw("EXEC") || p.at_kw("EXECUTE")) && !p.nth_kw(1, "IMMEDIATE") {
        let m = p.start();
        p.bump_kw();
        if grammar::expr::callee_ahead(p) {
            expr::expr(p);
        } else {
            grammar::object_path(p, Role::Function);
        }
        p.done(m, CALL_STMT);
        return true;
    }
    if (p.at_kw("CREATE") || p.at_kw("REPLACE")) && p.nth_kw(1, "MACRO") {
        macro_heading(p);
        return true;
    }
    if (p.at_kw("CREATE") || p.at_kw("REPLACE")) && p.nth_kw(1, "VIEW") && locking_view_ahead(p) {
        // `CREATE VIEW v AS LOCKING ROW FOR ACCESS SELECT ...`
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        grammar::object_path(p, Role::NewName);
        procedural::maybe_columns(p, Role::NewName);
        p.expect_kw("AS");
        while p.at_kw("LOCKING") || p.at_kw("LOCK") {
            lock_modifier(p);
        }
        if grammar::starts_query(p, 0) {
            query::query(p);
        }
        p.done(m, CREATE_VIEW);
        return true;
    }
    if (p.at_kw("CREATE") || p.at_kw("REPLACE")) && p.nth_kw(1, "PROCEDURE") {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        grammar::object_path(p, Role::NewName);
        if p.at(L_PAREN) {
            procedural::parameters(p);
        }
        while !p.at_end() && !p.at_kw("BEGIN") && !label_ahead(p) {
            p.bump_token();
        }
        if !p.at_end() {
            procedural::one_statement(p);
        }
        p.done(m, CREATE_OTHER);
        return true;
    }
    procedural::psm_statement(p)
}

/// Whether a view's `AS` is followed by a locking modifier.
fn locking_view_ahead(p: &P<'_>) -> bool {
    (2..64)
        .find(|&n| p.nth_kw(n, "AS") || p.nth(n) == SyntaxKind::EOF)
        .is_some_and(|n| p.nth_kw(n, "AS") && (p.nth_kw(n + 1, "LOCKING") || p.nth_kw(n + 1, "LOCK")))
}

fn label_ahead(p: &P<'_>) -> bool {
    matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && p.nth_op(1, ":") && p.nth_kw(2, "BEGIN")
}

fn lock_modifier_ahead(p: &P<'_>) -> bool {
    ["ROW", "TABLE", "DATABASE", "VIEW"].iter().any(|w| p.nth_kw(1, w))
}

/// `LOCKING [ROW | TABLE t | DATABASE d | VIEW v] [FOR | IN] {ACCESS |
/// READ | WRITE | EXCLUSIVE} [MODE] [NOWAIT]`.
fn lock_modifier(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.eat_kw("ROW") {
    } else if p.at_any_kw(&["TABLE", "DATABASE", "VIEW"]) {
        p.bump_kw();
        grammar::object_path(p, Role::Table);
    } else if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && !p.at_kw("FOR") && !p.at_kw("IN") {
        grammar::object_path(p, Role::Table);
    }
    p.eat_kw("FOR");
    p.eat_kw("IN");
    if p.at_any_kw(&["ACCESS", "READ", "WRITE", "EXCLUSIVE", "CHECKSUM", "LOAD"]) {
        p.bump_kw();
    } else if !p.at_end() {
        p.error(format!("expected a lock, found {}", p.describe()));
    }
    p.eat_kw("MODE");
    p.eat_kw("NOWAIT");
    p.done(m, OPTIONS);
}

/// Whether `UPDATE t [alias] FROM ...` comes, Teradata's form with the
/// tables read before `SET`.
fn update_from_ahead(p: &P<'_>) -> bool {
    let mut n = 1;
    while matches!(p.nth(n), IDENT | SyntaxKind::QUOTED_NAME | DOT) && !p.nth_kw(n, "SET") {
        if p.nth_kw(n, "FROM") {
            return true;
        }
        n += 1;
    }
    false
}

/// `UPDATE t [alias] FROM a [, b ...] SET ... [WHERE ...]`.
fn update_from(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    let t = p.start();
    grammar::object_path(p, Role::Table);
    query::alias(p, false);
    p.done(t, TABLE_REF);
    query::from_clause(p);
    if p.at_kw("SET") {
        let s = p.start();
        p.bump_kw();
        loop {
            let a = p.start();
            let c = p.start();
            p.any_name(Role::TargetColumn);
            while p.at(DOT) {
                p.bump();
                p.member(Role::TargetColumn);
            }
            p.done(c, COLUMN_REF);
            if !p.eat_op("=") {
                p.error(format!("expected `=`, found {}", p.describe()));
            }
            expr::expr(p);
            p.done(a, ASSIGNMENT);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.done(s, SET_CLAUSE);
    } else {
        p.error(format!("expected `SET`, found {}", p.describe()));
    }
    if p.at_kw("WHERE") {
        let w = p.start();
        p.bump_kw();
        expr::expr(p);
        p.done(w, WHERE_CLAUSE);
    }
    p.done(m, UPDATE_STMT);
}

/// `DELETE [FROM] t [alias] [ALL | WHERE ...]`, and the shared forms.
fn delete(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    let from = p.eat_kw("FROM");
    let t = p.start();
    if !grammar::object_path(p, Role::Table) {
        p.error(format!("expected a table, found {}", p.describe()));
    }
    query::alias(p, false);
    p.done(t, TABLE_REF);
    if !from && p.at_kw("FROM") {
        // `DELETE a FROM a, b WHERE ...`
        query::from_clause(p);
    }
    if p.eat_kw("ALL") {
    } else if p.at_kw("WHERE") {
        let w = p.start();
        p.bump_kw();
        expr::expr(p);
        p.done(w, WHERE_CLAUSE);
    }
    p.done(m, DELETE_STMT);
}

/// `CREATE MACRO name [(parameters)] AS (statement; ...)`: the heading and
/// the first statement this piece holds.
fn macro_heading(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    grammar::object_path(p, Role::NewName);
    if p.at(L_PAREN) {
        procedural::parameters(p);
    }
    if p.expect_kw("AS") && p.eat(L_PAREN) && !p.at_end() && !p.at(R_PAREN) {
        procedural::one_statement(p);
    }
    p.eat(R_PAREN);
    p.done(m, CREATE_OTHER);
}

/// `TOP n [PERCENT] [WITH TIES]`, as `TOP_CLAUSE`.
fn top(p: &mut P<'_>) -> bool {
    if !p.at_kw("TOP") || !matches!(p.nth(1), SyntaxKind::NUMBER | PARAMETER | L_PAREN) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.at(L_PAREN) {
        expr::paren(p);
    } else {
        p.bump();
    }
    p.eat_kw("PERCENT");
    p.eat_kws(&["WITH", "TIES"]);
    p.done(m, TOP_CLAUSE);
    true
}

/// `SAMPLE n`, `SAMPLE .25`, `SAMPLE 10, 20`, `SAMPLE WITH REPLACEMENT
/// RANDOMIZED ALLOCATION n`, `SAMPLE WHEN ... THEN n ... END`, as
/// `DIALECT_CLAUSE`.
fn sample(p: &mut P<'_>) -> bool {
    if !p.at_kw("SAMPLE") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.eat_kws(&["WITH", "REPLACEMENT"]);
    p.eat_kws(&["RANDOMIZED", "ALLOCATION"]);
    if p.at_kw("WHEN") {
        while p.at_kw("WHEN") {
            p.bump_kw();
            expr::expr(p);
            if p.eat_kw("THEN") {
                sample_sizes(p);
            }
        }
        if p.eat_kw("ELSE") {
            sample_sizes(p);
        }
        p.expect_kw("END");
    } else {
        sample_sizes(p);
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

fn sample_sizes(p: &mut P<'_>) {
    loop {
        expr::expr_bp(p, expr::power::ADD);
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// `EXPAND ON period AS name [BY interval] [FOR period]`.
fn expand(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["EXPAND", "ON"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    other::words_until(p, |p| p.at_kws(&["ORDER", "BY"]) || p.at_kw("SAMPLE"));
    p.done(m, DIALECT_CLAUSE);
    true
}

/// A column named before its attributes in brackets (`hire_date (FORMAT
/// 'YYYY-MM-DD')`): the column alone, so the brackets are not read as a
/// call's arguments.
fn attributed_column(p: &mut P<'_>) -> Option<CompletedMarker> {
    if !matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) {
        return None;
    }
    let mut n = 0;
    while matches!(p.nth(n), IDENT | SyntaxKind::QUOTED_NAME) && p.nth(n + 1) == DOT {
        n += 2;
    }
    if !(matches!(p.nth(n), IDENT | SyntaxKind::QUOTED_NAME) && p.nth(n + 1) == L_PAREN && attributes_at(p, n + 2)) {
        return None;
    }
    // `CURRENT_DATE (FORMAT 'YYYYMMDD')`: a value of its own, not a call.
    if n == 0 && p.profile.is_bare_function(p.text()) {
        let m = p.start();
        expr::callee(p);
        return Some(p.done(m, CALL_EXPR));
    }
    // A function called with a type-like word (`CAST`, `TRIM`) is read as
    // usual.
    if n == 0 && p.profile.is_reserved(p.text()) {
        return None;
    }
    let m = p.start();
    for i in 0..=n {
        if i % 2 == 1 {
            p.bump();
        } else {
            let kind = if p.at(SyntaxKind::QUOTED_NAME) {
                SyntaxKind::QUOTED_NAME
            } else {
                IDENT
            };
            p.bump_as(kind);
        }
    }
    Some(p.done(m, COLUMN_REF))
}

/// Whether the bracket's contents starting at `n` are attributes: a
/// `FORMAT`, `TITLE`, `NAMED`, `CASESPECIFIC` and their kin, or a type.
fn attributes_at(p: &P<'_>, n: usize) -> bool {
    if p.nth(n) != IDENT {
        return false;
    }
    let word = p.nth_text(n);
    crate::lsp::sql::profile::contains(ATTRIBUTES, word)
        || p.profile.types.iter().any(|t| {
            t.split([' ', '('])
                .next()
                .is_some_and(|first| first.eq_ignore_ascii_case(word))
        })
        || ["INT", "DEC", "VARBYTE", "LONG"]
            .iter()
            .any(|t| t.eq_ignore_ascii_case(word))
}

/// One bracket of a value's attributes after it: `(FORMAT 'YYYY-MM-DD')`,
/// `(TITLE 'Hired')`, `(NAMED hired)`, `(NOT CASESPECIFIC)`, `(INTEGER)`,
/// `(DATE, FORMAT 'YYYYMMDD')`. The shared suffix loop reads one after
/// another (`x (FORMAT 'DDMMMYYYY') (CHAR(9))`).
fn attribute_group(p: &mut P<'_>) {
    p.bump();
    while !p.at_end() && !p.at(R_PAREN) {
        if p.at(IDENT) && (crate::lsp::sql::profile::contains(ATTRIBUTES, p.text()) || p.at_kw("SET")) {
            let named = p.nth_kw(0, "NAMED");
            p.bump_kw();
            if named {
                p.any_name(Role::NewName);
            }
        } else if p.at(IDENT) {
            types::type_name(p);
        } else if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump();
        }
    }
    p.expect(R_PAREN, "`)`");
}

// ---------------------------------------------------------------------------
// Code actions
// ---------------------------------------------------------------------------

/// A query's `TOP n` with its `ORDER BY` written as `QUALIFY ROW_NUMBER()
/// OVER (ORDER BY ...) <= n`, which keeps the order; and `TOP n` written as
/// `SAMPLE n`, which takes `n` rows at random instead.
fn limit_actions(statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let Some((query, at)) = actions::query_at(statement.tree, rel) else {
        return;
    };
    let text = statement.text;
    let Some((core, core_at)) = first_select(query, at) else {
        return;
    };
    let Some((clause, clause_at)) = child_at(core, core_at, SELECT_CLAUSE) else {
        return;
    };
    let Some((top, top_at)) = child_at(clause, clause_at, TOP_CLAUSE) else {
        return;
    };
    let Some(count) = super::hana::simple_count(top, top_at, text) else {
        return;
    };
    let top_range = model::trimmed(top, top_at);
    let after_top = text[top_range.end..]
        .find(|c: char| !c.is_whitespace())
        .map_or(top_range.end, |skip| top_range.end + skip);
    let drop_top = Edit {
        range: statement.doc(top_range.start..after_top),
        new_text: String::new(),
    };
    let has_sample = core.children().iter().any(|c| match c {
        Element::Node(n) => {
            n.kind == DIALECT_CLAUSE
                && n.tokens(0)
                    .iter()
                    .find(|t| !t.item.kind.is_trivia())
                    .is_some_and(|t| t.item.text.eq_ignore_ascii_case("SAMPLE"))
        }
        _ => false,
    });
    if let Some((order, order_at)) = child_at(query, at, ORDER_BY_CLAUSE)
        && child_at(core, core_at, QUALIFY_CLAUSE).is_none()
    {
        let order_range = model::trimmed(order, order_at);
        let order_text = &text[order_range.clone()];
        // Before the `ORDER BY`: where `QUALIFY` goes.
        let at_order = order_range.start;
        out.push(action(
            "Write the limit as `QUALIFY`".into(),
            vec![
                drop_top.clone(),
                Edit {
                    range: statement.doc(at_order..at_order),
                    new_text: format!("QUALIFY ROW_NUMBER() OVER ({order_text}) <= {count} "),
                },
            ],
        ));
    }
    if !has_sample {
        let end = child_at(core, core_at, ORDER_BY_CLAUSE)
            .map(|(o, o_at)| model::trimmed(o, o_at).start)
            .unwrap_or_else(|| model::trimmed(core, core_at).end);
        out.push(action(
            format!(
                "Take {count} {} at random instead (`SAMPLE {count}`)",
                if count == "1" { "row" } else { "rows" }
            ),
            vec![
                drop_top,
                Edit {
                    range: statement.doc(end..end),
                    new_text: format!(" SAMPLE {count}"),
                },
            ],
        ));
    }
}

/// `SEL`, `INS`, `UPD` and `DEL` written out in full, as other tools and
/// gridpnt's read-only check read them.
fn abbreviation_action(statement: &Stmt<'_>, _rel: usize, out: &mut Vec<CodeAction>) {
    let mut edits = Vec::new();
    for token in statement.tree.tokens(0) {
        if token.item.kind != KEYWORD {
            continue;
        }
        let full = match token.item.text.to_ascii_uppercase().as_str() {
            "SEL" => "SELECT",
            "INS" => "INSERT",
            "UPD" => "UPDATE",
            "DEL" => "DELETE",
            _ => continue,
        };
        let full = if token.item.text.chars().all(|c| c.is_ascii_lowercase()) {
            full.to_ascii_lowercase()
        } else {
            full.to_string()
        };
        edits.push(Edit {
            range: statement.doc(token.start..token.start + token.item.len()),
            new_text: full,
        });
    }
    if !edits.is_empty() {
        out.push(action("Write the short keywords in full".into(), edits));
    }
}
