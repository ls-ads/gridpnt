//! What the dialects built on Apache Calcite's parser share: Druid, Pinot,
//! Dremio and Solr's SQL handler.
//!
//! Calcite reserves most of standard SQL's words, so a column called
//! `user`, `value` or `timestamp` must be quoted there; a reserved word
//! followed by `(` is still a call (`COUNT(*)`, `LEFT(s, 2)`). A unit of
//! time stands alone as an argument (`TIMESTAMPADD(DAY, 1, t)`,
//! `FLOOR(t TO HOUR)`), a query is explained with `EXPLAIN PLAN ... FOR`,
//! and `JSON_VALUE(x, '$.a' RETURNING BIGINT)` names the type it returns.

use crate::lsp::sql::grammar::{self, expr, types};
use crate::lsp::sql::parser::P;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::CompletedMarker;

/// Calcite's reserved words: standard SQL's, which Calcite keeps reserved.
pub const RESERVED: &[&str] = &[
    "ALL",
    "ALLOCATE",
    "ALLOW",
    "ALTER",
    "AND",
    "ANY",
    "ARE",
    "ARRAY",
    "AS",
    "ASENSITIVE",
    "ASYMMETRIC",
    "AT",
    "ATOMIC",
    "AUTHORIZATION",
    "AVG",
    "BEGIN",
    "BETWEEN",
    "BIGINT",
    "BINARY",
    "BIT",
    "BLOB",
    "BOOLEAN",
    "BOTH",
    "BY",
    "CALL",
    "CALLED",
    "CARDINALITY",
    "CASCADED",
    "CASE",
    "CAST",
    "CEIL",
    "CEILING",
    "CHAR",
    "CHARACTER",
    "CHARACTER_LENGTH",
    "CHAR_LENGTH",
    "CHECK",
    "CLOB",
    "CLOSE",
    "COALESCE",
    "COLLATE",
    "COLLECT",
    "COLUMN",
    "COMMIT",
    "CONDITION",
    "CONNECT",
    "CONSTRAINT",
    "CONVERT",
    "CORR",
    "CORRESPONDING",
    "COUNT",
    "COVAR_POP",
    "COVAR_SAMP",
    "CREATE",
    "CROSS",
    "CUBE",
    "CUME_DIST",
    "CURRENT",
    "CURRENT_CATALOG",
    "CURRENT_DATE",
    "CURRENT_PATH",
    "CURRENT_ROLE",
    "CURRENT_ROW",
    "CURRENT_SCHEMA",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "CURSOR",
    "CYCLE",
    "DATE",
    "DAY",
    "DEALLOCATE",
    "DEC",
    "DECIMAL",
    "DECLARE",
    "DEFAULT",
    "DELETE",
    "DENSE_RANK",
    "DEREF",
    "DESCRIBE",
    "DETERMINISTIC",
    "DISALLOW",
    "DISCONNECT",
    "DISTINCT",
    "DOUBLE",
    "DROP",
    "DYNAMIC",
    "EACH",
    "ELEMENT",
    "ELSE",
    "END",
    "ESCAPE",
    "EVERY",
    "EXCEPT",
    "EXEC",
    "EXECUTE",
    "EXISTS",
    "EXP",
    "EXPLAIN",
    "EXTEND",
    "EXTERNAL",
    "EXTRACT",
    "FALSE",
    "FETCH",
    "FILTER",
    "FIRST_VALUE",
    "FLOAT",
    "FLOOR",
    "FOR",
    "FOREIGN",
    "FREE",
    "FROM",
    "FULL",
    "FUNCTION",
    "FUSION",
    "GET",
    "GLOBAL",
    "GRANT",
    "GROUP",
    "GROUPING",
    "GROUPS",
    "HAVING",
    "HOLD",
    "HOUR",
    "IDENTITY",
    "IMPORT",
    "IN",
    "INDICATOR",
    "INNER",
    "INOUT",
    "INSENSITIVE",
    "INSERT",
    "INT",
    "INTEGER",
    "INTERSECT",
    "INTERSECTION",
    "INTERVAL",
    "INTO",
    "IS",
    "JOIN",
    "LAG",
    "LANGUAGE",
    "LARGE",
    "LAST_VALUE",
    "LATERAL",
    "LEAD",
    "LEADING",
    "LEFT",
    "LIKE",
    "LIMIT",
    "LN",
    "LOCAL",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "LOWER",
    "MATCH",
    "MAX",
    "MEMBER",
    "MERGE",
    "METHOD",
    "MIN",
    "MINUS",
    "MINUTE",
    "MOD",
    "MODIFIES",
    "MODULE",
    "MONTH",
    "MULTISET",
    "NATIONAL",
    "NATURAL",
    "NCHAR",
    "NCLOB",
    "NEW",
    "NEXT",
    "NO",
    "NONE",
    "NORMALIZE",
    "NOT",
    "NTH_VALUE",
    "NTILE",
    "NULL",
    "NULLIF",
    "NUMERIC",
    "OCTET_LENGTH",
    "OF",
    "OFFSET",
    "OLD",
    "ON",
    "ONLY",
    "OPEN",
    "OR",
    "ORDER",
    "OUT",
    "OUTER",
    "OVER",
    "OVERLAPS",
    "OVERLAY",
    "PARAMETER",
    "PARTITION",
    "PERCENTILE_CONT",
    "PERCENTILE_DISC",
    "PERCENT_RANK",
    "POSITION",
    "POWER",
    "PRECISION",
    "PREPARE",
    "PRIMARY",
    "PROCEDURE",
    "RANGE",
    "RANK",
    "READS",
    "REAL",
    "RECURSIVE",
    "REF",
    "REFERENCES",
    "REFERENCING",
    "RELEASE",
    "RESET",
    "RESULT",
    "RETURN",
    "RETURNS",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROLLUP",
    "ROW",
    "ROWS",
    "ROW_NUMBER",
    "SAVEPOINT",
    "SCOPE",
    "SCROLL",
    "SEARCH",
    "SECOND",
    "SELECT",
    "SENSITIVE",
    "SESSION_USER",
    "SET",
    "SIMILAR",
    "SMALLINT",
    "SOME",
    "SPECIFIC",
    "SPECIFICTYPE",
    "SQL",
    "SQLEXCEPTION",
    "SQLSTATE",
    "SQLWARNING",
    "SQRT",
    "START",
    "STATIC",
    "STDDEV_POP",
    "STDDEV_SAMP",
    "STREAM",
    "SUBMULTISET",
    "SUBSTRING",
    "SUM",
    "SYMMETRIC",
    "SYSTEM",
    "SYSTEM_USER",
    "TABLE",
    "TABLESAMPLE",
    "THEN",
    "TIME",
    "TIMESTAMP",
    "TIMEZONE_HOUR",
    "TIMEZONE_MINUTE",
    "TINYINT",
    "TO",
    "TRAILING",
    "TRANSLATE",
    "TRANSLATION",
    "TREAT",
    "TRIGGER",
    "TRIM",
    "TRUE",
    "TRUNCATE",
    "UESCAPE",
    "UNION",
    "UNIQUE",
    "UNKNOWN",
    "UNNEST",
    "UPDATE",
    "UPPER",
    "UPSERT",
    "USER",
    "USING",
    "VALUE",
    "VALUES",
    "VARBINARY",
    "VARCHAR",
    "VARYING",
    "VAR_POP",
    "VAR_SAMP",
    "WHEN",
    "WHENEVER",
    "WHERE",
    "WIDTH_BUCKET",
    "WINDOW",
    "WITH",
    "WITHIN",
    "WITHOUT",
    "YEAR",
];

/// The types Calcite names in `CAST` and column definitions.
pub const TYPES: &[&str] = &[
    "BIGINT",
    "BINARY",
    "BOOLEAN",
    "CHAR",
    "DATE",
    "DECIMAL",
    "DOUBLE",
    "FLOAT",
    "INTEGER",
    "INTERVAL",
    "REAL",
    "SMALLINT",
    "TIME",
    "TIMESTAMP",
    "TINYINT",
    "VARBINARY",
    "VARCHAR",
];

/// `EXPLAIN PLAN [options] FOR statement`. Calcite has no other `EXPLAIN`,
/// so a bare `EXPLAIN SELECT` is reported.
pub fn explain(p: &mut P<'_>) -> bool {
    if !p.at_kw("EXPLAIN") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.eat_kw("PLAN") {
        // `INCLUDING ALL ATTRIBUTES`, `WITH IMPLEMENTATION`, `AS JSON`, ...
        while p.at(IDENT) && !p.nth_kw(0, "FOR") {
            p.bump_kw();
        }
        if p.at_kw("FOR") {
            p.bump_kw();
            if p.enter() {
                grammar::body(p);
                p.leave();
            }
        } else {
            p.error(format!("expected `FOR`, found {}", p.describe()));
        }
    } else {
        p.error(format!("expected `PLAN FOR`, found {}", p.describe()));
    }
    p.done(m, EXPLAIN_STMT);
    true
}

/// A unit of time standing alone as an argument, and `JSON_VALUE` with
/// `RETURNING`.
pub fn primary(p: &mut P<'_>) -> Option<CompletedMarker> {
    if p.at(IDENT)
        && expr::is_unit(p.text())
        && p.profile.is_reserved(p.text())
        && !matches!(p.nth(1), L_PAREN | SyntaxKind::STRING)
    {
        let m = p.start();
        p.bump_kw();
        return Some(p.done(m, LITERAL));
    }
    if (p.nth_kw(0, "JSON_VALUE") || p.nth_kw(0, "JSON_QUERY")) && p.nth(1) == L_PAREN {
        return Some(json_call(p));
    }
    None
}

/// `JSON_VALUE(doc, path [RETURNING type] [... ON EMPTY] [... ON ERROR])`.
fn json_call(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    expr::callee(p);
    let args = p.start();
    p.bump();
    if p.enter() {
        while !p.at_end() && !p.at(R_PAREN) {
            if p.at_kw("RETURNING") {
                p.bump_kw();
                types::expect_type(p);
            } else if p.at_any_kw(&["DEFAULT", "NULL", "ERROR", "ON", "EMPTY", "WITH", "WITHOUT", "WRAPPER"]) {
                p.bump_kw();
            } else if expr::expr(p).is_none() {
                p.recover("", |p| p.at(COMMA) || p.at(R_PAREN));
            }
            p.eat(COMMA);
        }
        p.leave();
    }
    p.expect(R_PAREN, "`)`");
    p.done(args, ARG_LIST);
    p.done(m, CALL_EXPR)
}
