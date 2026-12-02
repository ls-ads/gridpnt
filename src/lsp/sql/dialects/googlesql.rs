//! GoogleSQL, as BigQuery and Spanner speak it.
//!
//! Names are quoted with backticks, and a quoted path names a table at
//! once (`` `project.dataset.table` ``, read as its three names);
//! `'...'` and `"..."` are both strings with backslash escapes, and may be
//! triple-quoted, raw (`r'...'`) or bytes (`b'...'`); `#` starts a comment;
//! `@name` is a query parameter and `@@name` a system variable; Spanner's
//! hints (`@{FORCE_INDEX=i}`) read as comments. Its grammar adds `STRUCT`
//! and `ARRAY` literals with their types (`STRUCT<a INT64>(1)`,
//! `ARRAY<STRING>['a']`), `UNNEST ... WITH OFFSET`, `SELECT AS STRUCT` and
//! `SELECT AS VALUE`, `QUALIFY`, `* EXCEPT` and `* REPLACE`, wildcard
//! tables (`` `dataset.events_*` `` with `_TABLE_SUFFIX`), `FOR SYSTEM_TIME
//! AS OF`, `PIVOT` and `UNPIVOT`, `TABLESAMPLE`, date parts as arguments
//! (`DATE_TRUNC(d, WEEK(MONDAY))`), pipe syntax (`FROM t |> WHERE ...`),
//! and Spanner's `THEN RETURN` and `INSERT OR UPDATE`.

use super::analytic::{self, Fold};
use crate::lsp::service::{CodeAction, Query};
use crate::lsp::sql::grammar::{self, expr, starts_query};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};

pub static GOOGLESQL: Profile = Profile {
    id: "googlesql",
    // GoogleSQL never folds a name, and backticks only let a name hold
    // other characters: BigQuery matches table names case for case and
    // column names in any case, Spanner every name in any case, quoted or
    // not.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: true,
        nested_comments: false,
        backtick_names: true,
        bracket_names: false,
        double_quote_strings: true,
        backslash_escapes: true,
        dollar_quotes: false,
        string_prefixes: &["B"],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: false,
            at_name: true,
            colon_quoted: false,
            percent: false,
        },
        operators: &["|>", "<<", ">>", "<=", ">=", "<>", "!=", "||", "=>"],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: false,
        pipes_are_or: false,
        qualify: true,
        // Pipe syntax starts a query with `FROM`.
        from_first: true,
        trailing_comma: true,
        struct_literals: false,
        list_literals: true,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: &["OFFSET", "PIVOT", "UNPIVOT"],
    types: TYPES,
    bare_functions: &["CURRENT_DATE", "CURRENT_DATETIME", "CURRENT_TIME", "CURRENT_TIMESTAMP"],
    pseudo_columns: &["_file_name", "_partitiondate", "_partitiontime", "_table_suffix"],
    system_names: &["information_schema", "spanner_sys"],
    settings: &[
        "@@dataset_id",
        "@@dataset_project_id",
        "@@location",
        "@@project_id",
        "@@query_label",
        "@@time_zone",
    ],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('`', '`'),
    },
    grammar: &GoogleGrammar,
};

/// GoogleSQL's reserved keywords.
const RESERVED: &[&str] = &[
    "ALL",
    "AND",
    "ANY",
    "ARRAY",
    "AS",
    "ASC",
    "ASSERT_ROWS_MODIFIED",
    "AT",
    "BETWEEN",
    "BY",
    "CASE",
    "CAST",
    "COLLATE",
    "CONTAINS",
    "CREATE",
    "CROSS",
    "CUBE",
    "CURRENT",
    "DEFAULT",
    "DEFINE",
    "DESC",
    "DISTINCT",
    "ELSE",
    "END",
    "ENUM",
    "ESCAPE",
    "EXCEPT",
    "EXCLUDE",
    "EXISTS",
    "EXTRACT",
    "FALSE",
    "FETCH",
    "FOLLOWING",
    "FOR",
    "FROM",
    "FULL",
    "GROUP",
    "GROUPING",
    "GROUPS",
    "HASH",
    "HAVING",
    "IF",
    "IGNORE",
    "IN",
    "INNER",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "IS",
    "JOIN",
    "LATERAL",
    "LEFT",
    "LIKE",
    "LIMIT",
    "LOOKUP",
    "MERGE",
    "NATURAL",
    "NEW",
    "NO",
    "NOT",
    "NULL",
    "NULLS",
    "OF",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PARTITION",
    "PRECEDING",
    "PROTO",
    "QUALIFY",
    "RANGE",
    "RECURSIVE",
    "RESPECT",
    "RIGHT",
    "ROLLUP",
    "ROWS",
    "SELECT",
    "SET",
    "SOME",
    "STRUCT",
    "TABLESAMPLE",
    "THEN",
    "TO",
    "TREAT",
    "TRUE",
    "UNBOUNDED",
    "UNION",
    "UNNEST",
    "USING",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
    "WITHIN",
];

const TYPES: &[&str] = &[
    "ARRAY",
    "BIGDECIMAL",
    "BIGNUMERIC",
    "BOOL",
    "BYTES",
    "DATE",
    "DATETIME",
    "FLOAT32",
    "FLOAT64",
    "GEOGRAPHY",
    "INT64",
    "INTERVAL",
    "JSON",
    "NUMERIC",
    "RANGE",
    "STRING",
    "STRUCT",
    "TIME",
    "TIMESTAMP",
    "TOKENLIST",
];

/// Statements offered where one starts, beyond the shared ones.
const STATEMENTS: &[&str] = &["ASSERT", "DECLARE", "EXECUTE", "EXPORT", "LOAD"];

/// Calls whose arguments at these places are date parts written as words.
const UNIT_CALLS: &[(&str, &[usize])] = &[
    ("DATETIME_DIFF", &[2]),
    ("DATETIME_TRUNC", &[1]),
    ("DATE_DIFF", &[2]),
    ("DATE_TRUNC", &[1]),
    ("EXTRACT", &[0]),
    ("LAST_DAY", &[1]),
    ("TIMESTAMP_DIFF", &[2]),
    ("TIMESTAMP_TRUNC", &[1]),
    ("TIME_DIFF", &[2]),
    ("TIME_TRUNC", &[1]),
];

/// Date parts, and what `EXTRACT` may take from a timestamp.
fn is_unit(word: &str) -> bool {
    analytic::is_date_part(word)
        || ["DATE", "DATETIME", "TIME"]
            .iter()
            .any(|w| w.eq_ignore_ascii_case(word))
}

/// The information schema, offered where a table goes.
const SYSTEM_RELATIONS: &[(&str, &str)] = &[
    ("INFORMATION_SCHEMA.COLUMNS", "Columns of the tables in a dataset."),
    (
        "INFORMATION_SCHEMA.COLUMN_FIELD_PATHS",
        "Nested fields of the columns in a dataset.",
    ),
    (
        "INFORMATION_SCHEMA.PARAMETERS",
        "Parameters of the routines in a dataset.",
    ),
    (
        "INFORMATION_SCHEMA.PARTITIONS",
        "Partitions of the tables in a dataset.",
    ),
    ("INFORMATION_SCHEMA.ROUTINES", "Functions and procedures in a dataset."),
    ("INFORMATION_SCHEMA.SCHEMATA", "Datasets in a project or region."),
    ("INFORMATION_SCHEMA.TABLES", "Tables and views in a dataset."),
    (
        "INFORMATION_SCHEMA.TABLE_OPTIONS",
        "Options of the tables in a dataset.",
    ),
    (
        "INFORMATION_SCHEMA.VIEWS",
        "Views in a dataset, with their definitions.",
    ),
    (
        "`region-us`.INFORMATION_SCHEMA.JOBS",
        "Jobs run in the project, in the US.",
    ),
    (
        "`region-us`.INFORMATION_SCHEMA.JOBS_BY_USER",
        "Jobs the current user ran, in the US.",
    ),
    (
        "`region-us`.INFORMATION_SCHEMA.TABLE_STORAGE",
        "Storage used by each table, in the US.",
    ),
    (
        "`region-eu`.INFORMATION_SCHEMA.JOBS",
        "Jobs run in the project, in the EU.",
    ),
];

pub struct GoogleGrammar;

impl Grammar for GoogleGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_any_kw(STATEMENTS);
        }
        assert_stmt(p) || export_data(p)
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        // `SELECT AS STRUCT` and `SELECT AS VALUE`.
        if p.at_kws(&["AS", "STRUCT"]) || p.at_kws(&["AS", "VALUE"]) {
            p.bump_kw();
            p.bump_kw();
            return true;
        }
        false
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::AfterFrom | Site::AfterWhere | Site::QueryEnd => analytic::pipe(p),
            Site::AfterGroupBy | Site::Into | Site::InSelect => false,
        }
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        analytic::time_travel(p)
            || analytic::tablesample(p, &["TABLESAMPLE"])
            || analytic::pivot(p)
            || analytic::match_recognize(p)
            || with_offset(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        analytic::struct_call(p)
            .or_else(|| analytic::typed_array(p))
            .or_else(|| range_literal(p))
            .or_else(|| analytic::unit_call(p, UNIT_CALLS, is_unit))
            .or_else(|| model_or_table(p))
    }

    fn lex_token(&self, rest: &str, _prev: Option<SyntaxKind>, out: &mut Vec<Lexeme>) -> bool {
        let bytes = rest.as_bytes();
        match bytes[0] {
            b'`' => path(rest, out),
            b'\'' | b'"' => string(rest, 0, false, out),
            b'r' | b'R' | b'b' | b'B' => {
                // `r'...'`, `b"..."`, `rb'''...'''`, `BR"..."`.
                let prefix = rest
                    .bytes()
                    .take(2)
                    .take_while(|b| matches!(b, b'r' | b'R' | b'b' | b'B'))
                    .count();
                let raw = rest[..prefix].contains(['r', 'R']);
                let doubled = prefix == 2 && rest[..2].eq_ignore_ascii_case("rr")
                    || rest[..prefix.min(2)].eq_ignore_ascii_case("bb");
                if doubled || !rest[prefix..].starts_with(['\'', '"']) {
                    return false;
                }
                string(rest, prefix, raw, out)
            }
            // Spanner's hints: `@{FORCE_INDEX=idx}`.
            b'@' if rest.starts_with("@{") => match rest.find('}') {
                Some(end) => {
                    out.push(Lexeme {
                        kind: SyntaxKind::BLOCK_COMMENT,
                        len: end + 1,
                    });
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    fn type_suffix(&self, p: &mut P<'_>, first: &str) -> bool {
        if analytic::is_generic(first) && p.at_op("<") {
            analytic::angle(p);
            return true;
        }
        false
    }

    /// A bare name keeps its case (a table's is significant, a column's
    /// is not), so only characters and reserved words call for quotes.
    fn bare_name(&self, name: &str) -> Option<bool> {
        Some(analytic::bare_name(&GOOGLESQL, name, Fold::Kept, &[], false))
    }

    fn system_relations(&self) -> &'static [(&'static str, &'static str)] {
        SYSTEM_RELATIONS
    }

    fn code_actions(&self, _q: &Query<'_>, statement: &Stmt<'_>, _rel: usize, out: &mut Vec<CodeAction>) {
        analytic::pipe_limit(statement, out);
    }
}

/// A string from `rest[prefix..]`: `'...'`, `"..."`, or their tripled
/// forms, which may run over lines; a raw one takes backslashes as they
/// are. Single-quoted strings without a prefix are left to the shared
/// lexer unless tripled.
fn string(rest: &str, prefix: usize, raw: bool, out: &mut Vec<Lexeme>) -> bool {
    let body = &rest[prefix..];
    let quote = &body[..1];
    let tripled = body.starts_with("'''") || body.starts_with("\"\"\"");
    if prefix == 0 && !tripled {
        return false;
    }
    let open = if tripled { &body[..3] } else { quote };
    match analytic::quoted_len(body, open, raw) {
        Some(len) if tripled || !body[..len].contains('\n') => out.push(Lexeme {
            kind: SyntaxKind::STRING,
            len: prefix + len,
        }),
        _ => out.push(Lexeme {
            kind: SyntaxKind::UNTERMINATED,
            len: rest.len(),
        }),
    }
    true
}

/// `` `project.dataset.table` ``: one quoted name per part, so the model
/// reads the path BigQuery means. The first part keeps the opening quote
/// and the last the closing one (`model::unquote` takes each off).
fn path(rest: &str, out: &mut Vec<Lexeme>) -> bool {
    let bytes = rest.as_bytes();
    let mut close = None;
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'`' => {
                close = Some(i);
                break;
            }
            b'\n' => break,
            _ => {}
        }
        i += 1;
    }
    let Some(close) = close else {
        return false;
    };
    let inner = &rest[1..close];
    if !inner.contains('.') || inner.contains('\\') || inner.split('.').any(str::is_empty) {
        return false;
    }
    let parts: Vec<&str> = inner.split('.').collect();
    let last = parts.len() - 1;
    for (i, part) in parts.iter().enumerate() {
        let len = part.len() + usize::from(i == 0) + usize::from(i == last);
        out.push(Lexeme {
            kind: SyntaxKind::QUOTED_NAME,
            len,
        });
        if i < last {
            out.push(Lexeme { kind: DOT, len: 1 });
        }
    }
    true
}

/// `WITH OFFSET [AS] name` after `UNNEST(...) [AS] x`: the offset's name
/// is a column of the unnested rows.
fn with_offset(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "WITH") || !p.nth_kw(1, "OFFSET") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    p.eat_kw("AS");
    if p.nth_is_name(0) && !p.profile.ends_alias(p.text()) {
        let columns = p.start();
        p.name(Role::NewName);
        p.done(columns, COLUMN_LIST);
    }
    p.done(m, ALIAS);
    true
}

/// `MODEL m` and `TABLE t` as arguments of BigQuery ML and table
/// functions (`ML.PREDICT(MODEL m, TABLE t)`); a table so named is read as
/// one.
fn model_or_table(p: &mut P<'_>) -> Option<CompletedMarker> {
    let table = p.nth_kw(0, "TABLE");
    if !(table || p.nth_kw(0, "MODEL")) || !matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
        return None;
    }
    let m = p.start();
    p.bump_kw();
    if table {
        let t = p.start();
        grammar::object_path(p, Role::Table);
        p.done(t, TABLE_REF);
    } else {
        grammar::object_path(p, Role::NewName);
    }
    Some(p.done(m, LITERAL))
}

/// `RANGE<DATE> '[2024-01-01, 2025-01-01)'`.
fn range_literal(p: &mut P<'_>) -> Option<CompletedMarker> {
    if !p.nth_kw(0, "RANGE") || !p.nth_op(1, "<") {
        return None;
    }
    let m = p.start();
    let ty = p.start();
    p.bump_as(TYPE_WORD);
    analytic::angle(p);
    p.done(ty, TYPE);
    if p.at(SyntaxKind::STRING) {
        p.bump();
    } else {
        p.error(format!("expected a string, found {}", p.describe()));
    }
    Some(p.done(m, LITERAL))
}

/// `ASSERT condition [AS 'message']`.
fn assert_stmt(p: &mut P<'_>) -> bool {
    if !p.at_kw("ASSERT") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    expr::expr(p);
    if p.eat_kw("AS") {
        p.expect(SyntaxKind::STRING, "a message");
    }
    p.done(m, OTHER_STMT);
    true
}

/// `EXPORT DATA [WITH CONNECTION c] OPTIONS (...) AS query`: the options as
/// words, the query as a query.
fn export_data(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["EXPORT", "DATA"]) {
        return false;
    }
    let m = p.start();
    while !p.at_end() && !(p.nth_kw(0, "AS") && starts_query(p, 1)) {
        p.bump_balanced();
    }
    if p.eat_kw("AS") {
        grammar::query(p);
    }
    p.done(m, OTHER_STMT);
    true
}
