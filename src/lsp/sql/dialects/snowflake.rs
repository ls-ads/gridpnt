//! Snowflake.
//!
//! Names are quoted with double quotes, and unquoted ones mean their upper
//! case; strings take backslash escapes and may be `$$...$$`; `//` starts
//! a comment as `--` does; `$1` is a staged file's column and `$name` a
//! session variable; `@stage/path` names a stage. Its grammar adds
//! `QUALIFY`, `SAMPLE` and `TABLESAMPLE`, `AT` and `BEFORE` time travel and
//! `CHANGES`, `PIVOT` and `UNPIVOT`, `MATCH_RECOGNIZE`, `START WITH ...
//! CONNECT BY` with `PRIOR`, `ASOF JOIN ... MATCH_CONDITION`, `LATERAL
//! FLATTEN(...)`, `SELECT TOP n`, `* EXCLUDE`, `* RENAME`, `* REPLACE` and
//! `* ILIKE`, the `:path` of semi-structured values with `::` casts,
//! lambdas (`x INT -> x + 1`), array and object constants (`[1, 2]`, `{'a':
//! 1}`), and the forms of `SHOW`, `DESCRIBE` and `USE` (`USE WAREHOUSE`).

use super::analytic::{self, Fold, ShowForm, show_in, show_of};
use crate::lsp::service::{CodeAction, Query};
use crate::lsp::sql::grammar::expr::{self, power};
use crate::lsp::sql::grammar::query::{join_condition, table_ref};
use crate::lsp::sql::grammar::{self, starts_query};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};

pub static SNOWFLAKE: Profile = Profile {
    id: "snowflake",
    // Snowflake stores and reads a bare name in upper case; a quoted one
    // keeps its letters.
    unquoted_case: Case::Upper,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: true,
        dollar_quotes: true,
        string_prefixes: &["X"],
        params: Params {
            dollar_number: true,
            dollar_name: true,
            question: true,
            colon_name: true,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["->>", "::", "=>", "->", "||", "<=", ">=", "<>", "!=", "=="],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: true,
        pipes_are_or: false,
        qualify: true,
        from_first: false,
        trailing_comma: true,
        struct_literals: true,
        list_literals: true,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    // Not reserved, but never an alias where a clause or suffix may start.
    clause_words: &[
        "ASOF",
        "AT",
        "BEFORE",
        "CHANGES",
        "FETCH",
        "LIMIT",
        "MATCH_CONDITION",
        "MATCH_RECOGNIZE",
        "OFFSET",
        "PIVOT",
        "UNPIVOT",
        "WINDOW",
    ],
    types: TYPES,
    bare_functions: &[
        "CURRENT_DATE",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_USER",
        "LOCALTIME",
        "LOCALTIMESTAMP",
    ],
    pseudo_columns: &[
        "level",
        "metadata$action",
        "metadata$file_content_key",
        "metadata$file_last_modified",
        "metadata$file_row_number",
        "metadata$filename",
        "metadata$isupdate",
        "metadata$row_id",
        "metadata$start_scan_time",
    ],
    system_names: &["information_schema", "snowflake"],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit, RowLimit::Fetch, RowLimit::Top],
        quote: ('"', '"'),
    },
    grammar: &SnowflakeGrammar,
};

/// Snowflake's reserved keywords.
const RESERVED: &[&str] = &[
    "ACCOUNT",
    "ALL",
    "ALTER",
    "AND",
    "ANY",
    "AS",
    "BETWEEN",
    "BY",
    "CASE",
    "CAST",
    "CHECK",
    "COLUMN",
    "CONNECT",
    "CONNECTION",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CURRENT",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "DATABASE",
    "DELETE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "EXISTS",
    "FALSE",
    "FOLLOWING",
    "FOR",
    "FROM",
    "FULL",
    "GRANT",
    "GROUP",
    "GSCLUSTER",
    "HAVING",
    "ILIKE",
    "IN",
    "INCREMENT",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "ISSUE",
    "JOIN",
    "LATERAL",
    "LEFT",
    "LIKE",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "MINUS",
    "NATURAL",
    "NOT",
    "NULL",
    "OF",
    "ON",
    "OR",
    "ORDER",
    "ORGANIZATION",
    "QUALIFY",
    "REGEXP",
    "REVOKE",
    "RIGHT",
    "RLIKE",
    "ROW",
    "ROWS",
    "SAMPLE",
    "SCHEMA",
    "SELECT",
    "SET",
    "SOME",
    "START",
    "TABLE",
    "TABLESAMPLE",
    "THEN",
    "TO",
    "TRIGGER",
    "TRUE",
    "TRY_CAST",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VALUES",
    "VIEW",
    "WHEN",
    "WHENEVER",
    "WHERE",
    "WITH",
];

const TYPES: &[&str] = &[
    "ARRAY",
    "BIGINT",
    "BINARY",
    "BOOLEAN",
    "BYTEINT",
    "CHAR",
    "DATE",
    "DATETIME",
    "DECIMAL",
    "DOUBLE",
    "FLOAT",
    "GEOGRAPHY",
    "GEOMETRY",
    "INT",
    "INTEGER",
    "MAP",
    "NUMBER",
    "NUMERIC",
    "OBJECT",
    "REAL",
    "SMALLINT",
    "STRING",
    "TEXT",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMP_LTZ",
    "TIMESTAMP_NTZ",
    "TIMESTAMP_TZ",
    "TINYINT",
    "VARBINARY",
    "VARCHAR",
    "VARIANT",
    "VECTOR",
];

/// Session parameters, as `ALTER SESSION SET` and `SHOW PARAMETERS` name
/// them.
const SETTINGS: &[&str] = &[
    "ABORT_DETACHED_QUERY",
    "AUTOCOMMIT",
    "BINARY_OUTPUT_FORMAT",
    "DATE_INPUT_FORMAT",
    "DATE_OUTPUT_FORMAT",
    "ERROR_ON_NONDETERMINISTIC_MERGE",
    "JSON_INDENT",
    "LOCK_TIMEOUT",
    "QUERY_TAG",
    "QUOTED_IDENTIFIERS_IGNORE_CASE",
    "ROWS_PER_RESULTSET",
    "STATEMENT_TIMEOUT_IN_SECONDS",
    "TIMESTAMP_INPUT_FORMAT",
    "TIMESTAMP_OUTPUT_FORMAT",
    "TIMESTAMP_TYPE_MAPPING",
    "TIMEZONE",
    "TRANSACTION_DEFAULT_ISOLATION_LEVEL",
    "USE_CACHED_RESULT",
    "WEEK_OF_YEAR_POLICY",
    "WEEK_START",
];

const SHOW_FORMS: &[ShowForm] = &[
    show_in(&["TABLES"], Role::Schema),
    show_in(&["DYNAMIC", "TABLES"], Role::Schema),
    show_in(&["EXTERNAL", "TABLES"], Role::Schema),
    show_in(&["ICEBERG", "TABLES"], Role::Schema),
    show_in(&["EVENT", "TABLES"], Role::Schema),
    show_in(&["HYBRID", "TABLES"], Role::Schema),
    show_in(&["VIEWS"], Role::Schema),
    show_in(&["MATERIALIZED", "VIEWS"], Role::Schema),
    show_in(&["SCHEMAS"], Role::Schema),
    show_in(&["DATABASES"], Role::Schema),
    show_in(&["COLUMNS"], Role::Table),
    show_in(&["OBJECTS"], Role::Schema),
    show_in(&["FUNCTIONS"], Role::Schema),
    show_in(&["USER", "FUNCTIONS"], Role::Schema),
    show_in(&["EXTERNAL", "FUNCTIONS"], Role::Schema),
    show_in(&["PROCEDURES"], Role::Schema),
    show_in(&["USER", "PROCEDURES"], Role::Schema),
    show_in(&["SEQUENCES"], Role::Schema),
    show_in(&["STAGES"], Role::Schema),
    show_in(&["FILE", "FORMATS"], Role::Schema),
    show_in(&["STREAMS"], Role::Schema),
    show_in(&["TASKS"], Role::Schema),
    show_in(&["PIPES"], Role::Schema),
    show_in(&["ALERTS"], Role::Schema),
    show_in(&["SECRETS"], Role::Schema),
    show_in(&["TAGS"], Role::Schema),
    show_in(&["MASKING", "POLICIES"], Role::Schema),
    show_in(&["ROW", "ACCESS", "POLICIES"], Role::Schema),
    show_in(&["NOTEBOOKS"], Role::Schema),
    show_in(&["STREAMLITS"], Role::Schema),
    show_in(&["PRIMARY", "KEYS"], Role::Table),
    show_in(&["IMPORTED", "KEYS"], Role::Table),
    show_in(&["EXPORTED", "KEYS"], Role::Table),
    show_in(&["UNIQUE", "KEYS"], Role::Table),
    show_in(&["WAREHOUSES"], Role::NewName),
    show_in(&["ROLES"], Role::NewName),
    show_in(&["USERS"], Role::NewName),
    show_in(&["GRANTS"], Role::Table),
    show_in(&["PARAMETERS"], Role::Table),
    show_in(&["VARIABLES"], Role::NewName),
    show_in(&["SHARES"], Role::NewName),
    show_in(&["INTEGRATIONS"], Role::NewName),
    show_in(&["NETWORK", "POLICIES"], Role::NewName),
    show_in(&["APPLICATIONS"], Role::NewName),
    show_in(&["LOCKS"], Role::NewName),
    show_in(&["TRANSACTIONS"], Role::NewName),
    show_in(&["CONNECTIONS"], Role::NewName),
    show_in(&["REPLICATION", "DATABASES"], Role::NewName),
    show_in(&["ORGANIZATION", "ACCOUNTS"], Role::NewName),
    show_of(&["CHANNELS", "IN", "TABLE"], Role::Table),
];

const DESCRIBE_KINDS: &[(&str, Role)] = &[
    ("ALERT", Role::NewName),
    ("DATABASE", Role::Schema),
    ("FORMAT", Role::NewName),
    ("FUNCTION", Role::Function),
    ("INTEGRATION", Role::NewName),
    ("PIPE", Role::NewName),
    ("PROCEDURE", Role::Function),
    ("RESULT", Role::NewName),
    ("SCHEMA", Role::Schema),
    ("SECRET", Role::NewName),
    ("SEQUENCE", Role::NewName),
    ("STAGE", Role::NewName),
    ("STREAM", Role::NewName),
    ("TABLE", Role::Table),
    ("TAG", Role::NewName),
    ("TASK", Role::NewName),
    ("USER", Role::NewName),
    ("VIEW", Role::Table),
    ("WAREHOUSE", Role::NewName),
];

/// `DESCRIBE EXTERNAL TABLE t`, `DESC MATERIALIZED VIEW v`, `DESCRIBE
/// FILE FORMAT f`.
const DESCRIBE_MODIFIERS: &[&str] = &[
    "DYNAMIC",
    "EVENT",
    "EXTERNAL",
    "FILE",
    "HYBRID",
    "ICEBERG",
    "MATERIALIZED",
    "TERSE",
];

const USE_KINDS: &[(&str, Role)] = &[
    ("SECONDARY ROLES", Role::NewName),
    ("DATABASE", Role::Schema),
    ("ROLE", Role::NewName),
    ("SCHEMA", Role::Schema),
    ("WAREHOUSE", Role::NewName),
];

const STATEMENTS: &[&str] = &[
    "DESCRIBE", "EXECUTE", "GET", "LIST", "LS", "PUT", "REMOVE", "SHOW", "UNDROP", "UNSET", "USE",
];

const UNIT_CALLS: &[(&str, &[usize])] = &[
    ("DATEADD", &[0]),
    ("DATEDIFF", &[0]),
    ("DATE_PART", &[0]),
    ("DATE_TRUNC", &[0]),
    ("LAST_DAY", &[1]),
    ("TIMEADD", &[0]),
    ("TIMEDIFF", &[0]),
    ("TIMESTAMPADD", &[0]),
    ("TIMESTAMPDIFF", &[0]),
    ("TIMESTAMP_ADD", &[0]),
    ("TIMESTAMP_DIFF", &[0]),
    ("TIME_SLICE", &[2]),
];

/// Account usage views and the information schema.
const SYSTEM_RELATIONS: &[(&str, &str)] = &[
    ("INFORMATION_SCHEMA.COLUMNS", "Columns of the tables in this database."),
    (
        "INFORMATION_SCHEMA.FUNCTIONS",
        "User-defined functions in this database.",
    ),
    ("INFORMATION_SCHEMA.PROCEDURES", "Stored procedures in this database."),
    ("INFORMATION_SCHEMA.SCHEMATA", "Schemas in this database."),
    ("INFORMATION_SCHEMA.TABLES", "Tables and views in this database."),
    (
        "INFORMATION_SCHEMA.TABLE_STORAGE_METRICS",
        "Storage used by each table.",
    ),
    (
        "INFORMATION_SCHEMA.VIEWS",
        "Views in this database, with their definitions.",
    ),
    (
        "SNOWFLAKE.ACCOUNT_USAGE.ACCESS_HISTORY",
        "Which queries read and wrote which objects.",
    ),
    (
        "SNOWFLAKE.ACCOUNT_USAGE.COLUMNS",
        "Columns of every table in the account.",
    ),
    (
        "SNOWFLAKE.ACCOUNT_USAGE.COPY_HISTORY",
        "Files loaded by COPY INTO and Snowpipe.",
    ),
    ("SNOWFLAKE.ACCOUNT_USAGE.DATABASES", "Databases in the account."),
    (
        "SNOWFLAKE.ACCOUNT_USAGE.GRANTS_TO_ROLES",
        "Privileges granted to roles.",
    ),
    ("SNOWFLAKE.ACCOUNT_USAGE.GRANTS_TO_USERS", "Roles granted to users."),
    ("SNOWFLAKE.ACCOUNT_USAGE.LOGIN_HISTORY", "Logins to the account."),
    (
        "SNOWFLAKE.ACCOUNT_USAGE.METERING_DAILY_HISTORY",
        "Credits used each day, by service.",
    ),
    ("SNOWFLAKE.ACCOUNT_USAGE.QUERY_HISTORY", "Queries run in the last year."),
    ("SNOWFLAKE.ACCOUNT_USAGE.ROLES", "Roles in the account."),
    ("SNOWFLAKE.ACCOUNT_USAGE.SCHEMATA", "Schemas in the account."),
    (
        "SNOWFLAKE.ACCOUNT_USAGE.STORAGE_USAGE",
        "Storage used by the account each day.",
    ),
    ("SNOWFLAKE.ACCOUNT_USAGE.TABLES", "Tables in the account."),
    (
        "SNOWFLAKE.ACCOUNT_USAGE.TABLE_STORAGE_METRICS",
        "Storage used by each table.",
    ),
    ("SNOWFLAKE.ACCOUNT_USAGE.TASK_HISTORY", "Runs of tasks."),
    ("SNOWFLAKE.ACCOUNT_USAGE.USERS", "Users in the account."),
    ("SNOWFLAKE.ACCOUNT_USAGE.VIEWS", "Views in the account."),
    (
        "SNOWFLAKE.ACCOUNT_USAGE.WAREHOUSE_METERING_HISTORY",
        "Credits each warehouse used, by hour.",
    ),
];

pub struct SnowflakeGrammar;

impl Grammar for SnowflakeGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_any_kw(STATEMENTS);
        }
        analytic::show(p, SHOW_FORMS, &["TERSE"], false)
            || analytic::describe(p, DESCRIBE_KINDS, DESCRIBE_MODIFIERS)
            || analytic::use_stmt(p, USE_KINDS)
            || multi_insert(p)
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        analytic::top(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::AfterFrom | Site::AfterWhere => hierarchy(p),
            _ => false,
        }
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        time_travel(p)
            || stage_options(p)
            || analytic::tablesample(p, &["TABLESAMPLE", "SAMPLE"])
            || analytic::pivot(p)
            || analytic::match_recognize(p)
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        asof_join(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        analytic::lambda(p)
            .or_else(|| analytic::unit_call(p, UNIT_CALLS, analytic::is_date_part))
            .or_else(|| prior(p))
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        match word.to_ascii_uppercase().as_str() {
            "RLIKE" | "REGEXP" => Some(power::LIKE),
            _ => None,
        }
    }

    fn lex_token(&self, rest: &str, prev: Option<SyntaxKind>, out: &mut Vec<Lexeme>) -> bool {
        match rest.as_bytes()[0] {
            b':' if analytic::lex_path_colon(rest, prev, out) => true,
            // A numbered bind variable: `:1`.
            b':' if rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit) => {
                let digits = rest[1..].bytes().take_while(u8::is_ascii_digit).count();
                out.push(Lexeme {
                    kind: PARAMETER,
                    len: 1 + digits,
                });
                true
            }
            // Snowflake also writes a line comment with `//`.
            b'/' if rest.starts_with("//") => {
                out.push(Lexeme {
                    kind: SyntaxKind::LINE_COMMENT,
                    len: rest.find('\n').unwrap_or(rest.len()),
                });
                true
            }
            b'@' => stage(rest, out),
            _ => false,
        }
    }

    fn at_postfix(&self, p: &P<'_>) -> bool {
        analytic::at_path(p)
    }

    fn postfix(&self, p: &mut P<'_>) {
        analytic::path(p);
    }

    fn star_modifier(&self, p: &mut P<'_>) -> bool {
        // `SELECT * ILIKE '%_id'`
        if p.nth_kw(0, "ILIKE") && p.nth(1) == SyntaxKind::STRING {
            let m = p.start();
            p.bump_kw();
            p.bump();
            p.done(m, OPTIONS);
            return true;
        }
        false
    }

    fn explain_option(&self, p: &mut P<'_>) -> bool {
        // `EXPLAIN USING TABULAR | JSON | TEXT`
        if p.at_kw("USING") {
            p.bump_kw();
            if p.at_any_kw(&["TABULAR", "JSON", "TEXT"]) {
                p.bump_kw();
            }
            return true;
        }
        false
    }

    /// A bare name means its upper case, so one the catalog holds with
    /// lower-case letters is quoted; `$` may follow the first character.
    fn bare_name(&self, name: &str) -> Option<bool> {
        Some(analytic::bare_name(&SNOWFLAKE, name, Fold::Upper, &['$'], false))
    }

    fn system_relations(&self) -> &'static [(&'static str, &'static str)] {
        SYSTEM_RELATIONS
    }

    fn code_actions(&self, _q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
        analytic::top_limit(&SNOWFLAKE, statement, out);
        analytic::cast_forms(statement, rel, out);
    }
}

/// `@stage`, `@db.schema.stage/path/file.csv`, `@~` (the user's stage) and
/// `@%table` (a table's), as one parameter-like token.
fn stage(rest: &str, out: &mut Vec<Lexeme>) -> bool {
    let bytes = rest.as_bytes();
    let starts = bytes
        .get(1)
        .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'~' | b'%' | b'"'));
    if !starts {
        return false;
    }
    let mut i = 1;
    let mut quoted = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            quoted = !quoted;
        } else if !quoted && (b.is_ascii_whitespace() || matches!(b, b'(' | b')' | b',' | b';' | b'\'')) {
            break;
        }
        i += 1;
    }
    // Whole characters only.
    while i < rest.len() && !rest.is_char_boundary(i) {
        i += 1;
    }
    out.push(Lexeme {
        kind: PARAMETER,
        len: i,
    });
    true
}

/// `AT (TIMESTAMP => ...)`, `BEFORE (STATEMENT => ...)`, `CHANGES
/// (INFORMATION => DEFAULT)` and `END (...)` after a table.
fn time_travel(p: &mut P<'_>) -> bool {
    let at = ["AT", "BEFORE", "CHANGES", "END"].iter().any(|kw| p.nth_kw(0, kw)) && p.nth(1) == L_PAREN;
    if !at {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    expr::args(p, "");
    p.done(m, OPTIONS);
    true
}

/// A staged file's options: `@stage (FILE_FORMAT => 'csv', PATTERN =>
/// '.*')`.
fn stage_options(p: &mut P<'_>) -> bool {
    if p.at(L_PAREN) && p.nth(1) == IDENT && p.nth_op(2, "=>") {
        let m = p.start();
        expr::args(p, "");
        p.done(m, OPTIONS);
        return true;
    }
    false
}

/// `ASOF JOIN t MATCH_CONDITION (a.ts >= b.ts) [ON ...]`.
fn asof_join(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "ASOF") || !p.nth_kw(1, "JOIN") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    table_ref(p);
    if p.at_kw("MATCH_CONDITION") && p.nth(1) == L_PAREN {
        let condition = p.start();
        p.bump_kw();
        expr::paren(p);
        p.done(condition, JOIN_CONDITION);
    }
    join_condition(p);
    p.done(m, JOIN_CLAUSE);
    true
}

/// `START WITH condition CONNECT BY [NOCYCLE] PRIOR a = b`, in either
/// order.
fn hierarchy(p: &mut P<'_>) -> bool {
    if !(p.at_kws(&["START", "WITH"]) || p.at_kws(&["CONNECT", "BY"])) {
        return false;
    }
    let m = p.start();
    loop {
        if p.at_kws(&["START", "WITH"]) {
            p.bump_kw();
            p.bump_kw();
            expr::expr(p);
        } else if p.at_kws(&["CONNECT", "BY"]) {
            p.bump_kw();
            p.bump_kw();
            p.eat_kw("NOCYCLE");
            loop {
                if expr::expr(p).is_none() || !p.eat(COMMA) {
                    break;
                }
            }
        } else {
            break;
        }
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `PRIOR x` and `CONNECT_BY_ROOT x` in a hierarchical query.
fn prior(p: &mut P<'_>) -> Option<CompletedMarker> {
    let at = (p.nth_kw(0, "PRIOR") || p.nth_kw(0, "CONNECT_BY_ROOT"))
        && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME | L_PAREN);
    if !at {
        return None;
    }
    let m = p.start();
    p.bump_kw();
    if p.enter() {
        expr::expr_bp(p, power::UNARY);
        p.leave();
    }
    Some(p.done(m, UNARY_EXPR))
}

/// `INSERT [OVERWRITE] ALL | FIRST [WHEN ...] INTO t ... query`: the
/// targets as words, the query it reads as a query.
fn multi_insert(p: &mut P<'_>) -> bool {
    let at = p.nth_kw(0, "INSERT")
        && ((p.nth_kw(1, "ALL") || p.nth_kw(1, "FIRST"))
            || (p.nth_kw(1, "OVERWRITE") && (p.nth_kw(2, "ALL") || p.nth_kw(2, "FIRST"))));
    if !at {
        return false;
    }
    let m = p.start();
    // The query read comes last; `VALUES (...)` names a target's row.
    let at_query = |p: &P<'_>| starts_query(p, 0) && !p.nth_kw(0, "VALUES");
    while !p.at_end() && !at_query(p) {
        if p.at_kw("WHEN") {
            p.bump_kw();
            expr::expr(p);
        } else if p.at_kw("INTO") {
            p.bump_kw();
            let table = p.start();
            if grammar::object_path(p, Role::Table) {
                p.done(table, TABLE_REF);
            } else {
                p.abandon(table);
            }
        } else if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    if at_query(p) {
        grammar::query(p);
    }
    p.done(m, INSERT_STMT);
    true
}
