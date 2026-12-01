//! The built-in function lists: what completion, signature help and hover
//! offer for a dialect until, or unless, its engine lists its own. Standard
//! SQL for every SQL dialect, plus a few of each engine's own for the
//! engines whose lists are read live. (EDIT-008)
//!
//! The SQL-like languages and the stores with a SQL of their own keep
//! their lists in a module each, below; the languages that are not SQL
//! (CQL, PartiQL, InfluxQL, SOQL, Cosmos DB SQL, SQL++) take none of
//! standard SQL's (`standard`).

mod cosmos;
mod cql;
mod datafusion;
mod dremio;
mod druid;
mod influxql;
mod opensearch;
mod partiql;
mod pinot;
mod questdb;
mod solr;
mod soql;
mod sqlpp;
mod tdengine;

use super::FunctionKind;

/// `(name, kind, parameters, returns, description)`; parameters are split
/// on `, `.
pub(super) type Entry = (&'static str, FunctionKind, &'static str, &'static str, &'static str);

use FunctionKind::{Aggregate, Scalar, Window};

/// Functions in standard SQL that nearly every dialect has.
pub(super) const STANDARD: &[Entry] = &[
    (
        "count",
        Aggregate,
        "expression",
        "bigint",
        "The number of rows, or of rows where `expression` is not null.",
    ),
    (
        "sum",
        Aggregate,
        "expression",
        "numeric",
        "The sum of the non-null values.",
    ),
    (
        "avg",
        Aggregate,
        "expression",
        "numeric",
        "The average of the non-null values.",
    ),
    ("min", Aggregate, "expression", "", "The smallest non-null value."),
    ("max", Aggregate, "expression", "", "The largest non-null value."),
    (
        "coalesce",
        Scalar,
        "value, ...",
        "",
        "The first argument that is not null.",
    ),
    (
        "nullif",
        Scalar,
        "value, other",
        "",
        "Null when the two are equal, otherwise `value`.",
    ),
    ("cast", Scalar, "value AS type", "", "`value` converted to `type`."),
    ("upper", Scalar, "text", "text", "`text` in upper case."),
    ("lower", Scalar, "text", "text", "`text` in lower case."),
    (
        "trim",
        Scalar,
        "text",
        "text",
        "`text` without leading and trailing spaces.",
    ),
    (
        "length",
        Scalar,
        "text",
        "integer",
        "The number of characters in `text`.",
    ),
    (
        "substring",
        Scalar,
        "text, start, length",
        "text",
        "Part of `text`, from position `start` (counting from 1).",
    ),
    (
        "replace",
        Scalar,
        "text, from, to",
        "text",
        "`text` with every `from` replaced by `to`.",
    ),
    ("concat", Scalar, "text, ...", "text", "The arguments joined together."),
    ("abs", Scalar, "number", "", "The absolute value."),
    (
        "round",
        Scalar,
        "number, digits",
        "",
        "`number` rounded to `digits` decimal places.",
    ),
    (
        "floor",
        Scalar,
        "number",
        "",
        "The largest whole number not above `number`.",
    ),
    (
        "ceiling",
        Scalar,
        "number",
        "",
        "The smallest whole number not below `number`.",
    ),
    ("mod", Scalar, "dividend, divisor", "", "The remainder of the division."),
    ("power", Scalar, "base, exponent", "", "`base` raised to `exponent`."),
    ("sqrt", Scalar, "number", "", "The square root."),
    (
        "extract",
        Scalar,
        "field FROM source",
        "",
        "One field (such as YEAR) of a date or time.",
    ),
    (
        "row_number",
        Window,
        "",
        "bigint",
        "The row's position in its window, from 1.",
    ),
    (
        "rank",
        Window,
        "",
        "bigint",
        "The row's rank in its window, with gaps after ties.",
    ),
    (
        "dense_rank",
        Window,
        "",
        "bigint",
        "The row's rank in its window, without gaps.",
    ),
    (
        "ntile",
        Window,
        "buckets",
        "integer",
        "Which of `buckets` equal groups the row falls in.",
    ),
    (
        "lag",
        Window,
        "value, offset, default",
        "",
        "`value` from a row before this one in the window.",
    ),
    (
        "lead",
        Window,
        "value, offset, default",
        "",
        "`value` from a row after this one in the window.",
    ),
    (
        "first_value",
        Window,
        "value",
        "",
        "`value` from the first row of the window frame.",
    ),
    (
        "last_value",
        Window,
        "value",
        "",
        "`value` from the last row of the window frame.",
    ),
];

pub(super) const POSTGRES: &[Entry] = &[
    (
        "now",
        Scalar,
        "",
        "timestamp with time zone",
        "The start time of the current transaction.",
    ),
    (
        "date_trunc",
        Scalar,
        "field, source",
        "timestamp",
        "`source` cut down to the precision `field` (such as 'day').",
    ),
    (
        "string_agg",
        Aggregate,
        "value, delimiter",
        "text",
        "The values joined by `delimiter`.",
    ),
    (
        "array_agg",
        Aggregate,
        "value",
        "anyarray",
        "The values gathered into an array.",
    ),
    (
        "to_char",
        Scalar,
        "value, format",
        "text",
        "A date, time or number formatted as text.",
    ),
    (
        "generate_series",
        FunctionKind::Table,
        "start, stop, step",
        "setof",
        "A row for each value from `start` to `stop`.",
    ),
    (
        "jsonb_build_object",
        Scalar,
        "key, value, ...",
        "jsonb",
        "A JSON object from alternating keys and values.",
    ),
    (
        "split_part",
        Scalar,
        "text, delimiter, n",
        "text",
        "The `n`th field of `text` split on `delimiter`.",
    ),
    (
        "regexp_replace",
        Scalar,
        "source, pattern, replacement",
        "text",
        "`source` with regex matches replaced.",
    ),
];

pub(super) const MYSQL: &[Entry] = &[
    ("now", Scalar, "", "datetime", "The current date and time."),
    (
        "date_format",
        Scalar,
        "date, format",
        "varchar",
        "A date formatted as text.",
    ),
    (
        "ifnull",
        Scalar,
        "value, fallback",
        "",
        "`fallback` when `value` is null.",
    ),
    (
        "group_concat",
        Aggregate,
        "expression",
        "text",
        "The values joined by commas.",
    ),
    (
        "concat_ws",
        Scalar,
        "separator, text, ...",
        "text",
        "The arguments joined by `separator`.",
    ),
    (
        "datediff",
        Scalar,
        "end, start",
        "integer",
        "The number of days from `start` to `end`.",
    ),
    (
        "date_add",
        Scalar,
        "date, INTERVAL n unit",
        "",
        "`date` moved forward by an interval.",
    ),
    (
        "str_to_date",
        Scalar,
        "text, format",
        "",
        "Text read as a date by `format`.",
    ),
    (
        "json_extract",
        Scalar,
        "document, path",
        "json",
        "The part of a JSON document at `path`.",
    ),
];

pub(super) const SQLITE: &[Entry] = &[
    (
        "ifnull",
        Scalar,
        "value, fallback",
        "",
        "`fallback` when `value` is null.",
    ),
    (
        "iif",
        Scalar,
        "condition, then, else",
        "",
        "`then` when `condition` is true, otherwise `else`.",
    ),
    (
        "strftime",
        Scalar,
        "format, time, modifier, ...",
        "text",
        "A time formatted as text.",
    ),
    ("date", Scalar, "time, modifier, ...", "text", "The date as YYYY-MM-DD."),
    (
        "datetime",
        Scalar,
        "time, modifier, ...",
        "text",
        "The date and time as YYYY-MM-DD HH:MM:SS.",
    ),
    (
        "julianday",
        Scalar,
        "time, modifier, ...",
        "real",
        "The Julian day number.",
    ),
    (
        "group_concat",
        Aggregate,
        "value, separator",
        "text",
        "The values joined by `separator`.",
    ),
    (
        "printf",
        Scalar,
        "format, value, ...",
        "text",
        "Values formatted as text, as C's printf does.",
    ),
    (
        "instr",
        Scalar,
        "text, search",
        "integer",
        "Where `search` first occurs in `text`, from 1, or 0.",
    ),
    (
        "json_extract",
        Scalar,
        "json, path, ...",
        "",
        "The value at `path` in a JSON text.",
    ),
];

pub(super) const TSQL: &[Entry] = &[
    ("getdate", Scalar, "", "datetime", "The current date and time."),
    (
        "dateadd",
        Scalar,
        "datepart, number, date",
        "",
        "`date` moved by `number` units of `datepart`.",
    ),
    (
        "datediff",
        Scalar,
        "datepart, start, end",
        "int",
        "How many `datepart` boundaries lie from `start` to `end`.",
    ),
    (
        "isnull",
        Scalar,
        "value, replacement",
        "",
        "`replacement` when `value` is null.",
    ),
    (
        "convert",
        Scalar,
        "type, value, style",
        "",
        "`value` converted to `type`.",
    ),
    (
        "format",
        Scalar,
        "value, format, culture",
        "nvarchar",
        "A value formatted as text.",
    ),
    (
        "string_agg",
        Aggregate,
        "value, separator",
        "nvarchar",
        "The values joined by `separator`.",
    ),
    (
        "try_cast",
        Scalar,
        "value AS type",
        "",
        "`value` converted to `type`, or null when it cannot be.",
    ),
    (
        "iif",
        Scalar,
        "condition, then, else",
        "",
        "`then` when `condition` is true, otherwise `else`.",
    ),
    (
        "len",
        Scalar,
        "text",
        "int",
        "The number of characters, not counting trailing spaces.",
    ),
];

pub(super) const DUCKDB: &[Entry] = &[
    ("list_value", Scalar, "value, ...", "list", "A list of the arguments."),
    (
        "strftime",
        Scalar,
        "timestamp, format",
        "varchar",
        "A timestamp formatted as text.",
    ),
    (
        "date_trunc",
        Scalar,
        "part, timestamp",
        "timestamp",
        "`timestamp` cut down to `part`.",
    ),
    (
        "regexp_matches",
        Scalar,
        "text, pattern",
        "boolean",
        "Whether `text` matches `pattern`.",
    ),
    (
        "string_agg",
        Aggregate,
        "value, separator",
        "varchar",
        "The values joined by `separator`.",
    ),
    (
        "unnest",
        FunctionKind::Table,
        "list",
        "",
        "A row for each element of `list`.",
    ),
];

pub(super) const CLICKHOUSE: &[Entry] = &[
    ("toDate", Scalar, "expression", "Date", "`expression` as a date."),
    (
        "toStartOfDay",
        Scalar,
        "time",
        "DateTime",
        "The start of the day `time` falls in.",
    ),
    (
        "uniq",
        Aggregate,
        "x, ...",
        "UInt64",
        "An approximate count of distinct values.",
    ),
    (
        "uniqExact",
        Aggregate,
        "x, ...",
        "UInt64",
        "The exact count of distinct values.",
    ),
    (
        "countIf",
        Aggregate,
        "condition",
        "UInt64",
        "The number of rows where `condition` holds.",
    ),
    (
        "groupArray",
        Aggregate,
        "x",
        "Array",
        "The values gathered into an array.",
    ),
    ("arrayJoin", Scalar, "array", "", "A row for each element of `array`."),
    (
        "formatDateTime",
        Scalar,
        "time, format",
        "String",
        "A time formatted as text.",
    ),
    ("now", Scalar, "", "DateTime", "The current date and time."),
];

pub(super) fn extras(dialect: &str) -> &'static [Entry] {
    match dialect {
        "postgres" => POSTGRES,
        "mysql" => MYSQL,
        "sqlite" => SQLITE,
        "tsql" => TSQL,
        "duckdb" => DUCKDB,
        "clickhouse" => CLICKHOUSE,
        "druid" => druid::FUNCTIONS,
        "pinot" => pinot::FUNCTIONS,
        "dremio" => dremio::FUNCTIONS,
        "questdb" => questdb::FUNCTIONS,
        "tdengine" => tdengine::FUNCTIONS,
        "sqlpp" => sqlpp::FUNCTIONS,
        "cosmos" => cosmos::FUNCTIONS,
        "cql" => cql::FUNCTIONS,
        "partiql" => partiql::FUNCTIONS,
        "influxql" => influxql::FUNCTIONS,
        "soql" => soql::FUNCTIONS,
        "solr" => solr::FUNCTIONS,
        "opensearch" => opensearch::FUNCTIONS,
        "datafusion" => datafusion::FUNCTIONS,
        _ => &[],
    }
}

/// Standard SQL's functions, for a dialect that has them: none for the
/// languages that only look like SQL, whose lists stand alone.
pub(super) fn standard(dialect: &str) -> &'static [Entry] {
    match dialect {
        "sqlpp" | "cosmos" | "cql" | "partiql" | "influxql" | "soql" => &[],
        _ => STANDARD,
    }
}
