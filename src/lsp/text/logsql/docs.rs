//! LogsQL's pipes, filters and functions, for completion, hover and
//! signature help. The pipes and filter functions are the ones the guard
//! lets a query use. (D-052)

use crate::lsp::text::docs::{Doc, doc};

/// The pipes, each with its syntax. Aliases come after the pipe they name.
pub const PIPES: &[Doc] = &[
    doc(
        "block_stats",
        &[],
        "",
        "Statistics about the data blocks the query reads, for tuning.",
    ),
    doc("blocks_count", &[], "", "The number of data blocks the query reads."),
    doc(
        "coalesce",
        &["(field, ...)", "as result"],
        "",
        "The first value that is not empty among the fields, as a new field.",
    ),
    doc(
        "collapse_nums",
        &["[at field]", "[prettify]"],
        "",
        "Replaces the numbers in a field (`_msg` unless given) with `<N>`.",
    ),
    doc(
        "copy",
        &["field as new_name, ..."],
        "",
        "Copies fields under new names.",
    ),
    doc(
        "cp",
        &["field as new_name, ..."],
        "",
        "Copies fields under new names (another name for copy).",
    ),
    doc(
        "decolorize",
        &["[field]"],
        "",
        "Removes ANSI colour codes from a field (`_msg` unless given).",
    ),
    doc("delete", &["field, ..."], "", "Drops the listed fields."),
    doc(
        "del",
        &["field, ..."],
        "",
        "Drops the listed fields (another name for delete).",
    ),
    doc(
        "rm",
        &["field, ..."],
        "",
        "Drops the listed fields (another name for delete).",
    ),
    doc(
        "drop",
        &["field, ..."],
        "",
        "Drops the listed fields (another name for delete).",
    ),
    doc("drop_empty_fields", &[], "", "Drops the fields whose value is empty."),
    doc(
        "extract",
        &[
            "[if (filters)] \"text <field> text\"",
            "[from field]",
            "[keep_original_fields] [skip_empty_results]",
        ],
        "",
        "Makes fields from a text pattern: each `<name>` captures what stands there (`<_>` skips it).",
    ),
    doc(
        "extract_regexp",
        &[
            "[if (filters)] \"(?P<field>regexp)\"",
            "[from field]",
            "[keep_original_fields] [skip_empty_results]",
        ],
        "",
        "Makes a field for each named group of a regular expression.",
    ),
    doc(
        "facets",
        &[
            "[limit]",
            "[max_values_per_field N] [max_value_len N] [keep_const_fields]",
        ],
        "",
        "The most frequent values of every field, with how many logs hold each.",
    ),
    doc(
        "field_names",
        &[],
        "",
        "The names of the fields of the logs, with how many logs hold each.",
    ),
    doc(
        "field_values",
        &["field", "[limit N]"],
        "",
        "The values of a field, with how many logs hold each.",
    ),
    doc("fields", &["field, ..."], "", "Keeps only the listed fields."),
    doc(
        "keep",
        &["field, ..."],
        "",
        "Keeps only the listed fields (another name for fields).",
    ),
    doc(
        "filter",
        &["filters"],
        "",
        "Keeps the logs the filters match, as the filters before the first pipe do.",
    ),
    doc(
        "where",
        &["filters"],
        "",
        "Keeps the logs the filters match (another name for filter).",
    ),
    doc(
        "first",
        &["[N]", "by (field [desc], ...)"],
        "",
        "The first N logs (1 unless given) in the order of the fields.",
    ),
    doc(
        "format",
        &[
            "[if (filters)] \"text <field> text\"",
            "[as result]",
            "[keep_original_fields] [skip_empty_results]",
        ],
        "",
        "Makes a field (`_msg` unless given) from a template of other fields.",
    ),
    doc(
        "generate_sequence",
        &["N"],
        "",
        "N logs numbered from 0, with no input.",
    ),
    doc(
        "hash",
        &["(field)", "as result"],
        "",
        "A hash of a field's value, as a new field.",
    ),
    doc(
        "join",
        &["by (field, ...)", "(query)", "[inner]", "[prefix \"text\"]"],
        "",
        "Adds the fields of the logs another query returns, where the listed fields are equal.",
    ),
    doc(
        "json_array_concat",
        &["(field)", "as result"],
        "",
        "A field's JSON array of strings joined into one string.",
    ),
    doc(
        "json_array_len",
        &["(field)", "as result"],
        "",
        "The number of items in a field's JSON array.",
    ),
    doc(
        "last",
        &["[N]", "by (field [desc], ...)"],
        "",
        "The last N logs (1 unless given) in the order of the fields.",
    ),
    doc(
        "len",
        &["(field)", "as result"],
        "",
        "The length in bytes of a field's value, as a new field.",
    ),
    doc("limit", &["N"], "", "Keeps at most N logs."),
    doc("head", &["N"], "", "Keeps at most N logs (another name for limit)."),
    doc(
        "math",
        &["expression as result, ..."],
        "",
        "Computes fields from arithmetic on other fields.",
    ),
    doc(
        "eval",
        &["expression as result, ..."],
        "",
        "Computes fields from arithmetic (another name for math).",
    ),
    doc("offset", &["N"], "", "Skips the first N logs."),
    doc("skip", &["N"], "", "Skips the first N logs (another name for offset)."),
    doc(
        "pack_json",
        &["[fields (field, ...)]", "[as result]"],
        "",
        "Packs fields into one JSON field (`_msg` unless given).",
    ),
    doc(
        "pack_logfmt",
        &["[fields (field, ...)]", "[as result]"],
        "",
        "Packs fields into one logfmt field (`_msg` unless given).",
    ),
    doc("query_stats", &[], "", "Statistics about how the query ran."),
    doc("rename", &["field as new_name, ..."], "", "Renames fields."),
    doc(
        "mv",
        &["field as new_name, ..."],
        "",
        "Renames fields (another name for rename).",
    ),
    doc(
        "replace",
        &["(\"old\", \"new\")", "[at field]", "[limit N]"],
        "",
        "Replaces text in a field (`_msg` unless given).",
    ),
    doc(
        "replace_regexp",
        &["(\"regexp\", \"replacement\")", "[at field]", "[limit N]"],
        "",
        "Replaces the matches of a regular expression in a field; `$1` refers to a group.",
    ),
    doc(
        "running_stats",
        &["[by (field, ...)]", "function(...) as result, ..."],
        "",
        "Running totals over the logs in time order.",
    ),
    doc("sample", &["N"], "", "Keeps about one log in N, picked at random."),
    doc(
        "set_stream_fields",
        &["field, ..."],
        "",
        "Makes `_stream` from the listed fields.",
    ),
    doc(
        "sort",
        &[
            "by (field [desc], ...)",
            "[desc] [limit N] [offset N] [partition by (field, ...)] [rank as result]",
        ],
        "",
        "Sorts the logs by the fields.",
    ),
    doc(
        "split",
        &["separator", "[from field]", "[as result]"],
        "",
        "Splits a field's value (`_msg` unless given) into a JSON array.",
    ),
    doc(
        "stats",
        &["[by (field, ...)]", "function(...) [if (filters)] [as] result, ..."],
        "",
        "Counts, sums and other statistics over the logs, by group; `by (_time:1h)` groups by time.",
    ),
    doc(
        "stream_context",
        &["[before N] [after N] [time_window duration]"],
        "",
        "Adds the logs around each matching log in its stream.",
    ),
    doc(
        "time_add",
        &["duration", "[at field]"],
        "",
        "Adds a duration to a time field (`_time` unless given).",
    ),
    doc(
        "top",
        &["[N]", "by (field, ...)", "[hits as result] [rank as result]"],
        "",
        "The N most frequent value combinations of the fields (10 unless given).",
    ),
    doc(
        "total_stats",
        &["[by (field, ...)]", "function(...) as result, ..."],
        "",
        "Totals over all the logs, added to each.",
    ),
    doc("union", &["(query)"], "", "Adds the logs another query returns."),
    doc(
        "uniq",
        &["by (field, ...)", "[with hits] [limit N]"],
        "",
        "The distinct value combinations of the fields.",
    ),
    doc(
        "unpack_json",
        &[
            "[from field]",
            "[fields (field, ...)] [result_prefix \"text\"] [keep_original_fields] [skip_empty_results]",
        ],
        "",
        "Makes fields from the keys of a JSON field (`_msg` unless given).",
    ),
    doc(
        "unpack_logfmt",
        &[
            "[from field]",
            "[fields (field, ...)] [result_prefix \"text\"] [keep_original_fields] [skip_empty_results]",
        ],
        "",
        "Makes fields from the keys of a logfmt field (`_msg` unless given).",
    ),
    doc(
        "unpack_syslog",
        &[
            "[from field]",
            "[offset duration] [result_prefix \"text\"] [keep_original_fields]",
        ],
        "",
        "Makes fields from a syslog line (`_msg` unless given).",
    ),
    doc(
        "unpack_words",
        &["[from field]", "[as result] [drop_duplicates]"],
        "",
        "Splits a field into its words, as a JSON array.",
    ),
    doc(
        "unroll",
        &["[by] (field, ...)"],
        "",
        "Turns each item of the fields' JSON arrays into a log of its own.",
    ),
];

/// Filters written as calls: after `field:`, or alone for `_msg`.
pub const FILTERS: &[Doc] = &[
    doc("i", &["text"], "", "Matches the word or phrase whatever its case."),
    doc(
        "in",
        &["value, ... | query"],
        "",
        "Matches any of the values, or any value a query's single field returns.",
    ),
    doc("seq", &["text, ..."], "", "Matches the words or phrases in this order."),
    doc(
        "re",
        &["\"regexp\""],
        "",
        "Matches a regular expression (also written `~\"regexp\"`).",
    ),
    doc(
        "exact",
        &["text"],
        "",
        "Matches the whole value exactly (also written `=text`).",
    ),
    doc(
        "range",
        &["min", "max"],
        "",
        "Matches numbers in a range; `range[a, b)` includes `a` but not `b`.",
    ),
    doc(
        "ipv4_range",
        &["\"cidr\" | start, end"],
        "",
        "Matches IPv4 addresses in a range, such as \"10.0.0.0/8\".",
    ),
    doc(
        "ipv6_range",
        &["\"cidr\" | start, end"],
        "",
        "Matches IPv6 addresses in a range.",
    ),
    doc(
        "string_range",
        &["min", "max"],
        "",
        "Matches strings that sort from min up to (not including) max.",
    ),
    doc(
        "len_range",
        &["min", "max"],
        "",
        "Matches values whose length in characters is in the range.",
    ),
    doc(
        "value_type",
        &["type"],
        "",
        "Matches values stored with the type, such as `uint64` or `string`.",
    ),
    doc(
        "eq_field",
        &["other_field"],
        "",
        "Matches when the field equals another field.",
    ),
    doc(
        "le_field",
        &["other_field"],
        "",
        "Matches when the field is at most another field.",
    ),
    doc(
        "lt_field",
        &["other_field"],
        "",
        "Matches when the field is less than another field.",
    ),
    doc(
        "contains_all",
        &["text, ... | query"],
        "",
        "Matches values that contain every one of the words or phrases.",
    ),
    doc(
        "contains_any",
        &["text, ... | query"],
        "",
        "Matches values that contain any of the words or phrases.",
    ),
    doc(
        "contains_common_case",
        &["text, ..."],
        "",
        "Matches the phrases as written, in lower, upper or title case.",
    ),
    doc(
        "equals_common_case",
        &["text, ..."],
        "",
        "Matches the whole value as written, in lower, upper or title case.",
    ),
    doc(
        "json_array_contains_any",
        &["text, ..."],
        "",
        "Matches a JSON array holding any of the values.",
    ),
    doc(
        "pattern_match",
        &["\"pattern\""],
        "",
        "Matches a pattern in which `<N>`, `<UUID>`, `<IP4>` and the like stand for kinds of text.",
    ),
    doc(
        "pattern_match_full",
        &["\"pattern\""],
        "",
        "Matches a pattern against the whole value.",
    ),
    doc(
        "pattern_match_prefix",
        &["\"pattern\""],
        "",
        "Matches a pattern at the start of the value.",
    ),
    doc(
        "pattern_match_suffix",
        &["\"pattern\""],
        "",
        "Matches a pattern at the end of the value.",
    ),
    doc(
        "options",
        &["name=value, ...", "filters"],
        "",
        "Sets query options, such as `concurrency`, for the filters inside.",
    ),
];

/// The functions `stats`, `running_stats` and `total_stats` take.
pub const STATS: &[Doc] = &[
    doc("avg", &["field..."], "", "The average of the fields' numbers."),
    doc(
        "count",
        &["[field...]"],
        "",
        "The number of logs; with fields, of logs where any of them is not empty.",
    ),
    doc(
        "count_empty",
        &["field..."],
        "",
        "The number of logs where every one of the fields is empty.",
    ),
    doc(
        "count_uniq",
        &["field..."],
        "",
        "The number of distinct values (or value combinations); `limit N` caps the work.",
    ),
    doc(
        "count_uniq_hash",
        &["field..."],
        "",
        "An estimate of the number of distinct values, from their hashes.",
    ),
    doc(
        "histogram",
        &["field"],
        "",
        "The distribution of a field's numbers, in VictoriaMetrics buckets.",
    ),
    doc(
        "json_values",
        &["[field...]"],
        "",
        "The logs (or the fields) as JSON values; `limit N` caps them.",
    ),
    doc("max", &["field..."], "", "The largest value."),
    doc("median", &["field..."], "", "The median of the numbers."),
    doc("min", &["field..."], "", "The smallest value."),
    doc(
        "quantile",
        &["phi", "field..."],
        "",
        "The φ-quantile (0 ≤ φ ≤ 1) of the numbers.",
    ),
    doc("rate", &[], "", "Logs per second over the query's time range."),
    doc(
        "rate_sum",
        &["field..."],
        "",
        "The sum of the numbers, per second over the query's time range.",
    ),
    doc("row_any", &["[field...]"], "", "Any one log (or its fields)."),
    doc(
        "row_max",
        &["by_field", "[field...]"],
        "",
        "The log with the largest value of a field (or its fields).",
    ),
    doc(
        "row_min",
        &["by_field", "[field...]"],
        "",
        "The log with the smallest value of a field (or its fields).",
    ),
    doc("sum", &["field..."], "", "The sum of the numbers."),
    doc("sum_len", &["field..."], "", "The sum of the values' lengths in bytes."),
    doc(
        "uniq_values",
        &["field..."],
        "",
        "The distinct values, as a JSON array; `limit N` caps them.",
    ),
    doc(
        "values",
        &["field..."],
        "",
        "All the values, as a JSON array; `limit N` caps them.",
    ),
];

/// The functions `math` takes.
pub const MATH: &[Doc] = &[
    doc("abs", &["x"], "", "The absolute value."),
    doc("ceil", &["x"], "", "The smallest integer not below x."),
    doc("exp", &["x"], "", "e raised to the power of x."),
    doc("floor", &["x"], "", "The largest integer not above x."),
    doc("ln", &["x"], "", "The natural logarithm."),
    doc("max", &["x", "y..."], "", "The largest of the values."),
    doc("min", &["x", "y..."], "", "The smallest of the values."),
    doc("now", &[], "", "The current time, in nanoseconds since the epoch."),
    doc("rand", &[], "", "A random number from 0 up to 1."),
    doc(
        "round",
        &["x", "[nearest]"],
        "",
        "x rounded to the nearest integer, or to the nearest multiple of `nearest`.",
    ),
];

/// The fields every log has.
pub const BUILT_IN_FIELDS: &[Doc] = &[
    doc(
        "_time",
        &[],
        "",
        "When the log was written. `_time:5m` keeps the last five minutes.",
    ),
    doc(
        "_msg",
        &[],
        "",
        "The log's message: what a word or phrase without a field searches.",
    ),
    doc(
        "_stream",
        &[],
        "",
        "The log's stream: `_stream:{app=\"nginx\"}` keeps the streams with those fields.",
    ),
    doc("_stream_id", &[], "", "The stream's internal id."),
];

/// The words that join filters.
pub const OPERATORS: &[Doc] = &[
    doc(
        "AND",
        &[],
        "",
        "Both filters must match; filters side by side are joined by AND too.",
    ),
    doc("OR", &[], "", "Either filter may match."),
    doc(
        "NOT",
        &[],
        "",
        "The filter must not match; also written `-filter` or `!filter`.",
    ),
];

/// The options pipes take after their arguments.
pub const PIPE_WORDS: &[&str] = &[
    "as",
    "at",
    "by",
    "from",
    "if",
    "limit",
    "offset",
    "desc",
    "with",
    "hits",
    "rank",
    "fields",
    "keep_original_fields",
    "skip_empty_results",
    "result_prefix",
    "partition",
    "prefix",
    "inner",
    "before",
    "after",
    "time_window",
    "drop_duplicates",
    "max_values_per_field",
    "max_value_len",
    "keep_const_fields",
    "prettify",
];

pub fn pipe(name: &str) -> Option<&'static Doc> {
    PIPES.iter().find(|d| d.name.eq_ignore_ascii_case(name))
}

/// A function of the kind the place calls for: `stats` functions in a
/// stats pipe, `math` functions in math, filters elsewhere.
pub fn function(name: &str, pipe: Option<&str>) -> Option<&'static Doc> {
    let lower = name.to_ascii_lowercase();
    let find = |docs: &'static [Doc]| docs.iter().find(|d| d.name == lower);
    match pipe {
        Some("stats" | "running_stats" | "total_stats") => find(STATS),
        Some("math" | "eval") => find(MATH),
        Some(_) => find(FILTERS).or_else(|| find(STATS)).or_else(|| find(MATH)),
        None => find(FILTERS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::{QueryLanguage, classify_in};

    #[test]
    fn pipes_and_filters_listed_are_ones_the_guard_allows() {
        for pipe in PIPES {
            let text = format!("error | {}", pipe.name);
            let verdict = classify_in(QueryLanguage::LogsQl, &text);
            assert!(!verdict.reason.contains("after `|`"), "{text}: {verdict:?}");
        }
        for filter in FILTERS {
            let text = format!("x:{}(\"a\")", filter.name);
            let verdict = classify_in(QueryLanguage::LogsQl, &text);
            assert!(
                !verdict.reason.contains("not one of LogsQL's filters"),
                "{text}: {verdict:?}"
            );
        }
    }
}
