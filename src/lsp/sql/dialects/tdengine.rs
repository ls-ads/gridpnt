//! TDengine's SQL, for time series kept in super tables: one table per
//! device, each with its own tag values (`CREATE STABLE meters (...) TAGS
//! (location VARCHAR(64), groupId INT)`).
//!
//! Beyond the shared grammar a query may partition its rows (`PARTITION BY
//! tbname`) and window them (`INTERVAL(10m) SLIDING(5m) FILL(PREV)`,
//! `SESSION(ts, 10m)`, `STATE_WINDOW(col)`, `EVENT_WINDOW START WITH a END
//! WITH b`, `COUNT_WINDOW(n)`), interpolate (`RANGE(a, b) EVERY(1s)
//! FILL(...)`), cut partitions (`SLIMIT n SOFFSET m`), read only tags
//! (`SELECT TAGS ...`), and join on time (`ASOF JOIN`, `WINDOW JOIN`). It
//! writes durations as `10m` and `NOW - 1h`, and has pseudo-columns:
//! `tbname`, `_wstart`, `_wend`, `_wduration`, `_qstart`, `_rowts`, ...

use super::forms;
use crate::lsp::sql::grammar::{self, expr, query, types};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::SqlService;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::CompletedMarker;

pub static TDENGINE: Profile = Profile {
    id: "tdengine",
    // TDengine folds a bare name to lower case; one in backticks keeps its
    // letters.
    unquoted_case: Case::Lower,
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
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: false,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["<=", ">=", "<>", "!=", "||"],
        free_operators: false,
        digit_words: true,
    },
    syntax: Syntax {
        limit_comma: true,
        fetch_first: false,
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
        "ASOF",
        "COUNT_WINDOW",
        "EVENT_WINDOW",
        "EVERY",
        "FILL",
        "INTERVAL",
        "JLIMIT",
        "PARTITION",
        "RANGE",
        "SESSION",
        "SLIDING",
        "SLIMIT",
        "SOFFSET",
        "STATE_WINDOW",
        "TAGS",
        "WINDOW_OFFSET",
    ],
    types: &[
        "BIGINT",
        "BIGINT UNSIGNED",
        "BINARY",
        "BLOB",
        "BOOL",
        "DECIMAL",
        "DOUBLE",
        "FLOAT",
        "GEOMETRY",
        "INT",
        "INT UNSIGNED",
        "JSON",
        "NCHAR",
        "SMALLINT",
        "SMALLINT UNSIGNED",
        "TIMESTAMP",
        "TINYINT",
        "TINYINT UNSIGNED",
        "VARBINARY",
        "VARCHAR",
    ],
    bare_functions: &["NOW", "TODAY"],
    pseudo_columns: &[
        "_c0",
        "_irowts",
        "_isfilled",
        "_qduration",
        "_qend",
        "_qstart",
        "_rowts",
        "_wduration",
        "_wend",
        "_wstart",
        "tbname",
    ],
    system_names: &["information_schema", "performance_schema"],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('`', '`'),
    },
    grammar: &TdGrammar,
};

pub static SERVICE: SqlService = SqlService { profile: &TDENGINE };

/// The words TDengine never takes as a bare name; `current`, `value` and
/// `ts` stay names, as its own examples use them.
const RESERVED: &[&str] = &[
    "ALL", "AND", "AS", "ASC", "BETWEEN", "BY", "CASE", "CAST", "DESC", "DISTINCT", "ELSE", "END", "FALSE", "FROM",
    "GROUP", "HAVING", "IN", "IS", "JOIN", "LIKE", "LIMIT", "MATCH", "NMATCH", "NOT", "NULL", "OFFSET", "ON", "OR",
    "ORDER", "SELECT", "THEN", "TRUE", "UNION", "WHEN", "WHERE",
];

/// What `FILL(...)` takes besides values.
const FILLS: &[&str] = &[
    "NONE", "NULL", "NULL_F", "PREV", "NEXT", "LINEAR", "VALUE", "VALUE_F", "NEAR",
];

pub struct TdGrammar;

impl Grammar for TdGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_kws(&["CREATE", "STABLE"]);
        }
        explain(p) || insert(p) || create_stable(p)
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        // `SELECT TAGS location FROM meters`: the tags of each child table.
        if p.at_kw("TAGS") && !matches!(p.nth(1), COMMA | SyntaxKind::EOF) && !p.nth_kw(1, "FROM") {
            p.bump_kw();
            return true;
        }
        false
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::AfterWhere => partition_by(p) || window(p) || interpolation(p),
            Site::QueryEnd => series_limit(p),
            _ => false,
        }
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_kws(&["ASOF", "JOIN"]);
            p.at_kws(&["WINDOW", "JOIN"]);
        }
        let side = usize::from(["LEFT", "RIGHT"].iter().any(|kw| p.nth_kw(0, kw)));
        let starts =
            ["ASOF", "WINDOW", "SEMI", "ANTI"].iter().any(|kw| p.nth_kw(side, kw)) && p.nth_kw(side + 1, "JOIN");
        if !starts {
            return false;
        }
        let m = p.start();
        for _ in 0..side + 2 {
            p.bump_kw();
        }
        query::table_ref(p);
        query::join_condition(p);
        loop {
            if p.at_kw("JLIMIT") {
                p.bump_kw();
                expr::expr(p);
            } else if p.at_kw("WINDOW_OFFSET") && p.nth(1) == L_PAREN {
                p.bump_kw();
                forms::args(p, &[]);
            } else {
                break;
            }
        }
        p.done(m, JOIN_CLAUSE);
        true
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        forms::duration(p)
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        // `MATCH` and `NMATCH` compare to a regular expression.
        ["MATCH", "NMATCH"]
            .iter()
            .any(|w| w.eq_ignore_ascii_case(word))
            .then_some(expr::power::LIKE)
    }
}

/// `EXPLAIN [ANALYZE] [VERBOSE {true | false}] statement`
fn explain(p: &mut P<'_>) -> bool {
    if !p.at_kw("EXPLAIN") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.eat_kw("ANALYZE");
    if p.eat_kw("VERBOSE") && p.at_any_kw(&["TRUE", "FALSE"]) {
        p.bump_kw();
    }
    if p.enter() {
        grammar::body(p);
        p.leave();
    }
    p.done(m, EXPLAIN_STMT);
    true
}

/// `PARTITION BY expr, ...`: a group of rows per value, each windowed on
/// its own.
fn partition_by(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["PARTITION", "BY"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    forms::by_list(p);
    p.done(m, DIALECT_CLAUSE);
    true
}

/// The windows a query may aggregate over.
fn window(p: &mut P<'_>) -> bool {
    if p.at_kw("INTERVAL") && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_kw();
        forms::args(p, &[]);
        if p.at_kw("SLIDING") && p.nth(1) == L_PAREN {
            p.bump_kw();
            forms::args(p, &[]);
        }
        fill(p);
        p.done(m, DIALECT_CLAUSE);
        return true;
    }
    if forms::bracketed_clause(p, &["SESSION"], &[])
        || forms::bracketed_clause(p, &["STATE_WINDOW"], &[])
        || forms::bracketed_clause(p, &["COUNT_WINDOW"], &[])
    {
        return true;
    }
    if p.at_kw("EVENT_WINDOW") {
        let m = p.start();
        p.bump_kw();
        if p.at_kws(&["START", "WITH"]) {
            p.bump_kw();
            p.bump_kw();
            expr::expr(p);
        } else {
            p.error(format!("expected `START WITH`, found {}", p.describe()));
        }
        if p.at_kws(&["END", "WITH"]) {
            p.bump_kw();
            p.bump_kw();
            expr::expr(p);
        } else {
            p.error(format!("expected `END WITH`, found {}", p.describe()));
        }
        p.done(m, DIALECT_CLAUSE);
        return true;
    }
    false
}

/// `INTERP`'s `RANGE(start, end) EVERY(step) FILL(...)`.
fn interpolation(p: &mut P<'_>) -> bool {
    let starts = (p.at_kw("RANGE") || p.at_kw("EVERY") || p.at_kw("FILL")) && p.nth(1) == L_PAREN;
    if !starts {
        return false;
    }
    let m = p.start();
    for kw in ["RANGE", "EVERY"] {
        if p.at_kw(kw) && p.nth(1) == L_PAREN {
            p.bump_kw();
            forms::args(p, &[]);
        }
    }
    fill(p);
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `FILL(NULL | PREV | NEXT | LINEAR | VALUE, v, ... | NONE)`
fn fill(p: &mut P<'_>) {
    if p.at_kw("FILL") && p.nth(1) == L_PAREN {
        p.bump_kw();
        forms::args(p, FILLS);
    }
}

/// `SLIMIT n [SOFFSET m]` and `SOFFSET m`: how many partitions (series) to
/// return, and how many to skip.
fn series_limit(p: &mut P<'_>) -> bool {
    if !(p.at_kw("SLIMIT") || p.at_kw("SOFFSET")) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    expr::expr(p);
    if p.eat(COMMA) {
        expr::expr(p);
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// TDengine's `INSERT`: into one table or several, each `INSERT INTO t
/// [USING stable [(tags)] TAGS (values)] [(columns)] {VALUES (row)
/// [(row) ...] | FILE 'path' | query}`, rows with or without commas
/// between them.
fn insert(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["INSERT", "INTO"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    loop {
        let target = p.start();
        if !grammar::object_path(p, Role::Table) {
            p.abandon(target);
            p.error(format!("expected a table, found {}", p.describe()));
            break;
        }
        p.done(target, TABLE_REF);
        if p.at_kw("USING") {
            let using = p.start();
            p.bump_kw();
            let stable = p.start();
            grammar::object_path(p, Role::Table);
            p.done(stable, TABLE_REF);
            if p.at(L_PAREN) {
                grammar::column_list(p, Role::Column);
            }
            if p.expect_kw("TAGS") && p.at(L_PAREN) {
                expr::paren(p);
            }
            p.done(using, OPTIONS);
        }
        if p.at(L_PAREN) && !grammar::starts_query(p, 1) {
            grammar::column_list(p, Role::TargetColumn);
        }
        if p.at_kw("VALUES") {
            let values = p.start();
            p.bump_kw();
            while p.at(L_PAREN) {
                expr::paren(p);
                p.eat(COMMA);
            }
            p.done(values, VALUES_CLAUSE);
        } else if p.at_kw("FILE") {
            p.bump_kw();
            p.expect(SyntaxKind::STRING, "a file path");
        } else if grammar::starts_query(p, 0) {
            query::query(p);
        } else {
            p.error(format!("expected `VALUES`, `FILE` or a query, found {}", p.describe()));
            break;
        }
        // Another table's rows may follow.
        if !matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) {
            break;
        }
    }
    p.done(m, INSERT_STMT);
    true
}

/// `CREATE STABLE [IF NOT EXISTS] name (columns) TAGS (tags) [options]`,
/// read like a `CREATE TABLE` so its columns and tags are in the outline.
fn create_stable(p: &mut P<'_>) -> bool {
    if !(p.nth_kw(0, "CREATE") && p.nth_kw(1, "STABLE")) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    if p.at_kws(&["IF", "NOT", "EXISTS"]) {
        for _ in 0..3 {
            p.bump_kw();
        }
    }
    if !grammar::object_path(p, Role::NewName) {
        p.error(format!("expected a super table name, found {}", p.describe()));
    }
    if p.at(L_PAREN) {
        columns(p);
    }
    if p.eat_kw("TAGS") {
        if p.at(L_PAREN) {
            columns(p);
        } else {
            p.error(format!("expected `(`, found {}", p.describe()));
        }
    }
    if !p.at_end() {
        let options = p.start();
        while !p.at_end() {
            p.bump_token();
        }
        p.done(options, OPTIONS);
    }
    p.done(m, CREATE_TABLE);
    true
}

/// `(name type [words], ...)` as `TABLE_ELEMENTS` of `COLUMN_DEF`s.
fn columns(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    while !p.at_end() && !p.at(R_PAREN) {
        let column = p.start();
        if p.any_name(Role::NewName) {
            types::type_name(p);
            while !p.at_end() && !p.at(COMMA) && !p.at(R_PAREN) {
                p.bump_balanced();
            }
        } else {
            p.recover(format!("expected a column name, found {}", p.describe()), |p| {
                p.at(COMMA) || p.at(R_PAREN)
            });
        }
        p.done(column, COLUMN_DEF);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, TABLE_ELEMENTS);
}
