//! SPL, Splunk's search language. (EDIT-005, D-052)
//!
//! A query is a pipeline: the search before the first `|` (unless the query
//! starts with `|`), then commands, each read into a `STAGE` node, with
//! subsearches in `[ ... ]` as pipelines of their own. The commands are the
//! ones the guard runs (`guard::spl`); `# range` header lines at the top are
//! gridpnt's own and read as comments.
//!
//! Text reads three ways, as Splunk reads it: a search's terms (`index=web`,
//! `status>=500`, `"exact phrase"`), a command's arguments (options such as
//! `span=1h`, field lists, `by` and `as`), and the expressions of `eval`,
//! `where` and `eval(...)`, where `.` joins strings and dotted field names
//! are quoted (`'user.id'`).
//!
//! Fields are followed along the pipeline (`walk`): the catalog's fields of
//! the indexes and source types the search names, Splunk's default fields,
//! fields the search uses, and those `eval`, `rename`, `stats ... as`,
//! `rex`, `spath`, `lookup` and the like create or replace. A field the
//! query creates has a definition, references and a rename.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use super::header;
use super::toolkit::{
    self, ARGUMENTS, ASSIGNMENT, Bindings, CALL, COLLECTION, COMMA, COMMAND, CONSTANT, EXPRESSION, FIELD, FUNCTION,
    Function, KEYWORD, MAX_DEPTH, NAME, NameIndex, OPERATOR, OPTION, PIPE, STAGE, SUBQUERY, cased, closest,
    find_function, function, keyword_items, own_node, own_token, starts_with_ignore_case, statement_at, syntax_errors,
    unknown,
};
use crate::backend::NodeKind;
use crate::guard::QueryLanguage;
use crate::guard::logs;
use crate::lsp::catalog::Fetch;
use crate::lsp::complete::completion_list;
use crate::lsp::features::{self, KindTable, Symbol, SymbolKind, TokenType};
use crate::lsp::service::{
    CodeAction, Completion, CompletionKind, CompletionList, Diagnostic, Edit, Features, Highlight, Hover, InlayHint,
    LanguageService, Query, Severity, SignatureHelp,
};
use crate::lsp::syntax::parser::{Lexeme, Parser, SyntaxError};
use crate::lsp::syntax::{Bias, Element, Node, SyntaxKind};
use crate::lsp::words;

// ---------------------------------------------------------------------------
// Kinds and tables
// ---------------------------------------------------------------------------

/// A lone `=`, between a name and its value.
const ASSIGN: SyntaxKind = own_token(0);
/// A macro in backticks, which the guard refuses.
const MACRO: SyntaxKind = own_token(1);
/// `name=value`, an option of a command or a field of a search.
const PAIR: SyntaxKind = own_node(0);
/// `function(...) as name`, `field as name`.
const ALIAS: SyntaxKind = own_node(1);

/// The commands gridpnt runs, as the guard allows them, with their syntax
/// and what each does.
pub static COMMANDS: &[(&str, &str, &str)] = &[
    (
        "search",
        "search <terms>",
        "Keeps the events matching the terms: words, \"phrases\", field=value, AND, OR, NOT.",
    ),
    (
        "where",
        "where <condition>",
        "Keeps the results for which an eval expression is true.",
    ),
    (
        "eval",
        "eval <field>=<expression> [, ...]",
        "Creates or replaces fields from expressions.",
    ),
    (
        "fields",
        "fields [+|-] <field> [, ...]",
        "Keeps (or with -, removes) the fields named; * matches any text.",
    ),
    (
        "table",
        "table <field> [, ...]",
        "Shows only the fields named, in that order, as a table.",
    ),
    (
        "rename",
        "rename <field> AS <new> [, ...]",
        "Renames fields; * matches any text.",
    ),
    (
        "sort",
        "sort [<count>] [+|-]<field> [, ...]",
        "Sorts the results; - is descending. With no count, at most 10,000.",
    ),
    (
        "head",
        "head [<count> | (<condition>)]",
        "Keeps the first results (10 by default).",
    ),
    ("tail", "tail [<count>]", "Keeps the last results (10 by default)."),
    (
        "dedup",
        "dedup [<count>] <field> [, ...] [sortby ...]",
        "Removes results whose fields repeat a result before them.",
    ),
    (
        "stats",
        "stats <function>(<field>) [as <name>] [, ...] [by <field> [, ...]]",
        "Computes statistics, grouped by fields; only the statistics and groups remain.",
    ),
    (
        "eventstats",
        "eventstats <function>(<field>) [as <name>] ... [by <field>, ...]",
        "Computes statistics and adds them to every result of the group.",
    ),
    (
        "streamstats",
        "streamstats <function>(<field>) [as <name>] ... [by <field>, ...]",
        "Adds running statistics, result by result.",
    ),
    (
        "chart",
        "chart <function>(<field>) [over <field>] [by <field>]",
        "Statistics as a table for a chart, one row per `over` value and a column per `by` value.",
    ),
    (
        "timechart",
        "timechart [span=<time>] <function>(<field>) [by <field>]",
        "Statistics over time, one row per time bucket.",
    ),
    (
        "top",
        "top [limit=<n>] <field> [, ...] [by <field>]",
        "The most common values, with count and percent.",
    ),
    (
        "rare",
        "rare [limit=<n>] <field> [, ...] [by <field>]",
        "The least common values, with count and percent.",
    ),
    (
        "bin",
        "bin [span=<size>] <field> [as <name>]",
        "Puts numbers or times into buckets.",
    ),
    (
        "bucket",
        "bucket [span=<size>] <field> [as <name>]",
        "bin under its old name.",
    ),
    (
        "rex",
        "rex [field=<field>] \"<regex>\"",
        "Extracts fields with a regular expression's named groups, (?<name>...).",
    ),
    (
        "regex",
        "regex [<field>=]\"<regex>\"",
        "Keeps the results whose field matches a regular expression.",
    ),
    (
        "spath",
        "spath [input=<field>] [output=<field>] [path=<path>]",
        "Extracts fields from JSON or XML.",
    ),
    (
        "fillnull",
        "fillnull [value=<value>] [<field> ...]",
        "Fills empty fields with a value (0 by default).",
    ),
    (
        "makemv",
        "makemv [delim=<string>] <field>",
        "Splits a field into several values.",
    ),
    (
        "mvexpand",
        "mvexpand <field>",
        "Makes one result per value of a multivalue field.",
    ),
    ("nomv", "nomv <field>", "Joins a multivalue field into one value."),
    (
        "convert",
        "convert <function>(<field>) [as <name>] ...",
        "Converts values, such as ctime(_time) or num(bytes).",
    ),
    (
        "addtotals",
        "addtotals [row=<bool>] [col=<bool>] [<field> ...]",
        "Adds the sum of numeric fields to each result, or a totals row.",
    ),
    (
        "addcoltotals",
        "addcoltotals [<field> ...]",
        "Adds a result with the sum of each numeric column.",
    ),
    (
        "accum",
        "accum <field> [as <name>]",
        "Replaces a field with its running total.",
    ),
    (
        "delta",
        "delta <field> [as <name>] [p=<n>]",
        "The difference between a field's value and its value n results before.",
    ),
    (
        "fieldformat",
        "fieldformat <field>=<expression>",
        "How a field is shown, leaving its value as it is.",
    ),
    (
        "transaction",
        "transaction [<field> ...] [maxspan=<time>] [maxpause=<time>] ...",
        "Groups events into transactions; adds duration and eventcount.",
    ),
    ("reverse", "reverse", "Reverses the order of the results."),
    ("uniq", "uniq", "Removes results identical to the one before."),
    (
        "return",
        "return [<count>] <field> ...",
        "Returns values from a subsearch, as field=value terms.",
    ),
    (
        "format",
        "format",
        "Formats a subsearch's results as a search, ( a=1 ) OR ( a=2 ).",
    ),
    (
        "untable",
        "untable <x-field> <name-field> <value-field>",
        "Turns a table into rows of three fields: xyseries undone.",
    ),
    (
        "xyseries",
        "xyseries <x-field> <y-name-field> <y-data-field>",
        "Turns rows into a table for a chart.",
    ),
    (
        "join",
        "join [type=inner|left] <field> [, ...] [<subsearch>]",
        "Adds the fields of a subsearch's results that match on the fields named.",
    ),
    (
        "append",
        "append [<subsearch>]",
        "Adds the results of a subsearch after the results.",
    ),
    (
        "appendcols",
        "appendcols [<subsearch>]",
        "Adds a subsearch's fields to the results, result by result.",
    ),
    (
        "appendpipe",
        "appendpipe [<commands>]",
        "Adds the results of commands run on the results so far.",
    ),
    (
        "union",
        "union [<subsearch> | <dataset>] ...",
        "Combines the results of datasets and subsearches.",
    ),
    (
        "lookup",
        "lookup <lookup> <field> [AS <field>] [OUTPUT|OUTPUTNEW <field> [AS <name>] ...]",
        "Adds fields from a lookup table, matched on fields.",
    ),
    (
        "inputlookup",
        "inputlookup [append=<bool>] <lookup> [where <terms>]",
        "Reads the rows of a lookup table.",
    ),
    (
        "tstats",
        "tstats <function>(<field>) ... [from datamodel=<name>] [where <terms>] [by <field> ...]",
        "Fast statistics from indexed fields and data model summaries.",
    ),
    (
        "metadata",
        "metadata type=<hosts|sources|sourcetypes> [index=<name>]",
        "The hosts, sources or source types of indexes, with counts and times.",
    ),
    (
        "eventcount",
        "eventcount [index=<name>] [summarize=<bool>]",
        "How many events indexes hold.",
    ),
    (
        "makeresults",
        "makeresults [count=<n>]",
        "Makes results with only _time, for trying expressions.",
    ),
    (
        "iplocation",
        "iplocation <ip-field>",
        "Adds City, Country, Region, lat and lon for an IP address.",
    ),
    (
        "geostats",
        "geostats [latfield=<f>] [longfield=<f>] <function>(<field>) [by <field>]",
        "Statistics by location, for maps.",
    ),
    (
        "predict",
        "predict <field> [algorithm=<name>] [future_timespan=<n>]",
        "Forecasts a time series.",
    ),
    (
        "anomalydetection",
        "anomalydetection [<field> ...]",
        "Finds unusual results.",
    ),
    (
        "cluster",
        "cluster [t=<threshold>] [showcount=<bool>]",
        "Groups similar events; adds cluster_count and cluster_label.",
    ),
    (
        "kmeans",
        "kmeans [k=<n>] <field> ...",
        "Clusters results by numeric fields.",
    ),
    (
        "contingency",
        "contingency <field1> <field2>",
        "Counts of two fields' values against each other.",
    ),
    ("correlate", "correlate", "How often fields appear together."),
    (
        "fieldsummary",
        "fieldsummary [maxvals=<n>]",
        "A summary of every field: counts, distinct values and numbers.",
    ),
    (
        "datamodel",
        "datamodel [<model>] [<dataset>] [search]",
        "The data models, or a dataset's events.",
    ),
    (
        "from",
        "from <datamodel|lookup>:<name>",
        "Reads a data model dataset or a lookup.",
    ),
    (
        "multisearch",
        "multisearch [<subsearch>] [<subsearch>] ...",
        "Runs streaming subsearches at the same time.",
    ),
    (
        "set",
        "set <union|diff|intersect> [<subsearch>] [<subsearch>]",
        "Combines two subsearches' results as sets.",
    ),
    (
        "sistats",
        "sistats <function>(<field>) ... [by <field> ...]",
        "stats for a summary index.",
    ),
    (
        "sichart",
        "sichart <function>(<field>) ...",
        "chart for a summary index.",
    ),
    (
        "sitimechart",
        "sitimechart <function>(<field>) ...",
        "timechart for a summary index.",
    ),
    ("sitop", "sitop <field>", "top for a summary index."),
    ("sirare", "sirare <field>", "rare for a summary index."),
    (
        "mstats",
        "mstats <function>(<metric>) [where <terms>] [by <field>] [span=<time>]",
        "Statistics of metrics in metrics indexes.",
    ),
    (
        "mcatalog",
        "mcatalog values(<field>) [where <terms>] [by <field>]",
        "The metric names and dimensions of metrics indexes.",
    ),
];

fn command_doc(name: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    COMMANDS.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(name))
}

/// Commands whose arguments are statistics: functions with `as`, `by`.
const STATS_COMMANDS: &[&str] = &[
    "stats",
    "eventstats",
    "streamstats",
    "chart",
    "timechart",
    "sistats",
    "sichart",
    "sitimechart",
    "geostats",
    "tstats",
    "mstats",
    "mcatalog",
];

/// Commands whose arguments are eval expressions.
const EXPRESSION_COMMANDS: &[&str] = &["eval", "where", "fieldformat"];

/// Commands whose bare words are fields.
const FIELD_COMMANDS: &[&str] = &[
    "fields",
    "table",
    "rename",
    "sort",
    "dedup",
    "top",
    "rare",
    "bin",
    "bucket",
    "fillnull",
    "makemv",
    "mvexpand",
    "nomv",
    "convert",
    "addtotals",
    "addcoltotals",
    "accum",
    "delta",
    "transaction",
    "return",
    "untable",
    "xyseries",
    "join",
    "iplocation",
    "predict",
    "anomalydetection",
    "kmeans",
    "contingency",
    "sitop",
    "sirare",
];

/// The options each command takes, as `name=value`.
fn options(command: &str) -> &'static [&'static str] {
    match command {
        "search" => &[
            "index",
            "sourcetype",
            "source",
            "host",
            "earliest",
            "latest",
            "eventtype",
            "tag",
            "splunk_server",
        ],
        "stats" | "sistats" => &["allnum", "delim", "partitions"],
        "eventstats" => &["allnum"],
        "streamstats" => &[
            "current",
            "window",
            "global",
            "reset_on_change",
            "reset_before",
            "reset_after",
            "time_window",
        ],
        "chart" | "sichart" => &[
            "cont", "format", "limit", "sep", "useother", "usenull", "otherstr", "nullstr", "agg", "span", "bins",
        ],
        "timechart" | "sitimechart" => &[
            "span",
            "bins",
            "cont",
            "fixedrange",
            "format",
            "limit",
            "partial",
            "sep",
            "useother",
            "usenull",
            "otherstr",
            "nullstr",
            "aligntime",
            "minspan",
            "start",
            "end",
        ],
        "top" | "rare" | "sitop" | "sirare" => &[
            "limit",
            "countfield",
            "percentfield",
            "showcount",
            "showperc",
            "otherstr",
            "useother",
        ],
        "bin" | "bucket" => &["span", "bins", "minspan", "start", "end", "aligntime"],
        "rex" => &["field", "mode", "max_match", "offset_field"],
        "regex" => &["field"],
        "spath" => &["input", "output", "path"],
        "fillnull" => &["value"],
        "makemv" => &["delim", "tokenizer", "allowempty", "setsv"],
        "mvexpand" => &["limit"],
        "convert" => &["timeformat"],
        "addtotals" => &["row", "col", "labelfield", "label", "fieldname"],
        "addcoltotals" => &["labelfield", "label"],
        "dedup" => &["keepevents", "keepempty", "consecutive"],
        "head" => &["limit", "null", "keeplast"],
        "transaction" => &[
            "maxspan",
            "maxpause",
            "maxevents",
            "startswith",
            "endswith",
            "keepevicted",
            "mvlist",
            "delim",
            "connected",
            "unifyends",
            "keeporphans",
        ],
        "join" => &["type", "usetime", "earlier", "overwrite", "max"],
        "append" | "appendcols" => &["extendtimerange", "maxtime", "maxout", "timeout", "override"],
        "union" | "multisearch" => &["maxout", "maxtime", "timeout"],
        "lookup" => &["local", "update", "event_time_field"],
        "inputlookup" => &["append", "strict", "start", "max"],
        "tstats" => &[
            "summariesonly",
            "allow_old_summaries",
            "chunk_size",
            "fillnull_value",
            "prestats",
            "local",
            "append",
            "datamodel",
        ],
        "metadata" => &["type", "index", "splunk_server", "datatype"],
        "eventcount" => &["index", "summarize", "report_size", "list_vix"],
        "makeresults" => &["count", "annotate", "splunk_server", "splunk_server_group"],
        "iplocation" => &["prefix", "allfields", "lang"],
        "geostats" => &[
            "latfield",
            "longfield",
            "outputlatfield",
            "outputlongfield",
            "globallimit",
            "locallimit",
            "binspanlat",
            "binspanlong",
            "maxzoomlevel",
        ],
        "predict" => &[
            "algorithm",
            "future_timespan",
            "holdback",
            "period",
            "upper",
            "lower",
            "suppress",
        ],
        "anomalydetection" => &["method", "action", "pthresh", "cutoff"],
        "cluster" => &[
            "t",
            "delims",
            "showcount",
            "countfield",
            "labelfield",
            "field",
            "labelonly",
            "match",
        ],
        "kmeans" => &["k", "reps", "maxiters", "t", "cfield", "showcentroid", "dt"],
        "contingency" => &[
            "maxrows",
            "maxcols",
            "mincolcover",
            "minrowcover",
            "usetotal",
            "totalstr",
        ],
        "fieldsummary" => &["maxvals"],
        "format" => &["mvsep", "maxresults", "emptystr"],
        "untable" | "xyseries" => &["grouped", "sep", "format"],
        "delta" => &["p"],
        "mstats" => &[
            "prestats",
            "append",
            "backfill",
            "update_period",
            "fillnull_value",
            "chunk_size",
            "span",
        ],
        "mcatalog" => &["prestats", "append"],
        _ => &[],
    }
}

/// Words that are keywords in arguments and searches.
const KEYWORDS: &[&str] = &[
    "as",
    "by",
    "over",
    "output",
    "outputnew",
    "where",
    "from",
    "sortby",
    "and",
    "or",
    "not",
    "in",
    "xor",
];

/// Splunk's own fields, which every event has or Splunk adds.
const DEFAULT_FIELDS: &[&str] = &[
    "_time",
    "_raw",
    "host",
    "source",
    "sourcetype",
    "index",
    "splunk_server",
    "linecount",
    "punct",
    "eventtype",
    "tag",
    "date_hour",
    "date_mday",
    "date_minute",
    "date_month",
    "date_second",
    "date_wday",
    "date_year",
    "date_zone",
];

/// The functions of `stats`, `chart`, `timechart` and their kin.
pub static STATS_FUNCTIONS: &[Function] = &[
    function("avg", "field", "", "The average of the values."),
    function("count", "[field]", "", "How many events, or how many have the field."),
    function("dc", "field", "", "How many distinct values."),
    function("distinct_count", "field", "", "How many distinct values."),
    function("estdc", "field", "", "About how many distinct values."),
    function("earliest", "field", "", "The value of the earliest event."),
    function(
        "earliest_time",
        "field",
        "",
        "When the earliest event with the field happened.",
    ),
    function(
        "first",
        "field",
        "",
        "The first value seen (the latest event, by default order).",
    ),
    function("last", "field", "", "The last value seen."),
    function("latest", "field", "", "The value of the latest event."),
    function(
        "latest_time",
        "field",
        "",
        "When the latest event with the field happened.",
    ),
    function("list", "field", "", "Every value, in order, repeats kept (up to 100)."),
    function("max", "field", "", "The largest value."),
    function("mean", "field", "", "The average of the values."),
    function("median", "field", "", "The middle value."),
    function("min", "field", "", "The smallest value."),
    function("mode", "field", "", "The most common value."),
    function(
        "perc",
        "field",
        "",
        "A percentile, written with its number: perc95(field), p99(field).",
    ),
    function("range", "field", "", "The largest value less the smallest."),
    function(
        "rate",
        "field",
        "",
        "How fast a counter rises: its change over the time between the earliest and latest values.",
    ),
    function("stdev", "field", "", "The sample standard deviation."),
    function("stdevp", "field", "", "The population standard deviation."),
    function("sum", "field", "", "The sum of the values."),
    function("sumsq", "field", "", "The sum of the squares of the values."),
    function("values", "field", "", "Every distinct value, sorted."),
    function("var", "field", "", "The sample variance."),
    function("varp", "field", "", "The population variance."),
    function(
        "per_second",
        "field",
        "",
        "The sum per second of the time bucket (timechart).",
    ),
    function(
        "per_minute",
        "field",
        "",
        "The sum per minute of the time bucket (timechart).",
    ),
    function(
        "per_hour",
        "field",
        "",
        "The sum per hour of the time bucket (timechart).",
    ),
    function(
        "per_day",
        "field",
        "",
        "The sum per day of the time bucket (timechart).",
    ),
];

/// The functions of `eval` and `where`.
pub static EVAL_FUNCTIONS: &[Function] = &[
    function("abs", "x", "", "The absolute value."),
    function(
        "case",
        "condition, value, ...",
        "",
        "The value after the first true condition; `true(), value` gives a default.",
    ),
    function(
        "cidrmatch",
        "cidr, ip",
        "boolean",
        "Whether an IP address is in a CIDR block.",
    ),
    function("ceiling", "x", "", "The number rounded up."),
    function("coalesce", "x, ...", "", "The first argument that is not null."),
    function("cos", "x", "", "The cosine, of radians."),
    function("exact", "expression", "", "The expression computed without rounding."),
    function("exp", "x", "", "e to the power of x."),
    function("false", "", "boolean", "False."),
    function("floor", "x", "", "The number rounded down."),
    function(
        "if",
        "condition, then, else",
        "",
        "`then` when the condition is true, otherwise `else`.",
    ),
    function(
        "in",
        "field, value, ...",
        "boolean",
        "Whether the field equals any of the values.",
    ),
    function("isbool", "x", "boolean", "Whether the value is a boolean."),
    function("isint", "x", "boolean", "Whether the value is an integer."),
    function("isnotnull", "x", "boolean", "Whether the value is not null."),
    function("isnull", "x", "boolean", "Whether the value is null."),
    function("isnum", "x", "boolean", "Whether the value is a number."),
    function("isstr", "x", "boolean", "Whether the value is a string."),
    function("json_array", "value, ...", "", "A JSON array of the values."),
    function(
        "json_extract",
        "json, path, ...",
        "",
        "The values at paths of a JSON value.",
    ),
    function("json_keys", "json", "", "The keys of a JSON object."),
    function(
        "json_object",
        "key, value, ...",
        "",
        "A JSON object of the keys and values.",
    ),
    function("json_valid", "json", "boolean", "Whether the text is valid JSON."),
    function("len", "string", "", "The length of a string in characters."),
    function(
        "like",
        "text, pattern",
        "boolean",
        "Whether the text matches a pattern with % and _.",
    ),
    function("ln", "x", "", "The natural logarithm."),
    function("log", "x, [base]", "", "The logarithm, base 10 unless given."),
    function("lower", "string", "", "The string in lower case."),
    function(
        "ltrim",
        "string, [chars]",
        "",
        "The string without leading spaces or the characters given.",
    ),
    function(
        "match",
        "string, regex",
        "boolean",
        "Whether the string matches a regular expression.",
    ),
    function("max", "x, ...", "", "The largest of the arguments."),
    function("md5", "string", "", "The MD5 hash."),
    function("min", "x, ...", "", "The smallest of the arguments."),
    function("mvappend", "x, ...", "", "A multivalue of every argument's values."),
    function("mvcount", "field", "", "How many values a multivalue field has."),
    function("mvdedup", "field", "", "A multivalue without duplicates."),
    function(
        "mvfilter",
        "condition",
        "",
        "The values of a multivalue field for which the condition is true.",
    ),
    function(
        "mvfind",
        "field, regex",
        "",
        "The position of the first value matching a regular expression.",
    ),
    function("mvindex", "field, start, [end]", "", "Values by position, from 0."),
    function("mvjoin", "field, delimiter", "", "The values joined with a delimiter."),
    function(
        "mvmap",
        "field, expression",
        "",
        "The expression applied to each value.",
    ),
    function(
        "mvrange",
        "start, end, [step]",
        "",
        "A multivalue of numbers in a range.",
    ),
    function("mvsort", "field", "", "The values sorted."),
    function("mvzip", "x, y, [delimiter]", "", "Two multivalues joined pairwise."),
    function("now", "", "", "When the search started, in seconds since 1970."),
    function("null", "", "", "Null."),
    function("nullif", "x, y", "", "Null when the two are equal, otherwise x."),
    function("pi", "", "", "Pi."),
    function("pow", "x, y", "", "x to the power of y."),
    function("printf", "format, value, ...", "", "Values formatted, as C's printf."),
    function("random", "", "", "A random integer from 0 to 2^31-1."),
    function(
        "relative_time",
        "time, specifier",
        "",
        "A time moved by a specifier such as \"-1d@d\".",
    ),
    function(
        "replace",
        "string, regex, replacement",
        "",
        "The string with every match of the regex replaced.",
    ),
    function(
        "round",
        "x, [digits]",
        "",
        "The number rounded to a number of decimals.",
    ),
    function(
        "rtrim",
        "string, [chars]",
        "",
        "The string without trailing spaces or the characters given.",
    ),
    function(
        "searchmatch",
        "search",
        "boolean",
        "Whether the event matches a search.",
    ),
    function("sha1", "string", "", "The SHA-1 hash."),
    function("sha256", "string", "", "The SHA-256 hash."),
    function("sha512", "string", "", "The SHA-512 hash."),
    function("sigfig", "x", "", "The number with its significant figures."),
    function("sin", "x", "", "The sine, of radians."),
    function("split", "string, delimiter", "", "The string split into a multivalue."),
    function("sqrt", "x", "", "The square root."),
    function(
        "strftime",
        "time, format",
        "",
        "A time as text, such as \"%Y-%m-%d %H:%M\".",
    ),
    function("strptime", "string, format", "", "Text read as a time."),
    function("substr", "string, start, [length]", "", "Part of a string, from 1."),
    function("tan", "x", "", "The tangent, of radians."),
    function("time", "", "", "The time the function runs, with microseconds."),
    function("tonumber", "string, [base]", "", "Text read as a number."),
    function(
        "tostring",
        "x, [format]",
        "",
        "A value as text; formats \"hex\", \"commas\" and \"duration\".",
    ),
    function(
        "trim",
        "string, [chars]",
        "",
        "The string without spaces, or the characters given, at either end.",
    ),
    function("true", "", "boolean", "True."),
    function(
        "typeof",
        "x",
        "",
        "The type of a value: Number, String, Boolean, Null or Invalid.",
    ),
    function("upper", "string", "", "The string in upper case."),
    function("urldecode", "url", "", "A URL with its %xx escapes decoded."),
    function(
        "validate",
        "condition, message, ...",
        "",
        "The message of the first false condition.",
    ),
    // Splunk's eval also runs these over a field: functions of convert.
    function("ctime", "field", "", "convert: a time as readable text."),
    function("num", "field", "", "convert: a value as a number."),
    function(
        "dur2sec",
        "field",
        "",
        "convert: a duration such as 01:02:03 in seconds.",
    ),
    function("mktime", "field", "", "convert: readable text as a time."),
    function("auto", "field", "", "convert: a value as a number, if it reads as one."),
];

/// The function called `name` in a command: stats functions after the
/// stats commands, eval functions elsewhere. `perc95` is `perc`.
fn lookup_function(name: &str, stats: bool) -> Option<&'static Function> {
    let stats_name = |n: &str| -> String {
        let trimmed = n.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        match trimmed {
            "p" | "perc" | "exactperc" | "upperperc" => "perc".into(),
            other => other.to_string(),
        }
    };
    if stats {
        find_function(STATS_FUNCTIONS, &stats_name(name)).or_else(|| find_function(EVAL_FUNCTIONS, name))
    } else {
        find_function(EVAL_FUNCTIONS, name).or_else(|| find_function(STATS_FUNCTIONS, &stats_name(name)))
    }
}

pub static SPL_KINDS: KindTable = KindTable {
    tokens: &[
        (COMMAND, TokenType::Keyword),
        (KEYWORD, TokenType::Keyword),
        (OPTION, TokenType::Parameter),
        (FUNCTION, TokenType::Function),
        (FIELD, TokenType::Property),
        (COLLECTION, TokenType::Class),
        (CONSTANT, TokenType::Keyword),
        (OPERATOR, TokenType::Operator),
        (ASSIGN, TokenType::Operator),
        (PIPE, TokenType::Operator),
        (MACRO, TokenType::Function),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::BLOCK_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, SUBQUERY, ARGUMENTS],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

/// How a bracket level's words read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Search terms: words run on, with comparisons split off.
    Search,
    /// A command's arguments: as search terms.
    Arguments,
    /// Eval expressions: names, numbers and operators.
    Expression,
}

#[derive(Debug, Clone, Copy)]
struct Level {
    mode: Mode,
    /// Whether the next word names a command.
    command_next: bool,
}

/// A character of a search word: printable ASCII other than quotes,
/// brackets, `|`, `=`, `,`, `\`, `;` and `` ` ``, as the guard reads words.
fn is_word_char(c: char) -> bool {
    c.is_ascii_graphic() && !"\"'|[]=(),\\;`<>".contains(c)
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The text before the cursor on a `# range` line at the top of a query,
/// when the cursor is on one. The line is read as a header from its first
/// word, `range`, so that it completes while still unfinished, before the
/// guard would read it as one.
fn range_line_before<'q>(q: &'q Query<'_>, at: usize) -> Option<&'q str> {
    let text = q.text();
    let from = q.context.body_start;
    if at < from || at > text.len() {
        return None;
    }
    let start = text[from..at].rfind('\n').map_or(from, |i| from + i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    if !header::is_range_line(text[start..end].trim()) {
        return None;
    }
    // Only lines at the top count: every line above it, back to an empty
    // line, is a range line too.
    for line in text[from..start].lines().rev() {
        if line.trim().is_empty() {
            break;
        }
        if !header::is_range_line(line.trim()) {
            return None;
        }
    }
    Some(&text[start..at])
}

/// Where the header lines (`# range 1h`) end, by the guard's own reading.
fn header_end(text: &str) -> usize {
    match logs::split(text) {
        Ok((_, rest)) => text.len() - rest.len(),
        Err(_) => 0,
    }
}

fn lex(text: &str) -> Vec<Lexeme> {
    let mut out = Vec::new();
    let mut i = 0;
    // Header lines: whitespace and one comment per line.
    let header = header_end(text);
    while i < header {
        let rest = &text[i..header];
        let len = if rest.starts_with([' ', '\t', '\r', '\n']) {
            let len = rest
                .find(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
                .unwrap_or(rest.len());
            out.push(Lexeme {
                kind: SyntaxKind::WHITESPACE,
                len,
            });
            len
        } else {
            let len = rest.find(['\n', '\r']).unwrap_or(rest.len());
            out.push(Lexeme {
                kind: SyntaxKind::LINE_COMMENT,
                len,
            });
            len
        };
        i += len;
    }
    let mut levels = vec![Level {
        mode: Mode::Search,
        command_next: false,
    }];
    // The word before an open bracket, to tell `eval(` from a group.
    let mut last_word = String::new();
    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let level = *levels.last().unwrap_or(&Level {
            mode: Mode::Search,
            command_next: false,
        });
        let (kind, len) = if matches!(c, ' ' | '\t' | '\r' | '\n') {
            (
                SyntaxKind::WHITESPACE,
                rest.find(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
                    .unwrap_or(rest.len()),
            )
        } else if let Some(body) = rest.strip_prefix("```") {
            match body.find("```") {
                Some(at) => (SyntaxKind::BLOCK_COMMENT, at + 6),
                None => (SyntaxKind::UNTERMINATED, rest.len()),
            }
        } else if c == '`' {
            match rest[1..].find('`') {
                Some(at) => (MACRO, at + 2),
                None => (SyntaxKind::UNTERMINATED, rest.len()),
            }
        } else if c == '"' {
            double_quoted(rest)
        } else if c == '\'' {
            single_quoted(rest)
        } else if c == '|' {
            (PIPE, 1)
        } else if c == ',' {
            (COMMA, 1)
        } else if c == '[' || c == '(' {
            (SyntaxKind::OPEN_BRACKET, 1)
        } else if c == ']' || c == ')' {
            (SyntaxKind::CLOSE_BRACKET, 1)
        } else if ["==", "!=", "<=", ">="].iter().any(|op| rest.starts_with(op)) {
            (OPERATOR, 2)
        } else if c == '=' {
            (ASSIGN, 1)
        } else if c == '<' || c == '>' {
            (OPERATOR, 1)
        } else if level.mode == Mode::Expression {
            let template = rest
                .strip_prefix('{')
                .and_then(|r| r.find('}'))
                .filter(|&close| close > 0 && rest[1..1 + close].chars().all(is_name_char));
            if let Some(close) = template {
                // `eval {host}=bytes` names a field after a value.
                (SyntaxKind::WORD, close + 2)
            } else if c.is_ascii_digit() {
                (SyntaxKind::NUMBER, number(rest))
            } else if is_name_start(c) || c == '@' || c == '$' {
                let len = rest[1..]
                    .find(|c: char| !is_name_char(c))
                    .map_or(rest.len(), |at| at + 1);
                (SyntaxKind::WORD, len)
            } else {
                (OPERATOR, c.len_utf8())
            }
        } else if is_word_char(c) {
            let len = rest.find(|c: char| !is_word_char(c)).unwrap_or(rest.len());
            // `status!=200`: the `!=` is an operator of its own.
            let len = match rest[..len].find('!') {
                Some(at) if rest[at..].starts_with("!=") && at > 0 => at,
                _ => len,
            };
            let word = &rest[..len];
            let kind = if word.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && word.starts_with(|c: char| c.is_ascii_digit())
            {
                SyntaxKind::NUMBER
            } else {
                SyntaxKind::WORD
            };
            (kind, len.max(1))
        } else {
            (SyntaxKind::PUNCT, c.len_utf8())
        };
        let kind = if kind == SyntaxKind::WORD && rest[len..].starts_with('(') {
            FUNCTION
        } else {
            kind
        };
        // What the next words are.
        if !kind.is_trivia() {
            let word = &rest[..len];
            let top = levels.last_mut();
            match kind {
                PIPE => {
                    if let Some(top) = top {
                        top.command_next = true;
                    }
                }
                SyntaxKind::WORD | FUNCTION if level.command_next => {
                    let name = word.to_ascii_lowercase();
                    if let Some(top) = top {
                        top.command_next = false;
                        top.mode = if EXPRESSION_COMMANDS.contains(&name.as_str()) {
                            Mode::Expression
                        } else if name == "search" {
                            Mode::Search
                        } else {
                            Mode::Arguments
                        };
                    }
                }
                SyntaxKind::OPEN_BRACKET => {
                    let subsearch = word == "[";
                    let mode = if !subsearch && last_word.eq_ignore_ascii_case("eval") {
                        Mode::Expression
                    } else {
                        level.mode
                    };
                    if levels.len() < MAX_DEPTH * 2 {
                        levels.push(Level {
                            mode: if subsearch { Mode::Search } else { mode },
                            command_next: subsearch,
                        });
                    }
                }
                SyntaxKind::CLOSE_BRACKET => {
                    if levels.len() > 1 {
                        levels.pop();
                    }
                }
                _ => {
                    if let Some(top) = top {
                        top.command_next = false;
                    }
                }
            }
            last_word = word.to_string();
        }
        out.push(Lexeme { kind, len });
        i += len;
    }
    out
}

/// A double-quoted string, a backslash escaping the next character. A line
/// break ends one that never closes.
fn double_quoted(rest: &str) -> (SyntaxKind, usize) {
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
    let mut end = bytes.len();
    while !rest.is_char_boundary(end) {
        end -= 1;
    }
    (SyntaxKind::UNTERMINATED, end)
}

/// A single-quoted field name.
fn single_quoted(rest: &str) -> (SyntaxKind, usize) {
    match rest[1..].find(['\'', '\n', '\r']) {
        Some(at) if rest[1 + at..].starts_with('\'') => (SyntaxKind::QUOTED_NAME, at + 2),
        Some(at) => (SyntaxKind::UNTERMINATED, at + 1),
        None => (SyntaxKind::UNTERMINATED, rest.len()),
    }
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
    pipeline(&mut p, true, 0);
    while !p.at_end() {
        // A `]` with no `[`.
        p.err_and_bump("a `]` or `)` with nothing open before it");
        pipeline(&mut p, false, 0);
    }
    root.complete(&mut p, SyntaxKind::STATEMENT);
    p.finish()
}

/// Stages separated by `|`, up to the `]` that closes a subsearch. At the
/// top, the first stage may be the search, which has no command's name.
fn pipeline(p: &mut Parser<'_>, top: bool, depth: usize) {
    let mut first = true;
    loop {
        if p.at_end() || p.at(SyntaxKind::CLOSE_BRACKET) {
            if first && !top {
                p.error("a subsearch is empty");
            }
            return;
        }
        if p.at(PIPE) {
            p.bump();
            if p.at_end() || p.at(PIPE) || p.at(SyntaxKind::CLOSE_BRACKET) {
                p.error("a command's name follows each `|`");
            }
            stage(p, true, depth);
        } else {
            // The search before the first `|`, or a subsearch's first
            // command.
            stage(p, !(top && first), depth);
        }
        first = false;
    }
}

/// One command and its arguments, to the next `|` or closing `]`.
fn stage(p: &mut Parser<'_>, named: bool, depth: usize) {
    let m = p.start();
    let mut command = "search".to_string();
    if named && (p.at(SyntaxKind::WORD) || p.at(FUNCTION)) {
        command = p.current_text().to_ascii_lowercase();
        p.bump_as(COMMAND);
    } else if named && !p.at(PIPE) && !p.at(SyntaxKind::CLOSE_BRACKET) && !p.at_end() {
        p.error("expected a command's name");
    }
    if EXPRESSION_COMMANDS.contains(&command.as_str()) {
        expression_list(p, depth, command == "eval" || command == "fieldformat");
    } else {
        arguments(p, &command, depth);
    }
    m.complete(p, STAGE);
}

/// A command's arguments: options, fields, terms, functions, `as` and
/// `by`, subsearches.
fn arguments(p: &mut Parser<'_>, command: &str, depth: usize) {
    let fields = FIELD_COMMANDS.contains(&command) || STATS_COMMANDS.contains(&command);
    let mut after_by = false;
    loop {
        match p.current() {
            SyntaxKind::EOF | PIPE => return,
            SyntaxKind::CLOSE_BRACKET => return,
            SyntaxKind::OPEN_BRACKET if p.current_text() == "[" => subsearch(p, depth),
            SyntaxKind::OPEN_BRACKET => group(p, command, depth),
            FUNCTION => call(p, command, depth),
            SyntaxKind::WORD => {
                let word = p.current_text().to_ascii_lowercase();
                if p.nth(1) == ASSIGN || (p.nth(1) == OPERATOR && command == "search") {
                    pair(p, command);
                } else if word == "as" {
                    let m = p.start();
                    p.bump_as(KEYWORD);
                    if p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) || p.at(SyntaxKind::STRING) {
                        p.bump_as(FIELD);
                    } else {
                        p.error("expected the new name after `as`");
                    }
                    m.complete(p, ALIAS);
                } else if KEYWORDS.contains(&word.as_str()) {
                    after_by = matches!(word.as_str(), "by" | "over" | "output" | "outputnew" | "sortby");
                    p.bump_as(KEYWORD);
                } else if STATS_COMMANDS.contains(&command) && !after_by && lookup_function(&word, true).is_some() {
                    // A statistic with no field: `count`.
                    p.bump_as(FUNCTION);
                } else if fields || after_by {
                    p.bump_as(FIELD);
                } else {
                    p.bump_as(NAME);
                }
            }
            SyntaxKind::QUOTED_NAME => p.bump_as(FIELD),
            ASSIGN => p.bump_as(OPERATOR),
            SyntaxKind::PUNCT => p.bump_as(OPERATOR),
            _ => p.bump(),
        }
    }
}

/// `name=value`: an option, or in a search a field compared with a value.
fn pair(p: &mut Parser<'_>, command: &str) {
    let m = p.start();
    let name = p.current_text().to_ascii_lowercase();
    let option = options(command).contains(&name.as_str())
        && (command != "search"
            || matches!(
                name.as_str(),
                "index" | "sourcetype" | "earliest" | "latest" | "source" | "host"
            ));
    p.bump_as(if option && command != "search" { OPTION } else { FIELD });
    p.bump_as(OPERATOR);
    match p.current() {
        SyntaxKind::WORD
        | SyntaxKind::NUMBER
        | SyntaxKind::STRING
        | SyntaxKind::QUOTED_NAME
        | SyntaxKind::UNTERMINATED => {
            if matches!(name.as_str(), "index" | "sourcetype") && command == "search" {
                p.bump_as(COLLECTION);
            } else if matches!(
                name.as_str(),
                "output" | "input" | "field" | "countfield" | "percentfield" | "labelfield"
            ) {
                p.bump_as(FIELD);
            } else {
                p.bump();
            }
        }
        FUNCTION => {
            // `span=` takes no call, but `value=` in some commands may.
            call(p, command, 0);
        }
        _ => p.error("expected a value after `=`"),
    }
    m.complete(p, PAIR);
}

/// `[ subsearch ]`.
fn subsearch(p: &mut Parser<'_>, depth: usize) {
    let m = p.start();
    p.bump();
    if depth >= MAX_DEPTH {
        flat(p);
    } else {
        pipeline(p, false, depth + 1);
    }
    if p.at(SyntaxKind::CLOSE_BRACKET) && p.current_text() == "]" {
        p.bump();
    } else {
        p.error("expected `]` to close the subsearch");
    }
    m.complete(p, SUBQUERY);
}

/// `( terms )` in a search or arguments.
fn group(p: &mut Parser<'_>, command: &str, depth: usize) {
    let m = p.start();
    p.bump();
    if depth >= MAX_DEPTH {
        flat(p);
    } else {
        arguments(p, command, depth + 1);
    }
    if p.at(SyntaxKind::CLOSE_BRACKET) && p.current_text() == ")" {
        p.bump();
    } else {
        p.error("expected `)`");
    }
    m.complete(p, SyntaxKind::GROUP);
}

/// `name(...)`: a function of a statistics command, `TERM(...)` in a
/// search, or an eval function.
fn call(p: &mut Parser<'_>, command: &str, depth: usize) {
    let m = p.start();
    let name = p.current_text().to_ascii_lowercase();
    p.bump_as(FUNCTION);
    let a = p.start();
    p.bump();
    if depth >= MAX_DEPTH {
        flat(p);
    } else if name == "eval"
        || EXPRESSION_COMMANDS.contains(&command)
        || !STATS_COMMANDS.contains(&command) && command != "search"
    {
        // eval(...) inside stats, and eval functions everywhere else.
        argument_expressions(p, depth + 1);
    } else {
        arguments(p, command, depth + 1);
    }
    if p.at(SyntaxKind::CLOSE_BRACKET) && p.current_text() == ")" {
        p.bump();
    } else {
        p.error("expected `)`");
    }
    a.complete(p, ARGUMENTS);
    m.complete(p, CALL);
}

/// Expressions separated by commas, inside a call's brackets.
fn argument_expressions(p: &mut Parser<'_>, depth: usize) {
    loop {
        if p.at_end() || p.at(PIPE) || p.at(SyntaxKind::CLOSE_BRACKET) {
            return;
        }
        if p.at(COMMA) {
            p.bump();
            continue;
        }
        if !expression(p, depth) {
            p.err_and_bump("unexpected text in a function's arguments");
        }
    }
}

/// `eval` and `fieldformat`: `field = expression` separated by commas;
/// `where`: one expression.
fn expression_list(p: &mut Parser<'_>, depth: usize, assignments: bool) {
    if !assignments {
        if !expression(p, depth) && !p.at(PIPE) {
            p.error("expected a condition");
        }
        while !p.at_end() && !p.at(PIPE) && !p.at(SyntaxKind::CLOSE_BRACKET) {
            p.err_and_bump("unexpected text after the condition");
        }
        return;
    }
    loop {
        if p.at_end() || p.at(PIPE) || p.at(SyntaxKind::CLOSE_BRACKET) {
            p.error("expected field=expression");
            return;
        }
        let m = p.start();
        if (p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) || p.at(SyntaxKind::STRING)) && p.nth(1) == ASSIGN {
            p.bump_as(FIELD);
            p.bump_as(OPERATOR);
            if !expression(p, depth) {
                p.error("expected an expression after `=`");
            }
            m.complete(p, ASSIGNMENT);
        } else if p.at(SyntaxKind::OPEN_BRACKET) && p.current_text() == "{" {
            m.abandon(p);
            p.bump();
        } else {
            m.abandon(p);
            p.recover(&[COMMA, PIPE, SyntaxKind::CLOSE_BRACKET], "expected field=expression");
        }
        if !p.eat(COMMA) {
            while !p.at_end() && !p.at(PIPE) && !p.at(SyntaxKind::CLOSE_BRACKET) && !p.at(COMMA) {
                p.err_and_bump("expected `,` between assignments");
            }
            if !p.eat(COMMA) {
                return;
            }
        }
    }
}

const WORD_OPERATORS: &[&str] = &["AND", "OR", "XOR", "LIKE", "IN"];

/// An eval expression: operands joined by operators. False when nothing
/// was there.
fn expression(p: &mut Parser<'_>, depth: usize) -> bool {
    let m = p.start();
    if !operand(p, depth) {
        m.abandon(p);
        return false;
    }
    loop {
        if p.at(OPERATOR) || p.at(ASSIGN) {
            p.bump_as(OPERATOR);
        } else if p.at(SyntaxKind::WORD) && WORD_OPERATORS.iter().any(|w| p.current_text().eq_ignore_ascii_case(w)) {
            p.bump_as(KEYWORD);
        } else {
            break;
        }
        if !operand(p, depth) {
            p.error("expected an expression after the operator");
            break;
        }
    }
    m.complete(p, EXPRESSION);
    true
}

fn operand(p: &mut Parser<'_>, depth: usize) -> bool {
    while at_word(p, "NOT") || (p.at(OPERATOR) && matches!(p.current_text(), "-" | "+" | "!")) {
        let kind = if p.at(OPERATOR) { OPERATOR } else { KEYWORD };
        p.bump_as(kind);
    }
    match p.current() {
        FUNCTION => {
            let m = p.start();
            p.bump();
            let a = p.start();
            p.bump();
            if depth >= MAX_DEPTH {
                flat(p);
            } else {
                argument_expressions(p, depth + 1);
            }
            if p.at(SyntaxKind::CLOSE_BRACKET) && p.current_text() == ")" {
                p.bump();
            } else {
                p.error("expected `)`");
            }
            a.complete(p, ARGUMENTS);
            m.complete(p, CALL);
        }
        SyntaxKind::WORD => {
            let word = p.current_text();
            if ["true", "false", "null"].iter().any(|c| c.eq_ignore_ascii_case(word)) {
                p.bump_as(CONSTANT);
            } else if WORD_OPERATORS.iter().any(|w| w.eq_ignore_ascii_case(word)) {
                return false;
            } else {
                p.bump_as(FIELD);
            }
        }
        SyntaxKind::QUOTED_NAME => p.bump_as(FIELD),
        SyntaxKind::NUMBER | SyntaxKind::STRING | SyntaxKind::UNTERMINATED => p.bump(),
        SyntaxKind::OPEN_BRACKET if p.current_text() == "(" => {
            let m = p.start();
            p.bump();
            if depth >= MAX_DEPTH {
                flat(p);
            } else {
                argument_expressions(p, depth + 1);
            }
            if p.at(SyntaxKind::CLOSE_BRACKET) && p.current_text() == ")" {
                p.bump();
            } else {
                p.error("expected `)`");
            }
            m.complete(p, SyntaxKind::GROUP);
        }
        _ => return false,
    }
    true
}

/// Brackets past the nesting cap: their tokens, flat, to the matching
/// close.
fn flat(p: &mut Parser<'_>) {
    let mut depth = 1usize;
    while !p.at_end() {
        match p.current() {
            SyntaxKind::OPEN_BRACKET => depth += 1,
            SyntaxKind::CLOSE_BRACKET => {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
            _ => {}
        }
        p.bump();
    }
}

// ---------------------------------------------------------------------------
// Fields along the pipeline
// ---------------------------------------------------------------------------

/// A field the results have at some point, and what made it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    name: String,
    detail: String,
}

#[derive(Debug, Clone)]
struct StageInfo {
    range: Range<usize>,
    command: String,
    /// The fields there are when the command starts.
    before: Vec<Field>,
}

#[derive(Debug, Default)]
struct Walk {
    stages: Vec<StageInfo>,
    bindings: Bindings,
    /// What made each field the query defines, by binding.
    details: HashMap<usize, String>,
    /// `index=` and `sourcetype=` values, in the document.
    indexes: Vec<(Range<usize>, String)>,
    sourcetypes: Vec<(Range<usize>, String)>,
}

#[derive(Default)]
struct Tracker {
    walk: Walk,
    current: HashMap<String, usize>,
    scopes: usize,
}

impl Tracker {
    fn define(&mut self, name: &str, range: Range<usize>, detail: String, fields: &mut Vec<Field>) {
        self.scopes += 1;
        self.walk.bindings.add(self.scopes, name, range, true);
        let at = self.walk.bindings.list.len() - 1;
        self.walk.details.insert(at, detail.clone());
        self.current.insert(name.to_string(), self.scopes);
        fields.retain(|f| f.name != name);
        fields.push(Field {
            name: name.to_string(),
            detail,
        });
    }

    fn refer(&mut self, name: &str, range: Range<usize>) {
        if name.contains('*') || name.is_empty() {
            return;
        }
        let scope = self.current.get(name).copied().unwrap_or(0);
        self.walk.bindings.add(scope, name, range, false);
    }
}

/// A field token's name: unquoted when quoted.
fn field_name(text: &str) -> String {
    let text = text.trim_start_matches(['-', '+']);
    if let Some(inner) = text.strip_prefix('\'') {
        return inner.strip_suffix('\'').unwrap_or(inner).to_string();
    }
    if let Some(inner) = text.strip_prefix('"') {
        return inner.strip_suffix('"').unwrap_or(inner).to_string();
    }
    text.to_string()
}

/// The name a statistic gets when it has no `as`: its text, `count` for
/// `count`.
fn statistic_name(call: &Node) -> String {
    call.text().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Follow the fields through a statement's pipeline: the top level, and
/// each subsearch as a pipeline of its own.
fn walk(tree: &Node, start: usize, view: &crate::lsp::catalog::View, fetch: Fetch) -> Walk {
    let mut t = Tracker::default();
    pipeline_walk(&mut t, tree, start, view, fetch, Vec::new());
    for binding in &mut t.walk.bindings.list {
        if binding.scope == 0 {
            binding.renamable = false;
        }
    }
    t.walk
}

fn pipeline_walk(
    t: &mut Tracker,
    node: &Node,
    start: usize,
    view: &crate::lsp::catalog::View,
    fetch: Fetch,
    mut fields: Vec<Field>,
) -> Vec<Field> {
    for (stage_start, element) in toolkit::children(node, start) {
        let Element::Node(stage) = element else { continue };
        if stage.kind != STAGE {
            continue;
        }
        let tokens = toolkit::significant(stage, stage_start);
        let command = match tokens.first() {
            Some(first) if first.item.kind == COMMAND => first.item.text.to_ascii_lowercase(),
            _ => "search".to_string(),
        };
        t.walk.stages.push(StageInfo {
            range: stage_start..stage_start + stage.len(),
            command: command.clone(),
            before: fields.clone(),
        });
        // Subsearches are pipelines of their own.
        for at in stage.nodes(stage_start).into_iter().skip(1) {
            if at.item.kind == SUBQUERY {
                pipeline_walk(t, at.item, at.start, view, fetch, Vec::new());
            }
        }
        stage_walk(t, stage, stage_start, &command, view, fetch, &mut fields);
    }
    fields
}

/// What one command does to the fields.
fn stage_walk(
    t: &mut Tracker,
    stage: &Node,
    start: usize,
    command: &str,
    view: &crate::lsp::catalog::View,
    fetch: Fetch,
    fields: &mut Vec<Field>,
) {
    let before = fields.clone();
    // The stage's own tokens and nodes, outside its subsearches.
    let mut own: Vec<(usize, &Element)> = Vec::new();
    collect_own(stage, start, &mut own);
    let tokens: Vec<(usize, &crate::lsp::syntax::Token)> = own
        .iter()
        .filter_map(|(at, e)| match e {
            Element::Token(token) if !token.kind.is_trivia() => Some((*at, token)),
            _ => None,
        })
        .collect();
    let add_known = |fields: &mut Vec<Field>, name: &str, detail: &str| {
        if !fields.iter().any(|f| f.name == name) {
            fields.push(Field {
                name: name.to_string(),
                detail: detail.to_string(),
            });
        }
    };
    // References, and `as` definitions.
    let mut defined_here: Vec<(String, Range<usize>)> = Vec::new();
    for (i, (at, token)) in tokens.iter().enumerate() {
        if token.kind != FIELD {
            continue;
        }
        let range = *at..*at + token.len();
        let name = field_name(&token.text);
        let after_as = i > 0 && tokens[i - 1].1.kind == KEYWORD && tokens[i - 1].1.text.eq_ignore_ascii_case("as");
        let output = i > 1
            && tokens[i - 1].1.kind == OPERATOR
            && tokens[i - 2].1.kind == OPTION
            && tokens[i - 2].1.text.eq_ignore_ascii_case("output");
        let assigned = i + 1 < tokens.len()
            && tokens[i + 1].1.kind == OPERATOR
            && &*tokens[i + 1].1.text == "="
            && matches!(command, "eval" | "fieldformat")
            && (i == 0 || tokens[i - 1].1.kind == COMMA || tokens[i - 1].1.kind == COMMAND);
        if after_as || output || assigned {
            defined_here.push((name, range));
        } else {
            t.refer(&name, range);
        }
    }
    match command {
        "search" | "where" | "regex" | "head" | "sort" | "dedup" => {
            // Fields a search names exist in the events.
            for (at, token) in &tokens {
                if token.kind == COLLECTION {
                    let range = *at..*at + token.len();
                    let value = field_name(&token.text);
                    let key = tokens
                        .iter()
                        .rev()
                        .find(|(a, t)| *a < range.start && t.kind == FIELD)
                        .map(|(_, t)| t.text.to_ascii_lowercase())
                        .unwrap_or_default();
                    if key == "index" {
                        t.walk.indexes.push((range, value));
                    } else {
                        t.walk.sourcetypes.push((range, value));
                    }
                } else if token.kind == FIELD && command == "search" {
                    add_known(fields, &field_name(&token.text), "from the events");
                }
            }
            if command == "search" {
                catalog_fields(t, view, fetch, fields);
                for name in DEFAULT_FIELDS {
                    add_known(fields, name, "Splunk's default field");
                }
            }
        }
        "makeresults" => {
            fields.clear();
            add_known(fields, "_time", "makeresults");
        }
        "inputlookup" | "from" | "datamodel" | "metadata" | "eventcount" | "fieldsummary" | "union" | "multisearch" => {
            if command == "metadata" {
                fields.clear();
                for name in ["firstTime", "lastTime", "recentTime", "totalCount", "type"] {
                    add_known(fields, name, "metadata");
                }
            }
        }
        _ if STATS_COMMANDS.contains(&command) => {
            // Statistics named by `as` or by their text, and the groups.
            let mut made: Vec<Field> = Vec::new();
            let mut by = false;
            let siblings: Vec<&Element> = stage.children().iter().filter(|e| !e.kind().is_trivia()).collect();
            for (i, element) in siblings.iter().enumerate() {
                let aliased = siblings
                    .get(i + 1)
                    .is_some_and(|next| matches!(next, Element::Node(n) if n.kind == ALIAS));
                match element {
                    Element::Token(token) if token.kind == KEYWORD => {
                        by = matches!(token.text.to_ascii_lowercase().as_str(), "by" | "over");
                    }
                    Element::Token(token) if token.kind == FIELD && by => {
                        let name = field_name(&token.text);
                        let detail = before
                            .iter()
                            .find(|f| f.name == name)
                            .map_or_else(|| "group".to_string(), |f| f.detail.clone());
                        made.retain(|f| f.name != name);
                        made.push(Field { name, detail });
                    }
                    // A statistic with or without a field, named by its
                    // text unless `as` names it.
                    Element::Node(node) if node.kind == CALL && !by && !aliased => made.push(Field {
                        name: statistic_name(node),
                        detail: command.to_string(),
                    }),
                    Element::Token(token) if token.kind == FUNCTION && !by && !aliased => made.push(Field {
                        name: token.text.to_string(),
                        detail: command.to_string(),
                    }),
                    _ => {}
                }
            }
            for (name, range) in &defined_here {
                t.define(name, range.clone(), command.to_string(), &mut made);
            }
            match command {
                "eventstats" | "streamstats" => {
                    for field in made {
                        fields.retain(|f| f.name != field.name);
                        fields.push(field);
                    }
                }
                "timechart" | "sitimechart" => {
                    *fields = made;
                    add_known(fields, "_time", "timechart");
                }
                _ => *fields = made,
            }
            return;
        }
        "top" | "rare" | "sitop" | "sirare" => {
            let listed: Vec<String> = tokens
                .iter()
                .filter(|(_, t)| t.kind == FIELD)
                .map(|(_, t)| field_name(&t.text))
                .collect();
            fields.clear();
            for name in listed {
                add_known(
                    fields,
                    &name,
                    &before
                        .iter()
                        .find(|f| f.name == name)
                        .map_or_else(String::new, |f| f.detail.clone()),
                );
            }
            add_known(fields, "count", command);
            add_known(fields, "percent", command);
        }
        "table" | "fields" => {
            let removing = tokens.get(1).is_some_and(|(_, t)| &*t.text == "-");
            let listed: Vec<String> = tokens
                .iter()
                .filter(|(_, t)| t.kind == FIELD)
                .map(|(_, t)| field_name(&t.text))
                .collect();
            if removing {
                fields.retain(|f| !listed.iter().any(|l| glob(l, &f.name)));
            } else {
                let mut kept: Vec<Field> = Vec::new();
                for pattern in &listed {
                    for field in before.iter().filter(|f| glob(pattern, &f.name)) {
                        if !kept.iter().any(|k| k.name == field.name) {
                            kept.push(field.clone());
                        }
                    }
                    if !pattern.contains('*') && !kept.iter().any(|k| k.name == *pattern) {
                        kept.push(Field {
                            name: pattern.clone(),
                            detail: String::new(),
                        });
                    }
                }
                *fields = kept;
            }
        }
        "rename" => {
            // `old as new`: the old name goes.
            for (i, (_, token)) in tokens.iter().enumerate() {
                let next_is_as = tokens
                    .get(i + 1)
                    .is_some_and(|(_, t)| t.kind == KEYWORD && t.text.eq_ignore_ascii_case("as"));
                if token.kind == FIELD && next_is_as {
                    let old = field_name(&token.text);
                    fields.retain(|f| f.name != old);
                }
            }
        }
        "rex" => {
            for (at, token) in &tokens {
                if token.kind == SyntaxKind::STRING {
                    for (name, range) in group_names(&token.text) {
                        let range = at + range.start..at + range.end;
                        t.define(&name, range, "rex".into(), fields);
                    }
                }
            }
        }
        "iplocation" => {
            for name in ["City", "Country", "Region", "lat", "lon"] {
                add_known(fields, name, "iplocation");
            }
        }
        "transaction" => {
            for name in ["duration", "eventcount", "closed_txn", "field_match_sum"] {
                add_known(fields, name, "transaction");
            }
        }
        "cluster" => {
            for name in ["cluster_count", "cluster_label"] {
                add_known(fields, name, "cluster");
            }
        }
        "addtotals" => add_known(fields, "Total", "addtotals"),
        "lookup" | "join" | "append" | "appendcols" | "appendpipe" | "spath" | "untable" | "xyseries" | "kmeans"
        | "predict" => {}
        _ => {}
    }
    for (name, range) in defined_here {
        t.define(&name, range, command.to_string(), fields);
    }
}

/// The stage's elements outside its subsearches, nested nodes opened.
fn collect_own<'a>(node: &'a Node, start: usize, out: &mut Vec<(usize, &'a Element)>) {
    for (at, child) in toolkit::children(node, start) {
        match child {
            Element::Node(inner) if inner.kind == SUBQUERY => {}
            Element::Node(inner) if inner.kind == CALL || inner.kind == ALIAS => {
                out.push((at, child));
                collect_own(inner, at, out);
            }
            Element::Node(inner) => collect_own(inner, at, out),
            Element::Token(_) => out.push((at, child)),
        }
    }
}

/// The catalog's fields for the indexes and source types a search names:
/// those of every cached source type of the named indexes.
fn catalog_fields(t: &Tracker, view: &crate::lsp::catalog::View, fetch: Fetch, fields: &mut Vec<Field>) {
    let indexes: Vec<String> = t.walk.indexes.iter().map(|(_, i)| i.clone()).collect();
    let sourcetypes: Vec<String> = t.walk.sourcetypes.iter().map(|(_, s)| s.clone()).collect();
    for index in &indexes {
        if index.contains('*') {
            continue;
        }
        let Some(types) = view.cached(std::slice::from_ref(index)) else {
            continue;
        };
        for sourcetype in types
            .iter()
            .filter(|s| sourcetypes.is_empty() || sourcetypes.contains(&s.name))
        {
            let path = [index.clone(), sourcetype.name.clone()];
            for field in view.children(&path, fetch) {
                if field.kind == NodeKind::Column && !fields.iter().any(|f| f.name == field.name) {
                    fields.push(Field {
                        name: field.name.clone(),
                        detail: format!("{} (`{index}`)", toolkit::node_detail(&field)),
                    });
                }
            }
        }
    }
}

/// Whether `name` matches a pattern in which `*` stands for any text.
fn glob(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((head, tail)) => {
            name.len() >= head.len() + tail.len() && name.starts_with(head) && glob_rest(tail, &name[head.len()..])
        }
    }
}

fn glob_rest(pattern: &str, name: &str) -> bool {
    if !pattern.contains('*') {
        return name.ends_with(pattern);
    }
    (0..=name.len()).any(|i| name.is_char_boundary(i) && glob(pattern, &name[i..]))
}

/// The named groups of a regular expression in a string token:
/// `(?<name>...)` and `(?P<name>...)`, with where each name is.
fn group_names(string: &str) -> Vec<(String, Range<usize>)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(open) = string[from..].find("(?") {
        let mut at = from + open + 2;
        if string[at..].starts_with('P') {
            at += 1;
        }
        if string[at..].starts_with('<') && !string[at..].starts_with("<=") && !string[at..].starts_with("<!") {
            let name_start = at + 1;
            if let Some(close) = string[name_start..].find('>') {
                let name = &string[name_start..name_start + close];
                if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    out.push((name.to_string(), name_start..name_start + close));
                }
            }
        }
        from = at;
    }
    out
}

// ---------------------------------------------------------------------------
// The service
// ---------------------------------------------------------------------------

/// What a word being completed is made of: a name, with the `.`, `-`,
/// `:`, `*` and `@` that field, index and wildcard names hold.
fn completes(c: char) -> bool {
    is_name_char(c) || matches!(c, '.' | '-' | ':' | '*' | '@')
}

pub struct SplService;

/// What completion offers at the cursor.
#[derive(Debug, PartialEq, Eq)]
enum Place {
    /// A command's name, after `|` or `[`.
    Command,
    /// The value of `index=`.
    Index,
    /// The value of `sourcetype=`.
    Sourcetype,
    /// Nothing: a value, or a new name after `as`.
    Nothing,
    /// Search terms.
    Search,
    /// A command's arguments.
    Arguments(String),
    /// An eval expression.
    Expression,
}

/// Where the cursor is, from the tokens of the statement before `before`
/// (where the word being typed starts), and which stage it is in.
fn place(statement: &crate::lsp::analysis::Statement, before: usize) -> Place {
    let tokens: Vec<(SyntaxKind, String)> = statement
        .tree
        .tokens(statement.range.start)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia() && t.start + t.item.len() <= before)
        .map(|t| (t.item.kind, t.item.text.to_string()))
        .collect();
    let Some((last_kind, last)) = tokens.last() else {
        return Place::Search;
    };
    if *last_kind == PIPE || (*last_kind == SyntaxKind::OPEN_BRACKET && last == "[") {
        return Place::Command;
    }
    // The command the cursor is in: the last name after a `|` or `[` at
    // this bracket level, and whether the cursor is in brackets inside it.
    let mut depth = 0i32;
    let mut parens = 0i32;
    let mut command = "search".to_string();
    for (kind, text) in tokens.iter().rev() {
        match *kind {
            SyntaxKind::CLOSE_BRACKET if text == "]" => depth += 1,
            SyntaxKind::CLOSE_BRACKET => parens += 1,
            SyntaxKind::OPEN_BRACKET if text == "[" => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            SyntaxKind::OPEN_BRACKET => parens -= 1,
            COMMAND if depth == 0 => {
                command = text.to_ascii_lowercase();
                break;
            }
            _ => {}
        }
    }
    if EXPRESSION_COMMANDS.contains(&command.as_str()) || parens < 0 && STATS_COMMANDS.contains(&command.as_str()) {
        return Place::Expression;
    }
    // A value: of `index=`, of `sourcetype=`, or of anything else.
    if *last_kind == OPERATOR && (last == "=" || last == "!=") {
        let key = tokens
            .iter()
            .rev()
            .nth(1)
            .filter(|(kind, _)| *kind == FIELD || *kind == OPTION);
        return match key.map(|(_, k)| k.to_ascii_lowercase()).as_deref() {
            Some("index") => Place::Index,
            Some("sourcetype") => Place::Sourcetype,
            _ => Place::Nothing,
        };
    }
    if *last_kind == KEYWORD && last.eq_ignore_ascii_case("as") {
        return Place::Nothing;
    }
    if command == "search" {
        Place::Search
    } else {
        Place::Arguments(command)
    }
}

impl SplService {
    fn walk_at<'a>(
        &self,
        q: &'a Query<'_>,
        at: usize,
        fetch: Fetch,
    ) -> Option<(&'a crate::lsp::analysis::Statement, usize, Walk)> {
        let (statement, rel) = statement_at(q, at)?;
        let walk = walk(&statement.tree, statement.range.start, q.catalog, fetch);
        Some((statement, rel, walk))
    }
}

/// The fields at `before`, in the stage that holds it.
fn fields_at(walk: &Walk, before: usize) -> Vec<Field> {
    let stage = walk
        .stages
        .iter()
        .filter(|s| s.range.start <= before)
        .max_by_key(|s| s.range.start);
    let Some(stage) = stage else {
        return DEFAULT_FIELDS
            .iter()
            .map(|n| Field {
                name: n.to_string(),
                detail: "Splunk's default field".into(),
            })
            .collect();
    };
    let mut fields = stage.before.clone();
    if stage.command == "search" {
        for name in DEFAULT_FIELDS {
            if !fields.iter().any(|f| f.name == *name) {
                fields.push(Field {
                    name: name.to_string(),
                    detail: "Splunk's default field".into(),
                });
            }
        }
    }
    // Fields the stage defined before the cursor (`eval a=1, b=a+1`).
    for (at, binding) in walk.bindings.list.iter().enumerate().filter(|(_, b)| b.scope > 0) {
        if let Some(def) = binding.occurrences.iter().find(|o| o.definition)
            && def.range.start >= stage.range.start
            && def.range.end <= before
            && !fields.iter().any(|f| f.name == binding.name)
        {
            fields.push(Field {
                name: binding.name.clone(),
                detail: walk.details.get(&at).cloned().unwrap_or_default(),
            });
        }
    }
    fields
}

impl LanguageService for SplService {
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
        &SPL_KINDS
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        Some(toolkit::typed_range(q.text(), at, completes))
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        // A `# range` line takes a duration, and nothing after it.
        if let Some(before) = range_line_before(q, at) {
            return completion_list(header::complete_range(before, false));
        }
        let (prefix_start, prefix) = toolkit::typed_prefix(q.text(), at, completes);
        let mut out = Vec::new();
        let walked = self.walk_at(q, at, Fetch::Always);
        let place = walked
            .as_ref()
            .map_or(Place::Search, |(statement, _, _)| place(statement, prefix_start));
        let fields = walked
            .as_ref()
            .map(|(_, _, walk)| fields_at(walk, prefix_start))
            .unwrap_or_default();
        let field_items = |out: &mut Vec<Completion>, rank: u8| {
            for field in &fields {
                let label = if field.name.chars().all(|c| is_name_char(c) || c == '.') {
                    field.name.clone()
                } else {
                    format!("'{}'", field.name)
                };
                out.extend(toolkit::name_item(
                    &label,
                    CompletionKind::Field,
                    &field.detail,
                    prefix,
                    rank,
                ));
            }
        };
        let mut more = false;
        match place {
            Place::Command => {
                for (name, syntax, _) in COMMANDS {
                    if starts_with_ignore_case(name, prefix) {
                        out.push(Completion {
                            label: cased(name, prefix),
                            kind: CompletionKind::Function,
                            detail: syntax.to_string(),
                            filter_text: None,
                            rank: 0,
                            snippet: None,
                        });
                    }
                }
            }
            Place::Index => {
                more = toolkit::listing_items(q.catalog, &[], Fetch::Always, prefix, 0, &mut out);
            }
            Place::Sourcetype => {
                let named: Vec<String> = walked
                    .as_ref()
                    .map(|(_, _, walk)| walk.indexes.iter().map(|(_, i)| i.clone()).collect())
                    .unwrap_or_default();
                for (path, listing) in q.catalog.listings() {
                    if path.len() != 1 || (!named.is_empty() && !named.contains(&path[0])) {
                        continue;
                    }
                    for node in listing.iter().filter(|n| n.kind == NodeKind::Table) {
                        out.extend(toolkit::name_item(
                            &node.name,
                            CompletionKind::Class,
                            &format!("{} (`{}`)", toolkit::node_detail(node), path[0]),
                            prefix,
                            0,
                        ));
                    }
                }
            }
            Place::Nothing => {}
            Place::Search => {
                field_items(&mut out, 1);
                for key in ["index=", "sourcetype=", "source=", "host=", "earliest=", "latest="] {
                    out.extend(toolkit::name_item(
                        key,
                        CompletionKind::Keyword,
                        "search term",
                        prefix,
                        0,
                    ));
                }
                if !prefix.is_empty() {
                    out.extend(keyword_items(
                        &["AND", "OR", "NOT", "IN", "TERM", "CASE"],
                        prefix,
                        "keyword",
                        3,
                    ));
                }
            }
            Place::Arguments(command) => {
                field_items(&mut out, 1);
                for option in options(&command) {
                    out.extend(toolkit::name_item(
                        &format!("{option}="),
                        CompletionKind::Keyword,
                        &format!("option of {command}"),
                        prefix,
                        2,
                    ));
                }
                if STATS_COMMANDS.contains(&command.as_str()) {
                    toolkit::function_items(
                        STATS_FUNCTIONS,
                        prefix,
                        0,
                        toolkit::paren_follows(q.text(), at),
                        &mut out,
                    );
                    out.extend(keyword_items(&["by", "as", "over"], prefix, "keyword", 3));
                } else if command == "convert" {
                    for name in ["ctime", "num", "dur2sec", "mktime", "auto"] {
                        if let Some(f) = find_function(EVAL_FUNCTIONS, name) {
                            out.extend(toolkit::name_item(
                                f.name,
                                CompletionKind::Function,
                                &f.label(),
                                prefix,
                                0,
                            ));
                        }
                    }
                } else if !prefix.is_empty() {
                    out.extend(keyword_items(&["as", "by"], prefix, "keyword", 3));
                }
            }
            Place::Expression => {
                field_items(&mut out, 0);
                toolkit::function_items(
                    EVAL_FUNCTIONS,
                    prefix,
                    2,
                    toolkit::paren_follows(q.text(), at),
                    &mut out,
                );
                if !prefix.is_empty() {
                    out.extend(keyword_items(
                        &["AND", "OR", "NOT", "XOR", "LIKE", "IN", "true", "false", "null"],
                        prefix,
                        "keyword",
                        4,
                    ));
                }
            }
        }
        let mut list = completion_list(out);
        list.incomplete |= more;
        list
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        if let Some((name, syntax, summary)) = command_doc(label) {
            return Some(format!("```spl\n{syntax}\n```\n\n{summary} *({name})*"));
        }
        lookup_function(label, true).map(|f| f.card("spl"))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        let (statement, rel, walk) = self.walk_at(q, at, Fetch::Always)?;
        let cover = statement.tree.covering(rel.min(statement.tree.len()), Bias::Right)?;
        let token = cover.token.item;
        let range = statement.range.start + cover.token.start..statement.range.start + cover.token.start + token.len();
        let stats = cover.ancestors().any(|a| {
            a.item.kind == STAGE
                && toolkit::significant(a.item, 0).first().is_some_and(|t| {
                    t.item.kind == COMMAND && STATS_COMMANDS.contains(&t.item.text.to_ascii_lowercase().as_str())
                })
        });
        let markdown = match token.kind {
            COMMAND => {
                let (_, syntax, summary) = command_doc(&token.text)?;
                format!("```spl\n{syntax}\n```\n\n{summary}")
            }
            FUNCTION => lookup_function(&token.text, stats)?.card("spl"),
            COLLECTION => {
                let value = field_name(&token.text);
                if let Some(node) = toolkit::top_node(q.catalog, &value) {
                    let types = q.catalog.children(std::slice::from_ref(&node.name), Fetch::Never);
                    toolkit::catalog_card("index", &node, &types, ("source type", "source types"))
                } else {
                    let found = q
                        .catalog
                        .listings()
                        .filter(|(path, _)| path.len() == 1)
                        .find_map(|(path, nodes)| {
                            nodes
                                .iter()
                                .find(|n| n.name == value)
                                .map(|n| (path[0].clone(), n.clone()))
                        });
                    let (index, node) = found?;
                    format!("**source type** `{}` — {} (index `{index}`)", node.name, node.detail)
                }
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
                        format!("**field** `{name}` — made by `{detail}` (line {line})")
                    }
                    None => {
                        let known = fields_at(&walk, range.start);
                        let field = known.iter().find(|f| f.name == name)?;
                        if field.detail.is_empty() {
                            format!("**field** `{name}`")
                        } else {
                            format!("**field** `{name}` — {}", field.detail)
                        }
                    }
                }
            }
            OPTION => {
                let stage = cover.ancestor(STAGE)?;
                let command = toolkit::significant(stage.item, 0)
                    .first()
                    .map(|t| t.item.text.to_ascii_lowercase())
                    .unwrap_or_default();
                format!("`{}=`: option of `{command}`", token.text)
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
        let (name, argument, call_start) = toolkit::call_at(&statement.tree, rel)?;
        let cover = statement.tree.covering(call_start, Bias::Right)?;
        let stats = cover.ancestors().any(|a| {
            a.item.kind == STAGE
                && toolkit::significant(a.item, 0).first().is_some_and(|t| {
                    t.item.kind == COMMAND && STATS_COMMANDS.contains(&t.item.text.to_ascii_lowercase().as_str())
                })
        });
        Some(lookup_function(&name, stats)?.signature_help(argument))
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        self.walk_at(q, at, Fetch::Never)
            .map(|(_, _, walk)| {
                if walk.bindings.at(at).is_some_and(|(b, _)| b.scope > 0) {
                    walk.bindings.definition(at)
                } else {
                    Vec::new()
                }
            })
            .unwrap_or_default()
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        self.walk_at(q, at, Fetch::Never)
            .map(|(_, _, walk)| walk.bindings.references(at, include_declaration))
            .unwrap_or_default()
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        self.walk_at(q, at, Fetch::Never)
            .map(|(_, _, walk)| walk.bindings.highlights(at))
            .unwrap_or_default()
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        self.walk_at(q, at, Fetch::Never)?.2.bindings.prepare_rename(at)
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        let Some((_, _, walk)) = self.walk_at(q, at, Fetch::Never) else {
            return Ok(Vec::new());
        };
        toolkit::refuse_data_names(&walk.bindings, at)?;
        let name = new_name.trim().trim_matches('\'');
        if name.is_empty() || name.contains(['\'', '"', '|', '[', ']', '\\', '`']) {
            return Err("a field name holds no quotes, `|`, brackets, backslashes or backticks".into());
        }
        let plain = name.chars().all(is_name_char);
        walk.bindings.rename(at, q.text(), |old| {
            Ok(if old.starts_with('\'') || !plain && !old.starts_with('"') {
                format!("'{name}'")
            } else if old.starts_with('"') {
                format!("\"{name}\"")
            } else {
                name.to_string()
            })
        })
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = syntax_errors(q);
        let roots = q.catalog.complete(&[]).map(NameIndex::of);
        for statement in &q.analysis.statements {
            if q.cancel.is_cancelled() {
                break;
            }
            // `index=name` against the cached indexes: a scan of the tokens
            // is enough, with no need to follow the fields.
            if let Some(roots) = &roots {
                let tokens = toolkit::significant(&statement.tree, statement.range.start);
                for (i, token) in tokens.iter().enumerate().skip(2) {
                    let key = &tokens[i - 2].item;
                    if token.item.kind != COLLECTION || key.kind != FIELD || !key.text.eq_ignore_ascii_case("index") {
                        continue;
                    }
                    let index = field_name(&token.item.text);
                    if !index.contains('*') && roots.get_ignore_case(&index).is_none() {
                        out.push(unknown(
                            toolkit::token_range(token),
                            format!("no index called `{index}` in the cached catalog"),
                        ));
                    }
                }
            }
            // A `#` line after the headers is search text, not a comment.
            let text = &*statement.text;
            if !text.contains('#') {
                continue;
            }
            let header = header_end(text);
            let mut offset = header;
            for line in text[header..].split_inclusive('\n') {
                let trimmed = line.trim_start();
                if trimmed.starts_with('#') {
                    let start = statement.range.start + offset + (line.len() - trimmed.len());
                    let end = start + trimmed.trim_end().len();
                    out.push(Diagnostic {
                        range: start..end,
                        severity: Severity::Information,
                        message: "SPL has no `#` comments: Splunk searches for these words".into(),
                        code: Some("not-a-comment".into()),
                    });
                }
                offset += line.len();
            }
        }
        out
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        let Some((statement, rel)) = statement_at(q, range.start) else {
            return Vec::new();
        };
        let Some(cover) = statement.tree.covering(rel.min(statement.tree.len()), Bias::Left) else {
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
            COMMAND if command_doc(&token.text).is_none() => {
                if let Some(near) = closest(&token.text, COMMANDS.iter().map(|(n, _, _)| *n)) {
                    out.push(replace(words::change_to(near), near.to_string()));
                }
            }
            FUNCTION if lookup_function(&token.text, true).is_none() => {
                let names = EVAL_FUNCTIONS.iter().chain(STATS_FUNCTIONS).map(|f| f.name);
                if let Some(near) = closest(&token.text, names) {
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
            lookup_function(name, false).map(|f| f.parameter_list())
        })
    }

    /// Each statement, with its commands inside.
    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        let mut symbols = features::symbols(&q.analysis.tree, q.text(), &SPL_KINDS);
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
/// with `| `. Inside a command, spaces stay where they were (one where
/// there were several, or a line break) and nothing is added between
/// tokens written together: in SPL a space can change what is searched.
fn format_statement(tree: &Node) -> String {
    let mut printer = toolkit::Printer::new();
    let mut depth = 0usize;
    let mut after_comment = false;
    for piece in toolkit::pieces(tree) {
        let kind = piece.kind;
        match kind {
            PIPE if depth == 0 => {
                printer.line();
                printer.write("|");
                printer.space();
                after_comment = false;
                continue;
            }
            SyntaxKind::OPEN_BRACKET if piece.text == "[" => depth += 1,
            SyntaxKind::CLOSE_BRACKET if piece.text == "]" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if kind.is_comment() {
            if piece.broken && !printer.is_empty() {
                printer.line();
            }
        } else if !after_comment {
            if piece.spaced {
                printer.space();
            } else {
                printer.glue();
            }
        }
        printer.token(kind, piece.text);
        after_comment = kind == SyntaxKind::LINE_COMMENT;
    }
    printer.finish()
}

#[cfg(test)]
mod tests {
    use super::super::toolkit::fixture::{Fixture, Listing};
    use super::*;
    use crate::guard;

    const SPLUNK: &[Listing<'static>] = &[
        (
            &[],
            &[
                ("web", NodeKind::Schema, "1,000 events"),
                ("main", NodeKind::Schema, "5 events"),
            ],
        ),
        (
            &["web"],
            &[
                ("access_combined", NodeKind::Table, "900 events"),
                ("nginx", NodeKind::Table, "100 events"),
            ],
        ),
        (
            &["web", "access_combined"],
            &[
                ("_time", NodeKind::Column, "timestamp"),
                ("host", NodeKind::Column, "field"),
                ("source", NodeKind::Column, "field"),
                ("sourcetype", NodeKind::Column, "field"),
                ("_raw", NodeKind::Column, "text"),
            ],
        ),
    ];

    /// The guard corpus's reads, which must parse with no syntax errors.
    const READS: &[&str] = &[
        "index=main",
        "index=main error",
        "index=web sourcetype=access_combined status>=500 earliest=-24h latest=now",
        "error OR warning NOT debug",
        "\"connection refused\"",
        "index=\"web\" sourcetype=\"access_combined\"",
        "index=web (status=404 OR status=500) NOT uri=\"/health\"",
        "index=web status IN (404, 500)",
        "index=web TERM(10.0.0.1) CASE(Error)",
        "search index=main | head 10",
        "index=web | eval action=\"delete\" | where outputlookup=1",
        "index=main | stats count by host",
        "index=main | STATS count BY host",
        "index=web | where status >= 500 | table _time, host, status",
        "index=web | where status!=200 AND bytes<=1024",
        "index=web | where like(uri, \"%/api/%\")",
        "index=web | eval kb=bytes/1024, slow=if(duration>1, \"yes\", \"no\") | fields host, kb, slow",
        "index=web | stats count(eval(status=\"500\")) as errors",
        "index=web | rename clientip AS ip | sort - count | head 20",
        "index=web | timechart span=1h count by status",
        "index=web | chart count over host by status",
        "index=web | top limit=5 uri | rare useragent",
        "index=web | bin _time span=5m | stats avg(bytes) as avg_bytes by _time",
        r#"index=web | rex field=_raw "user=(?<user>\w+)" | stats dc(user)"#,
        r#"index=web | regex _raw="^\d{3} [a-z]+""#,
        "index=web | spath input=payload path=user.id output=uid",
        "index=web | fillnull value=0 bytes | makemv delim=\",\" tags | mvexpand tags | nomv tags",
        "index=web | convert ctime(_time) | addtotals | addcoltotals",
        "index=web | accum count | delta count as change | fieldformat count=tostring(count, \"commas\")",
        "index=web | transaction clientip maxspan=5m | reverse | uniq",
        "index=web | eventstats avg(bytes) as avg | streamstats count",
        "| makeresults count=5 | eval n=random()",
        "| tstats count where index=* by index, sourcetype",
        "| metadata type=sourcetypes index=main",
        "| inputlookup max=10 users.csv where active=1",
        "index=web | lookup users uid OUTPUT name AS user_name",
        "index=web [search index=auth action=failure | fields clientip | format]",
        "index=web [| inputlookup bad_ips.csv | fields clientip]",
        "index=web | join type=left clientip [search index=geo | fields clientip, country]",
        "| union [search index=a] [search index=b]",
        "index=web [search index=a [search index=b | fields host] | fields host]",
        "index=web \"a | collect index=x\"",
        r#"index=web | eval msg="say \"hi\" | delete""#,
        "index=web | eval x='field name' + 1 | where 'other field'=\"v\"",
        "index=web\n| stats count\n| sort -count",
        "# range 24h\nindex=web | stats count",
        "# RANGE 7d\n| tstats count where index=* by index",
        "index=web #hashtag",
    ];

    #[test]
    fn the_guards_reads_parse_without_errors() {
        for text in READS {
            let (tree, errors) = parse(text);
            assert!(errors.is_empty(), "{text}: {errors:?}");
            assert_eq!(tree.text(), *text);
            assert!(
                guard::classify_in(QueryLanguage::Spl, text).allowed_read_only(),
                "{text}"
            );
        }
        for (name, _, _) in COMMANDS {
            let text = format!("index=web | {name} x");
            assert!(
                guard::classify_in(QueryLanguage::Spl, &text).allowed_read_only()
                    || *name == "from"
                    || *name == "union",
                "{name}"
            );
        }
    }

    fn kinds(text: &str) -> Vec<(String, SyntaxKind)> {
        let (tree, _) = parse(text);
        toolkit::significant(&tree, 0)
            .into_iter()
            .map(|t| (t.item.text.to_string(), t.item.kind))
            .collect()
    }

    #[test]
    fn words_read_as_splunk_reads_them() {
        let k = kinds("index=web status>=500 | eval kb=bytes/1024 | stats avg(bytes) as avg by host");
        assert!(k.contains(&("index".into(), FIELD)));
        assert!(k.contains(&("web".into(), COLLECTION)));
        assert!(k.contains(&(">=".into(), OPERATOR)));
        assert!(k.contains(&("stats".into(), COMMAND)));
        assert!(k.contains(&("/".into(), OPERATOR)));
        assert!(k.contains(&("avg".into(), FUNCTION)));
        assert!(k.contains(&("host".into(), FIELD)));
        // A search word keeps its dots and slashes; eval splits them.
        let k = kinds("uri=/api/v1 | eval x=a.\"-\".b");
        assert!(
            k.contains(&("/api/v1".into(), SyntaxKind::WORD)) || k.contains(&("/api/v1".into(), NAME)),
            "{k:?}"
        );
        assert!(k.contains(&(".".into(), OPERATOR)), "{k:?}");
        // Header lines are comments; a `#` later is a word.
        let k = kinds("# range 1h\nindex=web #tag");
        assert_eq!(k[0].0, "index");
        let (_, errors) = parse("index=web | stats count(x");
        assert_eq!(errors[0].message, "expected `)`");
        let (_, errors) = parse("index=web | ");
        assert_eq!(errors[0].message, "a command's name follows each `|`");
    }

    #[test]
    fn commands_indexes_and_sourcetypes_complete_by_place() {
        let f = Fixture::new("spl", "index=web | st‸");
        assert_eq!(f.labels(), ["stats", "streamstats"]);
        let f = Fixture::with_catalog("spl", "index=‸", SPLUNK);
        assert_eq!(f.labels(), ["main", "web"]);
        let f = Fixture::with_catalog("spl", "index=web sourcetype=‸", SPLUNK);
        assert_eq!(f.labels(), ["access_combined", "nginx"]);
        let f = Fixture::new("spl", "index=web [‸");
        assert!(f.offers("search") && f.offers("inputlookup"));
        // Nothing gridpnt refuses.
        let f = Fixture::new("spl", "index=web | coll‸");
        assert!(f.labels().is_empty(), "{:?}", f.labels());
    }

    #[test]
    fn a_range_header_line_completes_only_what_it_takes() {
        // A duration after `# range`, while the line is still being typed.
        let f = Fixture::with_catalog("spl", "# range ‸\nindex=web | head 1", SPLUNK);
        let labels = f.labels();
        assert!(labels.contains(&"1h".to_string()), "{labels:?}");
        assert!(!labels.iter().any(|l| l.ends_with('=') || l == "web"), "{labels:?}");
        let f = Fixture::new("spl", "# range 1‸\nindex=web");
        assert!(f.labels().iter().all(|l| l.starts_with('1')), "{:?}", f.labels());
        // A Splunk search takes no step, and nothing comes after the range.
        let f = Fixture::new("spl", "# range 6h ‸\nindex=web");
        assert!(f.labels().is_empty(), "{:?}", f.labels());
    }

    #[test]
    fn fields_follow_the_pipeline() {
        let f = Fixture::with_catalog("spl", "index=web sourcetype=access_combined | table ho‸", SPLUNK);
        assert_eq!(f.labels()[0], "host");
        let f = Fixture::new("spl", "index=web | eval kb=bytes/1024 | where k‸");
        assert_eq!(f.labels()[0], "kb");
        // After stats only its statistics and groups remain.
        let f = Fixture::new(
            "spl",
            "index=web | stats count, avg(bytes) as avg_bytes by host | sort ‸",
        );
        let labels = f.labels();
        assert!(
            labels.contains(&"count".to_string()) && labels.contains(&"avg_bytes".to_string()),
            "{labels:?}"
        );
        assert!(labels.contains(&"host".to_string()));
        assert!(!labels.contains(&"_raw".to_string()), "{labels:?}");
        // rex named groups and rename.
        let f = Fixture::new(
            "spl",
            r#"index=web | rex "user=(?<user>\w+)" | rename user as who | table w‸"#,
        );
        assert_eq!(f.labels()[0], "who");
        // Statistics functions after stats, eval functions in eval.
        let f = Fixture::new("spl", "index=web | stats di‸");
        assert_eq!(f.labels()[0], "distinct_count");
        let f = Fixture::new("spl", "index=web | eval x=substr(‸");
        assert!(f.offers("_raw"));
        let f = Fixture::new("spl", "index=web | timechart sp‸");
        assert!(f.offers("span="));
    }

    #[test]
    fn created_fields_have_definitions_references_and_renames() {
        let text = "index=web | eval kb=bytes/1024 | where kb > 1 | table k‸b";
        let f = Fixture::new("spl", text);
        let q = f.query();
        let start = text.find("kb").unwrap();
        let expected = start..start + 2;
        assert_eq!(f.service().definition(&q, f.cursor), [expected]);
        assert_eq!(f.service().references(&q, f.cursor, false).len(), 2);
        assert_eq!(
            f.renamed("kilobytes").unwrap(),
            "index=web | eval kilobytes=bytes/1024 | where kilobytes > 1 | table kilobytes"
        );
        let f = Fixture::new("spl", "index=web | stats avg(bytes) as av‸g by host | where avg > 1");
        assert_eq!(
            f.renamed("mean").unwrap(),
            "index=web | stats avg(bytes) as mean by host | where mean > 1"
        );
        // Splunk's own fields are not the query's to rename.
        let f = Fixture::new("spl", "index=web | table ho‸st");
        assert!(f.service().prepare_rename(&f.query(), f.cursor).is_none());
        assert_eq!(
            f.renamed("server").unwrap_err(),
            "`host` comes from the data, not from this query, so it cannot be renamed here"
        );
    }

    #[test]
    fn hover_explains_commands_functions_and_catalog_names() {
        let f = Fixture::new("spl", "index=web | time‸chart count");
        assert!(f.hover().starts_with("```spl\ntimechart"), "{}", f.hover());
        let f = Fixture::new("spl", "index=web | stats d‸c(user)");
        assert!(f.hover().contains("dc(field)"), "{}", f.hover());
        let f = Fixture::new("spl", "index=web | eval x=rou‸nd(a, 2)");
        assert!(f.hover().contains("round(x, [digits])"), "{}", f.hover());
        let f = Fixture::with_catalog("spl", "index=w‸eb", SPLUNK);
        assert!(f.hover().starts_with("**index** `web` — 1,000 events"), "{}", f.hover());
        let f = Fixture::with_catalog("spl", "index=web sourcetype=ngi‸nx", SPLUNK);
        assert_eq!(f.hover(), "**source type** `nginx` — 100 events (index `web`)");
        let f = Fixture::new("spl", "index=web | eval kb=bytes/1024 | where k‸b > 1");
        assert_eq!(f.hover(), "**field** `kb` — made by `eval` (line 1)");
    }

    #[test]
    fn signature_help_and_parameter_hints_for_functions() {
        let f = Fixture::new("spl", "index=web | eval x=substr(name, 2, ‸");
        let help = f.service().signature_help(&f.query(), f.cursor).unwrap();
        assert_eq!(help.signatures[0].label, "substr(string, start, [length])");
        assert_eq!(help.active_parameter, 2);
        let f = Fixture::new("spl", "index=web | eval x=round(bytes, 2)");
        let hints: Vec<String> = f
            .service()
            .inlay_hints(&f.query(), 0..f.text().len())
            .into_iter()
            .map(|h| h.label)
            .collect();
        assert_eq!(hints, ["digits:"]);
    }

    #[test]
    fn diagnostics_name_unknown_indexes_and_false_comments() {
        let f = Fixture::with_catalog(
            "spl",
            "index=wbe | stats count\n\nindex=web*\n# not a comment\n| head 1",
            SPLUNK,
        );
        assert_eq!(
            f.messages(),
            [
                "no index called `wbe` in the cached catalog",
                "SPL has no `#` comments: Splunk searches for these words"
            ]
        );
        let f = Fixture::new("spl", "index=web | stast‸ count");
        assert_eq!(f.actions()[0].title, "Change to `stats`");
    }

    #[test]
    fn formatting_puts_each_command_on_its_line_and_keeps_words_together() {
        let f = Fixture::new(
            "spl",
            "# range 1h\nindex=web   status>=500|stats count  by host|  sort -count",
        );
        assert_eq!(
            f.formatted(),
            "# range 1h\nindex=web status>=500\n| stats count by host\n| sort -count"
        );
        let f = Fixture::new("spl", "index=web [search index=a | fields x] | head 5");
        assert_eq!(f.formatted(), "index=web [search index=a | fields x]\n| head 5");
        let f = Fixture::new("spl", "| makeresults\n|  eval a=1");
        assert_eq!(f.formatted(), "| makeresults\n| eval a=1");
    }

    #[test]
    fn the_corpus_formats_stably_and_every_prefix_reads() {
        super::super::toolkit::fixture::corpus("spl", READS);
    }

    #[test]
    fn deep_nesting_and_two_mebibytes_are_read() {
        let depth = super::super::toolkit::fixture::DEPTH;
        let deep = format!("index=web | eval x={}1{}", "(".repeat(depth), ")".repeat(depth));
        let big = format!("index=web{}", " term".repeat(450_000));
        super::super::toolkit::fixture::robustness("spl", &deep, &big);
    }
}
