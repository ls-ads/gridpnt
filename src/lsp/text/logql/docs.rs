//! LogQL's stages, line filters and functions, for completion, hover and
//! signature help. The stages and functions are those the guard lets a
//! query use. (D-052)

use crate::lsp::text::docs::{Doc, doc};

/// Pipeline stages after `|`.
pub const STAGES: &[Doc] = &[
    doc(
        "json",
        &["[label = \"path\", ...]"],
        "",
        "Extracts labels from a JSON line: every key, or only the ones listed.",
    ),
    doc(
        "logfmt",
        &["[--strict] [--keep-empty]", "[label[= key], ...]"],
        "",
        "Extracts labels from a logfmt line.",
    ),
    doc(
        "regexp",
        &["\"(?P<label>re)...\""],
        "",
        "Extracts a label for each named group of a regular expression.",
    ),
    doc(
        "pattern",
        &["\"<label> - <_> ...\""],
        "",
        "Extracts labels by a pattern: `<name>` captures, `<_>` skips.",
    ),
    doc(
        "unpack",
        &[],
        "",
        "Extracts the labels Promtail packed into a JSON line.",
    ),
    doc(
        "line_format",
        &["\"{{.label}} ...\""],
        "",
        "Rewrites each line from a Go template of its labels.",
    ),
    doc(
        "label_format",
        &["new = old | new = \"{{template}}\", ..."],
        "",
        "Renames labels or sets them from templates.",
    ),
    doc(
        "drop",
        &["label [= \"value\"], ..."],
        "",
        "Drops labels (or only the given values).",
    ),
    doc(
        "keep",
        &["label [= \"value\"], ..."],
        "",
        "Keeps only the given labels.",
    ),
    doc("decolorize", &[], "", "Removes ANSI colour codes from each line."),
    doc(
        "unwrap",
        &["label | bytes(label) | duration(label) | duration_seconds(label)"],
        "",
        "Uses a label's value as the sample value, for the unwrapped range aggregations.",
    ),
];

/// Line filters, which keep or drop lines by their text.
pub const LINE_FILTERS: &[Doc] = &[
    doc("|=", &["\"text\""], "", "Keeps lines that contain the text."),
    doc("!=", &["\"text\""], "", "Keeps lines that do not contain the text."),
    doc(
        "|~",
        &["\"regex\""],
        "",
        "Keeps lines that match the regular expression.",
    ),
    doc(
        "!~",
        &["\"regex\""],
        "",
        "Keeps lines that do not match the regular expression.",
    ),
    doc(
        "|>",
        &["\"<_> pattern <_>\""],
        "",
        "Keeps lines that match the pattern.",
    ),
    doc(
        "!>",
        &["\"<_> pattern <_>\""],
        "",
        "Keeps lines that do not match the pattern.",
    ),
];

/// Range aggregations: over a log range (`{...} [5m]`).
pub const RANGE_FUNCTIONS: &[Doc] = &[
    doc(
        "rate",
        &["log-range"],
        "instant vector",
        "Entries (or, unwrapped, values) per second over the range.",
    ),
    doc(
        "count_over_time",
        &["log-range"],
        "instant vector",
        "The number of entries in the range.",
    ),
    doc(
        "bytes_rate",
        &["log-range"],
        "instant vector",
        "Bytes of log lines per second over the range.",
    ),
    doc(
        "bytes_over_time",
        &["log-range"],
        "instant vector",
        "Bytes of log lines in the range.",
    ),
    doc(
        "absent_over_time",
        &["log-range"],
        "instant vector",
        "1 when the range has no entries.",
    ),
    doc(
        "rate_counter",
        &["unwrapped-range"],
        "instant vector",
        "The per-second rate of an unwrapped counter.",
    ),
    doc(
        "sum_over_time",
        &["unwrapped-range"],
        "instant vector",
        "The sum of the unwrapped values in the range.",
    ),
    doc(
        "avg_over_time",
        &["unwrapped-range"],
        "instant vector",
        "The average of the unwrapped values in the range.",
    ),
    doc(
        "max_over_time",
        &["unwrapped-range"],
        "instant vector",
        "The largest unwrapped value in the range.",
    ),
    doc(
        "min_over_time",
        &["unwrapped-range"],
        "instant vector",
        "The smallest unwrapped value in the range.",
    ),
    doc(
        "first_over_time",
        &["unwrapped-range"],
        "instant vector",
        "The first unwrapped value in the range.",
    ),
    doc(
        "last_over_time",
        &["unwrapped-range"],
        "instant vector",
        "The last unwrapped value in the range.",
    ),
    doc(
        "stdvar_over_time",
        &["unwrapped-range"],
        "instant vector",
        "The variance of the unwrapped values.",
    ),
    doc(
        "stddev_over_time",
        &["unwrapped-range"],
        "instant vector",
        "The standard deviation of the unwrapped values.",
    ),
    doc(
        "quantile_over_time",
        &["phi", "unwrapped-range"],
        "instant vector",
        "The φ-quantile of the unwrapped values in the range.",
    ),
];

/// Vector aggregations and other functions of metric queries.
pub const AGGREGATIONS: &[Doc] = &[
    doc(
        "sum",
        &["v"],
        "instant vector",
        "The sum over the series in each group.",
    ),
    doc(
        "avg",
        &["v"],
        "instant vector",
        "The average over the series in each group.",
    ),
    doc("min", &["v"], "instant vector", "The smallest value in each group."),
    doc("max", &["v"], "instant vector", "The largest value in each group."),
    doc(
        "stddev",
        &["v"],
        "instant vector",
        "The standard deviation in each group.",
    ),
    doc("stdvar", &["v"], "instant vector", "The variance in each group."),
    doc("count", &["v"], "instant vector", "The number of series in each group."),
    doc(
        "topk",
        &["k", "v"],
        "instant vector",
        "The k largest series in each group.",
    ),
    doc(
        "bottomk",
        &["k", "v"],
        "instant vector",
        "The k smallest series in each group.",
    ),
    doc(
        "approx_topk",
        &["k", "v"],
        "instant vector",
        "An estimate of the k largest series (by sketch).",
    ),
    doc("sort", &["v"], "instant vector", "The series sorted ascending."),
    doc("sort_desc", &["v"], "instant vector", "The series sorted descending."),
];

pub const FUNCTIONS: &[Doc] = &[
    doc(
        "vector",
        &["s"],
        "instant vector",
        "A scalar as a vector with no labels.",
    ),
    doc(
        "label_replace",
        &["v", "dst_label", "replacement", "src_label", "regex"],
        "instant vector",
        "Writes a label from a regular expression match on another.",
    ),
];

/// What `unwrap` may convert a label with.
pub const CONVERSIONS: &[Doc] = &[
    doc(
        "bytes",
        &["label"],
        "",
        "A byte size such as `10KB` as a number of bytes.",
    ),
    doc("duration", &["label"], "", "A duration such as `1.5s` as seconds."),
    doc(
        "duration_seconds",
        &["label"],
        "",
        "A duration such as `1.5s` as seconds.",
    ),
];

/// Filters written as calls, inside line and label filters.
pub const FILTER_FUNCTIONS: &[Doc] = &[doc(
    "ip",
    &["\"range\""],
    "",
    "Matches IP addresses in a range: a CIDR such as \"10.0.0.0/8\", a span such as \"192.168.0.1-192.168.0.9\", or one address.",
)];

/// `logfmt`'s flags.
pub const FLAGS: &[Doc] = &[
    doc(
        "--strict",
        &[],
        "",
        "Treats a line that is not valid logfmt as an error (it gets an `__error__` label) instead of reading what it can.",
    ),
    doc(
        "--keep-empty",
        &[],
        "",
        "Keeps a key that stands without a value, as a label with an empty value.",
    ),
];

/// The range aggregations that need `| unwrap`.
pub const NEED_UNWRAP: &[&str] = &[
    "rate_counter",
    "sum_over_time",
    "avg_over_time",
    "max_over_time",
    "min_over_time",
    "first_over_time",
    "last_over_time",
    "stdvar_over_time",
    "stddev_over_time",
    "quantile_over_time",
];

/// The range aggregations that refuse `| unwrap`.
pub const REFUSE_UNWRAP: &[&str] = &["count_over_time", "bytes_rate", "bytes_over_time"];

/// A function, range aggregation or vector aggregation by name.
pub fn function(name: &str) -> Option<&'static Doc> {
    RANGE_FUNCTIONS
        .iter()
        .chain(AGGREGATIONS)
        .chain(FUNCTIONS)
        .chain(CONVERSIONS)
        .chain(FILTER_FUNCTIONS)
        .find(|d| d.name == name)
}

pub fn is_aggregation(name: &str) -> bool {
    AGGREGATIONS.iter().any(|d| d.name == name)
}

pub fn is_range_function(name: &str) -> bool {
    RANGE_FUNCTIONS.iter().any(|d| d.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::{QueryLanguage, classify_in};

    #[test]
    fn stages_and_functions_listed_are_ones_the_guard_allows() {
        for stage in STAGES {
            let text = format!("{{app=\"x\"}} | {}", stage.name);
            let verdict = classify_in(QueryLanguage::LogQl, &text);
            assert!(
                verdict.allowed_read_only() || !verdict.reason.contains("after `|`"),
                "{text}: {verdict:?}"
            );
        }
        for function in RANGE_FUNCTIONS.iter().chain(AGGREGATIONS).chain(FUNCTIONS) {
            let text = format!("{}(x)", function.name);
            let verdict = classify_in(QueryLanguage::LogQl, &text);
            assert!(
                !verdict.reason.contains("starts with a stream selector"),
                "{text}: {verdict:?}"
            );
        }
    }
}
