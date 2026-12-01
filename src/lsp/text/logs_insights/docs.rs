//! The Logs Insights query language's commands, functions and fields, for
//! completion, hover and signature help. The commands are the ones the
//! guard lets a query use (no `SOURCE`, `join`, `lookup` or subquery).
//! (D-052)

use crate::lsp::text::docs::{Doc, doc};

pub const COMMANDS: &[Doc] = &[
    doc(
        "fields",
        &["expression [as name], ..."],
        "",
        "Picks the fields to show, and computes new ones.",
    ),
    doc(
        "display",
        &["field, ..."],
        "",
        "Shows only the listed fields in the results.",
    ),
    doc(
        "filter",
        &["condition"],
        "",
        "Keeps the log events for which the condition is true.",
    ),
    doc(
        "filterIndex",
        &["field = value | field in [value, ...]"],
        "",
        "Like filter, but reads only the log events a field index says may match, which scans less.",
    ),
    doc(
        "where",
        &["condition"],
        "",
        "Keeps the log events for which the condition is true (as filter does).",
    ),
    doc(
        "stats",
        &["aggregation(...) [as name], ...", "[by expression [as name], ...]"],
        "",
        "Aggregates the log events, by group; `by bin(5m)` groups them by time.",
    ),
    doc(
        "sort",
        &["expression [asc | desc], ..."],
        "",
        "Sorts the results, ascending unless desc is given.",
    ),
    doc("limit", &["N"], "", "Keeps at most N results."),
    doc(
        "parse",
        &["field \"text * text\" as name, ... | field /(?<name>regexp)/"],
        "",
        "Makes fields from a field's text: each `*` of a glob, or each named group of a regex.",
    ),
    doc(
        "dedup",
        &["field, ..."],
        "",
        "Keeps the first log event of each combination of the fields' values.",
    ),
    doc(
        "pattern",
        &["field"],
        "",
        "Groups the log events into the patterns of a field's text.",
    ),
    doc(
        "diff",
        &[],
        "",
        "Compares the patterns of this time range with those of the time range before it.",
    ),
    doc(
        "unmask",
        &["field"],
        "",
        "Shows a field with its masked data uncovered, where IAM allows it.",
    ),
    doc(
        "unnest",
        &["field into name"],
        "",
        "Turns each item of a JSON list into a log event of its own.",
    ),
];

/// Aggregations, for `stats`.
pub const AGGREGATIONS: &[Doc] = &[
    doc("avg", &["field"], "", "The average of the values."),
    doc(
        "count",
        &["[field | *]"],
        "",
        "The number of log events; with a field, of those where it is present.",
    ),
    doc(
        "count_distinct",
        &["field"],
        "",
        "The number of distinct values (an estimate beyond 10,000).",
    ),
    doc("max", &["field"], "", "The largest value."),
    doc("min", &["field"], "", "The smallest value."),
    doc(
        "pct",
        &["field", "percentile"],
        "",
        "The value at a percentile from 0 to 100, as in pct(@duration, 99).",
    ),
    doc("stddev", &["field"], "", "The standard deviation of the values."),
    doc("sum", &["field"], "", "The sum of the values."),
    doc(
        "earliest",
        &["field"],
        "",
        "The value from the log event with the earliest timestamp.",
    ),
    doc(
        "latest",
        &["field"],
        "",
        "The value from the log event with the latest timestamp.",
    ),
    doc("sortsFirst", &["field"], "", "The value that sorts first."),
    doc("sortsLast", &["field"], "", "The value that sorts last."),
];

/// Functions that work on one log event at a time.
pub const FUNCTIONS: &[Doc] = &[
    doc("abs", &["number"], "", "The absolute value."),
    doc("ceil", &["number"], "", "The number rounded up."),
    doc("floor", &["number"], "", "The number rounded down."),
    doc("greatest", &["number..."], "", "The largest of the numbers."),
    doc("least", &["number..."], "", "The smallest of the numbers."),
    doc("log", &["number"], "", "The natural logarithm."),
    doc("sqrt", &["number"], "", "The square root."),
    doc(
        "bin",
        &["period"],
        "",
        "The timestamp rounded down to a period such as 5m, for grouping by time.",
    ),
    doc(
        "datefloor",
        &["timestamp", "period"],
        "",
        "A timestamp rounded down to a period.",
    ),
    doc(
        "dateceil",
        &["timestamp", "period"],
        "",
        "A timestamp rounded up to a period.",
    ),
    doc(
        "fromMillis",
        &["milliseconds"],
        "",
        "Milliseconds since the epoch as a timestamp.",
    ),
    doc(
        "toMillis",
        &["timestamp"],
        "",
        "A timestamp as milliseconds since the epoch.",
    ),
    doc("concat", &["string..."], "", "The strings joined."),
    doc(
        "ltrim",
        &["string", "[characters]"],
        "",
        "The string without leading whitespace (or the characters).",
    ),
    doc(
        "rtrim",
        &["string", "[characters]"],
        "",
        "The string without trailing whitespace (or the characters).",
    ),
    doc(
        "trim",
        &["string", "[characters]"],
        "",
        "The string without whitespace (or the characters) at either end.",
    ),
    doc("strlen", &["string"], "", "The length of the string."),
    doc("toupper", &["string"], "", "The string in upper case."),
    doc("tolower", &["string"], "", "The string in lower case."),
    doc(
        "substr",
        &["string", "start", "[length]"],
        "",
        "Part of the string, from `start` (counting from 0).",
    ),
    doc(
        "replace",
        &["string", "search", "replacement"],
        "",
        "The string with every `search` replaced.",
    ),
    doc(
        "strcontains",
        &["string", "search"],
        "",
        "1 when the string contains `search`, else 0.",
    ),
    doc(
        "isempty",
        &["value"],
        "",
        "Whether the value is missing or an empty string.",
    ),
    doc(
        "isblank",
        &["value"],
        "",
        "Whether the value is missing, empty or only whitespace.",
    ),
    doc("ispresent", &["field"], "", "Whether the log event has the field."),
    doc("coalesce", &["value..."], "", "The first value that is present."),
    doc(
        "isValidIp",
        &["string"],
        "",
        "Whether the string is an IPv4 or IPv6 address.",
    ),
    doc("isValidIpV4", &["string"], "", "Whether the string is an IPv4 address."),
    doc("isValidIpV6", &["string"], "", "Whether the string is an IPv6 address."),
    doc(
        "isIpInSubnet",
        &["ip", "subnet"],
        "",
        "Whether the address is in a subnet such as \"10.0.0.0/8\".",
    ),
    doc(
        "isIpv4InSubnet",
        &["ip", "subnet"],
        "",
        "Whether the IPv4 address is in the subnet.",
    ),
    doc(
        "isIpv6InSubnet",
        &["ip", "subnet"],
        "",
        "Whether the IPv6 address is in the subnet.",
    ),
];

/// The fields Logs Insights gives every log event, and Lambda's own.
pub const BUILT_IN_FIELDS: &[Doc] = &[
    doc("@timestamp", &[], "", "When the event happened."),
    doc("@message", &[], "", "The raw log event."),
    doc("@logStream", &[], "", "The log stream the event was written to."),
    doc(
        "@log",
        &[],
        "",
        "The log group the event belongs to, as account-id:log-group-name.",
    ),
    doc("@ingestionTime", &[], "", "When CloudWatch Logs received the event."),
    doc("@ptr", &[], "", "A reference to the event, for fetching it whole."),
    doc("@requestId", &[], "", "Lambda: the request's id."),
    doc(
        "@duration",
        &[],
        "",
        "Lambda: how long the invocation ran, in milliseconds.",
    ),
    doc(
        "@billedDuration",
        &[],
        "",
        "Lambda: the billed duration, in milliseconds.",
    ),
    doc("@type", &[], "", "Lambda: the kind of event, such as REPORT."),
    doc("@maxMemoryUsed", &[], "", "Lambda: the most memory used, in bytes."),
    doc("@memorySize", &[], "", "Lambda: the memory configured, in bytes."),
];

/// The words that join conditions and order results.
pub const WORDS: &[Doc] = &[
    doc("and", &[], "", "Both conditions must be true."),
    doc("or", &[], "", "Either condition may be true."),
    doc("not", &[], "", "The condition must be false."),
    doc(
        "like",
        &["\"text\" | /regexp/"],
        "",
        "Whether the value contains the text, or matches the regex.",
    ),
    doc("in", &["[value, ...]"], "", "Whether the value is one of the list's."),
    doc("as", &["name"], "", "Names the value before it."),
    doc("by", &["expression, ..."], "", "Groups the aggregations of stats."),
    doc("asc", &[], "", "Sorts ascending."),
    doc("desc", &[], "", "Sorts descending."),
    doc("into", &["name"], "", "Names the field each item of the list becomes."),
];

pub fn command(name: &str) -> Option<&'static Doc> {
    COMMANDS.iter().find(|d| d.name.eq_ignore_ascii_case(name))
}

/// A function or aggregation, by name (case is ignored, as Logs Insights
/// ignores it).
pub fn function(name: &str) -> Option<&'static Doc> {
    AGGREGATIONS
        .iter()
        .chain(FUNCTIONS)
        .find(|d| d.name.eq_ignore_ascii_case(name))
}

pub fn is_aggregation(name: &str) -> bool {
    AGGREGATIONS.iter().any(|d| d.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::{QueryLanguage, classify_in};

    #[test]
    fn the_commands_listed_are_the_ones_the_guard_allows() {
        for command in COMMANDS {
            let text = format!("{} x", command.name);
            let verdict = classify_in(QueryLanguage::LogsInsights, &text);
            assert!(verdict.allowed_read_only(), "{text}: {verdict:?}");
        }
    }
}
