//! Amazon Redshift: PostgreSQL 8's dialect and Redshift's own.
//!
//! Lexing is PostgreSQL's (double-quoted names, `$1`, `::` casts, any run
//! of operator characters), with backslash escapes in strings. Beyond
//! PostgreSQL's grammar it has `SELECT TOP n`, `QUALIFY`, `PIVOT` and
//! `UNPIVOT`, the navigation of `SUPER` values (`c.orders[0].id`, and `AT`
//! to number the elements a `FROM` unnests), `APPROXIMATE COUNT(DISTINCT
//! ...)`, date parts as arguments (`DATEADD(day, -7, d)`), `DISTKEY`,
//! `SORTKEY` and `ENCODE` in table definitions, the forms of `SHOW`, and
//! its `stl_`, `stv_`, `svl_`, `svv_` and `sys_` system views.

use super::analytic::{self, Fold, ShowForm, show_in, show_of};
use crate::lsp::service::{CodeAction, Query};
use crate::lsp::sql::grammar::expr;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Style, Syntax};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::CompletedMarker;

pub static REDSHIFT: Profile = Profile {
    id: "redshift",
    // Redshift folds a bare name to lower case. A quoted one is folded too
    // unless `enable_case_sensitive_identifier` is on, so a name quoted in
    // lower case names the same thing either way.
    unquoted_case: Case::Lower,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: true,
        dollar_quotes: true,
        string_prefixes: &["B", "E", "X"],
        params: Params {
            dollar_number: true,
            dollar_name: false,
            question: false,
            colon_name: true,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["::", ":="],
        free_operators: true,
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
    clause_words: &["QUALIFY", "SET", "WINDOW"],
    types: TYPES,
    bare_functions: &[
        "CURRENT_DATE",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_USER",
        "LOCALTIME",
        "LOCALTIMESTAMP",
        "SESSION_USER",
        "SYSDATE",
        "USER",
    ],
    pseudo_columns: &["deletexid", "insertxid", "oid"],
    system_names: &[
        "information_schema",
        "pg_",
        "stl_",
        "stv_",
        "svcs_",
        "svl_",
        "svv_",
        "sys_",
    ],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit, RowLimit::Top],
        quote: ('"', '"'),
    },
    grammar: &RedshiftGrammar,
};

/// Redshift's reserved words, less the names of compression encodings
/// and `COPY` options, which only stand in those statements.
const RESERVED: &[&str] = &[
    "ALL",
    "ALLOWOVERWRITE",
    "ANALYSE",
    "ANALYZE",
    "AND",
    "ANY",
    "ARRAY",
    "AS",
    "ASC",
    "AUTHORIZATION",
    "BACKUP",
    "BETWEEN",
    "BINARY",
    "BOTH",
    "CASE",
    "CAST",
    "CHECK",
    "COLLATE",
    "COLUMN",
    "CONSTRAINT",
    "CREATE",
    "CREDENTIALS",
    "CROSS",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "CURRENT_USER_ID",
    "DEFAULT",
    "DEFERRABLE",
    "DESC",
    "DISTINCT",
    "DO",
    "ELSE",
    "END",
    "EXCEPT",
    "FALSE",
    "FOR",
    "FOREIGN",
    "FREEZE",
    "FROM",
    "FULL",
    "GRANT",
    "GROUP",
    "HAVING",
    "IDENTITY",
    "ILIKE",
    "IN",
    "INITIALLY",
    "INNER",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "IS",
    "ISNULL",
    "JOIN",
    "LEADING",
    "LEFT",
    "LIKE",
    "LIMIT",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "MINUS",
    "NATURAL",
    "NEW",
    "NOT",
    "NOTNULL",
    "NULL",
    "NULLS",
    "OFFSET",
    "OLD",
    "ON",
    "ONLY",
    "OR",
    "ORDER",
    "OUTER",
    "OVERLAPS",
    "PIVOT",
    "PLACING",
    "PRIMARY",
    "REFERENCES",
    "RIGHT",
    "SELECT",
    "SESSION_USER",
    "SIMILAR",
    "SNAPSHOT",
    "SOME",
    "SYSDATE",
    "TABLE",
    "THEN",
    "TO",
    "TOP",
    "TRAILING",
    "TRUE",
    "UNION",
    "UNIQUE",
    "UNPIVOT",
    "USER",
    "USING",
    "VERBOSE",
    "WHEN",
    "WHERE",
    "WITH",
];

const TYPES: &[&str] = &[
    "BIGINT",
    "BOOLEAN",
    "CHAR",
    "CHARACTER VARYING",
    "DATE",
    "DECIMAL",
    "DOUBLE PRECISION",
    "FLOAT4",
    "FLOAT8",
    "GEOGRAPHY",
    "GEOMETRY",
    "HLLSKETCH",
    "INT2",
    "INT4",
    "INT8",
    "INTEGER",
    "INTERVAL DAY TO SECOND",
    "INTERVAL YEAR TO MONTH",
    "NCHAR",
    "NUMERIC",
    "NVARCHAR",
    "REAL",
    "SMALLINT",
    "SUPER",
    "TEXT",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMPTZ",
    "TIMETZ",
    "VARBYTE",
    "VARCHAR",
];

const SETTINGS: &[&str] = &[
    "analyze_threshold_percent",
    "datestyle",
    "describe_field_name_in_uppercase",
    "enable_case_sensitive_identifier",
    "enable_result_cache_for_session",
    "extra_float_digits",
    "json_parse_dedupe_duplicate_keys",
    "query_group",
    "search_path",
    "statement_timeout",
    "timezone",
    "wlm_query_slot_count",
];

const SHOW_FORMS: &[ShowForm] = &[
    show_in(&["DATABASES"], Role::Schema),
    show_in(&["SCHEMAS"], Role::Schema),
    show_in(&["TABLES"], Role::Schema),
    show_in(&["COLUMNS"], Role::Table),
    show_of(&["TABLE"], Role::Table),
    show_of(&["VIEW"], Role::Table),
    show_of(&["EXTERNAL", "TABLE"], Role::Table),
    show_of(&["PROCEDURE"], Role::Function),
    show_of(&["MODEL"], Role::NewName),
    show_in(&["GRANTS"], Role::Table),
    show_in(&["DATASHARES"], Role::NewName),
];

const UNIT_CALLS: &[(&str, &[usize])] = &[
    ("DATEADD", &[0]),
    ("DATEDIFF", &[0]),
    ("DATE_PART", &[0]),
    ("PGDATE_PART", &[0]),
];

const SYSTEM_RELATIONS: &[(&str, &str)] = &[
    (
        "pg_table_def",
        "Columns of the tables on the search path, with their encodings and keys.",
    ),
    ("stl_alert_event_log", "Queries the optimizer flagged as possibly slow."),
    ("stl_load_errors", "Rows COPY could not load, and why."),
    ("stl_query", "Queries run, with their text and times."),
    ("stl_querytext", "The text of each query, in pieces."),
    ("stl_scan", "Scan steps of queries."),
    ("stl_wlm_query", "Queries as workload management queued and ran them."),
    ("stv_blocklist", "The blocks each table uses."),
    ("stv_inflight", "Queries running now."),
    ("stv_recents", "Queries running now and recently finished."),
    ("svl_qlog", "Queries run recently, with their times."),
    ("svl_query_summary", "Steps of queries, with rows and bytes."),
    ("svl_s3query_summary", "Spectrum queries of data in S3."),
    ("svv_all_tables", "Tables of every database, external ones too."),
    ("svv_columns", "Columns of every table and view."),
    ("svv_datashares", "Datashares produced and consumed."),
    ("svv_external_schemas", "External schemas and their catalogs."),
    ("svv_external_tables", "External tables and where their data lives."),
    ("svv_redshift_functions", "Functions in every database."),
    (
        "svv_table_info",
        "Size, rows, distribution and sort keys of each table.",
    ),
    ("svv_tables", "Tables and views of every database."),
    ("svv_user_info", "Users and what they may do."),
    ("sys_load_history", "COPY loads, with their rows and errors."),
    (
        "sys_query_detail",
        "Steps of queries, on Serverless and provisioned clusters.",
    ),
    (
        "sys_query_history",
        "Queries run, on Serverless and provisioned clusters.",
    ),
    ("sys_serverless_usage", "Capacity Redshift Serverless used."),
];

pub struct RedshiftGrammar;

impl Grammar for RedshiftGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_any_kw(&["SHOW", "UNLOAD", "VACUUM", "ANALYZE"]);
        }
        analytic::show(p, SHOW_FORMS, &[], true)
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        analytic::top(p)
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        analytic::pivot(p) || element_index(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        approximate(p).or_else(|| analytic::unit_call(p, UNIT_CALLS, analytic::is_date_part))
    }

    /// A bare name means its lower case, as in PostgreSQL, so one the
    /// catalog holds with upper-case letters is quoted; `$` may follow the
    /// first character.
    fn bare_name(&self, name: &str) -> Option<bool> {
        Some(analytic::bare_name(&REDSHIFT, name, Fold::Lower, &['$'], false))
    }

    fn system_relations(&self) -> &'static [(&'static str, &'static str)] {
        SYSTEM_RELATIONS
    }

    fn code_actions(&self, _q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
        analytic::top_limit(&REDSHIFT, statement, out);
        analytic::cast_forms(statement, rel, out);
    }
}

/// `FROM t AS c, c.orders AS o AT i`: the name `AT` gives each element's
/// place in the array being unnested, a column of its rows.
fn element_index(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "AT") || !p.nth_is_name(1) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    let columns = p.start();
    p.name(Role::NewName);
    p.done(columns, COLUMN_LIST);
    p.done(m, ALIAS);
    true
}

/// `APPROXIMATE COUNT(DISTINCT x)` and `APPROXIMATE PERCENTILE_DISC(...)`.
fn approximate(p: &mut P<'_>) -> Option<CompletedMarker> {
    if !p.nth_kw(0, "APPROXIMATE") || p.nth(1) != IDENT || p.nth(2) != L_PAREN {
        return None;
    }
    let m = p.start();
    p.bump_kw();
    expr::primary(p);
    Some(p.done(m, UNARY_EXPR))
}
