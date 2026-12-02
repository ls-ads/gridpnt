//! DuckDB, and what gridpnt reads through it: MotherDuck, DuckLake,
//! Iceberg, Delta Sharing, and CSV, TSV, Parquet and JSON files.
//!
//! Beyond PostgreSQL's grammar it has `FROM` first (`FROM t SELECT a`, or
//! `FROM t` alone), files as tables (`FROM 'data.csv'`), list and struct
//! literals, `* EXCLUDE (...)`, `GROUP BY ALL`, `QUALIFY`, a trailing comma
//! in a select list, `ASOF`, `POSITIONAL`, `SEMI` and `ANTI` joins, `USING
//! SAMPLE`, `PIVOT`, `SUMMARIZE`, `PRAGMA`, and named arguments
//! (`read_csv('f', header := true)`).

use crate::lsp::sql::grammar::query::{join_condition, table_ref};
use crate::lsp::sql::grammar::{self, expr};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::CompletedMarker;

pub static DUCKDB: Profile = Profile {
    id: "duckdb",
    // DuckDB matches a name in any case, quoted or not, and keeps the
    // letters it was created with.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: true,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: true,
        string_prefixes: &["B", "E", "X"],
        params: Params {
            dollar_number: true,
            dollar_name: true,
            question: true,
            colon_name: false,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &[
            "!~~*", "->>", "~~*", "!~~", "<->", "::", "->", "**", "//", "||", "<=", ">=", "<>", "!=", "==", "<<", ">>",
            "@>", "<@", "&&", "^@", ":=", "=>", "~~",
        ],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: true,
        pipes_are_or: false,
        qualify: true,
        from_first: true,
        trailing_comma: true,
        struct_literals: true,
        list_literals: true,
        multi_table_dml: false,
        file_tables: true,
        empty_select_list: false,
    },
    reserved: RESERVED,
    // Not reserved, but never an alias where a clause may start with them.
    clause_words: &["SAMPLE", "SET"],
    types: TYPES,
    bare_functions: &[
        "CURRENT_DATE",
        "CURRENT_ROLE",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_USER",
        "LOCALTIME",
        "LOCALTIMESTAMP",
    ],
    pseudo_columns: &["rowid"],
    system_names: &["duckdb_", "information_schema", "pg_", "sqlite_"],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &DuckGrammar,
};

/// DuckDB's reserved words, with those that may name only a function or a
/// type.
const RESERVED: &[&str] = &[
    "ALL",
    "ANALYSE",
    "ANALYZE",
    "AND",
    "ANTI",
    "ANY",
    "ARRAY",
    "AS",
    "ASC",
    "ASOF",
    "ASYMMETRIC",
    "BOTH",
    "CASE",
    "CAST",
    "CHECK",
    "COLLATE",
    "COLUMN",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CURRENT_DATE",
    "CURRENT_ROLE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "DEFAULT",
    "DEFERRABLE",
    "DESC",
    "DESCRIBE",
    "DISTINCT",
    "DO",
    "ELSE",
    "END",
    "EXCEPT",
    "FALSE",
    "FETCH",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "GLOB",
    "GRANT",
    "GROUP",
    "HAVING",
    "ILIKE",
    "IN",
    "INITIALLY",
    "INNER",
    "INTERSECT",
    "INTO",
    "IS",
    "ISNULL",
    "JOIN",
    "LATERAL",
    "LEADING",
    "LEFT",
    "LIKE",
    "LIMIT",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "NATURAL",
    "NOT",
    "NOTNULL",
    "NULL",
    "OFFSET",
    "ON",
    "ONLY",
    "OR",
    "ORDER",
    "OUTER",
    "PIVOT",
    "PIVOT_LONGER",
    "PIVOT_WIDER",
    "PLACING",
    "POSITIONAL",
    "PRIMARY",
    "QUALIFY",
    "REFERENCES",
    "RETURNING",
    "RIGHT",
    "SELECT",
    "SEMI",
    "SHOW",
    "SIMILAR",
    "SOME",
    "SUMMARIZE",
    "SYMMETRIC",
    "TABLE",
    "TABLESAMPLE",
    "THEN",
    "TO",
    "TRAILING",
    "TRUE",
    "TRY_CAST",
    "UNION",
    "UNIQUE",
    "UNPIVOT",
    "USING",
    "VARIADIC",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
];

const TYPES: &[&str] = &[
    "BIGINT",
    "BIT",
    "BLOB",
    "BOOLEAN",
    "DATE",
    "DECIMAL",
    "DOUBLE",
    "ENUM",
    "FLOAT",
    "HUGEINT",
    "INTEGER",
    "INTERVAL",
    "JSON",
    "LIST",
    "MAP",
    "SMALLINT",
    "STRUCT",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMPTZ",
    "TINYINT",
    "UBIGINT",
    "UHUGEINT",
    "UINTEGER",
    "UNION",
    "USMALLINT",
    "UTINYINT",
    "UUID",
    "VARCHAR",
    "VARINT",
];

const SETTINGS: &[&str] = &[
    "access_mode",
    "allow_unsigned_extensions",
    "autoinstall_known_extensions",
    "autoload_known_extensions",
    "default_null_order",
    "default_order",
    "enable_external_access",
    "enable_object_cache",
    "enable_progress_bar",
    "file_search_path",
    "http_timeout",
    "max_memory",
    "memory_limit",
    "null_order",
    "preserve_insertion_order",
    "s3_region",
    "search_path",
    "temp_directory",
    "threads",
    "timezone",
];

pub struct DuckGrammar;

impl Grammar for DuckGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_any_kw(&[
                "ATTACH",
                "DETACH",
                "INSTALL",
                "LOAD",
                "COPY",
                "EXPORT",
                "IMPORT",
                "CHECKPOINT",
            ]);
        }
        super::sqlite::pragma(p) || summarize(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        clause(p, site)
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        pivot(p)
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        join(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        primary(p)
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        super::sqlite::infix_word(word).filter(|_| word.eq_ignore_ascii_case("GLOB"))
    }
}

/// `SUMMARIZE table` or `SUMMARIZE query`.
pub fn summarize(p: &mut P<'_>) -> bool {
    if !p.at_kw("SUMMARIZE") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if grammar::starts_query(p, 0) {
        grammar::query(p);
    } else {
        p.eat_kw("TABLE");
        let table = p.start();
        if grammar::object_path(p, Role::Table) {
            p.done(table, TABLE_REF);
        } else {
            p.abandon(table);
            p.error(format!("expected a table or query, found {}", p.describe()));
        }
    }
    p.done(m, DESCRIBE_STMT);
    true
}

/// `USING SAMPLE 10%` or `USING SAMPLE 100 ROWS (reservoir)` at the end of
/// a query.
pub fn clause(p: &mut P<'_>, site: Site) -> bool {
    if site != Site::QueryEnd || !p.at_kws(&["USING", "SAMPLE"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    while !p.at_end() && !p.at(R_PAREN) && !p.nth_kw(0, "LIMIT") && !p.nth_kw(0, "OFFSET") {
        if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `PIVOT (...)` and `UNPIVOT (...)` after a table.
pub fn pivot(p: &mut P<'_>) -> bool {
    if !(p.nth_kw(0, "PIVOT") || p.nth_kw(0, "UNPIVOT")) || p.nth(1) != L_PAREN {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_balanced();
    p.done(m, OPTIONS);
    true
}

/// `ASOF [LEFT] JOIN`, `POSITIONAL JOIN`, `[LEFT] SEMI JOIN`, `[LEFT] ANTI
/// JOIN`.
pub fn join(p: &mut P<'_>) -> bool {
    let at = |p: &P<'_>, n: usize| ["ASOF", "POSITIONAL", "SEMI", "ANTI"].iter().any(|kw| p.nth_kw(n, kw));
    let starts = at(p, 0) || (p.nth_kw(0, "LEFT") && at(p, 1));
    if !starts {
        return false;
    }
    let m = p.start();
    while !p.at_end() && !p.at_kw("JOIN") {
        p.bump_kw();
    }
    p.expect_kw("JOIN");
    table_ref(p);
    join_condition(p);
    p.done(m, JOIN_CLAUSE);
    true
}

/// `MAP {...}` and the `lambda x: x + 1` of newer versions.
pub fn primary(p: &mut P<'_>) -> Option<CompletedMarker> {
    // `#1`: a column of the select list by its place, in `GROUP BY #1` or
    // `SELECT #2 FROM t`.
    if p.at_op("#") && p.nth(1) == crate::lsp::syntax::SyntaxKind::NUMBER && p.joined(1) {
        let m = p.start();
        p.bump();
        p.bump();
        return Some(p.done(m, GLUED));
    }
    if p.nth_kw(0, "MAP") && p.nth(1) == L_BRACE {
        let m = p.start();
        p.bump_kw();
        expr::primary(p);
        return Some(p.done(m, STRUCT_EXPR));
    }
    if p.nth_kw(0, "LAMBDA") && matches!(p.nth(1), IDENT | L_PAREN) {
        let m = p.start();
        p.bump_kw();
        while !p.at_end() && !p.at_op(":") {
            p.bump_token();
        }
        if p.eat_op(":") {
            expr::expr(p);
        }
        return Some(p.done(m, LAMBDA));
    }
    None
}
