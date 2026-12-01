//! ES|QL, Elasticsearch's piped query language. (EDIT-005, D-052)
//!
//! A query is a source command (`FROM`, `ROW`, `SHOW`, `TS`) and processing
//! commands after `|`, each read into a `STAGE` node. The parser knows each
//! command the guard allows (`guard::esql`); any other command is read as
//! words to the next `|`, and the guard's verdict says it is refused.
//!
//! Columns are followed along the pipeline (`walk`): a `FROM` brings the
//! cached fields of its indexes (patterns match the cached index names),
//! `ROW`, `EVAL`, `STATS ... BY`, `RENAME`, `DISSECT`, `GROK`, `ENRICH ...
//! WITH`, `LOOKUP JOIN` and `CHANGE_POINT ... AS` add or replace columns,
//! and `KEEP` and `DROP` narrow them. Completion offers the columns there
//! are at the cursor; a column the query defines has a definition,
//! references and a rename. A name no column has is a warning only when
//! every index of the `FROM` has its fields cached.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use super::toolkit::{
    self, ARGUMENTS, ARRAY, ASSIGNMENT, Bindings, CALL, COLLECTION, COMMA, COMMAND, CONSTANT, EXPRESSION, FIELD,
    FUNCTION, Function, KEYWORD, MAX_DEPTH, NAME, NameIndex, OPERATOR, OPTION, PARAMETER, PIPE, STAGE, TYPE, cased,
    closest, find_function, function, keyword_items, own_node, own_token, starts_with_ignore_case, statement_at,
    syntax_errors, unknown,
};
use crate::backend::{CatalogNode, NodeKind};
use crate::guard::QueryLanguage;
use crate::lsp::catalog::{Fetch, View};
use crate::lsp::complete::completion_list;
use crate::lsp::features::{self, KindTable, Symbol, SymbolKind, TokenType};
use crate::lsp::service::{
    CodeAction, Completion, CompletionKind, CompletionList, Diagnostic, Edit, Features, Highlight, Hover, InlayHint,
    LanguageService, Query, SignatureHelp,
};
use crate::lsp::syntax::parser::{Lexeme, Parser, SyntaxError};
use crate::lsp::syntax::{Element, Node, SyntaxKind};
use crate::lsp::words;

// ---------------------------------------------------------------------------
// Kinds and tables
// ---------------------------------------------------------------------------

/// An index, data stream or alias as `FROM` writes it unquoted:
/// `logs-*`, `cluster:index`. The parser makes it a `COLLECTION`.
const SOURCE: SyntaxKind = own_token(0);
/// A lone `=`, which assigns.
const ASSIGN: SyntaxKind = own_token(1);
/// `old AS new` in `RENAME`.
const RENAMING: SyntaxKind = own_node(0);

/// Commands that start a query.
const SOURCE_COMMANDS: &[&str] = &["FROM", "ROW", "SHOW", "TS"];

/// The processing commands the guard allows, as they are written.
const PROCESSING: &[&str] = &[
    "WHERE",
    "EVAL",
    "STATS",
    "INLINE STATS",
    "INLINESTATS",
    "KEEP",
    "DROP",
    "RENAME",
    "SORT",
    "LIMIT",
    "DISSECT",
    "GROK",
    "MV_EXPAND",
    "ENRICH",
    "LOOKUP JOIN",
    "SAMPLE",
    "CHANGE_POINT",
];

/// Each command's syntax and what it does.
fn command_doc(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "FROM" => (
            "FROM index_pattern [, ...] [METADATA field, ...]",
            "Reads the documents of indexes, data streams or aliases (patterns such as `logs-*` allowed). `METADATA` adds fields such as `_index` and `_id`.",
        ),
        "TS" => (
            "TS index_pattern [, ...] [METADATA field, ...]",
            "Reads time series data streams, as `FROM` reads indexes.",
        ),
        "ROW" => ("ROW column = value [, ...]", "Makes one row of the values given."),
        "SHOW" => ("SHOW INFO", "The deployment's version, build date and hash."),
        "WHERE" => ("WHERE condition", "Keeps the rows for which the condition is true."),
        "EVAL" => (
            "EVAL [column =] expression [, ...]",
            "Adds columns computed from expressions; a name used again replaces its column.",
        ),
        "STATS" => (
            "STATS [column =] aggregation [WHERE condition] [, ...] [BY [column =] grouping [, ...]]",
            "Groups rows and computes aggregations; only the aggregations and groupings remain.",
        ),
        "INLINESTATS" | "INLINE" => (
            "INLINE STATS [column =] aggregation [, ...] [BY grouping [, ...]]",
            "Computes aggregations and adds them to every row of its group, keeping the rows.",
        ),
        "KEEP" => (
            "KEEP column [, ...]",
            "Keeps only the columns named, in that order; `*` matches any part of a name.",
        ),
        "DROP" => (
            "DROP column [, ...]",
            "Removes the columns named; `*` matches any part of a name.",
        ),
        "RENAME" => ("RENAME old AS new [, ...]", "Renames columns."),
        "SORT" => (
            "SORT column [ASC | DESC] [NULLS FIRST | NULLS LAST] [, ...]",
            "Sorts the rows.",
        ),
        "LIMIT" => ("LIMIT max_rows", "Keeps at most this many rows."),
        "DISSECT" => (
            "DISSECT input \"pattern\" [APPEND_SEPARATOR = \"separator\"]",
            "Extracts columns from a string by delimiters, such as `%{date} %{msg}`.",
        ),
        "GROK" => (
            "GROK input \"pattern\"",
            "Extracts columns from a string with grok patterns, such as `%{IP:client}`.",
        ),
        "MV_EXPAND" => (
            "MV_EXPAND column",
            "Turns a column of several values into one row per value.",
        ),
        "ENRICH" => (
            "ENRICH policy [ON match_field] [WITH [new =] field, ...]",
            "Adds columns from an enrich policy's index, matched on a field.",
        ),
        "LOOKUP" => (
            "LOOKUP JOIN lookup_index ON field [, ...]",
            "Adds the columns of the rows of a lookup index that match on the fields given.",
        ),
        "SAMPLE" => (
            "SAMPLE probability",
            "Keeps each row with the probability given (0 to 1).",
        ),
        "CHANGE_POINT" => (
            "CHANGE_POINT value [ON key] [AS type_name, pvalue_name]",
            "Finds where a metric changes along a key, adding the change's type and p-value.",
        ),
        _ => return None,
    })
}

/// Metadata fields `FROM ... METADATA` may add.
const METADATA: &[&str] = &[
    "_id",
    "_ignored",
    "_index",
    "_index_mode",
    "_score",
    "_source",
    "_version",
];

/// Types a value can be cast to with `::`.
const TYPES: &[&str] = &[
    "boolean",
    "cartesian_point",
    "cartesian_shape",
    "date_nanos",
    "date_period",
    "datetime",
    "double",
    "geo_point",
    "geo_shape",
    "integer",
    "ip",
    "keyword",
    "long",
    "text",
    "time_duration",
    "unsigned_long",
    "version",
];

/// Units an interval such as `1 day` is written in.
const TIME_UNITS: &[&str] = &[
    "millisecond",
    "milliseconds",
    "ms",
    "second",
    "seconds",
    "sec",
    "s",
    "minute",
    "minutes",
    "min",
    "hour",
    "hours",
    "h",
    "day",
    "days",
    "d",
    "week",
    "weeks",
    "w",
    "month",
    "months",
    "mo",
    "quarter",
    "quarters",
    "q",
    "year",
    "years",
    "yr",
    "y",
];

/// Functions that aggregate, offered first after STATS.
const AGGREGATIONS: &[&str] = &[
    "AVG",
    "COUNT",
    "COUNT_DISTINCT",
    "MAX",
    "MEDIAN",
    "MEDIAN_ABSOLUTE_DEVIATION",
    "MIN",
    "PERCENTILE",
    "ST_CENTROID_AGG",
    "ST_EXTENT_AGG",
    "STD_DEV",
    "SUM",
    "TOP",
    "VALUES",
    "WEIGHTED_AVG",
    "BUCKET",
    "CATEGORIZE",
];

/// ES|QL's functions. `TEXT_EMBEDDING`, which the guard refuses, is left
/// out.
pub static FUNCTIONS: &[Function] = &[
    // Aggregations and grouping.
    function("AVG", "number", "double", "The average of a numeric column."),
    function(
        "COUNT",
        "[field]",
        "long",
        "How many values there are; `COUNT(*)` counts rows.",
    ),
    function(
        "COUNT_DISTINCT",
        "field, [precision]",
        "long",
        "About how many distinct values there are (HyperLogLog++).",
    ),
    function("MAX", "field", "", "The largest value."),
    function(
        "MEDIAN",
        "number",
        "double",
        "The value half of the values are above (about).",
    ),
    function(
        "MEDIAN_ABSOLUTE_DEVIATION",
        "number",
        "double",
        "The median of each value's distance from the median.",
    ),
    function("MIN", "field", "", "The smallest value."),
    function(
        "PERCENTILE",
        "number, percentile",
        "double",
        "The value below which `percentile` percent of the values fall (about).",
    ),
    function("ST_CENTROID_AGG", "field", "geo_point", "The centroid of the points."),
    function(
        "ST_EXTENT_AGG",
        "field",
        "geo_shape",
        "The box that holds every geometry.",
    ),
    function(
        "STD_DEV",
        "number",
        "double",
        "The standard deviation of a numeric column.",
    ),
    function("SUM", "number", "", "The sum of a numeric column."),
    function(
        "TOP",
        "field, limit, order",
        "",
        "The top `limit` values, in `\"asc\"` or `\"desc\"` order.",
    ),
    function(
        "VALUES",
        "field",
        "",
        "Every distinct value, as a multivalue (in no set order).",
    ),
    function(
        "WEIGHTED_AVG",
        "number, weight",
        "double",
        "The average weighted by another column.",
    ),
    function(
        "BUCKET",
        "field, buckets, [from], [to]",
        "",
        "Groups values into buckets: a span such as `1 hour`, or a count of buckets between `from` and `to`.",
    ),
    function(
        "CATEGORIZE",
        "field",
        "keyword",
        "Groups text messages into categories of similar format.",
    ),
    // Conditionals.
    function(
        "CASE",
        "condition, value, ..., [else]",
        "",
        "The value after the first true condition, else the last value.",
    ),
    function("COALESCE", "first, rest...", "", "The first argument that is not null."),
    function("GREATEST", "first, rest...", "", "The largest of the arguments."),
    function("LEAST", "first, rest...", "", "The smallest of the arguments."),
    // Dates.
    function(
        "DATE_DIFF",
        "unit, startTimestamp, endTimestamp",
        "integer",
        "The difference between two dates in a unit such as `\"day\"`.",
    ),
    function(
        "DATE_EXTRACT",
        "datePart, date",
        "long",
        "A part of a date, such as `\"year\"` or `\"hour_of_day\"`.",
    ),
    function(
        "DATE_FORMAT",
        "[dateFormat], date",
        "keyword",
        "A date as text in a format such as `\"yyyy-MM-dd\"`.",
    ),
    function(
        "DATE_PARSE",
        "[datePattern], dateString",
        "datetime",
        "Text read as a date with a pattern.",
    ),
    function(
        "DATE_TRUNC",
        "interval, date",
        "datetime",
        "A date rounded down to an interval such as `1 hour`.",
    ),
    function("NOW", "", "datetime", "The current date and time."),
    // IP addresses.
    function(
        "CIDR_MATCH",
        "ip, blockX...",
        "boolean",
        "Whether the address is in any of the CIDR blocks.",
    ),
    function(
        "IP_PREFIX",
        "ip, prefixLengthV4, prefixLengthV6",
        "ip",
        "The address truncated to a prefix length.",
    ),
    // Mathematics.
    function("ABS", "number", "", "The absolute value."),
    function("ACOS", "number", "double", "The arccosine, in radians."),
    function("ASIN", "number", "double", "The arcsine, in radians."),
    function("ATAN", "number", "double", "The arctangent, in radians."),
    function(
        "ATAN2",
        "y_coordinate, x_coordinate",
        "double",
        "The angle of the point (x, y) from the origin, in radians.",
    ),
    function("CBRT", "number", "double", "The cube root."),
    function("CEIL", "number", "", "The number rounded up to an integer."),
    function("COS", "angle", "double", "The cosine of an angle in radians."),
    function("COSH", "number", "double", "The hyperbolic cosine."),
    function("E", "", "double", "Euler's number."),
    function("EXP", "number", "double", "e to the power of the number."),
    function("FLOOR", "number", "", "The number rounded down to an integer."),
    function("HYPOT", "number1, number2", "double", "The hypotenuse of two numbers."),
    function(
        "LOG",
        "[base], number",
        "double",
        "The logarithm, natural without a base.",
    ),
    function("LOG10", "number", "double", "The base-10 logarithm."),
    function(
        "PI",
        "",
        "double",
        "The ratio of a circle's circumference to its diameter.",
    ),
    function("POW", "base, exponent", "double", "`base` to the power of `exponent`."),
    function(
        "ROUND",
        "number, [decimals]",
        "",
        "The number rounded to a number of decimals (0 by default).",
    ),
    function("SIGNUM", "number", "double", "-1, 0 or 1 by the number's sign."),
    function("SIN", "angle", "double", "The sine of an angle in radians."),
    function("SINH", "number", "double", "The hyperbolic sine."),
    function("SQRT", "number", "double", "The square root."),
    function("TAN", "angle", "double", "The tangent of an angle in radians."),
    function("TANH", "number", "double", "The hyperbolic tangent."),
    function(
        "TAU",
        "",
        "double",
        "The ratio of a circle's circumference to its radius.",
    ),
    // Full-text search.
    function("KQL", "query", "boolean", "Whether a row matches a KQL query string."),
    function(
        "MATCH",
        "field, query, [options]",
        "boolean",
        "Whether the field matches a full-text query.",
    ),
    function(
        "MATCH_PHRASE",
        "field, query, [options]",
        "boolean",
        "Whether the field matches a phrase.",
    ),
    function(
        "QSTR",
        "query, [options]",
        "boolean",
        "Whether a row matches a Lucene query string.",
    ),
    // Geometry.
    function(
        "ST_CONTAINS",
        "geomA, geomB",
        "boolean",
        "Whether the first geometry contains the second.",
    ),
    function(
        "ST_DISJOINT",
        "geomA, geomB",
        "boolean",
        "Whether two geometries do not touch.",
    ),
    function(
        "ST_DISTANCE",
        "geomA, geomB",
        "double",
        "The distance between two points.",
    ),
    function("ST_ENVELOPE", "geometry", "", "The box around a geometry."),
    function(
        "ST_INTERSECTS",
        "geomA, geomB",
        "boolean",
        "Whether two geometries touch or overlap.",
    ),
    function(
        "ST_WITHIN",
        "geomA, geomB",
        "boolean",
        "Whether the first geometry is within the second.",
    ),
    function("ST_X", "point", "double", "A point's x (longitude)."),
    function("ST_Y", "point", "double", "A point's y (latitude)."),
    function("ST_XMAX", "point", "double", "The largest x of a geometry."),
    function("ST_XMIN", "point", "double", "The smallest x of a geometry."),
    function("ST_YMAX", "point", "double", "The largest y of a geometry."),
    function("ST_YMIN", "point", "double", "The smallest y of a geometry."),
    // Strings.
    function("BIT_LENGTH", "string", "integer", "The length of a string in bits."),
    function("BYTE_LENGTH", "string", "integer", "The length of a string in bytes."),
    function(
        "CONCAT",
        "string1, string2...",
        "keyword",
        "The strings joined together.",
    ),
    function(
        "ENDS_WITH",
        "str, suffix",
        "boolean",
        "Whether the string ends with the suffix.",
    ),
    function("FROM_BASE64", "string", "keyword", "A base64 string decoded."),
    function(
        "HASH",
        "algorithm, input",
        "keyword",
        "A hash of the input, such as `\"sha256\"`.",
    ),
    function("LEFT", "string, length", "keyword", "The first characters of a string."),
    function("LENGTH", "string", "integer", "The length of a string in characters."),
    function(
        "LOCATE",
        "string, substring, [start]",
        "integer",
        "Where the substring is in the string, from 1; 0 when it is not.",
    ),
    function("LTRIM", "string", "", "The string without leading whitespace."),
    function("MD5", "input", "keyword", "The MD5 hash of the input."),
    function(
        "REPEAT",
        "string, number",
        "keyword",
        "The string repeated a number of times.",
    ),
    function(
        "REPLACE",
        "string, regex, newString",
        "keyword",
        "The string with every match of the regex replaced.",
    ),
    function("REVERSE", "str", "", "The string backwards."),
    function("RIGHT", "string, length", "keyword", "The last characters of a string."),
    function("RTRIM", "string", "", "The string without trailing whitespace."),
    function("SHA1", "input", "keyword", "The SHA-1 hash of the input."),
    function("SHA256", "input", "keyword", "The SHA-256 hash of the input."),
    function("SPACE", "number", "keyword", "A string of that many spaces."),
    function(
        "SPLIT",
        "string, delim",
        "keyword",
        "The string split into several values at a delimiter.",
    ),
    function(
        "STARTS_WITH",
        "str, prefix",
        "boolean",
        "Whether the string starts with the prefix.",
    ),
    function(
        "SUBSTRING",
        "string, start, [length]",
        "keyword",
        "Part of a string, from `start` (1 is the first character).",
    ),
    function("TO_BASE64", "string", "keyword", "A string encoded in base64."),
    function("TO_LOWER", "str", "", "The string in lower case."),
    function("TO_UPPER", "str", "", "The string in upper case."),
    function(
        "TRIM",
        "string",
        "",
        "The string without leading and trailing whitespace.",
    ),
    // Type conversion.
    function("TO_BOOLEAN", "field", "boolean", "The value as a boolean."),
    function(
        "TO_CARTESIANPOINT",
        "field",
        "cartesian_point",
        "The value as a cartesian point.",
    ),
    function(
        "TO_CARTESIANSHAPE",
        "field",
        "cartesian_shape",
        "The value as a cartesian shape.",
    ),
    function("TO_DATEPERIOD", "field", "date_period", "The value as a date period."),
    function("TO_DATETIME", "field", "datetime", "The value as a date."),
    function(
        "TO_DATE_NANOS",
        "field",
        "date_nanos",
        "The value as a date with nanoseconds.",
    ),
    function("TO_DEGREES", "number", "double", "Radians as degrees."),
    function("TO_DOUBLE", "field", "double", "The value as a double."),
    function("TO_GEOPOINT", "field", "geo_point", "The value as a geo point."),
    function("TO_GEOSHAPE", "field", "geo_shape", "The value as a geo shape."),
    function("TO_INTEGER", "field", "integer", "The value as an integer."),
    function("TO_IP", "field", "ip", "The value as an IP address."),
    function("TO_LONG", "field", "long", "The value as a long."),
    function("TO_RADIANS", "number", "double", "Degrees as radians."),
    function("TO_STRING", "field", "keyword", "The value as a string."),
    function(
        "TO_TIMEDURATION",
        "field",
        "time_duration",
        "The value as a time duration.",
    ),
    function(
        "TO_UNSIGNED_LONG",
        "field",
        "unsigned_long",
        "The value as an unsigned long.",
    ),
    function("TO_VERSION", "field", "version", "The value as a version."),
    // Multivalues.
    function("MV_APPEND", "field1, field2", "", "The values of two columns together."),
    function("MV_AVG", "number", "double", "The average of a multivalue."),
    function(
        "MV_CONCAT",
        "string, delim",
        "keyword",
        "A multivalue's strings joined with a delimiter.",
    ),
    function("MV_COUNT", "field", "integer", "How many values a multivalue has."),
    function("MV_DEDUPE", "field", "", "A multivalue without duplicates."),
    function("MV_FIRST", "field", "", "A multivalue's first value."),
    function("MV_LAST", "field", "", "A multivalue's last value."),
    function("MV_MAX", "field", "", "A multivalue's largest value."),
    function("MV_MEDIAN", "number", "", "A multivalue's median."),
    function(
        "MV_MEDIAN_ABSOLUTE_DEVIATION",
        "number",
        "",
        "A multivalue's median absolute deviation.",
    ),
    function("MV_MIN", "field", "", "A multivalue's smallest value."),
    function(
        "MV_PERCENTILE",
        "number, percentile",
        "",
        "A percentile of a multivalue.",
    ),
    function(
        "MV_PSERIES_WEIGHTED_SUM",
        "number, p",
        "double",
        "A multivalue's sum weighted as a p-series.",
    ),
    function(
        "MV_SLICE",
        "field, start, [end]",
        "",
        "Part of a multivalue by position.",
    ),
    function(
        "MV_SORT",
        "field, [order]",
        "",
        "A multivalue sorted, `\"ASC\"` or `\"DESC\"`.",
    ),
    function("MV_SUM", "number", "", "The sum of a multivalue."),
    function(
        "MV_ZIP",
        "string1, string2, [delim]",
        "keyword",
        "Two multivalues joined pairwise.",
    ),
];

pub static ESQL_KINDS: KindTable = KindTable {
    tokens: &[
        (COMMAND, TokenType::Keyword),
        (KEYWORD, TokenType::Keyword),
        (OPTION, TokenType::Keyword),
        (FUNCTION, TokenType::Function),
        (FIELD, TokenType::Property),
        (COLLECTION, TokenType::Class),
        (NAME, TokenType::Namespace),
        (TYPE, TokenType::Type),
        (PARAMETER, TokenType::Parameter),
        (CONSTANT, TokenType::Keyword),
        (OPERATOR, TokenType::Operator),
        (PIPE, TokenType::Operator),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::BLOCK_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, ARGUMENTS, ARRAY],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

/// What the lexer expects next, so a `FROM`'s sources lex as names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    /// A command's name: at the start, and after a `|`.
    Command,
    /// A source of `FROM` or `TS`.
    Source,
    /// After a source: a comma, `METADATA` or the end of the command.
    AfterSource,
    /// The name after `ENRICH` or `LOOKUP JOIN`.
    Name,
    Other,
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '@'
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '@' || c == '*'
}

fn is_source_char(rest: &str) -> bool {
    let c = rest.chars().next().unwrap_or(' ');
    !(c.is_whitespace() || matches!(c, ',' | '|' | '"' | '`' | '(' | ')' | '[' | ']' | '='))
        && !rest.starts_with("//")
        && !rest.starts_with("/*")
}

fn lex(text: &str) -> Vec<Lexeme> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut expect = Expect::Command;
    let mut depth = 0usize;
    let mut after_lookup = false;
    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let (kind, len) = if matches!(c, ' ' | '\t' | '\n' | '\r') {
            (
                SyntaxKind::WHITESPACE,
                rest.find(|c| !matches!(c, ' ' | '\t' | '\n' | '\r'))
                    .unwrap_or(rest.len()),
            )
        } else if rest.starts_with("//") {
            (SyntaxKind::LINE_COMMENT, rest.find(['\n', '\r']).unwrap_or(rest.len()))
        } else if let Some(body) = rest.strip_prefix("/*") {
            match body.find("*/") {
                Some(at) => (SyntaxKind::BLOCK_COMMENT, at + 4),
                None => (SyntaxKind::UNTERMINATED, rest.len()),
            }
        } else if let Some(body) = rest.strip_prefix("\"\"\"") {
            match body.find("\"\"\"") {
                Some(at) => {
                    let mut end = 3 + at + 3;
                    for _ in 0..2 {
                        if rest[end..].starts_with('"') {
                            end += 1;
                        }
                    }
                    (SyntaxKind::STRING, end)
                }
                None => (SyntaxKind::UNTERMINATED, rest.len()),
            }
        } else if c == '"' {
            string(rest)
        } else if c == '`' {
            let mut j = 1;
            let mut closed = false;
            while j < rest.len() {
                if rest[j..].starts_with("``") {
                    j += 2;
                } else if rest[j..].starts_with('`') {
                    j += 1;
                    closed = true;
                    break;
                } else {
                    j += rest[j..].chars().next().map_or(1, char::len_utf8);
                }
            }
            let kind = if closed {
                SyntaxKind::QUOTED_NAME
            } else {
                SyntaxKind::UNTERMINATED
            };
            (kind, j)
        } else if matches!(expect, Expect::Source | Expect::Name) && is_source_char(rest) {
            let mut j = 0;
            while j < rest.len() && is_source_char(&rest[j..]) {
                j += rest[j..].chars().next().map_or(1, char::len_utf8);
            }
            (SOURCE, j)
        } else if c.is_ascii_digit() {
            (SyntaxKind::NUMBER, number(rest))
        } else if is_ident_start(c) || (c == '*' && rest[1..].starts_with(is_ident_char)) {
            (SyntaxKind::WORD, identifier(rest))
        } else if c == '?' {
            let mut j = 1;
            if rest[1..].starts_with('?') {
                j = 2;
            }
            j += rest[j..].find(|c: char| !is_ident_char(c)).unwrap_or(rest.len() - j);
            (PARAMETER, j)
        } else if c == '|' {
            (PIPE, 1)
        } else if c == ',' {
            (COMMA, 1)
        } else if c == '(' || c == '[' {
            (SyntaxKind::OPEN_BRACKET, 1)
        } else if c == ')' || c == ']' {
            (SyntaxKind::CLOSE_BRACKET, 1)
        } else if ["==", "!=", "<=", ">=", "::", "=~"]
            .iter()
            .any(|op| rest.starts_with(op))
        {
            (SyntaxKind::PUNCT, 2)
        } else if c == '=' {
            (ASSIGN, 1)
        } else {
            (SyntaxKind::PUNCT, c.len_utf8())
        };
        // What comes next, from this token.
        if !kind.is_trivia() {
            let word = &rest[..len];
            match kind {
                SyntaxKind::OPEN_BRACKET => depth += 1,
                SyntaxKind::CLOSE_BRACKET => depth = depth.saturating_sub(1),
                _ => {}
            }
            let was_lookup = std::mem::replace(&mut after_lookup, false);
            expect = match (expect, kind) {
                (_, PIPE) if depth == 0 => Expect::Command,
                (Expect::Command, SyntaxKind::WORD) => match word.to_ascii_uppercase().as_str() {
                    "FROM" | "TS" | "METRICS" => Expect::Source,
                    "ENRICH" => Expect::Name,
                    "LOOKUP" => {
                        after_lookup = true;
                        Expect::Other
                    }
                    _ => Expect::Other,
                },
                (Expect::Other, SyntaxKind::WORD) if was_lookup && word.eq_ignore_ascii_case("JOIN") => Expect::Name,
                (Expect::Source, SOURCE | SyntaxKind::STRING) => Expect::AfterSource,
                (Expect::AfterSource, COMMA) => Expect::Source,
                (Expect::Command | Expect::Source | Expect::AfterSource | Expect::Name, _) => Expect::Other,
                (other, _) => other,
            };
        }
        out.push(Lexeme { kind, len });
        i += len;
    }
    out
}

/// A double-quoted string with backslash escapes, which never spans lines.
fn string(rest: &str) -> (SyntaxKind, usize) {
    let bytes = rest.as_bytes();
    let mut j = 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b'"' => return (SyntaxKind::STRING, j + 1),
            b'\n' | b'\r' => return (SyntaxKind::UNTERMINATED, j),
            _ => j += 1,
        }
    }
    let mut end = bytes.len().min(j);
    while !rest.is_char_boundary(end) {
        end -= 1;
    }
    (SyntaxKind::UNTERMINATED, end)
}

fn number(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    let mut j = 0;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    if j + 1 < bytes.len() && bytes[j] == b'.' && bytes[j + 1].is_ascii_digit() {
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
    }
    if j < bytes.len() && matches!(bytes[j], b'e' | b'E') {
        let mut k = j + 1;
        if k < bytes.len() && matches!(bytes[k], b'+' | b'-') {
            k += 1;
        }
        if k < bytes.len() && bytes[k].is_ascii_digit() {
            while k < bytes.len() && bytes[k].is_ascii_digit() {
                k += 1;
            }
            j = k;
        }
    }
    j
}

/// A name, dotted parts and `*` patterns included: `host.name`, `host.*`.
fn identifier(rest: &str) -> usize {
    let mut j = 0;
    for (at, c) in rest.char_indices() {
        // A dot joins two parts only when another part follows it.
        if is_ident_char(c) || c == '.' && rest[at + 1..].starts_with(is_ident_char) {
            j = at + 1;
        } else {
            break;
        }
    }
    j
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

fn at_word(p: &Parser<'_>, word: &str) -> bool {
    p.at(SyntaxKind::WORD) && p.current_text().eq_ignore_ascii_case(word)
}

fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lex(text);
    let mut p = Parser::new(text, &lexemes);
    let root = p.start();
    let mut first = true;
    while !p.at_end() {
        if p.at(PIPE) {
            if first {
                p.error("a query starts with FROM, ROW, SHOW or TS");
            }
            p.bump();
            if p.at_end() {
                p.error("expected a command after `|`");
            }
            continue;
        }
        command(&mut p, first);
        first = false;
        if !p.at_end() && !p.at(PIPE) {
            p.recover(&[PIPE], "expected `|` before the next command");
        }
    }
    root.complete(&mut p, SyntaxKind::STATEMENT);
    p.finish()
}

fn command(p: &mut Parser<'_>, first: bool) {
    let m = p.start();
    if !p.at(SyntaxKind::WORD) {
        p.recover(&[PIPE], "expected a command");
        m.complete(p, STAGE);
        return;
    }
    let name = p.current_text().to_ascii_uppercase();
    p.bump_as(COMMAND);
    if first && !SOURCE_COMMANDS.contains(&name.as_str()) && command_doc(&name).is_some() {
        p.error("a query starts with FROM, ROW, SHOW or TS");
    }
    match name.as_str() {
        "FROM" | "TS" | "METRICS" => sources(p),
        "ROW" | "EVAL" => items(p, &[], true),
        "SHOW" => {
            if at_word(p, "INFO") {
                p.bump_as(KEYWORD);
            } else {
                p.error("expected INFO");
            }
        }
        "WHERE" | "LIMIT" | "SAMPLE" => {
            if !expression(p, &[], 0) {
                p.error("expected an expression");
            }
        }
        "STATS" | "INLINESTATS" => stats(p),
        "INLINE" => {
            if at_word(p, "STATS") {
                p.bump_as(COMMAND);
            } else {
                p.error("expected STATS");
            }
            stats(p);
        }
        "KEEP" | "DROP" | "MV_EXPAND" => names(p),
        "RENAME" => renames(p),
        "SORT" => sort(p),
        "DISSECT" | "GROK" => {
            if !expression(p, &[], 0) {
                p.error("expected the column to read");
            }
            if p.at(SyntaxKind::STRING) {
                p.bump();
            } else {
                p.error("expected a pattern in double quotes");
            }
            if at_word(p, "APPEND_SEPARATOR") {
                p.bump_as(OPTION);
                if p.at(ASSIGN) {
                    p.bump_as(OPERATOR);
                }
                if p.at(SyntaxKind::STRING) {
                    p.bump();
                } else {
                    p.error("expected the separator in double quotes");
                }
            }
        }
        "ENRICH" => {
            if p.at(SOURCE) {
                p.bump_as(NAME);
            } else {
                p.error("expected the enrich policy's name");
            }
            if at_word(p, "ON") {
                p.bump_as(KEYWORD);
                names(p);
            }
            if at_word(p, "WITH") {
                p.bump_as(KEYWORD);
                items(p, &[], true);
            }
        }
        "LOOKUP" => {
            if at_word(p, "JOIN") {
                p.bump_as(COMMAND);
            } else {
                p.error("expected JOIN");
            }
            if p.at(SOURCE) {
                p.bump_as(COLLECTION);
            } else {
                p.error("expected the lookup index");
            }
            if at_word(p, "ON") {
                p.bump_as(KEYWORD);
                items(p, &[], false);
            } else {
                p.error("expected ON and the fields to match");
            }
        }
        "CHANGE_POINT" => {
            if !expression(p, &["ON", "AS"], 0) {
                p.error("expected the value to follow");
            }
            if at_word(p, "ON") {
                p.bump_as(KEYWORD);
                expression(p, &["AS"], 0);
            }
            if at_word(p, "AS") {
                p.bump_as(KEYWORD);
                names(p);
            }
        }
        _ => {
            // A command the guard refuses or does not know: its words, as
            // they are, to the next `|`.
            let mut depth = 0usize;
            while !p.at_end() && !(depth == 0 && p.at(PIPE)) {
                match p.current() {
                    SyntaxKind::OPEN_BRACKET => depth += 1,
                    SyntaxKind::CLOSE_BRACKET => depth = depth.saturating_sub(1),
                    _ => {}
                }
                match p.current() {
                    SyntaxKind::WORD | SOURCE => p.bump_as(NAME),
                    ASSIGN | SyntaxKind::PUNCT => p.bump_as(OPERATOR),
                    _ => p.bump(),
                }
            }
        }
    }
    m.complete(p, STAGE);
}

/// The sources of `FROM` or `TS`, then `METADATA` and its fields.
fn sources(p: &mut Parser<'_>) {
    loop {
        if p.at(SOURCE) || p.at(SyntaxKind::STRING) {
            p.bump_as(COLLECTION);
        } else {
            p.error("expected an index, data stream or alias");
            break;
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    if at_word(p, "METADATA") {
        p.bump_as(KEYWORD);
        names(p);
    }
}

/// Column names separated by commas.
fn names(p: &mut Parser<'_>) {
    loop {
        if p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) {
            p.bump_as(FIELD);
        } else if p.at(SyntaxKind::PUNCT) && p.current_text() == "*" {
            p.bump_as(OPERATOR);
        } else {
            p.error("expected a column name");
            return;
        }
        if !p.eat(COMMA) {
            return;
        }
    }
}

/// `[name =] expression` items separated by commas; `required` says the
/// list may not be empty.
fn items(p: &mut Parser<'_>, stop: &[&str], required: bool) {
    let mut any = false;
    loop {
        let assigned = (p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME)) && p.nth(1) == ASSIGN;
        if assigned {
            let m = p.start();
            p.bump_as(FIELD);
            p.bump_as(OPERATOR);
            if !expression(p, stop, 0) {
                p.error("expected an expression after `=`");
            }
            m.complete(p, ASSIGNMENT);
        } else if !expression(p, stop, 0) {
            if required || any {
                p.error("expected an expression");
            }
            return;
        }
        any = true;
        if at_word(p, "WHERE") && stop.contains(&"BY") {
            // A filter of one aggregation: `count(*) WHERE status >= 500`.
            p.bump_as(KEYWORD);
            if !expression(p, stop, 0) {
                p.error("expected a condition after WHERE");
            }
        }
        if !p.eat(COMMA) {
            return;
        }
    }
}

fn stats(p: &mut Parser<'_>) {
    if !at_word(p, "BY") {
        items(p, &["BY"], false);
    }
    if at_word(p, "BY") {
        p.bump_as(KEYWORD);
        items(p, &[], true);
    }
}

/// `old AS new` (or `new = old`) pairs separated by commas.
fn renames(p: &mut Parser<'_>) {
    loop {
        let m = p.start();
        if (p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME)) && p.nth(1) == ASSIGN {
            p.bump_as(FIELD);
            p.bump_as(OPERATOR);
            if p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) {
                p.bump_as(FIELD);
            } else {
                p.error("expected the column to rename");
            }
            m.complete(p, ASSIGNMENT);
        } else {
            if p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) {
                p.bump_as(FIELD);
            } else {
                p.error("expected the column to rename");
                m.abandon(p);
                return;
            }
            if at_word(p, "AS") {
                p.bump_as(KEYWORD);
                if p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) {
                    p.bump_as(FIELD);
                } else {
                    p.error("expected the new name after AS");
                }
            } else {
                p.error("expected AS and the new name");
            }
            m.complete(p, RENAMING);
        }
        if !p.eat(COMMA) {
            return;
        }
    }
}

fn sort(p: &mut Parser<'_>) {
    loop {
        if !expression(p, &["ASC", "DESC", "NULLS"], 0) {
            p.error("expected a column or expression to sort by");
            return;
        }
        if at_word(p, "ASC") || at_word(p, "DESC") {
            p.bump_as(KEYWORD);
        }
        if at_word(p, "NULLS") {
            p.bump_as(KEYWORD);
            if at_word(p, "FIRST") || at_word(p, "LAST") {
                p.bump_as(KEYWORD);
            } else {
                p.error("expected FIRST or LAST");
            }
        }
        if !p.eat(COMMA) {
            return;
        }
    }
}

const WORD_OPERATORS: &[&str] = &["AND", "OR"];
const CONSTANTS: &[&str] = &["NULL", "TRUE", "FALSE"];

/// An expression: operands joined by operators. False when nothing was
/// there to read.
fn expression(p: &mut Parser<'_>, stop: &[&str], depth: usize) -> bool {
    let m = p.start();
    if !operand(p, stop, depth) {
        m.abandon(p);
        return false;
    }
    loop {
        if p.at(SyntaxKind::PUNCT) {
            let op = p.current_text();
            if op == "::" {
                p.bump_as(OPERATOR);
                if p.at(SyntaxKind::WORD) {
                    p.bump_as(TYPE);
                } else {
                    p.error("expected a type after `::`");
                }
                continue;
            }
            if op == "." || op == "?" {
                break;
            }
            p.bump_as(OPERATOR);
            if !operand(p, stop, depth) {
                p.error("expected an expression after the operator");
                break;
            }
        } else if p.at(SyntaxKind::WORD) && WORD_OPERATORS.iter().any(|w| p.current_text().eq_ignore_ascii_case(w)) {
            p.bump_as(KEYWORD);
            if !operand(p, stop, depth) {
                p.error("expected an expression");
                break;
            }
        } else if at_word(p, "NOT") || at_word(p, "IN") || at_word(p, "LIKE") || at_word(p, "RLIKE") {
            if at_word(p, "NOT") {
                p.bump_as(KEYWORD);
            }
            if at_word(p, "IN") {
                p.bump_as(KEYWORD);
                if p.at(SyntaxKind::OPEN_BRACKET) {
                    list(p, depth + 1, SyntaxKind::GROUP);
                } else {
                    p.error("expected `(` and the values IN takes");
                }
            } else if at_word(p, "LIKE") || at_word(p, "RLIKE") {
                p.bump_as(KEYWORD);
                if !operand(p, stop, depth) {
                    p.error("expected a pattern");
                }
            } else {
                p.error("expected IN, LIKE or RLIKE after NOT");
                break;
            }
        } else if at_word(p, "IS") {
            p.bump_as(KEYWORD);
            if at_word(p, "NOT") {
                p.bump_as(KEYWORD);
            }
            if at_word(p, "NULL") {
                p.bump_as(CONSTANT);
            } else {
                p.error("expected NULL");
            }
        } else {
            break;
        }
    }
    m.complete(p, EXPRESSION);
    true
}

fn operand(p: &mut Parser<'_>, stop: &[&str], depth: usize) -> bool {
    // Signs and NOT before an operand.
    while (p.at(SyntaxKind::PUNCT) && matches!(p.current_text(), "-" | "+")) || at_word(p, "NOT") {
        let kind = if p.at(SyntaxKind::PUNCT) { OPERATOR } else { KEYWORD };
        p.bump_as(kind);
    }
    match p.current() {
        SyntaxKind::WORD => {
            let word = p.current_text();
            if stop.iter().any(|s| s.eq_ignore_ascii_case(word))
                || WORD_OPERATORS.iter().any(|s| s.eq_ignore_ascii_case(word))
            {
                return false;
            }
            if CONSTANTS.iter().any(|c| c.eq_ignore_ascii_case(word)) {
                p.bump_as(CONSTANT);
            } else if p.nth(1) == SyntaxKind::OPEN_BRACKET {
                call(p, depth);
            } else {
                p.bump_as(FIELD);
            }
        }
        SyntaxKind::QUOTED_NAME => p.bump_as(FIELD),
        SyntaxKind::NUMBER => {
            p.bump();
            // An interval: `1 day`.
            if p.at(SyntaxKind::WORD) && TIME_UNITS.iter().any(|u| u.eq_ignore_ascii_case(p.current_text())) {
                p.bump_as(KEYWORD);
            }
        }
        SyntaxKind::STRING | SyntaxKind::UNTERMINATED | PARAMETER => p.bump(),
        SyntaxKind::OPEN_BRACKET if p.current_text() == "(" => {
            if depth >= MAX_DEPTH {
                flat(p);
            } else {
                list(p, depth + 1, SyntaxKind::GROUP);
            }
        }
        SyntaxKind::OPEN_BRACKET => {
            if depth >= MAX_DEPTH {
                flat(p);
            } else {
                list(p, depth + 1, ARRAY);
            }
        }
        SyntaxKind::PUNCT if p.current_text() == "*" => p.bump_as(OPERATOR),
        _ => return false,
    }
    true
}

fn call(p: &mut Parser<'_>, depth: usize) {
    let m = p.start();
    p.bump_as(FUNCTION);
    if depth >= MAX_DEPTH {
        flat(p);
    } else {
        list(p, depth + 1, ARGUMENTS);
    }
    m.complete(p, CALL);
}

/// A bracketed list of expressions: arguments, a group or an array.
fn list(p: &mut Parser<'_>, depth: usize, kind: SyntaxKind) {
    let m = p.start();
    let close = if p.current_text() == "[" { "]" } else { ")" };
    p.bump();
    loop {
        if p.at_end() || p.at(PIPE) || p.at(SyntaxKind::CLOSE_BRACKET) {
            break;
        }
        if p.eat(COMMA) {
            continue;
        }
        if !expression(p, &[], depth) {
            p.err_and_bump("unexpected text in a list");
        }
    }
    if p.at(SyntaxKind::CLOSE_BRACKET) && p.current_text() == close {
        p.bump();
    } else {
        p.error(format!("expected `{close}`"));
    }
    m.complete(p, kind);
}

/// Brackets past the nesting cap: their tokens, flat, to the matching
/// close.
fn flat(p: &mut Parser<'_>) {
    let mut depth = 0usize;
    while !p.at_end() && !p.at(PIPE) {
        match p.current() {
            SyntaxKind::OPEN_BRACKET => depth += 1,
            SyntaxKind::CLOSE_BRACKET => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    p.bump();
                    return;
                }
            }
            _ => {}
        }
        p.bump();
    }
}

// ---------------------------------------------------------------------------
// Columns along the pipeline
// ---------------------------------------------------------------------------

/// A column the query made, or a catalog field as a list of columns
/// shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Column {
    name: String,
    /// Its type, from the catalog, or what made it.
    detail: String,
}

/// The fields one `FROM` or `LOOKUP JOIN` source brings, and what the
/// commands since have done to them.
#[derive(Debug, Clone)]
struct SourceFields {
    /// The source as the query names it.
    name: String,
    fields: Arc<NameIndex>,
    /// The patterns of each `KEEP` since: a field stays when one pattern
    /// of every `KEEP` matches it.
    kept: Vec<Vec<String>>,
    /// The names and patterns dropped or renamed away since.
    gone: Vec<String>,
}

impl SourceFields {
    /// The field called `name`, if the commands left it.
    fn get(&self, name: &str) -> Option<&CatalogNode> {
        self.fields.get(name).filter(|_| self.left(name))
    }

    fn left(&self, name: &str) -> bool {
        self.kept.iter().all(|patterns| patterns.iter().any(|p| glob(p, name)))
            && !self.gone.iter().any(|p| glob(p, name))
    }
}

/// The columns at one point of a pipeline: the fields its sources bring,
/// as the commands since left them, and the columns the commands made.
/// The fields stay in the catalog's listings, shared rather than copied,
/// so a statement over an index of thousands of fields costs no more than
/// the names it uses.
#[derive(Debug, Clone, Default)]
struct Columns {
    sources: Vec<SourceFields>,
    made: Vec<Column>,
}

impl Columns {
    fn has(&self, name: &str) -> bool {
        self.made.iter().any(|c| c.name == name) || self.sources.iter().any(|s| s.get(name).is_some())
    }

    /// What the column called `name` is.
    fn detail(&self, name: &str) -> Option<String> {
        if let Some(column) = self.made.iter().find(|c| c.name == name) {
            return Some(column.detail.clone());
        }
        self.sources
            .iter()
            .find_map(|s| s.get(name).map(|node| field_detail(node, &s.name)))
    }

    /// Every column: the sources' fields, then the columns made.
    fn list(&self) -> Vec<Column> {
        let mut out: Vec<Column> = Vec::new();
        let mut seen: HashSet<&str> = self.made.iter().map(|c| c.name.as_str()).collect();
        for source in &self.sources {
            for node in source.fields.nodes() {
                if source.left(&node.name) && seen.insert(&node.name) {
                    out.push(Column {
                        name: node.name.clone(),
                        detail: field_detail(node, &source.name),
                    });
                }
            }
        }
        out.extend(self.made.iter().cloned());
        out
    }

    /// Add a column, in place of any of the same name.
    fn add(&mut self, column: Column) {
        self.made.retain(|c| c.name != column.name);
        self.made.push(column);
    }

    /// Take away the columns `patterns` match.
    fn remove(&mut self, patterns: &[String]) {
        self.made.retain(|c| !patterns.iter().any(|p| glob(p, &c.name)));
        for source in &mut self.sources {
            source.gone.extend(patterns.iter().cloned());
        }
    }

    /// Keep only the columns `patterns` match, the made ones in the order
    /// of the patterns.
    fn keep(&mut self, patterns: &[String]) {
        let mut kept: Vec<Column> = Vec::new();
        for pattern in patterns {
            for column in &self.made {
                if glob(pattern, &column.name) && !kept.iter().any(|k| k.name == column.name) {
                    kept.push(column.clone());
                }
            }
        }
        self.made = kept;
        for source in &mut self.sources {
            source.kept.push(patterns.to_vec());
        }
    }

    fn clear(&mut self) {
        self.sources.clear();
        self.made.clear();
    }
}

/// A catalog field's detail: its type, and the source it comes from.
fn field_detail(node: &CatalogNode, source: &str) -> String {
    format!("{} (`{source}`)", toolkit::node_detail(node))
}

/// One command, as the walk saw it.
#[derive(Debug, Clone)]
struct StageInfo {
    /// In the document.
    range: Range<usize>,
    command: String,
    /// The columns there are when the command starts.
    before: Columns,
}

#[derive(Debug, Default)]
struct Walk {
    stages: Vec<StageInfo>,
    /// Names the query defines (scope above 0), and the catalog's columns
    /// it uses (scope 0, which are not renamed).
    bindings: Bindings,
    /// What made each defined name, by binding.
    details: HashMap<usize, String>,
    /// References to names no column has.
    unknown: Vec<(Range<usize>, String)>,
    /// The `FROM` and `LOOKUP JOIN` sources and whether each is cached.
    sources: Vec<(Range<usize>, String, bool)>,
    /// Whether every column is known: the sources' fields are all cached,
    /// or the query makes its own rows.
    known: bool,
}

/// Bindings as the walk makes them: each definition starts a scope of its
/// own, and a reference joins the scope its name has at that point.
#[derive(Default)]
struct Tracker {
    walk: Walk,
    current: HashMap<String, usize>,
    scopes: usize,
}

impl Tracker {
    fn define(&mut self, name: &str, range: Range<usize>, detail: String, columns: &mut Columns) {
        self.scopes += 1;
        self.walk.bindings.add(self.scopes, name, range, true);
        let at = self.walk.bindings.list.len() - 1;
        self.walk.details.insert(at, detail.clone());
        self.current.insert(name.to_string(), self.scopes);
        columns.add(Column {
            name: name.to_string(),
            detail,
        });
    }

    fn refer(&mut self, name: &str, range: Range<usize>, columns: &Columns) {
        if name.contains('*') {
            return;
        }
        match self.current.get(name) {
            Some(&scope) => self.walk.bindings.add(scope, name, range, false),
            None => {
                self.walk.bindings.add(0, name, range.clone(), false);
                if !columns.has(name) {
                    self.walk.unknown.push((range, name.to_string()));
                }
            }
        }
    }

    /// Every column reference in a node.
    fn references(&mut self, node: &Node, start: usize, columns: &Columns) {
        for token in node.tokens(start) {
            if token.item.kind == FIELD {
                self.refer(&field_name(&token.item.text), toolkit::token_range(&token), columns);
            }
        }
    }

    /// `name = expression`: the expression's references first, then the
    /// name.
    fn assignment(&mut self, item: &Node, start: usize, origin: &str, before: &Columns, columns: &mut Columns) {
        let mut target = None;
        for (at, child) in toolkit::children(item, start) {
            match child {
                Element::Token(token) if token.kind == FIELD && target.is_none() => {
                    target = Some((field_name(&token.text), at..at + token.len()));
                }
                Element::Node(node) => self.references(node, at, before),
                _ => {}
            }
        }
        if let Some((name, range)) = target {
            let text = item.text();
            let value = text.split_once('=').map_or("", |(_, v)| v).trim();
            self.define(&name, range, format!("{origin}: `{value}`"), columns);
        }
    }

    /// Add the cached fields of `source` to `columns`.
    fn source(&mut self, range: Range<usize>, name: String, catalog: &mut Catalog<'_>, columns: &mut Columns) {
        let fields = catalog.fields(&name);
        self.walk.sources.push((range, name.clone(), fields.is_some()));
        match fields {
            Some(fields) => columns.sources.push(SourceFields {
                name,
                fields,
                kept: Vec::new(),
                gone: Vec::new(),
            }),
            None => self.walk.known = false,
        }
    }
}

/// The name a field token stands for: unquoted when in backticks.
fn field_name(text: &str) -> String {
    match text.strip_prefix('`') {
        Some(inner) => inner.strip_suffix('`').unwrap_or(inner).replace("``", "`"),
        None => text.to_string(),
    }
}

/// Whether `name` matches a pattern in which `*` stands for any text.
fn glob(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let mut rest = name;
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            match rest.strip_prefix(part) {
                Some(after) => rest = after,
                None => return false,
            }
        } else if i == parts.len() - 1 {
            return rest.ends_with(part);
        } else {
            match rest.find(part) {
                Some(at) => rest = &rest[at + part.len()..],
                None => return false,
            }
        }
    }
    true
}

/// The catalog as walks read it: the indexes, and each source's fields,
/// looked up once. Diagnostics walk every statement of a document, and
/// most of them name the same few indexes.
struct Catalog<'v> {
    view: &'v View,
    fetch: Fetch,
    /// For diagnostics: the list of indexes counts only when it is
    /// complete (`View::complete`), so no index is called unknown against
    /// part of one.
    judging: bool,
    /// The indexes, data streams and aliases: `None` until first wanted,
    /// then `Some(None)` when the catalog has no list of them.
    roots: Option<Option<Arc<NameIndex>>>,
    fields: HashMap<String, Option<Arc<NameIndex>>>,
}

impl<'v> Catalog<'v> {
    /// Read `view`, fetching what is missing as `fetch` allows.
    fn new(view: &'v View, fetch: Fetch) -> Catalog<'v> {
        Catalog {
            view,
            fetch,
            judging: false,
            roots: None,
            fields: HashMap::new(),
        }
    }

    /// Read `view`'s cache alone, to judge names by.
    fn judging(view: &'v View) -> Catalog<'v> {
        Catalog {
            judging: true,
            ..Catalog::new(view, Fetch::Never)
        }
    }

    /// The indexes, data streams and aliases.
    fn roots(&mut self) -> Option<Arc<NameIndex>> {
        let (view, fetch, judging) = (self.view, self.fetch, self.judging);
        self.roots
            .get_or_insert_with(|| {
                let listing = if judging {
                    view.complete(&[])
                } else {
                    view.listing(&[], fetch)
                };
                listing.map(|listing| Arc::new(NameIndex::of(listing)))
            })
            .clone()
    }

    /// The cached fields of a source: an index, data stream or alias by
    /// name, or a pattern matching cached names. `None` when not all are
    /// cached.
    fn fields(&mut self, source: &str) -> Option<Arc<NameIndex>> {
        if let Some(found) = self.fields.get(source) {
            return found.clone();
        }
        let found = self.read_fields(source);
        self.fields.insert(source.to_string(), found.clone());
        found
    }

    fn read_fields(&mut self, source: &str) -> Option<Arc<NameIndex>> {
        let is_column = |n: &CatalogNode| n.kind == NodeKind::Column;
        let pattern = source.contains('*');
        let names: Vec<String> = match self.roots() {
            Some(roots) if pattern => roots
                .nodes()
                .into_iter()
                .filter(|n| glob(source, &n.name))
                .map(|n| n.name.clone())
                .collect(),
            Some(roots) => vec![roots.get(source)?.name.clone()],
            // No list of indexes to look in: the index's own fields, if
            // the connection knows it.
            None if !pattern => {
                let fetch = if self.fetch == Fetch::Never {
                    Fetch::Never
                } else {
                    Fetch::IfRelation
                };
                let listing = self.view.listing(&[source.to_string()], fetch)?;
                return Some(Arc::new(NameIndex::new(vec![listing], is_column)));
            }
            None => return None,
        };
        let mut listings = Vec::new();
        for name in names {
            let path = [name];
            // A pattern's indexes come from the cache only: fetching each
            // of what may be hundreds would not fit a request's wait.
            let listing = if pattern {
                self.view.cached(&path)
            } else {
                self.view.listing(&path, self.fetch)
            };
            listings.push(listing?);
        }
        Some(Arc::new(NameIndex::new(listings, is_column)))
    }
}

/// Follow the columns through a statement's commands.
fn walk(statement_tree: &Node, start: usize, catalog: &mut Catalog<'_>) -> Walk {
    let mut t = Tracker::default();
    let mut columns = Columns::default();
    for (stage_start, element) in toolkit::children(statement_tree, start) {
        let Element::Node(stage) = element else { continue };
        if stage.kind != STAGE {
            continue;
        }
        let tokens = toolkit::significant(stage, stage_start);
        let command = tokens
            .iter()
            .take_while(|t| t.item.kind == COMMAND)
            .map(|t| t.item.text.to_ascii_uppercase())
            .collect::<Vec<_>>()
            .join(" ");
        t.walk.stages.push(StageInfo {
            range: stage_start..stage_start + stage.len(),
            command: command.clone(),
            before: columns.clone(),
        });
        // A keyword token among the stage's direct children, by its text.
        let keyword_at = |word: &str| {
            tokens
                .iter()
                .find(|t| t.item.kind == KEYWORD && t.item.text.eq_ignore_ascii_case(word))
                .map(|t| t.start)
        };
        match command.as_str() {
            "FROM" | "TS" | "METRICS" => {
                columns.clear();
                t.walk.known = true;
                let metadata = keyword_at("METADATA");
                for token in &tokens[1..] {
                    match token.item.kind {
                        COLLECTION => {
                            let name = token.item.text.trim_matches('"').to_string();
                            t.source(toolkit::token_range(token), name, catalog, &mut columns);
                        }
                        FIELD if metadata.is_some_and(|m| m < token.start) => columns.add(Column {
                            name: field_name(&token.item.text),
                            detail: "metadata".into(),
                        }),
                        _ => {}
                    }
                }
            }
            "ROW" => {
                columns.clear();
                t.walk.known = true;
                for (at, child) in toolkit::children(stage, stage_start) {
                    if let Element::Node(item) = child
                        && item.kind == ASSIGNMENT
                    {
                        let before = columns.clone();
                        t.assignment(item, at, "ROW", &before, &mut columns);
                    }
                }
            }
            "SHOW" => {
                t.walk.known = true;
                columns.clear();
                for name in ["version", "date", "hash"] {
                    columns.add(Column {
                        name: name.to_string(),
                        detail: "SHOW INFO".into(),
                    });
                }
            }
            "EVAL" | "ENRICH" => {
                let with = keyword_at("WITH");
                if command == "ENRICH" && with.is_none() {
                    // Every field of the policy's index, which gridpnt
                    // cannot see.
                    t.walk.known = false;
                }
                for (at, child) in toolkit::children(stage, stage_start) {
                    match child {
                        Element::Node(item) if item.kind == ASSIGNMENT => {
                            let before = columns.clone();
                            t.assignment(item, at, &command, &before, &mut columns);
                        }
                        Element::Node(item) if command == "ENRICH" && with.is_some_and(|w| w < at) => {
                            // `WITH field` adds the policy's field as it is.
                            for token in toolkit::significant(item, at) {
                                if token.item.kind == FIELD {
                                    let name = field_name(&token.item.text);
                                    t.define(&name, toolkit::token_range(&token), "ENRICH".into(), &mut columns);
                                }
                            }
                        }
                        Element::Node(item) => t.references(item, at, &columns),
                        Element::Token(token) if token.kind == FIELD => {
                            t.refer(&field_name(&token.text), at..at + token.len(), &columns);
                        }
                        _ => {}
                    }
                }
            }
            "STATS" | "INLINESTATS" | "INLINE STATS" => {
                let before = columns.clone();
                let mut made = Columns::default();
                // The expression after a WHERE filters an aggregation.
                let mut filter = false;
                for (at, child) in toolkit::children(stage, stage_start) {
                    match child {
                        Element::Token(token) if token.kind == KEYWORD => {
                            filter = token.text.eq_ignore_ascii_case("WHERE");
                        }
                        Element::Node(item) if item.kind == ASSIGNMENT => {
                            t.assignment(item, at, "STATS", &before, &mut made);
                        }
                        Element::Node(item) if item.kind == EXPRESSION => {
                            t.references(item, at, &before);
                            if std::mem::take(&mut filter) {
                                continue;
                            }
                            // A grouping by a column keeps its name;
                            // anything else is named by its text.
                            let name = field_name(item.text().trim());
                            let detail = before.detail(&name).unwrap_or_else(|| "STATS".to_string());
                            made.add(Column { name, detail });
                        }
                        _ => {}
                    }
                }
                if command == "STATS" {
                    columns = made;
                } else {
                    for column in made.made {
                        columns.add(column);
                    }
                }
            }
            "KEEP" | "DROP" => {
                let patterns: Vec<(String, Range<usize>)> = tokens[1..]
                    .iter()
                    .filter(|t| t.item.kind == FIELD || &*t.item.text == "*")
                    .map(|t| (field_name(&t.item.text), toolkit::token_range(t)))
                    .collect();
                for (pattern, range) in &patterns {
                    t.refer(pattern, range.clone(), &columns);
                }
                let patterns: Vec<String> = patterns.into_iter().map(|(pattern, _)| pattern).collect();
                if command == "KEEP" {
                    columns.keep(&patterns);
                } else {
                    columns.remove(&patterns);
                }
            }
            "RENAME" => {
                for (at, child) in toolkit::children(stage, stage_start) {
                    let Element::Node(item) = child else { continue };
                    let fields: Vec<_> = toolkit::significant(item, at)
                        .into_iter()
                        .filter(|t| t.item.kind == FIELD)
                        .collect();
                    let (old, new) = match (item.kind, fields.as_slice()) {
                        (RENAMING, [old, new]) | (ASSIGNMENT, [new, old]) => (old, new),
                        (_, [old]) => {
                            t.refer(&field_name(&old.item.text), toolkit::token_range(old), &columns);
                            continue;
                        }
                        _ => continue,
                    };
                    let old_name = field_name(&old.item.text);
                    t.refer(&old_name, toolkit::token_range(old), &columns);
                    let detail = columns.detail(&old_name).unwrap_or_else(|| "RENAME".to_string());
                    columns.remove(std::slice::from_ref(&old_name));
                    t.define(
                        &field_name(&new.item.text),
                        toolkit::token_range(new),
                        detail,
                        &mut columns,
                    );
                }
            }
            "DISSECT" | "GROK" => {
                for (at, child) in toolkit::children(stage, stage_start) {
                    match child {
                        Element::Node(item) => t.references(item, at, &columns),
                        Element::Token(token) if token.kind == SyntaxKind::STRING => {
                            for (name, range) in pattern_names(&token.text, &command) {
                                let range = at + range.start..at + range.end;
                                t.define(&name, range, command.clone(), &mut columns);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "LOOKUP JOIN" => {
                for token in &tokens {
                    if token.item.kind == COLLECTION {
                        let name = token.item.text.to_string();
                        t.source(toolkit::token_range(token), name, catalog, &mut columns);
                    }
                }
                for (at, child) in toolkit::children(stage, stage_start) {
                    if let Element::Node(item) = child {
                        t.references(item, at, &columns);
                    }
                }
            }
            "CHANGE_POINT" => {
                let named = keyword_at("AS");
                for (at, child) in toolkit::children(stage, stage_start) {
                    match child {
                        Element::Node(item) => t.references(item, at, &columns),
                        Element::Token(token) if token.kind == FIELD && named.is_some_and(|a| a < at) => {
                            let name = field_name(&token.text);
                            t.define(&name, at..at + token.len(), "CHANGE_POINT".into(), &mut columns);
                        }
                        _ => {}
                    }
                }
                if named.is_none() {
                    for name in ["type", "pvalue"] {
                        columns.add(Column {
                            name: name.into(),
                            detail: "CHANGE_POINT".into(),
                        });
                    }
                }
            }
            _ => {
                for (at, child) in toolkit::children(stage, stage_start) {
                    match child {
                        Element::Node(item) => t.references(item, at, &columns),
                        Element::Token(token) if token.kind == FIELD => {
                            t.refer(&field_name(&token.text), at..at + token.len(), &columns);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    // The catalog's columns are not the query's to rename.
    for binding in &mut t.walk.bindings.list {
        if binding.scope == 0 {
            binding.renamable = false;
        }
    }
    t.walk
}

/// The columns a `DISSECT` or `GROK` pattern names, with where each name
/// is inside the string token.
fn pattern_names(string: &str, command: &str) -> Vec<(String, Range<usize>)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(open) = string[from..].find("%{") {
        let body_start = from + open + 2;
        let Some(close) = string[body_start..].find('}') else {
            break;
        };
        let body = &string[body_start..body_start + close];
        let (name, offset) = if command == "GROK" {
            // %{SYNTAX:name[:type]}
            match body.split(':').nth(1) {
                Some(name) => (name, body.find(':').map_or(0, |c| c + 1)),
                None => ("", 0),
            }
        } else {
            // %{name}, %{?skipped}, %{+appended}, %{name->}
            let trimmed = body.trim_start_matches(['+', '&']);
            if trimmed.starts_with('?') || trimmed.is_empty() {
                ("", 0)
            } else {
                let name = trimmed.split(['-', '/']).next().unwrap_or("");
                (name, body.len() - trimmed.len())
            }
        };
        if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '@'))
        {
            let at = body_start + offset;
            out.push((name.to_string(), at..at + name.len()));
        }
        from = body_start + close + 1;
    }
    out
}

// ---------------------------------------------------------------------------
// The service
// ---------------------------------------------------------------------------

/// What a word being completed is made of: a name, with the `.`, `-`
/// and `:` of dotted fields, index names and remote clusters.
fn completes(c: char) -> bool {
    is_ident_char(c) || matches!(c, '.' | '-' | ':')
}

pub struct EsqlService;

/// What completion offers where the cursor is.
#[derive(Debug, PartialEq, Eq)]
enum Place {
    SourceCommand,
    ProcessingCommand,
    Source,
    Metadata,
    /// A column, in a list of names.
    Column,
    /// An expression; `aggregate` after STATS.
    Expression {
        aggregate: bool,
    },
    Type,
    Nothing,
}

impl EsqlService {
    /// The statement, the cursor in it, the walk, and the stage the
    /// cursor is in.
    fn at<'a>(
        &self,
        q: &'a Query<'_>,
        at: usize,
        fetch: Fetch,
    ) -> Option<(&'a crate::lsp::analysis::Statement, usize, Walk)> {
        let (statement, rel) = statement_at(q, at)?;
        let walk = walk(
            &statement.tree,
            statement.range.start,
            &mut Catalog::new(q.catalog, fetch),
        );
        Some((statement, rel, walk))
    }
}

/// Where the cursor is, from the tokens of the statement that end before
/// `before` (where the word being typed starts): what completes there,
/// and which command of the pipeline it is in, counted from 0.
fn place(statement: &crate::lsp::analysis::Statement, before: usize) -> (Place, usize) {
    let tokens: Vec<(SyntaxKind, String)> = toolkit::significant(&statement.tree, statement.range.start)
        .into_iter()
        .filter(|t| t.start + t.item.len() <= before)
        .map(|t| (t.item.kind, t.item.text.to_string()))
        .collect();
    // The command: the tokens after the last `|` outside brackets.
    let mut depth = 0usize;
    let mut stage_from = 0;
    let mut stage_index = 0;
    for (i, (kind, _)) in tokens.iter().enumerate() {
        match *kind {
            SyntaxKind::OPEN_BRACKET => depth += 1,
            SyntaxKind::CLOSE_BRACKET => depth = depth.saturating_sub(1),
            PIPE if depth == 0 => {
                stage_from = i + 1;
                stage_index += 1;
            }
            _ => {}
        }
    }
    let stage = &tokens[stage_from..];
    let Some((_, first)) = stage.first() else {
        let place = if stage_index == 0 {
            Place::SourceCommand
        } else {
            Place::ProcessingCommand
        };
        return (place, stage_index);
    };
    let name = first.to_ascii_uppercase();
    let last = stage.last().map(|(k, t)| (*k, t.to_ascii_uppercase()));
    let in_parens = depth > 0;
    let keyword_seen = |word: &str| stage.iter().any(|(k, t)| *k == KEYWORD && t.eq_ignore_ascii_case(word));
    let place = match (name.as_str(), last) {
        (_, Some((OPERATOR, op))) if op == "::" => Place::Type,
        ("FROM" | "TS", _) if keyword_seen("METADATA") => Place::Metadata,
        ("FROM" | "TS", Some((COMMAND | COMMA, _))) => Place::Source,
        ("FROM" | "TS", _) => Place::Nothing,
        ("SHOW", _) => Place::Nothing,
        ("LOOKUP", Some((COMMAND, _))) if stage.len() >= 2 => Place::Source,
        ("LOOKUP", Some((COMMAND, _))) => Place::Nothing,
        ("ENRICH", Some((COMMAND, _))) => Place::Nothing,
        ("KEEP" | "DROP" | "MV_EXPAND", _) => Place::Column,
        ("RENAME", Some((KEYWORD, k))) if k == "AS" => Place::Nothing,
        ("RENAME", _) => Place::Column,
        ("STATS" | "INLINESTATS" | "INLINE", _) if !keyword_seen("BY") && !in_parens => {
            Place::Expression { aggregate: true }
        }
        ("LIMIT" | "SAMPLE", _) => Place::Nothing,
        _ if command_doc(&name).is_some() => Place::Expression { aggregate: false },
        _ => Place::Nothing,
    };
    (place, stage_index)
}

impl LanguageService for EsqlService {
    fn features(&self) -> Features {
        Features::COMPLETION
            .union(Features::HOVER)
            .union(Features::SIGNATURE_HELP)
            .union(Features::DEFINITION)
            .union(Features::REFERENCES)
            .union(Features::HIGHLIGHT)
            .union(Features::RENAME)
            .union(Features::FORMATTING)
            .union(Features::RANGE_FORMATTING)
            .union(Features::INLAY_HINTS)
    }

    fn parse_statement(&self, text: &str, _language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        parse(text)
    }

    fn kinds(&self) -> &'static KindTable {
        &ESQL_KINDS
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        Some(toolkit::typed_range(q.text(), at, completes))
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        let (prefix_start, prefix) = toolkit::typed_prefix(q.text(), at, completes);
        let mut out = Vec::new();
        let Some((statement, _, walk)) = self.at(q, at, Fetch::Always) else {
            out.extend(keyword_items(SOURCE_COMMANDS, prefix, "source command", 0));
            return completion_list(out);
        };
        let (place, stage) = place(statement, prefix_start);
        let stage = walk.stages.get(stage);
        let columns: Vec<Column> = stage
            .map(|s| {
                // Columns the command itself defined before the cursor
                // (`EVAL a = 1, b = a + 1`) count too.
                let mut columns = s.before.list();
                if !s.command.contains("STATS") {
                    for (at, binding) in walk.bindings.list.iter().enumerate().filter(|(_, b)| b.scope > 0) {
                        if let Some(def) = binding.occurrences.iter().find(|o| o.definition)
                            && def.range.start >= s.range.start
                            && def.range.end <= prefix_start
                            && !columns.iter().any(|c| c.name == binding.name)
                        {
                            columns.push(Column {
                                name: binding.name.clone(),
                                detail: walk.details.get(&at).cloned().unwrap_or_default(),
                            });
                        }
                    }
                }
                columns
            })
            .unwrap_or_default();
        let column_items = |out: &mut Vec<Completion>, rank: u8| {
            for column in &columns {
                let label = if toolkit::is_identifier(&column.name.replace(['.', '@'], "_")) {
                    column.name.clone()
                } else {
                    format!("`{}`", column.name.replace('`', "``"))
                };
                out.extend(toolkit::name_item(
                    &label,
                    CompletionKind::Field,
                    &column.detail,
                    prefix,
                    rank,
                ));
            }
        };
        let mut more = false;
        match place {
            Place::SourceCommand => out.extend(keyword_items(SOURCE_COMMANDS, prefix, "source command", 0)),
            Place::ProcessingCommand => out.extend(keyword_items(PROCESSING, prefix, "command", 0)),
            Place::Source => {
                more = toolkit::listing_items(q.catalog, &[], Fetch::Always, prefix, 0, &mut out);
            }
            Place::Metadata => {
                for name in METADATA {
                    out.extend(toolkit::name_item(name, CompletionKind::Field, "metadata", prefix, 0));
                }
            }
            Place::Column => column_items(&mut out, 0),
            Place::Expression { aggregate } => {
                column_items(&mut out, 0);
                let next_is_paren = toolkit::paren_follows(q.text(), at);
                for f in FUNCTIONS {
                    let is_aggregate = AGGREGATIONS.contains(&f.name);
                    if starts_with_ignore_case(f.name, prefix) && (aggregate || !is_aggregate) {
                        out.push(Completion {
                            label: f.name.to_string(),
                            kind: CompletionKind::Function,
                            detail: f.label(),
                            filter_text: None,
                            rank: if aggregate && is_aggregate { 1 } else { 3 },
                            snippet: if next_is_paren { None } else { toolkit::call_snippet(f) },
                        });
                    }
                }
                let mut words: Vec<&str> = vec!["AND", "OR", "NOT", "IN", "LIKE", "RLIKE", "IS NULL", "IS NOT NULL"];
                words.extend(["true", "false", "null"]);
                let stage_name = stage.map(|s| s.command.clone()).unwrap_or_default();
                match stage_name.as_str() {
                    "STATS" | "INLINESTATS" | "INLINE STATS" => words.extend(["BY", "WHERE"]),
                    "SORT" => words.extend(["ASC", "DESC", "NULLS FIRST", "NULLS LAST"]),
                    "ENRICH" => words.extend(["ON", "WITH"]),
                    "CHANGE_POINT" => words.extend(["ON", "AS"]),
                    "DISSECT" => words.push("APPEND_SEPARATOR"),
                    _ => {}
                }
                if !prefix.is_empty() {
                    out.extend(keyword_items(&words, prefix, "keyword", 4));
                }
            }
            Place::Type => {
                for t in TYPES {
                    out.extend(toolkit::name_item(t, CompletionKind::Keyword, "type", prefix, 0));
                }
            }
            Place::Nothing => {}
        }
        let mut list = completion_list(out);
        list.incomplete |= more;
        list
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        if let Some(f) = find_function(FUNCTIONS, label) {
            return Some(f.card("esql"));
        }
        let first = label.split(' ').next().unwrap_or(label).to_ascii_uppercase();
        command_doc(&first).map(|(syntax, summary)| format!("```esql\n{syntax}\n```\n\n{summary}"))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        let (statement, rel, walk) = self.at(q, at, Fetch::Always)?;
        let cover = statement
            .tree
            .covering(rel.min(statement.tree.len()), crate::lsp::syntax::Bias::Right)?;
        let token = cover.token.item;
        let range = statement.range.start + cover.token.start..statement.range.start + cover.token.start + token.len();
        let markdown = match token.kind {
            COMMAND => {
                let (syntax, summary) = command_doc(&token.text.to_ascii_uppercase())?;
                format!("```esql\n{syntax}\n```\n\n{summary}")
            }
            FUNCTION => find_function(FUNCTIONS, &token.text)?.card("esql"),
            COLLECTION => {
                let name = token.text.trim_matches('"');
                let node = toolkit::top_node(q.catalog, name)?;
                let fields = q.catalog.children(std::slice::from_ref(&node.name), Fetch::Always);
                toolkit::catalog_card(&toolkit::node_detail(&node), &node, &fields, ("field", "fields"))
            }
            FIELD => {
                let name = field_name(&token.text);
                let defined = walk
                    .bindings
                    .list
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| b.scope > 0)
                    .find(|(_, b)| b.occurrences.iter().any(|o| o.range == range));
                match defined {
                    Some((index, binding)) => {
                        let def = binding.occurrences.iter().find(|o| o.definition)?;
                        let line = q.document.lines.line_of(def.range.start) + 1;
                        let detail = walk.details.get(&index).cloned().unwrap_or_default();
                        format!("**column** `{name}` — {detail} (line {line})")
                    }
                    None => {
                        let stage = walk.stages.iter().find(|s| s.range.contains(&range.start))?;
                        let detail = stage.before.detail(&name)?;
                        format!("**column** `{name}` — {detail}")
                    }
                }
            }
            _ => return None,
        };
        Some(Hover {
            markdown,
            range: Some(range),
        })
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        let (statement, rel) = statement_at(q, at)?;
        let (name, argument, _) = toolkit::call_at(&statement.tree, rel)?;
        Some(find_function(FUNCTIONS, &name)?.signature_help(argument))
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        self.at(q, at, Fetch::Never)
            .map(|(_, _, walk)| {
                let defined = walk.bindings.at(at).is_some_and(|(b, _)| b.scope > 0);
                if defined {
                    walk.bindings.definition(at)
                } else {
                    Vec::new()
                }
            })
            .unwrap_or_default()
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        self.at(q, at, Fetch::Never)
            .map(|(_, _, walk)| walk.bindings.references(at, include_declaration))
            .unwrap_or_default()
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        self.at(q, at, Fetch::Never)
            .map(|(_, _, walk)| walk.bindings.highlights(at))
            .unwrap_or_default()
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        self.at(q, at, Fetch::Never)?.2.bindings.prepare_rename(at)
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        let Some((_, _, walk)) = self.at(q, at, Fetch::Never) else {
            return Ok(Vec::new());
        };
        toolkit::refuse_data_names(&walk.bindings, at)?;
        let name = new_name.trim();
        if name.is_empty() {
            return Err("a column needs a name".into());
        }
        let written = if name.starts_with('`') || identifier(name) == name.len() && name.starts_with(is_ident_start) {
            name.to_string()
        } else {
            format!("`{}`", name.replace('`', "``"))
        };
        walk.bindings.rename(at, q.text(), |old| {
            // A name inside a DISSECT or GROK pattern is written bare.
            if old.starts_with('`') || !written.starts_with('`') {
                Ok(written.clone())
            } else {
                Ok(name.to_string())
            }
        })
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = syntax_errors(q);
        // With nothing cached, only a query that makes its own rows (ROW,
        // SHOW) knows its columns: the others need no walk.
        let nothing_cached = q.catalog.listings().next().is_none();
        let mut catalog = Catalog::judging(q.catalog);
        let roots = catalog.roots();
        for statement in &q.analysis.statements {
            if q.cancel.is_cancelled() {
                break;
            }
            let head = statement.text.trim_start().get(..4).unwrap_or("").to_ascii_uppercase();
            if nothing_cached && !head.starts_with("ROW") && head != "SHOW" {
                continue;
            }
            let walk = walk(&statement.tree, statement.range.start, &mut catalog);
            for (range, name, _) in &walk.sources {
                let plain = !name.contains(['*', ':', '<', ',']);
                if plain
                    && let Some(roots) = &roots
                    && roots.get(name).is_none()
                {
                    out.push(unknown(
                        range.clone(),
                        format!("no index, data stream or alias called `{name}` in the cached catalog"),
                    ));
                }
            }
            if walk.known {
                for (range, name) in &walk.unknown {
                    out.push(unknown(
                        range.clone(),
                        format!("no column called `{name}` here: the cached catalog and the commands before have none"),
                    ));
                }
            }
        }
        out
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        let Some((statement, rel)) = statement_at(q, range.start) else {
            return Vec::new();
        };
        let Some(cover) = statement
            .tree
            .covering(rel.min(statement.tree.len()), crate::lsp::syntax::Bias::Left)
        else {
            return Vec::new();
        };
        let token = cover.token.item;
        let at = statement.range.start + cover.token.start..statement.range.start + cover.token.start + token.len();
        let replace = |title: String, new_text: String| CodeAction {
            title,
            kind: "quickfix",
            edits: vec![Edit {
                range: at.clone(),
                new_text,
            }],
            command: None,
        };
        let mut out = Vec::new();
        match token.kind {
            COMMAND if command_doc(&token.text.to_ascii_uppercase()).is_none() => {
                let words = SOURCE_COMMANDS
                    .iter()
                    .chain(PROCESSING)
                    .copied()
                    .filter(|c| !c.contains(' '));
                if let Some(near) = closest(&token.text, words) {
                    out.push(replace(words::change_to(near), cased(near, &token.text)));
                }
            }
            NAME if cover.ancestor(STAGE).is_some() => {
                // The words of a command gridpnt does not know.
                let words = SOURCE_COMMANDS.iter().chain(PROCESSING).copied();
                if let Some(near) = closest(&token.text, words) {
                    out.push(replace(words::change_to(near), near.to_string()));
                }
            }
            FUNCTION if find_function(FUNCTIONS, &token.text).is_none() => {
                if let Some(near) = closest(&token.text, FUNCTIONS.iter().map(|f| f.name)) {
                    out.push(replace(words::change_to(near), near.to_string()));
                }
            }
            FIELD => {
                // As diagnostics judge it.
                let walk = walk(&statement.tree, statement.range.start, &mut Catalog::judging(q.catalog));
                let columns = walk
                    .stages
                    .iter()
                    .find(|s| s.range.contains(&at.start))
                    .map(|stage| stage.before.list())
                    .unwrap_or_default();
                if walk.known
                    && walk.unknown.iter().any(|(r, _)| *r == at)
                    && let Some(near) = closest(&field_name(&token.text), columns.iter().map(|c| c.name.as_str()))
                {
                    out.push(replace(words::change_to(near), near.to_string()));
                }
            }
            _ => {}
        }
        out
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        toolkit::format_statements(q, range, |statement| Some(format_statement(&statement.tree)))
    }

    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        toolkit::parameter_hints(q, range, |name| {
            find_function(FUNCTIONS, name).map(|f| f.parameter_list())
        })
    }

    /// Each statement, with its commands inside.
    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        let mut symbols = features::symbols(&q.analysis.tree, q.text(), &ESQL_KINDS);
        for (symbol, statement) in symbols.iter_mut().zip(&q.analysis.statements) {
            for (start, child) in toolkit::children(&statement.tree, statement.range.start) {
                let Element::Node(stage) = child else { continue };
                if stage.kind != STAGE {
                    continue;
                }
                let tokens = toolkit::significant(stage, start);
                let Some(first) = tokens.first() else { continue };
                let last = tokens.last().map_or(first.start, |t| t.start + t.item.len());
                symbol.children.push(Symbol {
                    name: features::first_line(&q.text()[first.start..last]),
                    detail: String::new(),
                    kind: SymbolKind::Function,
                    range: first.start..last,
                    selection: toolkit::token_range(first),
                    children: Vec::new(),
                });
            }
        }
        symbols
    }
}

/// A statement laid out one command a line, each after the first starting
/// with `| `, and single spaces inside a command.
fn format_statement(tree: &Node) -> String {
    let pieces = toolkit::pieces(tree);
    let mut printer = toolkit::Printer::new();
    let mut depth = 0usize;
    // The two tokens before this one, comments left out.
    let mut previous: Option<toolkit::Piece<'_>> = None;
    let mut earlier: Option<toolkit::Piece<'_>> = None;
    let mut after_comment = false;
    for piece in &pieces {
        let kind = piece.kind;
        if kind.is_comment() {
            if piece.broken && !printer.is_empty() {
                printer.line();
            }
            printer.token(kind, piece.text);
            after_comment = true;
            continue;
        }
        match kind {
            PIPE if depth == 0 => {
                printer.set_indent(0);
                printer.line();
                printer.write("|");
                printer.space();
                (earlier, previous) = (previous, Some(*piece));
                after_comment = false;
                continue;
            }
            SyntaxKind::OPEN_BRACKET => depth += 1,
            SyntaxKind::CLOSE_BRACKET => depth = depth.saturating_sub(1),
            _ => {}
        }
        if let Some(before) = previous
            && !after_comment
        {
            if glued(earlier.as_ref(), &before, piece) {
                printer.glue();
            } else {
                printer.space();
            }
        }
        printer.token(kind, piece.text);
        // Lines after a comment inside a command are indented.
        printer.set_indent(1);
        (earlier, previous) = (previous, Some(*piece));
        after_comment = false;
    }
    printer.finish()
}

/// Whether two tokens go together with no space between them; `earlier`
/// is the token before `before`, which says whether a sign is unary.
fn glued(earlier: Option<&toolkit::Piece<'_>>, before: &toolkit::Piece<'_>, piece: &toolkit::Piece<'_>) -> bool {
    let opens = before.kind == SyntaxKind::OPEN_BRACKET;
    let closes = piece.kind == SyntaxKind::CLOSE_BRACKET;
    let call = before.kind == FUNCTION && piece.kind == SyntaxKind::OPEN_BRACKET;
    let comma = piece.kind == COMMA;
    let cast = before.text == "::" || piece.text == "::";
    let unary = matches!(before.text, "-" | "+")
        && earlier.is_none_or(|e| {
            matches!(
                e.kind,
                OPERATOR | COMMA | KEYWORD | COMMAND | PIPE | SyntaxKind::OPEN_BRACKET
            )
        });
    opens || closes || call || comma || cast || unary
}

#[cfg(test)]
mod tests {
    use super::super::toolkit::fixture::{Fixture, Listing};
    use super::*;
    use crate::guard;

    const LOGS: &[Listing<'static>] = &[
        (
            &[],
            &[
                ("logs", NodeKind::Table, "index"),
                ("logs-2024", NodeKind::Table, "index"),
                ("hosts", NodeKind::Table, "index"),
                ("metrics", NodeKind::View, "alias of m1"),
            ],
        ),
        (
            &["logs"],
            &[
                ("@timestamp", NodeKind::Column, "date"),
                ("host.name", NodeKind::Column, "keyword"),
                ("message", NodeKind::Column, "text"),
                ("status", NodeKind::Column, "long"),
                ("bytes", NodeKind::Column, "long"),
            ],
        ),
        (
            &["hosts"],
            &[
                ("host.name", NodeKind::Column, "keyword"),
                ("owner", NodeKind::Column, "keyword"),
            ],
        ),
    ];

    fn tree_kinds(text: &str) -> Vec<(String, SyntaxKind)> {
        let (tree, _) = parse(text);
        toolkit::significant(&tree, 0)
            .into_iter()
            .map(|t| (t.item.text.to_string(), t.item.kind))
            .collect()
    }

    #[test]
    fn the_guards_reads_parse_without_errors() {
        for text in [
            "FROM logs",
            "from logs-* | where status >= 500 | stats count(*) by host | sort host | limit 10",
            "FROM logs, metrics METADATA _index | KEEP _index, message",
            r#"FROM "logs-2024.01" | LIMIT 5"#,
            r#"ROW a = 1, b = "two" | EVAL c = a + 1"#,
            "SHOW INFO",
            "TS metrics | STATS max(cpu) BY host",
            r#"FROM logs | DISSECT message "%{a} %{b}" | GROK message "%{WORD:w}""#,
            "FROM logs | MV_EXPAND tags | RENAME tags AS tag | DROP x",
            "FROM logs | ENRICH hosts ON host WITH owner",
            "FROM logs | LOOKUP JOIN hosts ON host",
            "FROM logs | INLINESTATS c = count(*) BY host",
            "FROM logs | INLINE STATS c = count(*) BY host",
            "FROM logs | SAMPLE 0.1",
            "FROM logs | CHANGE_POINT value ON @timestamp",
            "FROM logs | WHERE message LIKE \"*|*\" // a | COMPLETION in a comment\n| LIMIT 1",
            "FROM logs /* | RERANK */ | KEEP `weird|name`, `back``tick`",
            r#"FROM logs | WHERE msg == """a " | quote""""#,
            r#"FROM logs | EVAL s = "tab\t \"quote\" \\ | not a pipe""#,
            "  // leading comment\nFROM logs",
            "FROM logs | WHERE completion > 1",
            "FROM logs-*\n| WHERE http.response.status_code >= 500\n| STATS errors = COUNT(*) BY host.name\n| SORT errors DESC\n| LIMIT 20",
            "FROM logs | EVAL t = DATE_TRUNC(1 hour, @timestamp), x = bytes::double / 1024 | WHERE host.name IS NOT NULL AND status NOT IN (200, 204)",
            "FROM logs | STATS c = COUNT(*) WHERE status >= 500 BY h = host.name | SORT c DESC NULLS LAST, h",
            "FROM cluster:logs-*, <logs-{now/d}> | WHERE MATCH(message, \"error\") AND -bytes < 0",
            "ROW a = [1, 2, 3] | MV_EXPAND a | EVAL b = CASE(a > 1, \"big\", \"small\") | KEEP a*, b",
        ] {
            let (tree, errors) = parse(text);
            assert!(errors.is_empty(), "{text}: {errors:?}");
            assert_eq!(tree.text(), text);
            assert!(
                guard::classify_in(QueryLanguage::EsQl, text).allowed_read_only(),
                "{text}"
            );
        }
    }

    #[test]
    fn sources_lex_as_names_and_calls_as_functions() {
        let kinds = tree_kinds("FROM logs-*, cluster:idx METADATA _id | EVAL x = ROUND(bytes / 1024, 2)");
        assert!(kinds.contains(&("logs-*".into(), COLLECTION)));
        assert!(kinds.contains(&("cluster:idx".into(), COLLECTION)));
        assert!(kinds.contains(&("_id".into(), FIELD)));
        assert!(kinds.contains(&("ROUND".into(), FUNCTION)));
        assert!(kinds.contains(&("x".into(), FIELD)));
        let (_, errors) = parse("FROM logs | WHERE (a > 1");
        assert_eq!(errors[0].message, "expected `)`");
        let (_, errors) = parse("FROM logs | RENAME a b");
        assert_eq!(errors[0].message, "expected AS and the new name");
    }

    #[test]
    fn commands_complete_by_place() {
        assert_eq!(Fixture::new("esql", "fr‸").labels(), ["from"]);
        let f = Fixture::new("esql", "FROM logs | ‸");
        assert!(f.offers("WHERE") && f.offers("LOOKUP JOIN") && f.offers("INLINE STATS"));
        assert!(!f.offers("FROM") && !f.offers("COMPLETION"));
        let f = Fixture::with_catalog("esql", "FROM lo‸", LOGS);
        assert_eq!(f.labels(), ["logs", "logs-2024"]);
        let f = Fixture::with_catalog("esql", "FROM logs METADATA _i‸", LOGS);
        assert_eq!(f.labels(), ["_id", "_ignored", "_index", "_index_mode"]);
    }

    #[test]
    fn columns_follow_the_pipeline() {
        let f = Fixture::with_catalog("esql", "FROM logs | WHERE st‸", LOGS);
        assert_eq!(f.labels()[0], "status");
        // EVAL adds, STATS replaces, RENAME renames.
        let f = Fixture::with_catalog("esql", "FROM logs | EVAL kb = bytes / 1024 | WHERE k‸", LOGS);
        assert_eq!(f.labels()[0], "kb");
        let f = Fixture::with_catalog(
            "esql",
            "FROM logs | STATS errors = COUNT(*) BY host.name | RENAME host.name AS host | SORT ‸",
            LOGS,
        );
        let labels = f.labels();
        assert!(
            labels.contains(&"errors".to_string()) && labels.contains(&"host".to_string()),
            "{labels:?}"
        );
        assert!(!labels.contains(&"status".to_string()), "{labels:?}");
        // DISSECT and GROK patterns name columns; LOOKUP JOIN brings the
        // lookup index's.
        let f = Fixture::with_catalog(
            "esql",
            "FROM logs | GROK message \"%{IP:client} %{WORD:verb}\" | KEEP ‸",
            LOGS,
        );
        assert!(f.offers("client") && f.offers("verb"));
        let f = Fixture::with_catalog("esql", "FROM logs | LOOKUP JOIN hosts ON host.name | KEEP ow‸", LOGS);
        assert_eq!(f.labels(), ["owner"]);
        // Aggregations come first after STATS.
        let f = Fixture::with_catalog("esql", "FROM logs | STATS co‸", LOGS);
        assert_eq!(&f.labels()[..2], ["COUNT", "COUNT_DISTINCT"]);
    }

    #[test]
    fn defined_columns_have_definitions_references_and_renames() {
        let text = "FROM logs | EVAL kb = bytes / 1024 | WHERE kb > 1 | KEEP k‸b";
        let f = Fixture::with_catalog("esql", text, LOGS);
        let q = f.query();
        let definition = f.service().definition(&q, f.cursor);
        let kb = text.find("kb").unwrap();
        let expected = kb..kb + 2;
        assert_eq!(definition, [expected]);
        assert_eq!(f.service().references(&q, f.cursor, true).len(), 3);
        assert_eq!(
            f.renamed("kilobytes").unwrap(),
            "FROM logs | EVAL kilobytes = bytes / 1024 | WHERE kilobytes > 1 | KEEP kilobytes"
        );
        // A column from the catalog is not the query's to rename.
        let f = Fixture::with_catalog("esql", "FROM logs | WHERE byt‸es > 1", LOGS);
        assert!(f.service().prepare_rename(&f.query(), f.cursor).is_none());
        assert_eq!(
            f.renamed("size").unwrap_err(),
            "`bytes` comes from the data, not from this query, so it cannot be renamed here"
        );
        assert_eq!(f.service().highlights(&f.query(), f.cursor).len(), 1);
    }

    #[test]
    fn hover_explains_commands_functions_indexes_and_columns() {
        let f = Fixture::with_catalog("esql", "FROM logs | EVAL kb = bytes / 1024 | KE‸EP kb", LOGS);
        assert!(f.hover().contains("KEEP column"), "{}", f.hover());
        let f = Fixture::with_catalog("esql", "FROM logs | EVAL x = ROU‸ND(bytes)", LOGS);
        assert!(f.hover().contains("ROUND(number, [decimals])"), "{}", f.hover());
        let f = Fixture::with_catalog("esql", "FROM lo‸gs", LOGS);
        assert!(f.hover().contains("`status`: long"), "{}", f.hover());
        let f = Fixture::with_catalog("esql", "FROM logs | WHERE sta‸tus > 1", LOGS);
        assert_eq!(f.hover(), "**column** `status` — long (`logs`)");
        let f = Fixture::with_catalog("esql", "FROM logs | EVAL kb = bytes / 1024 | WHERE k‸b > 1", LOGS);
        assert_eq!(f.hover(), "**column** `kb` — EVAL: `bytes / 1024` (line 1)");
    }

    #[test]
    fn signature_help_follows_the_argument() {
        let f = Fixture::new("esql", "FROM logs | EVAL x = ROUND(bytes, ‸");
        let help = f.service().signature_help(&f.query(), f.cursor).unwrap();
        assert_eq!(help.signatures[0].label, "ROUND(number, [decimals])");
        assert_eq!(help.active_parameter, 1);
    }

    #[test]
    fn unknown_indexes_and_columns_are_warnings_only_when_cached() {
        let f = Fixture::with_catalog(
            "esql",
            "FROM logz | LIMIT 1\n\nFROM logs | WHERE stauts > 1 | EVAL a = 1 | KEEP a, host*\n\nFROM uncached | WHERE anything > 1",
            LOGS,
        );
        assert_eq!(
            f.messages(),
            [
                "no index, data stream or alias called `logz` in the cached catalog",
                "no column called `stauts` here: the cached catalog and the commands before have none",
                "no index, data stream or alias called `uncached` in the cached catalog",
            ]
        );
        let f = Fixture::with_catalog("esql", "FROM logs | WHERE stauts‸ > 1", LOGS);
        assert_eq!(f.actions()[0].title, "Change to `status`");
        let f = Fixture::new("esql", "FROM logs | WHER‸ x > 1");
        assert_eq!(f.actions()[0].title, "Change to `WHERE`");
    }

    #[test]
    fn formatting_puts_each_command_on_its_line() {
        let f = Fixture::new(
            "esql",
            "from logs-*|where status>=500   and  host.name!=\"x\"|stats c=count(*) by host.name|sort c desc|limit 10",
        );
        let formatted = f.formatted();
        assert_eq!(
            formatted,
            "from logs-*\n| where status >= 500 and host.name != \"x\"\n| stats c = count(*) by host.name\n| sort c desc\n| limit 10"
        );
        let again = Fixture::new("esql", &formatted);
        assert_eq!(again.formatted(), formatted);
        let commented = Fixture::new("esql", "// errors\nFROM logs // all\n| EVAL x = -1, y = ROUND( a ,2 )");
        assert_eq!(
            commented.formatted(),
            "// errors\nFROM logs // all\n| EVAL x = -1, y = ROUND(a, 2)"
        );
    }

    #[test]
    fn parameter_hints_name_literal_arguments() {
        let f = Fixture::new(
            "esql",
            "FROM logs | EVAL x = ROUND(bytes, 2), d = DATE_DIFF(\"day\", a, b)",
        );
        let hints: Vec<String> = f
            .service()
            .inlay_hints(&f.query(), 0..f.text().len())
            .into_iter()
            .map(|h| h.label)
            .collect();
        assert_eq!(hints, ["decimals:", "unit:"]);
    }

    #[test]
    fn the_corpus_formats_stably_and_every_prefix_reads() {
        super::super::toolkit::fixture::corpus(
            "esql",
            &[
                "FROM logs",
                "from logs-* | where status >= 500 | stats count(*) by host | sort host | limit 10",
                "FROM logs, metrics METADATA _index | KEEP _index, message",
                r#"FROM "logs-2024.01" | LIMIT 5"#,
                r#"ROW a = 1, b = "two" | EVAL c = a + 1"#,
                "SHOW INFO",
                "TS metrics | STATS max(cpu) BY host",
                r#"FROM logs | DISSECT message "%{a} %{b}" | GROK message "%{WORD:w}""#,
                "FROM logs | MV_EXPAND tags | RENAME tags AS tag | DROP x",
                "FROM logs | ENRICH hosts ON host WITH owner",
                "FROM logs | LOOKUP JOIN hosts ON host",
                "FROM logs | INLINE STATS c = count(*) BY host",
                "FROM logs | SAMPLE 0.1",
                "FROM logs | CHANGE_POINT value ON @timestamp",
                "FROM logs | WHERE message LIKE \"*|*\" // a | COMPLETION in a comment\n| LIMIT 1",
                "FROM logs /* | RERANK */ | KEEP `weird|name`, `back``tick`",
                "  // leading comment\nFROM logs",
                "FROM logs | EVAL t = DATE_TRUNC(1 hour, @timestamp), x = bytes::double / 1024 | WHERE host.name IS NOT NULL AND status NOT IN (200, 204)",
                "FROM logs | STATS c = COUNT(*) WHERE status >= 500 BY h = host.name | SORT c DESC NULLS LAST, h",
                "ROW a = [1, 2, 3] | MV_EXPAND a | EVAL b = CASE(a > 1, \"big\", \"small\") | KEEP a*, b",
            ],
        );
    }

    #[test]
    fn deep_nesting_and_two_mebibytes_are_read() {
        let depth = super::super::toolkit::fixture::DEPTH;
        let deep = format!("ROW a = {}1{}", "(".repeat(depth), ")".repeat(depth));
        let big = format!("FROM logs | EVAL x = {}1", "a + ".repeat(550_000));
        super::super::toolkit::fixture::robustness("esql", &deep, &big);
    }
}
