//! What the analytic engines of wave L4 share beyond the shared grammar:
//! Snowflake, GoogleSQL (BigQuery, Spanner), Spark SQL (Databricks, Hive,
//! Impala), Trino, Redshift and ClickHouse. (D-052)
//!
//! - after a table: `PIVOT` and `UNPIVOT`, `MATCH_RECOGNIZE`, and the many
//!   spellings of `TABLESAMPLE` and `SAMPLE`;
//! - in expressions: lambdas (`x -> x + 1`), named struct fields
//!   (`STRUCT(1 AS a)`), the `:path` of semi-structured values, and date
//!   parts written as bare words (`DATEADD(day, 1, d)`);
//! - types with arguments in angle brackets (`ARRAY<STRUCT<a INT64>>`);
//! - `SHOW`, `DESCRIBE` and `USE` with the objects each engine names;
//! - pipe syntax (`FROM t |> WHERE ... |> AGGREGATE ...`), BigQuery's and
//!   Spark's;
//! - the code actions they share: `TOP` against `LIMIT`, `::` against
//!   `CAST`, and a row limit added the pipe way.
//!
//! Each dialect's module picks what it has from here.

use std::ops::Range;

use crate::lsp::service::{CodeAction, Edit};
use crate::lsp::sql::grammar::query::{alias, join_condition, order_by, table_ref};
use crate::lsp::sql::grammar::{self, column_list, expr, object_path, starts_query, subquery};
use crate::lsp::sql::model;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Profile, RowLimit};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};
use crate::lsp::syntax::{Bias, Element, Node, SyntaxKind};

// ---------------------------------------------------------------------------
// After a table
// ---------------------------------------------------------------------------

/// `PIVOT (aggregates FOR column IN (values))` and `UNPIVOT [INCLUDE |
/// EXCLUDE NULLS] (value FOR name IN (columns))` after a table, and the
/// alias of what they make. A `DIALECT_CLAUSE`, so the model reads its
/// names in the table's scope and knows the rows are reshaped.
pub fn pivot(p: &mut P<'_>) -> bool {
    let unpivot = p.nth_kw(0, "UNPIVOT");
    if !unpivot && !p.nth_kw(0, "PIVOT") {
        return false;
    }
    let nulls = unpivot && (p.nth_kw(1, "INCLUDE") || p.nth_kw(1, "EXCLUDE")) && p.nth_kw(2, "NULLS");
    if p.nth(if nulls { 3 } else { 1 }) != L_PAREN {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if nulls {
        p.bump_kw();
        p.bump_kw();
    }
    p.bump();
    if p.enter() {
        if unpivot {
            unpivot_body(p);
        } else {
            pivot_body(p);
        }
        p.leave();
    }
    close_paren(p);
    p.done(m, DIALECT_CLAUSE);
    alias(p, true);
    true
}

fn pivot_body(p: &mut P<'_>) {
    // The aggregates, each with an optional alias.
    while !p.at_end() && !p.at(R_PAREN) && !p.at_kw("FOR") {
        if expr::expr(p).is_none() {
            break;
        }
        alias(p, false);
        if !p.eat(COMMA) {
            break;
        }
    }
    if !p.expect_kw("FOR") {
        return;
    }
    // The column or columns whose values become columns.
    if p.at(L_PAREN) {
        expr::paren(p);
    } else {
        expr::expr_bp(p, expr::power::LIKE + 1);
    }
    if p.expect_kw("IN") {
        if p.at(L_PAREN) && starts_query(p, 1) {
            subquery(p);
        } else if p.expect(L_PAREN, "`(`") {
            if p.eat_kw("ANY") {
                // Snowflake's `IN (ANY ORDER BY x)`.
                if p.at_kws(&["ORDER", "BY"]) {
                    order_by(p);
                }
            } else {
                while !p.at_end() && !p.at(R_PAREN) {
                    if expr::expr(p).is_none() {
                        break;
                    }
                    alias(p, false);
                    if !p.eat(COMMA) {
                        break;
                    }
                }
            }
            close_paren(p);
        }
    }
    // Snowflake's `DEFAULT ON NULL (0)`.
    if p.eat_kws(&["DEFAULT", "ON", "NULL"]) && p.at(L_PAREN) {
        expr::paren(p);
    }
}

fn unpivot_body(p: &mut P<'_>) {
    // The column the values go to, then the one their names go to: new
    // names, not columns of the table.
    for (i, what) in ["a column for the values", "a column for the names"].iter().enumerate() {
        if p.at(L_PAREN) {
            column_list(p, Role::NewName);
        } else if !p.name(Role::NewName) && !p.at_cursor() {
            p.error(format!("expected {what}, found {}", p.describe()));
        }
        if i == 0 && !p.expect_kw("FOR") {
            return;
        }
    }
    if !p.expect_kw("IN") || !p.expect(L_PAREN, "`(`") {
        return;
    }
    while !p.at_end() && !p.at(R_PAREN) {
        if p.at(L_PAREN) {
            expr::paren(p);
        } else if expr::expr(p).is_none() {
            break;
        }
        alias(p, false);
        if !p.eat(COMMA) {
            break;
        }
    }
    close_paren(p);
}

/// Take tokens up to the `)` that closes the group, reporting the first,
/// then the `)`.
fn close_paren(p: &mut P<'_>) {
    if !p.at(R_PAREN) && !p.at_end() {
        p.recover(format!("expected `)`, found {}", p.describe()), |p| p.at(R_PAREN));
    }
    p.expect(R_PAREN, "`)`");
}

/// `MATCH_RECOGNIZE (PARTITION BY ... ORDER BY ... MEASURES ... PATTERN
/// (...) DEFINE ...)` after a table (Snowflake, Trino).
pub fn match_recognize(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "MATCH_RECOGNIZE") || p.nth(1) != L_PAREN {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump();
    if p.enter() {
        recognize_body(p);
        p.leave();
    }
    close_paren(p);
    p.done(m, DIALECT_CLAUSE);
    alias(p, true);
    true
}

fn recognize_body(p: &mut P<'_>) {
    loop {
        if p.at_kws(&["PARTITION", "BY"]) {
            p.bump_kw();
            p.bump_kw();
            expressions(p);
        } else if p.at_kws(&["ORDER", "BY"]) {
            order_by(p);
        } else if p.at_kw("MEASURES") {
            p.bump_kw();
            loop {
                if p.at_any_kw(&["FINAL", "RUNNING"]) {
                    p.bump_kw();
                }
                if expr::expr(p).is_none() {
                    break;
                }
                alias(p, false);
                if !p.eat(COMMA) {
                    break;
                }
            }
        } else if p.at_kws(&["ONE", "ROW", "PER", "MATCH"]) {
            for _ in 0..4 {
                p.bump_kw();
            }
        } else if p.at_kws(&["ALL", "ROWS", "PER", "MATCH"]) {
            for _ in 0..4 {
                p.bump_kw();
            }
            if p.at_kws(&["SHOW", "EMPTY", "MATCHES"])
                || p.at_kws(&["OMIT", "EMPTY", "MATCHES"])
                || p.at_kws(&["WITH", "UNMATCHED", "ROWS"])
            {
                for _ in 0..3 {
                    p.bump_kw();
                }
            }
        } else if p.at_kws(&["AFTER", "MATCH", "SKIP"]) {
            for _ in 0..3 {
                p.bump_kw();
            }
            if p.at_kws(&["PAST", "LAST", "ROW"]) || p.at_kws(&["TO", "NEXT", "ROW"]) {
                for _ in 0..3 {
                    p.bump_kw();
                }
            } else if p.eat_kw("TO") {
                if p.at_any_kw(&["FIRST", "LAST"]) {
                    p.bump_kw();
                }
                p.name(Role::NewName);
            }
        } else if p.at_any_kw(&["INITIAL", "SEEK"]) {
            p.bump_kw();
        } else if p.at_kw("PATTERN") {
            p.bump_kw();
            // A regular expression of the symbols `DEFINE` names, read as
            // it is written.
            if p.at(L_PAREN) {
                let group = p.start();
                p.bump_balanced();
                p.done(group, GROUP);
            } else {
                p.error(format!("expected `(`, found {}", p.describe()));
            }
        } else if p.at_kw("SUBSET") {
            p.bump_kw();
            loop {
                p.name(Role::NewName);
                if p.eat_op("=") && p.at(L_PAREN) {
                    column_list(p, Role::NewName);
                }
                if !p.eat(COMMA) {
                    break;
                }
            }
        } else if p.at_kw("DEFINE") {
            p.bump_kw();
            loop {
                if !p.name(Role::NewName) {
                    break;
                }
                if p.expect_kw("AS") {
                    expr::expr(p);
                }
                if !p.eat(COMMA) {
                    break;
                }
            }
        } else {
            break;
        }
    }
}

/// Expressions separated by commas.
fn expressions(p: &mut P<'_>) {
    loop {
        if expr::expr(p).is_none() {
            break;
        }
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// `TABLESAMPLE [method] (size [PERCENT | ROWS] | BUCKET n OUT OF m [ON
/// x]) [REPEATABLE (n) | SEED (n)]`, under any of `words` (Snowflake also
/// spells it `SAMPLE`), as `OPTIONS`.
pub fn tablesample(p: &mut P<'_>, words: &[&str]) -> bool {
    if p.at_cursor() {
        for word in words {
            p.at_kw(word);
        }
        return false;
    }
    if !words.iter().any(|w| p.nth_kw(0, w)) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.at(IDENT) && p.nth(1) == L_PAREN {
        p.bump_kw();
    } else if p.at_cursor() {
        p.at_any_kw(&["BERNOULLI", "SYSTEM"]);
    }
    if p.at(L_PAREN) {
        p.bump();
        if p.enter() {
            if p.eat_kw("BUCKET") {
                expr::expr(p);
                p.expect_kw("OUT");
                p.expect_kw("OF");
                expr::expr(p);
                if p.eat_kw("ON") {
                    expr::expr(p);
                }
            } else if expr::expr(p).is_some() && p.at_any_kw(&["PERCENT", "ROWS"]) {
                p.bump_kw();
            }
            p.leave();
        }
        close_paren(p);
    } else {
        p.error(format!("expected `(`, found {}", p.describe()));
    }
    if (p.at_kw("REPEATABLE") || p.at_kw("SEED")) && p.nth(1) == L_PAREN {
        p.bump_kw();
        expr::paren(p);
    }
    p.done(m, OPTIONS);
    true
}

/// Time travel after a table: `VERSION AS OF 3`, `TIMESTAMP AS OF '...'`
/// (Delta), `FOR SYSTEM_TIME AS OF ...` (BigQuery, Spark), `FOR VERSION AS
/// OF ...` and `FOR TIMESTAMP AS OF ...` (Trino), as `OPTIONS`.
pub fn time_travel(p: &mut P<'_>) -> bool {
    let kinds = ["VERSION", "TIMESTAMP", "SYSTEM_TIME", "SYSTEM_VERSION"];
    let kind = |n: usize| kinds.iter().any(|k| p.nth_kw(n, k));
    let words = if p.nth_kw(0, "FOR") && kind(1) && p.nth_kw(2, "AS") && p.nth_kw(3, "OF") {
        4
    } else if kind(0) && p.nth_kw(1, "AS") && p.nth_kw(2, "OF") {
        3
    } else {
        return false;
    };
    let m = p.start();
    for _ in 0..words {
        p.bump_kw();
    }
    expr::expr(p);
    p.done(m, OPTIONS);
    true
}

/// A join whose words before `JOIN` are among `words` (`LEFT`, `SEMI`,
/// ClickHouse's `GLOBAL ANY`), with Impala's hint in brackets after `JOIN`
/// (`JOIN [SHUFFLE] t`) and, where `bare_using`, ClickHouse's `USING a, b`
/// without brackets. False, with nothing taken, when no such join starts
/// here.
pub fn join_with(p: &mut P<'_>, words: &[&str], bare_using: bool) -> bool {
    let mut n = 0;
    while n < 6 && (p.nth_kw(n, "OUTER") || words.iter().any(|w| p.nth_kw(n, w))) {
        n += 1;
    }
    if !p.nth_kw(n, "JOIN") {
        return false;
    }
    let m = p.start();
    let cross = (0..n).any(|i| p.nth_kw(i, "CROSS") || p.nth_kw(i, "PASTE"));
    for _ in 0..=n {
        p.bump_kw();
    }
    if p.at(L_BRACK) {
        let hint = p.start();
        p.bump_balanced();
        p.done(hint, OPTIONS);
    }
    table_ref(p);
    if !cross {
        if bare_using && p.at_kw("USING") && p.nth(1) != L_PAREN {
            let condition = p.start();
            p.bump_kw();
            let columns = p.start();
            loop {
                if !p.name(Role::Column) || !p.eat(COMMA) {
                    break;
                }
            }
            p.done(columns, COLUMN_LIST);
            p.done(condition, JOIN_CONDITION);
        } else {
            join_condition(p);
        }
    }
    p.done(m, JOIN_CLAUSE);
    true
}

// ---------------------------------------------------------------------------
// Expressions
// ---------------------------------------------------------------------------

/// A lambda: `x -> body`, `(x, y) -> body`, Snowflake's typed `x INT ->
/// body`. Read as a `BINARY_EXPR` whose first child names the parameters,
/// which the model binds over the whole lambda; the body is a whole
/// expression, so `x -> x > 1 AND x < 5` is one lambda.
pub fn lambda(p: &mut P<'_>) -> Option<CompletedMarker> {
    let simple = p.at(IDENT) && p.nth_op(1, "->");
    let typed = p.at(IDENT) && p.nth(1) == IDENT && p.nth_op(2, "->");
    let tuple = p.at(L_PAREN) && tuple_then_arrow(p);
    if !(simple || typed || tuple) {
        return None;
    }
    let m = p.start();
    if tuple {
        let row = p.start();
        p.bump();
        while !p.at_end() && !p.at(R_PAREN) {
            let name = p.start();
            p.bump_as(IDENT);
            p.done(name, COLUMN_REF);
            while p.at(IDENT) {
                grammar::types::type_name(p);
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_PAREN, "`)`");
        p.done(row, ROW_EXPR);
    } else {
        let name = p.start();
        p.bump_as(IDENT);
        p.done(name, COLUMN_REF);
        if typed {
            grammar::types::type_name(p);
        }
    }
    p.bump();
    if p.enter() {
        if expr::expr(p).is_none() {
            p.error("expected the lambda's body");
        }
        p.leave();
    }
    Some(p.done(m, BINARY_EXPR))
}

/// Whether `(a, b) ->` or `(a INT, b INT) ->` starts here.
fn tuple_then_arrow(p: &P<'_>) -> bool {
    let mut n = 1;
    let mut want_name = true;
    while n < 64 {
        match p.nth(n) {
            IDENT => want_name = false,
            COMMA if !want_name => want_name = true,
            R_PAREN => return !want_name && p.nth_op(n + 1, "->"),
            _ => return false,
        }
        n += 1;
    }
    false
}

/// `STRUCT(1 AS a, b)` and BigQuery's `STRUCT<a INT64>(1)`: the names after
/// `AS` are the fields', not columns.
pub fn struct_call(p: &mut P<'_>) -> Option<CompletedMarker> {
    if !p.nth_kw(0, "STRUCT") || !(p.nth(1) == L_PAREN || p.nth_op(1, "<")) {
        return None;
    }
    let m = p.start();
    let callee = p.start();
    p.bump_as(FUNCTION_NAME);
    p.done(callee, OBJECT_NAME);
    if p.at_op("<") {
        let types = p.start();
        angle(p);
        p.done(types, TYPE);
    }
    if p.at(L_PAREN) {
        let args = p.start();
        p.bump();
        if p.enter() {
            while !p.at_end() && !p.at(R_PAREN) {
                if expr::expr(p).is_none() {
                    p.recover("", |p| p.at(COMMA) || p.at(R_PAREN));
                }
                if p.at_kw("AS") {
                    alias(p, false);
                }
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.leave();
        }
        close_paren(p);
        p.done(args, ARG_LIST);
    }
    Some(p.done(m, CALL_EXPR))
}

/// BigQuery's `ARRAY<INT64>[1, 2]`: an array literal with its type.
pub fn typed_array(p: &mut P<'_>) -> Option<CompletedMarker> {
    if !p.nth_kw(0, "ARRAY") || !p.nth_op(1, "<") {
        return None;
    }
    let m = p.start();
    let types = p.start();
    p.bump_as(TYPE_WORD);
    angle(p);
    p.done(types, TYPE);
    if p.at(L_BRACK) {
        expr::primary(p);
    } else if p.at(L_PAREN) {
        expr::paren(p);
    }
    Some(p.done(m, ARRAY_EXPR))
}

/// Whether the `:` of a semi-structured path (`raw:a.b`, Snowflake and
/// Databricks) follows. Its lexer hook makes the `:` an operator only
/// where it touches the value before it.
pub fn at_path(p: &P<'_>) -> bool {
    p.at_op(":") && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME | L_BRACK)
}

/// The `:` and the first key; the shared grammar reads what follows
/// (`.b`, `[0]`, `::string`). The key names a field of the value, not a
/// column, so it is no name the model reads.
pub fn path(p: &mut P<'_>) {
    p.bump();
    match p.current() {
        IDENT => p.bump_as(IDENT),
        SyntaxKind::QUOTED_NAME => p.bump_as(SyntaxKind::QUOTED_NAME),
        _ => {}
    }
}

/// A call whose arguments at the listed places are date parts written as
/// bare words (`DATEADD(day, 1, d)`, BigQuery's `DATE_TRUNC(d, WEEK(MONDAY))`):
/// each is read as a keyword in a `LITERAL`, never as a column. `calls`
/// pairs upper-case names with the argument places, from 0.
pub fn unit_call(p: &mut P<'_>, calls: &[(&str, &[usize])], is_unit: fn(&str) -> bool) -> Option<CompletedMarker> {
    if p.nth(0) != IDENT || p.nth(1) != L_PAREN {
        return None;
    }
    let name = p.text().to_ascii_uppercase();
    let places = calls.iter().find(|(call, _)| *call == name)?.1;
    let m = p.start();
    expr::callee(p);
    let args = p.start();
    p.bump();
    if p.enter() {
        let mut index = 0;
        while !p.at_end() && !p.at(R_PAREN) {
            let unit = places.contains(&index)
                && p.at(IDENT)
                && is_unit(p.text())
                && (matches!(p.nth(1), COMMA | R_PAREN | L_PAREN) || p.nth_kw(1, "FROM"));
            if unit {
                let literal = p.start();
                p.bump_kw();
                // BigQuery's `WEEK(MONDAY)`.
                if p.at(L_PAREN) {
                    p.bump();
                    if p.at(IDENT) {
                        p.bump_kw();
                    }
                    p.expect(R_PAREN, "`)`");
                }
                p.done(literal, LITERAL);
                // `EXTRACT(WEEK(MONDAY) FROM d)`
                if p.eat_kw("FROM") {
                    expr::expr(p);
                }
            } else if expr::expr(p).is_none() {
                p.recover("", |p| p.at(COMMA) || p.at(R_PAREN));
            }
            if !p.eat(COMMA) {
                break;
            }
            index += 1;
        }
        p.leave();
    }
    close_paren(p);
    p.done(args, ARG_LIST);
    expr::call_suffix(p);
    Some(p.done(m, CALL_EXPR))
}

/// Date and time parts the engines of this wave accept as bare words,
/// upper case and sorted.
pub const DATE_PARTS: &[&str] = &[
    "CENTURIES",
    "CENTURY",
    "D",
    "DAY",
    "DAYOFMONTH",
    "DAYOFWEEK",
    "DAYOFWEEKISO",
    "DAYOFWEEK_ISO",
    "DAYOFYEAR",
    "DAYS",
    "DD",
    "DECADE",
    "DECADES",
    "DOW",
    "DOW_ISO",
    "DOY",
    "DW",
    "DY",
    "EPOCH",
    "EPOCH_MICROSECOND",
    "EPOCH_MILLISECOND",
    "EPOCH_NANOSECOND",
    "EPOCH_SECOND",
    "H",
    "HH",
    "HOUR",
    "HOURS",
    "HR",
    "HRS",
    "ISODOW",
    "ISOWEEK",
    "ISOYEAR",
    "M",
    "MI",
    "MICROSECOND",
    "MICROSECONDS",
    "MILLENNIA",
    "MILLENNIUM",
    "MILLISECOND",
    "MILLISECONDS",
    "MIN",
    "MINS",
    "MINUTE",
    "MINUTES",
    "MM",
    "MON",
    "MONS",
    "MONTH",
    "MONTHS",
    "MS",
    "MSEC",
    "MSECS",
    "NANOSECOND",
    "NANOSECONDS",
    "NS",
    "NSEC",
    "Q",
    "QTR",
    "QTRS",
    "QUARTER",
    "QUARTERS",
    "S",
    "SEC",
    "SECOND",
    "SECONDS",
    "SECS",
    "US",
    "USEC",
    "W",
    "WEEK",
    "WEEKDAY",
    "WEEKISO",
    "WEEKOFYEAR",
    "WEEKS",
    "WEEK_ISO",
    "WK",
    "WOY",
    "WY",
    "Y",
    "YEAR",
    "YEAROFWEEK",
    "YEAROFWEEKISO",
    "YEARS",
    "YR",
    "YRS",
    "YY",
    "YYY",
    "YYYY",
];

pub fn is_date_part(word: &str) -> bool {
    crate::lsp::sql::profile::contains(DATE_PARTS, word)
}

/// `INTERVAL 1 DAY 2 HOURS`: Spark's interval of several parts, after the
/// shared grammar's first one.
pub fn interval(p: &mut P<'_>) -> Option<CompletedMarker> {
    let several = p.nth_kw(0, "INTERVAL")
        && matches!(p.nth(1), SyntaxKind::NUMBER | SyntaxKind::STRING)
        && p.nth(2) == IDENT
        && expr::is_unit(p.nth_text(2))
        && matches!(p.nth(3), SyntaxKind::NUMBER | SyntaxKind::STRING)
        && p.nth(4) == IDENT
        && expr::is_unit(p.nth_text(4));
    if !several {
        return None;
    }
    let m = p.start();
    p.bump_kw();
    while matches!(p.current(), SyntaxKind::NUMBER | SyntaxKind::STRING)
        && p.nth(1) == IDENT
        && expr::is_unit(p.nth_text(1))
    {
        p.bump();
        p.bump_kw();
    }
    Some(p.done(m, INTERVAL_EXPR))
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Whether a type of this name takes arguments in angle brackets.
pub fn is_generic(first: &str) -> bool {
    matches!(first, "ARRAY" | "STRUCT" | "MAP" | "RANGE" | "UNIONTYPE")
}

/// How many `>` an operator token closes.
fn closers(p: &P<'_>) -> Option<u8> {
    if p.current() != OPERATOR {
        return None;
    }
    match p.text() {
        ">" => Some(1),
        ">>" => Some(2),
        ">>>" => Some(3),
        _ => None,
    }
}

/// `<...>` after a type's first word: types, and fields with names
/// (`STRUCT<a INT64, b ARRAY<STRING>>`, Spark's `STRUCT<a: INT COMMENT
/// 'x'>`). Returns how many brackets of enclosing types the last token
/// closed too: `>>` closes two.
pub fn angle(p: &mut P<'_>) -> u8 {
    p.bump();
    if !p.enter() {
        return 0;
    }
    let mut above = 0;
    loop {
        if let Some(n) = closers(p) {
            p.bump();
            above = n - 1;
            break;
        }
        if p.at_cursor() {
            p.expecting(crate::lsp::sql::parser::Expected::Name(Role::Type));
            break;
        }
        if p.at_end() || p.at(R_PAREN) {
            p.error(format!("expected `>`, found {}", p.describe()));
            break;
        }
        // A field's name: a word followed by its type, or by `:`.
        let named = matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME)
            && (matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) || p.nth_op(1, ":"));
        if named {
            let name = p.start();
            p.bump_as(p.current());
            p.done(name, NAME);
            p.eat_op(":");
        }
        let closed = angle_type(p);
        if closed > 0 {
            above = closed - 1;
            break;
        }
        // What a field may say of itself.
        loop {
            if p.at_kws(&["NOT", "NULL"]) {
                p.bump_kw();
                p.bump_kw();
            } else if (p.at_kw("COMMENT") || p.at_kw("COLLATE")) && p.nth(1) == SyntaxKind::STRING {
                p.bump_kw();
                p.bump();
            } else if p.at_kw("OPTIONS") && p.nth(1) == L_PAREN {
                p.bump_kw();
                p.bump_balanced();
            } else {
                break;
            }
        }
        if p.eat(COMMA) {
            continue;
        }
        if let Some(n) = closers(p) {
            p.bump();
            above = n - 1;
            break;
        }
        p.error(format!("expected `,` or `>`, found {}", p.describe()));
        break;
    }
    p.leave();
    above
}

/// One type inside angle brackets, as a `TYPE`; returns how many brackets
/// beyond its own its last token closed.
fn angle_type(p: &mut P<'_>) -> u8 {
    if !p.at_any_name(Role::Type) {
        p.error(format!("expected a type, found {}", p.describe()));
        return 0;
    }
    let m = p.start();
    let first = p.text().to_ascii_uppercase();
    p.bump_as(TYPE_WORD);
    while p.at(DOT) && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
        p.bump();
        p.bump_as(TYPE_WORD);
    }
    let mut closed = 0;
    if is_generic(&first) && p.at_op("<") {
        closed = angle(p);
    } else if p.at(L_PAREN) {
        // `DECIMAL(10, 2)`, `VARCHAR(20)`
        p.bump_balanced();
    }
    p.done(m, TYPE);
    closed
}

// ---------------------------------------------------------------------------
// Statements
// ---------------------------------------------------------------------------

/// One form of `SHOW`: its words, the kind of name right after them
/// (`SHOW CREATE TABLE t`), and what `IN` or `FROM` names when no kind is
/// written (`SHOW TABLES IN sales`).
pub struct ShowForm {
    pub words: &'static [&'static str],
    pub target: Option<Role>,
    pub scope: Role,
}

/// A `SHOW` form whose name after the words is `target`.
pub const fn show_of(words: &'static [&'static str], target: Role) -> ShowForm {
    ShowForm {
        words,
        target: Some(target),
        scope: Role::Schema,
    }
}

/// A `SHOW` form listing what is in a scope of kind `scope`.
pub const fn show_in(words: &'static [&'static str], scope: Role) -> ShowForm {
    ShowForm {
        words,
        target: None,
        scope,
    }
}

/// Kinds of object `IN` and `FROM` may name in `SHOW`, and what each takes.
const SCOPE_KINDS: &[(&str, Role)] = &[
    ("ACCOUNT", Role::NewName),
    ("APPLICATION", Role::NewName),
    ("CATALOG", Role::Schema),
    ("CLASS", Role::NewName),
    ("DATABASE", Role::Schema),
    ("SCHEMA", Role::Schema),
    ("TABLE", Role::Table),
    ("VIEW", Role::Table),
];

/// `SHOW [modifier] form [IN | FROM [kind] name] [LIKE 'pattern'] ...`:
/// the dialect's forms offered after `SHOW`, and the names in it read as
/// tables or schemas, for completion and hover.
pub fn show(p: &mut P<'_>, forms: &[ShowForm], modifiers: &[&str], settings: bool) -> bool {
    if !p.at_kw("SHOW") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    // `SHOW search_path`, where the dialect shows a setting so.
    if settings {
        p.expecting(crate::lsp::sql::parser::Expected::Name(Role::Setting));
    }
    while modifiers.iter().any(|w| p.nth_kw(0, w))
        && !forms.iter().any(|f| f.words.len() == 1 && p.nth_kw(0, f.words[0]))
    {
        p.bump_kw();
    }
    if p.at_cursor() {
        for word in modifiers {
            p.at_kw(word);
        }
    }
    // Every form is tried, so completion offers each where the text stops.
    let mut form: Option<&ShowForm> = None;
    for candidate in forms {
        if p.at_kws(candidate.words) && form.is_none_or(|f| f.words.len() < candidate.words.len()) {
            form = Some(candidate);
        }
    }
    let (target, scope) = match form {
        Some(form) => {
            for _ in form.words {
                p.bump_kw();
            }
            (form.target, form.scope)
        }
        None => (None, Role::Schema),
    };
    if let Some(role) = target
        && !p.at_end()
        && !p.at_any_kw(&["IN", "FROM", "LIKE"])
    {
        named(p, role);
    } else if let Some(role) = target {
        p.expecting(crate::lsp::sql::parser::Expected::Name(role));
    }
    show_rest(p, scope);
    p.done(m, SHOW_STMT);
    true
}

/// A name of `role`, as `TABLE_REF` when it is a table so hover and the
/// model see one.
fn named(p: &mut P<'_>, role: Role) -> bool {
    if role == Role::Table {
        let table = p.start();
        if object_path(p, role) {
            p.done(table, TABLE_REF);
            return true;
        }
        p.abandon(table);
        return false;
    }
    object_path(p, role)
}

/// What follows the form of a `SHOW`.
fn show_rest(p: &mut P<'_>, scope: Role) {
    while !p.at_end() {
        if p.at_any_kw(&["IN", "FROM"]) {
            p.bump_kw();
            let mut role = scope;
            if p.at_cursor() {
                for (kind, _) in SCOPE_KINDS {
                    p.at_kw(kind);
                }
            }
            if let Some((_, kind_role)) = SCOPE_KINDS
                .iter()
                .find(|(kind, _)| p.nth_kw(0, kind) && !matches!(p.nth(1), DOT | SyntaxKind::EOF))
            {
                p.bump_kw();
                role = *kind_role;
            }
            named(p, role);
        } else if p.at_any_kw(&["LIKE", "ILIKE", "ESCAPE"]) {
            p.bump_kw();
            if p.at(SyntaxKind::STRING) || p.at(PARAMETER) {
                p.bump();
            } else if p.at(IDENT) {
                // Spark's `SHOW FUNCTIONS LIKE trim`.
                p.bump_as(IDENT);
            }
        } else if p.at_kws(&["STARTS", "WITH"]) {
            p.bump_kw();
            p.bump_kw();
            if p.at(SyntaxKind::STRING) {
                p.bump();
            }
        } else if p.at_kw("LIMIT") {
            p.bump_kw();
            expr::expr(p);
        } else if p.at_kw("WHERE") {
            let w = p.start();
            p.bump_kw();
            expr::expr(p);
            p.done(w, WHERE_CLAUSE);
        } else if p.at(L_PAREN) && starts_query(p, 1) {
            // Trino's `SHOW STATS FOR (SELECT ...)`.
            subquery(p);
        } else {
            p.bump_balanced();
        }
    }
}

/// `DESCRIBE [modifier] [kind] [modifier] name ...` and `DESCRIBE [QUERY]
/// query`. `kinds` pairs the words that say what is described with the
/// kind of name each takes.
pub fn describe(p: &mut P<'_>, kinds: &[(&str, Role)], modifiers: &[&str]) -> bool {
    if !(p.at_kw("DESCRIBE") || p.at_kw("DESC")) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.at_kw("QUERY") && starts_query(p, 1) {
        p.bump_kw();
    }
    // `DESCRIBE TABLE t` describes a table, though `TABLE t` is a query.
    if starts_query(p, 0) && !p.nth_kw(0, "TABLE") {
        grammar::query(p);
        p.done(m, DESCRIBE_STMT);
        return true;
    }
    if p.at_cursor() {
        for (kind, _) in kinds {
            p.at_kw(kind);
        }
        for word in modifiers {
            p.at_kw(word);
        }
        p.expecting(crate::lsp::sql::parser::Expected::Name(Role::Table));
    }
    let mut role = Role::Table;
    for _ in 0..4 {
        let kind = kinds
            .iter()
            .find(|(kind, _)| p.nth_kw(0, kind) && !matches!(p.nth(1), DOT | SyntaxKind::EOF | L_PAREN));
        if let Some((_, kind_role)) = kind {
            p.bump_kw();
            role = *kind_role;
        } else if modifiers.iter().any(|w| p.nth_kw(0, w)) && !matches!(p.nth(1), DOT | SyntaxKind::EOF) {
            p.bump_kw();
        } else {
            break;
        }
    }
    if role == Role::Table && p.at(L_PAREN) && starts_query(p, 1) {
        subquery(p);
    } else if !named(p, role) && !p.at_cursor() && !p.at_end() {
        p.error(format!("expected a name, found {}", p.describe()));
    }
    while !p.at_end() {
        p.bump_balanced();
    }
    p.done(m, DESCRIBE_STMT);
    true
}

/// `USE [kind] name`: `kinds` pairs each word with the kind of name it
/// takes (`USE CATALOG main`, `USE WAREHOUSE w`).
pub fn use_stmt(p: &mut P<'_>, kinds: &[(&str, Role)]) -> bool {
    if !p.at_kw("USE") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.at_cursor() {
        for (kind, _) in kinds {
            p.at_kws(&kind.split(' ').collect::<Vec<_>>());
        }
    }
    let mut role = Role::Schema;
    for (kind, kind_role) in kinds {
        let words: Vec<&str> = kind.split(' ').collect();
        let next = words.len();
        if words.iter().enumerate().all(|(i, w)| p.nth_kw(i, w)) && !matches!(p.nth(next), DOT | SyntaxKind::EOF) {
            for _ in 0..next {
                p.bump_kw();
            }
            role = *kind_role;
            break;
        }
    }
    if !object_path(p, role) && !p.at_cursor() {
        if p.at(SyntaxKind::STRING) || p.at(PARAMETER) {
            p.bump();
        } else if p.at(IDENT) {
            // `USE SECONDARY ROLES ALL`: a word, not a name.
            p.bump_token();
        } else {
            p.error(format!("expected a name, found {}", p.describe()));
        }
    }
    while !p.at_end() {
        p.bump_balanced();
    }
    p.done(m, USE_STMT);
    true
}

/// `SELECT TOP n [PERCENT] [WITH TIES]` (Snowflake, Redshift, ClickHouse).
pub fn top(p: &mut P<'_>) -> bool {
    if !p.at_kw("TOP") || !matches!(p.nth(1), SyntaxKind::NUMBER | L_PAREN | PARAMETER) {
        return false;
    }
    p.bump_kw();
    if p.at(L_PAREN) {
        expr::paren(p);
    } else {
        p.bump();
    }
    p.eat_kw("PERCENT");
    p.eat_kws(&["WITH", "TIES"]);
    true
}

// ---------------------------------------------------------------------------
// Pipe syntax
// ---------------------------------------------------------------------------

/// What may follow `|>`, offered as completion.
const PIPE_STEPS: &[&[&str]] = &[
    &["SELECT"],
    &["EXTEND"],
    &["SET"],
    &["DROP"],
    &["RENAME"],
    &["AS"],
    &["WHERE"],
    &["LIMIT"],
    &["AGGREGATE"],
    &["ORDER", "BY"],
    &["UNION", "ALL"],
    &["INTERSECT", "DISTINCT"],
    &["EXCEPT", "DISTINCT"],
    &["JOIN"],
    &["LEFT", "JOIN"],
    &["CALL"],
    &["TABLESAMPLE"],
    &["PIVOT"],
    &["UNPIVOT"],
    &["WINDOW"],
    &["DISTINCT"],
    &["ASSERT"],
    &["MATCH_RECOGNIZE"],
];

/// One step of pipe syntax (`|> WHERE x > 1`). Steps that put out columns
/// (`SELECT`, `EXTEND`, `AGGREGATE`, `RENAME`, `WINDOW`) are read as a
/// `SELECT_CLAUSE`, filters as a `WHERE_CLAUSE`, joins and steps whose
/// columns cannot be known (`PIVOT`, `CALL`) as a `FROM_CLAUSE`; standing
/// in a `SELECT`, those make what later steps name known to the model.
pub fn pipe(p: &mut P<'_>) -> bool {
    if !p.at_op("|>") {
        return false;
    }
    let m = p.start();
    p.bump();
    if p.at_cursor() {
        for step in PIPE_STEPS {
            p.at_kws(step);
        }
        p.done(m, DIALECT_CLAUSE);
        return true;
    }
    let kind = if p.at_any_kw(&["SELECT", "EXTEND", "WINDOW"]) {
        p.bump_kw();
        if p.at_any_kw(&["DISTINCT", "ALL"]) {
            p.bump_kw();
        }
        pipe_items(p);
        SELECT_CLAUSE
    } else if p.at_kw("RENAME") {
        p.bump_kw();
        pipe_items(p);
        SELECT_CLAUSE
    } else if p.at_kw("AGGREGATE") {
        p.bump_kw();
        // At the cursor the aggregates are offered; `GROUP BY` may follow none.
        if p.at_cursor() || !(p.nth_kw(0, "GROUP") || p.at_end() || p.at_op("|>")) {
            pipe_items(p);
        }
        p.done(m, SELECT_CLAUSE);
        if p.at_kws(&["GROUP", "BY"]) || p.at_kws(&["GROUP", "AND", "ORDER", "BY"]) {
            let g = p.start();
            p.bump_kw();
            if p.eat_kw("AND") {
                p.bump_kw();
            }
            p.bump_kw();
            pipe_items(p);
            p.done(g, GROUP_BY_CLAUSE);
        }
        return true;
    } else if p.at_kw("WHERE") {
        p.bump_kw();
        expr::expr(p);
        WHERE_CLAUSE
    } else if p.at_kws(&["ORDER", "BY"]) {
        order_by(p);
        DIALECT_CLAUSE
    } else if p.at_kw("LIMIT") {
        p.bump_kw();
        expr::expr(p);
        if p.eat_kw("OFFSET") {
            expr::expr(p);
        }
        DIALECT_CLAUSE
    } else if p.at_any_kw(&["DISTINCT"]) {
        p.bump_kw();
        DIALECT_CLAUSE
    } else if p.at_kw("SET") {
        p.bump_kw();
        loop {
            let assignment = p.start();
            let column = p.start();
            if !object_path(p, Role::Column) {
                p.abandon(column);
                p.abandon(assignment);
                break;
            }
            p.done(column, COLUMN_REF);
            if p.eat_op("=") {
                expr::expr(p);
            } else {
                p.error(format!("expected `=`, found {}", p.describe()));
            }
            p.done(assignment, ASSIGNMENT);
            if !p.eat(COMMA) {
                break;
            }
        }
        DIALECT_CLAUSE
    } else if p.at_kw("DROP") {
        p.bump_kw();
        loop {
            if expr::expr(p).is_none() || !p.eat(COMMA) {
                break;
            }
        }
        DIALECT_CLAUSE
    } else if p.at_any_kw(&["UNION", "INTERSECT", "EXCEPT"]) {
        p.bump_kw();
        while p.at_any_kw(&["ALL", "DISTINCT", "BY", "NAME", "CORRESPONDING", "STRICT"]) {
            p.bump_kw();
        }
        loop {
            if p.at(L_PAREN) {
                subquery(p);
            } else {
                break;
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        DIALECT_CLAUSE
    } else if starts_join(p) {
        join(p);
        FROM_CLAUSE
    } else if p.at_kw("AS") {
        let table = p.start();
        alias(p, true);
        p.done(table, TABLE_REF);
        FROM_CLAUSE
    } else if p.at_any_kw(&["PIVOT", "UNPIVOT", "MATCH_RECOGNIZE", "CALL"]) {
        // Rows reshaped in ways the model cannot follow: an unnamed table
        // whose columns are unknown, so no later name is reported missing.
        let table = p.start();
        if p.at_kw("CALL") {
            let call = p.start();
            p.bump_kw();
            expr::expr(p);
            p.done(call, DIALECT_CLAUSE);
            alias(p, true);
        } else if !pivot(p) && !match_recognize(p) {
            p.bump_kw();
        }
        p.done(table, TABLE_REF);
        FROM_CLAUSE
    } else if p.at_kw("TABLESAMPLE") {
        tablesample(p, &["TABLESAMPLE"]);
        DIALECT_CLAUSE
    } else if p.at_kw("ASSERT") {
        p.bump_kw();
        expressions(p);
        DIALECT_CLAUSE
    } else {
        // A step this grammar does not know, as words up to the next one.
        while !p.at_end() && !p.at_op("|>") {
            p.bump_balanced();
        }
        DIALECT_CLAUSE
    };
    p.done(m, kind);
    true
}

/// `expr [AS alias], ...`, as select items.
fn pipe_items(p: &mut P<'_>) {
    loop {
        let item = p.start();
        if p.at_op("*") {
            let star = p.start();
            p.bump();
            crate::lsp::sql::grammar::query::star_modifiers(p);
            p.done(star, STAR);
        } else if expr::expr(p).is_some() {
            alias(p, false);
        } else {
            p.abandon(item);
            break;
        }
        p.done(item, SELECT_ITEM);
        if !p.eat(COMMA) {
            break;
        }
    }
}

fn starts_join(p: &P<'_>) -> bool {
    ["JOIN", "INNER", "LEFT", "RIGHT", "FULL", "CROSS"]
        .iter()
        .any(|kw| p.nth_kw(0, kw))
}

/// `[INNER | LEFT | RIGHT | FULL [OUTER] | CROSS] JOIN t [ON ... | USING
/// (...)]`, as a `JOIN_CLAUSE`.
fn join(p: &mut P<'_>) {
    let m = p.start();
    let cross = p.at_kw("CROSS");
    if p.at_any_kw(&["INNER", "CROSS"]) {
        p.bump_kw();
    } else if p.at_any_kw(&["LEFT", "RIGHT", "FULL"]) {
        p.bump_kw();
        p.eat_kw("OUTER");
    }
    if p.expect_kw("JOIN") {
        table_ref(p);
        if !cross {
            join_condition(p);
        }
    }
    p.done(m, JOIN_CLAUSE);
}

// ---------------------------------------------------------------------------
// Lexing
// ---------------------------------------------------------------------------

/// Whether a token of `kind` ends a value, so a `:` touching it starts a
/// path (`raw:a`) rather than a parameter (`= :a`).
pub fn ends_value(kind: Option<SyntaxKind>) -> bool {
    matches!(
        kind,
        Some(IDENT | SyntaxKind::QUOTED_NAME | R_PAREN | R_BRACK | PARAMETER | SyntaxKind::STRING)
    )
}

/// A `:` touching the value before it, as an operator of its own, where
/// `:name` would otherwise be read as a parameter.
pub fn lex_path_colon(rest: &str, prev: Option<SyntaxKind>, out: &mut Vec<Lexeme>) -> bool {
    if rest.starts_with(':') && !rest.starts_with("::") && ends_value(prev) {
        out.push(Lexeme { kind: OPERATOR, len: 1 });
        return true;
    }
    false
}

/// A quoted run from `open` (one or three quote characters) to its close,
/// a backslash taking the next character unless `raw`.
pub fn quoted_len(rest: &str, open: &str, raw: bool) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut i = open.len();
    while i < bytes.len() {
        if !raw && bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if rest[i..].starts_with(open) {
            return Some(i + open.len());
        }
        i += 1;
    }
    None
}

/// The length of a word at the start of `text`.
pub fn word_len(text: &str) -> usize {
    text.char_indices()
        .find(|&(_, c)| !(c.is_alphanumeric() || c == '_'))
        .map_or(text.len(), |(at, _)| at)
}

// ---------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------

/// How a dialect reads the case of a name written without quotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    /// As its upper case (Snowflake).
    Upper,
    /// As its lower case (Redshift).
    Lower,
    /// As written, or whatever its case (GoogleSQL, Spark SQL, Trino,
    /// ClickHouse).
    Kept,
}

/// Whether `name`, as the catalog holds it, may be written without
/// quotes (`Grammar::bare_name`): a letter or `_` first, then letters,
/// digits, `_` and the dialect's `extra` characters; not a reserved word;
/// and in the case the dialect reads a bare name in, or it would name
/// something else. Where `digit_first`, a name may start with a digit if
/// it holds a `_` (Hive's `2024_sales`), which no number does.
pub fn bare_name(profile: &Profile, name: &str, fold: Fold, extra: &[char], digit_first: bool) -> bool {
    let Some(first) = name.chars().next() else {
        return false;
    };
    let starts = first.is_ascii_alphabetic() || first == '_' || (digit_first && name.contains('_'));
    let holds = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || extra.contains(&c));
    let cased = match fold {
        Fold::Upper => !name.chars().any(|c| c.is_ascii_lowercase()),
        Fold::Lower => !name.chars().any(|c| c.is_ascii_uppercase()),
        Fold::Kept => true,
    };
    starts && holds && cased && !profile.is_reserved(name)
}

// ---------------------------------------------------------------------------
// Code actions
// ---------------------------------------------------------------------------

fn action(title: String, edits: Vec<Edit>) -> CodeAction {
    CodeAction {
        title,
        kind: "refactor.rewrite",
        edits,
        command: None,
    }
}

/// The statement's own query and where it starts.
fn top_query(tree: &Node) -> Option<(&Node, usize)> {
    let mut at = 0;
    for child in tree.children() {
        if let Element::Node(node) = child
            && node.kind == QUERY
        {
            return Some((node, at));
        }
        at += child.len();
    }
    None
}

/// The significant tokens of `node`, with where each starts.
fn significant(node: &Node, start: usize) -> Vec<(usize, &crate::lsp::syntax::Token)> {
    node.tokens(start)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| (t.start, t.item))
        .collect()
}

/// `SELECT TOP n` written as `LIMIT n` and back, where the dialect has both.
pub fn top_limit(profile: &Profile, statement: &Stmt<'_>, out: &mut Vec<CodeAction>) {
    let forms = profile.style.limit_forms;
    if !(forms.contains(&RowLimit::Top) && forms.contains(&RowLimit::Limit)) {
        return;
    }
    let Some((query, at)) = top_query(statement.tree) else {
        return;
    };
    let tokens = significant(query, at);
    let top = tokens
        .iter()
        .position(|(_, t)| t.kind == KEYWORD && t.text.eq_ignore_ascii_case("TOP"));
    let mut limit = None;
    let mut offset = at;
    for child in query.children() {
        if let Element::Node(clause) = child
            && clause.kind == LIMIT_CLAUSE
        {
            limit = Some((clause, offset));
        }
        offset += child.len();
    }
    match (top, limit) {
        (Some(top), None) => {
            let Some((count_at, count)) = tokens.get(top + 1) else {
                return;
            };
            if count.kind != SyntaxKind::NUMBER || tokens.get(top + 2).is_some_and(|(_, t)| t.kind == KEYWORD) {
                return;
            }
            let (top_at, _) = tokens[top];
            let next = tokens.get(top + 2).map_or(count_at + count.text.len(), |(at, _)| *at);
            let end = model::trimmed(query, at).end;
            out.push(action(
                "Write the limit as `LIMIT`".into(),
                vec![
                    Edit {
                        range: statement.doc(top_at..next),
                        new_text: String::new(),
                    },
                    Edit {
                        range: statement.doc(end..end),
                        new_text: format!(" LIMIT {}", count.text),
                    },
                ],
            ));
        }
        (None, Some((clause, clause_at))) => {
            let words = significant(clause, clause_at);
            let [(_, _), (_, count)] = words.as_slice() else {
                return;
            };
            if count.kind != SyntaxKind::NUMBER {
                return;
            }
            let Some(select) = tokens
                .iter()
                .position(|(_, t)| t.kind == KEYWORD && t.text.eq_ignore_ascii_case("SELECT"))
            else {
                return;
            };
            let (select_at, select_token) = tokens[select];
            let mut insert = select_at + select_token.text.len();
            if let Some((next_at, next)) = tokens.get(select + 1)
                && next.kind == KEYWORD
                && (next.text.eq_ignore_ascii_case("DISTINCT") || next.text.eq_ignore_ascii_case("ALL"))
            {
                insert = next_at + next.text.len();
            }
            let range = model::trimmed(clause, clause_at);
            // The limit and the spaces before it.
            let before = statement.text[..range.start].trim_end().len();
            out.push(action(
                "Write the limit as `TOP`".into(),
                vec![
                    Edit {
                        range: statement.doc(insert..insert),
                        new_text: format!(" TOP {}", count.text),
                    },
                    Edit {
                        range: statement.doc(before..range.end),
                        new_text: String::new(),
                    },
                ],
            ));
        }
        _ => {}
    }
}

/// `x::type` written as `CAST(x AS type)` and back, at the cursor, for the
/// dialects that have both.
pub fn cast_forms(statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let Some(cover) = statement.tree.covering(rel, Bias::Right) else {
        return;
    };
    for at in cover.ancestors() {
        match at.item.kind {
            POSTFIX_EXPR => {
                let parts: Vec<(Range<usize>, &Element)> = elements(at.item, at.start);
                // Exactly `operand :: type`.
                let [
                    (operand, Element::Node(_)),
                    (_, Element::Token(op)),
                    (ty, Element::Node(ty_node)),
                ] = parts.as_slice()
                else {
                    continue;
                };
                if &*op.text != "::" || ty_node.kind != TYPE {
                    continue;
                }
                let text = format!(
                    "CAST({} AS {})",
                    &statement.text[operand.clone()],
                    &statement.text[ty.clone()]
                );
                let whole = operand.start..ty.end;
                out.push(action(
                    "Write the cast as `CAST(...)`".into(),
                    vec![Edit {
                        range: statement.doc(whole),
                        new_text: text,
                    }],
                ));
                return;
            }
            CAST_EXPR => {
                let Some(name) = child(at.item, OBJECT_NAME) else {
                    return;
                };
                if !name.text().trim().eq_ignore_ascii_case("CAST") {
                    return;
                }
                let Some((args, args_at)) = node_at(at.item, at.start, ARG_LIST) else {
                    return;
                };
                let parts: Vec<(Range<usize>, &Element)> = elements(args, args_at);
                // Exactly `( value AS type )`.
                let [
                    (_, Element::Token(open)),
                    (value, Element::Node(value_node)),
                    (_, Element::Token(as_word)),
                    (ty, Element::Node(ty_node)),
                    (_, Element::Token(close)),
                ] = parts.as_slice()
                else {
                    return;
                };
                if open.kind != L_PAREN
                    || close.kind != R_PAREN
                    || !as_word.text.eq_ignore_ascii_case("AS")
                    || ty_node.kind != TYPE
                {
                    return;
                }
                let value_text = &statement.text[value.clone()];
                let simple = matches!(
                    value_node.kind,
                    COLUMN_REF | LITERAL | CALL_EXPR | CAST_EXPR | PAREN_EXPR | POSTFIX_EXPR
                );
                let operand = if simple {
                    value_text.to_string()
                } else {
                    format!("({value_text})")
                };
                let range = model::trimmed(at.item, at.start);
                out.push(action(
                    "Write the cast as `::`".into(),
                    vec![Edit {
                        range: statement.doc(range),
                        new_text: format!("{operand}::{}", &statement.text[ty.clone()]),
                    }],
                ));
                return;
            }
            _ => {}
        }
    }
}

/// The significant children of `node` with their trimmed ranges.
fn elements(node: &Node, start: usize) -> Vec<(Range<usize>, &Element)> {
    let mut out = Vec::new();
    let mut at = start;
    for element in node.children() {
        let range = match element {
            Element::Node(inner) => Some(model::trimmed(inner, at)),
            Element::Token(token) if !token.kind.is_trivia() => Some(at..at + token.text.len()),
            Element::Token(_) => None,
        };
        if let Some(range) = range {
            out.push((range, element));
        }
        at += element.len();
    }
    out
}

/// The first child node of `kind`, with where it starts.
fn node_at(node: &Node, start: usize, kind: SyntaxKind) -> Option<(&Node, usize)> {
    let mut at = start;
    for element in node.children() {
        if let Element::Node(inner) = element
            && inner.kind == kind
        {
            return Some((inner, at));
        }
        at += element.len();
    }
    None
}

/// In pipe syntax a query is cut with a step of its own: the shared "Limit
/// to 100 rows" becomes `|> LIMIT 100`, and is not offered where a step
/// already limits the rows.
pub fn pipe_limit(statement: &Stmt<'_>, out: &mut Vec<CodeAction>) {
    let Some((query, _)) = top_query(statement.tree) else {
        return;
    };
    let tokens = query.tokens(0);
    let piped = tokens.iter().any(|t| t.item.kind == OPERATOR && &*t.item.text == "|>");
    if !piped {
        return;
    }
    let limited = tokens.windows(3).any(|w| {
        w[0].item.kind == OPERATOR
            && &*w[0].item.text == "|>"
            && w[1..]
                .iter()
                .find(|t| !t.item.kind.is_trivia())
                .is_some_and(|t| t.item.text.eq_ignore_ascii_case("LIMIT"))
    });
    for (i, found) in out.clone().iter().enumerate().rev() {
        if !found.title.starts_with("Limit to ") {
            continue;
        }
        if limited {
            out.remove(i);
        } else if let Some(edit) = out[i].edits.first_mut() {
            edit.new_text = edit.new_text.replacen(" LIMIT", " |> LIMIT", 1);
        }
    }
}
