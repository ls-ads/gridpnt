//! PromQL's functions and aggregations, with the types of their arguments
//! and results, and MetricsQL's own (VictoriaMetrics), for completion,
//! hover, signature help and the type checks. (D-052)

use crate::lsp::text::docs::{Doc, doc};

/// The four types of a PromQL value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    Scalar,
    Str,
    Instant,
    Range,
    /// MetricsQL, or anything gridpnt does not check.
    Any,
}

impl Type {
    /// The type with "a" or "an", for messages.
    pub fn with_article(self) -> &'static str {
        match self {
            Type::Scalar => "a scalar",
            Type::Str => "a string",
            Type::Instant => "an instant vector",
            Type::Range => "a range vector",
            Type::Any => "a value",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Type::Scalar => "scalar",
            Type::Str => "string",
            Type::Instant => "instant vector",
            Type::Range => "range vector",
            Type::Any => "value",
        }
    }
}

pub struct Function {
    pub doc: Doc,
    /// The type of each parameter; a parameter written `x...` repeats.
    pub args: &'static [Type],
    pub returns: Type,
    pub aggregation: bool,
}

use Type::{Any, Instant as I, Range as R, Scalar as S, Str as T};

const fn f(
    name: &'static str,
    params: &'static [&'static str],
    args: &'static [Type],
    returns: Type,
    summary: &'static str,
) -> Function {
    Function {
        doc: doc(name, params, returns_text(returns), summary),
        args,
        returns,
        aggregation: false,
    }
}

const fn agg(
    name: &'static str,
    params: &'static [&'static str],
    args: &'static [Type],
    summary: &'static str,
) -> Function {
    Function {
        doc: doc(name, params, "instant vector", summary),
        args,
        returns: I,
        aggregation: true,
    }
}

const fn returns_text(t: Type) -> &'static str {
    match t {
        Type::Scalar => "scalar",
        Type::Str => "string",
        Type::Instant => "instant vector",
        Type::Range => "range vector",
        Type::Any => "",
    }
}

/// Prometheus's functions and aggregations.
pub const PROMQL: &[Function] = &[
    f("abs", &["v"], &[I], I, "The absolute value of each sample."),
    f(
        "absent",
        &["v"],
        &[I],
        I,
        "1 with the selector's labels when the vector is empty; nothing otherwise.",
    ),
    f(
        "absent_over_time",
        &["range"],
        &[R],
        I,
        "1 when the range has no samples; nothing otherwise.",
    ),
    f("acos", &["v"], &[I], I, "The arccosine of each sample."),
    f(
        "acosh",
        &["v"],
        &[I],
        I,
        "The inverse hyperbolic cosine of each sample.",
    ),
    f("asin", &["v"], &[I], I, "The arcsine of each sample."),
    f("asinh", &["v"], &[I], I, "The inverse hyperbolic sine of each sample."),
    f("atan", &["v"], &[I], I, "The arctangent of each sample."),
    f(
        "atanh",
        &["v"],
        &[I],
        I,
        "The inverse hyperbolic tangent of each sample.",
    ),
    f("ceil", &["v"], &[I], I, "Each sample rounded up to an integer."),
    f(
        "changes",
        &["range"],
        &[R],
        I,
        "How many times each series changed value in the range.",
    ),
    f(
        "clamp",
        &["v", "min", "max"],
        &[I, S, S],
        I,
        "Each sample clamped between min and max.",
    ),
    f(
        "clamp_max",
        &["v", "max"],
        &[I, S],
        I,
        "Each sample clamped to at most max.",
    ),
    f(
        "clamp_min",
        &["v", "min"],
        &[I, S],
        I,
        "Each sample clamped to at least min.",
    ),
    f("cos", &["v"], &[I], I, "The cosine of each sample."),
    f("cosh", &["v"], &[I], I, "The hyperbolic cosine of each sample."),
    f(
        "day_of_month",
        &["[v]"],
        &[I],
        I,
        "The day of the month (UTC) of each sample's value, or of now.",
    ),
    f(
        "day_of_week",
        &["[v]"],
        &[I],
        I,
        "The day of the week (0 is Sunday), UTC.",
    ),
    f("day_of_year", &["[v]"], &[I], I, "The day of the year, UTC."),
    f(
        "days_in_month",
        &["[v]"],
        &[I],
        I,
        "The number of days in the month, UTC.",
    ),
    f("deg", &["v"], &[I], I, "Radians converted to degrees."),
    f(
        "delta",
        &["range"],
        &[R],
        I,
        "The difference between the first and last value in the range (for gauges).",
    ),
    f(
        "deriv",
        &["range"],
        &[R],
        I,
        "The per-second derivative by linear regression (for gauges).",
    ),
    f(
        "double_exponential_smoothing",
        &["range", "smoothing_factor", "trend_factor"],
        &[R, S, S],
        I,
        "A smoothed value from double exponential smoothing (for gauges; Prometheus 3).",
    ),
    f("exp", &["v"], &[I], I, "e raised to each sample."),
    f("floor", &["v"], &[I], I, "Each sample rounded down to an integer."),
    f(
        "histogram_avg",
        &["v"],
        &[I],
        I,
        "The average of the observations in native histograms.",
    ),
    f(
        "histogram_count",
        &["v"],
        &[I],
        I,
        "The count of observations in native histograms.",
    ),
    f(
        "histogram_fraction",
        &["lower", "upper", "v"],
        &[S, S, I],
        I,
        "The fraction of observations between lower and upper.",
    ),
    f(
        "histogram_quantile",
        &["phi", "buckets"],
        &[S, I],
        I,
        "The φ-quantile (0 ≤ φ ≤ 1) from histogram buckets: classic buckets need `le` kept in the aggregation.",
    ),
    f(
        "histogram_stddev",
        &["v"],
        &[I],
        I,
        "The standard deviation of observations in native histograms.",
    ),
    f(
        "histogram_stdvar",
        &["v"],
        &[I],
        I,
        "The variance of observations in native histograms.",
    ),
    f(
        "histogram_sum",
        &["v"],
        &[I],
        I,
        "The sum of observations in native histograms.",
    ),
    f(
        "holt_winters",
        &["range", "smoothing_factor", "trend_factor"],
        &[R, S, S],
        I,
        "A smoothed value (Prometheus 2; Prometheus 3 calls it double_exponential_smoothing).",
    ),
    f("hour", &["[v]"], &[I], I, "The hour of the day, UTC."),
    f(
        "idelta",
        &["range"],
        &[R],
        I,
        "The difference between the last two samples in the range.",
    ),
    f(
        "increase",
        &["range"],
        &[R],
        I,
        "How much a counter grew in the range, allowing for resets.",
    ),
    f(
        "info",
        &["v", "[data_label_selector]"],
        &[I, I],
        I,
        "Adds the labels of info metrics (experimental).",
    ),
    f(
        "irate",
        &["range"],
        &[R],
        I,
        "The per-second rate from the last two samples in the range (for counters).",
    ),
    f(
        "label_join",
        &["v", "dst_label", "separator", "src_label..."],
        &[I, T, T, T],
        I,
        "Joins the values of source labels into a new label.",
    ),
    f(
        "label_replace",
        &["v", "dst_label", "replacement", "src_label", "regex"],
        &[I, T, T, T, T],
        I,
        "Writes a label from a regular expression match on another.",
    ),
    f("ln", &["v"], &[I], I, "The natural logarithm of each sample."),
    f("log10", &["v"], &[I], I, "The base-10 logarithm of each sample."),
    f("log2", &["v"], &[I], I, "The base-2 logarithm of each sample."),
    f("minute", &["[v]"], &[I], I, "The minute of the hour, UTC."),
    f("month", &["[v]"], &[I], I, "The month of the year, UTC."),
    f("pi", &[], &[], S, "The constant pi."),
    f(
        "predict_linear",
        &["range", "seconds"],
        &[R, S],
        I,
        "The value predicted `seconds` from now by linear regression (for gauges).",
    ),
    f("rad", &["v"], &[I], I, "Degrees converted to radians."),
    f(
        "rate",
        &["range"],
        &[R],
        I,
        "The per-second average rate of increase in the range (for counters).",
    ),
    f(
        "resets",
        &["range"],
        &[R],
        I,
        "How many times a counter reset in the range.",
    ),
    f(
        "round",
        &["v", "[to_nearest]"],
        &[I, S],
        I,
        "Each sample rounded to the nearest multiple.",
    ),
    f(
        "scalar",
        &["v"],
        &[I],
        S,
        "The single sample of a one-element vector as a scalar, else NaN.",
    ),
    f("sgn", &["v"], &[I], I, "The sign of each sample: -1, 0 or 1."),
    f("sin", &["v"], &[I], I, "The sine of each sample."),
    f("sinh", &["v"], &[I], I, "The hyperbolic sine of each sample."),
    f(
        "sort",
        &["v"],
        &[I],
        I,
        "The samples sorted ascending (instant queries).",
    ),
    f(
        "sort_by_label",
        &["v", "label..."],
        &[I, T],
        I,
        "The series sorted by label values.",
    ),
    f(
        "sort_by_label_desc",
        &["v", "label..."],
        &[I, T],
        I,
        "The series sorted by label values, descending.",
    ),
    f(
        "sort_desc",
        &["v"],
        &[I],
        I,
        "The samples sorted descending (instant queries).",
    ),
    f("sqrt", &["v"], &[I], I, "The square root of each sample."),
    f("tan", &["v"], &[I], I, "The tangent of each sample."),
    f("tanh", &["v"], &[I], I, "The hyperbolic tangent of each sample."),
    f("time", &[], &[], S, "The evaluation time, in seconds since the epoch."),
    f("timestamp", &["v"], &[I], I, "The timestamp of each sample."),
    f("vector", &["s"], &[S], I, "A scalar as a vector with no labels."),
    f("year", &["[v]"], &[I], I, "The year, UTC."),
    f(
        "avg_over_time",
        &["range"],
        &[R],
        I,
        "The average of each series over the range.",
    ),
    f(
        "count_over_time",
        &["range"],
        &[R],
        I,
        "The number of samples of each series in the range.",
    ),
    f(
        "last_over_time",
        &["range"],
        &[R],
        I,
        "The last sample of each series in the range.",
    ),
    f(
        "mad_over_time",
        &["range"],
        &[R],
        I,
        "The median absolute deviation over the range (experimental).",
    ),
    f(
        "max_over_time",
        &["range"],
        &[R],
        I,
        "The largest sample of each series in the range.",
    ),
    f(
        "min_over_time",
        &["range"],
        &[R],
        I,
        "The smallest sample of each series in the range.",
    ),
    f(
        "present_over_time",
        &["range"],
        &[R],
        I,
        "1 for each series with a sample in the range.",
    ),
    f(
        "quantile_over_time",
        &["phi", "range"],
        &[S, R],
        I,
        "The φ-quantile of each series' samples over the range.",
    ),
    f(
        "stddev_over_time",
        &["range"],
        &[R],
        I,
        "The standard deviation of each series over the range.",
    ),
    f(
        "stdvar_over_time",
        &["range"],
        &[R],
        I,
        "The variance of each series over the range.",
    ),
    f(
        "sum_over_time",
        &["range"],
        &[R],
        I,
        "The sum of each series' samples over the range.",
    ),
    f(
        "ts_of_max_over_time",
        &["range"],
        &[R],
        I,
        "When each series reached its largest value (experimental).",
    ),
    f(
        "ts_of_min_over_time",
        &["range"],
        &[R],
        I,
        "When each series reached its smallest value (experimental).",
    ),
    f(
        "ts_of_last_over_time",
        &["range"],
        &[R],
        I,
        "When each series had its last sample (experimental).",
    ),
    agg("avg", &["v"], &[I], "The average over the series in each group."),
    agg("bottomk", &["k", "v"], &[S, I], "The k smallest series in each group."),
    agg("count", &["v"], &[I], "The number of series in each group."),
    agg(
        "count_values",
        &["label", "v"],
        &[T, I],
        "How many series have each value, as a label.",
    ),
    agg("group", &["v"], &[I], "1 for each group."),
    agg(
        "limit_ratio",
        &["ratio", "v"],
        &[S, I],
        "A deterministic sample of a ratio of the series (experimental).",
    ),
    agg(
        "limitk",
        &["k", "v"],
        &[S, I],
        "Any k series of each group (experimental).",
    ),
    agg("max", &["v"], &[I], "The largest value in each group."),
    agg("min", &["v"], &[I], "The smallest value in each group."),
    agg(
        "quantile",
        &["phi", "v"],
        &[S, I],
        "The φ-quantile over the series in each group.",
    ),
    agg(
        "stddev",
        &["v"],
        &[I],
        "The standard deviation over the series in each group.",
    ),
    agg("stdvar", &["v"], &[I], "The variance over the series in each group."),
    agg("sum", &["v"], &[I], "The sum over the series in each group."),
    agg("topk", &["k", "v"], &[S, I], "The k largest series in each group."),
];

const fn m(name: &'static str, params: &'static [&'static str], summary: &'static str) -> Function {
    Function {
        doc: doc(name, params, "", summary),
        args: &[],
        returns: Any,
        aggregation: false,
    }
}

const fn magg(name: &'static str, params: &'static [&'static str], summary: &'static str) -> Function {
    Function {
        doc: doc(name, params, "", summary),
        args: &[],
        returns: Any,
        aggregation: true,
    }
}

/// MetricsQL's own functions (VictoriaMetrics), beyond Prometheus's.
pub const METRICSQL: &[Function] = &[
    m(
        "aggr_over_time",
        &["(\"fn1\", ...)", "series_selector[d]"],
        "Several rollups at once, labelled by function.",
    ),
    m("alias", &["q", "name"], "The series renamed."),
    m(
        "ascent_over_time",
        &["series_selector[d]"],
        "The total rise of each series over the range.",
    ),
    m("bitmap_and", &["q", "mask"], "Bitwise AND of each sample and a mask."),
    m("bitmap_or", &["q", "mask"], "Bitwise OR of each sample and a mask."),
    m("bitmap_xor", &["q", "mask"], "Bitwise XOR of each sample and a mask."),
    m(
        "buckets_limit",
        &["limit", "buckets"],
        "At most `limit` histogram buckets, merged.",
    ),
    m(
        "changes_prometheus",
        &["series_selector[d]"],
        "changes() as Prometheus counts it.",
    ),
    m(
        "count_eq_over_time",
        &["series_selector[d]", "eq"],
        "Samples equal to eq in the range.",
    ),
    m(
        "count_gt_over_time",
        &["series_selector[d]", "gt"],
        "Samples greater than gt in the range.",
    ),
    m(
        "count_le_over_time",
        &["series_selector[d]", "le"],
        "Samples at most le in the range.",
    ),
    m(
        "count_ne_over_time",
        &["series_selector[d]", "ne"],
        "Samples not equal to ne in the range.",
    ),
    m(
        "count_values_over_time",
        &["\"label\"", "series_selector[d]"],
        "How often each value occurs in the range.",
    ),
    m(
        "decreases_over_time",
        &["series_selector[d]"],
        "How many times each series decreased in the range.",
    ),
    m(
        "default_rollup",
        &["series_selector[d]"],
        "The last sample in the range, as a plain selector reads it.",
    ),
    m(
        "delta_prometheus",
        &["series_selector[d]"],
        "delta() as Prometheus computes it.",
    ),
    m(
        "deriv_fast",
        &["series_selector[d]"],
        "The derivative from the first and last samples.",
    ),
    m(
        "descent_over_time",
        &["series_selector[d]"],
        "The total fall of each series over the range.",
    ),
    m(
        "distinct_over_time",
        &["series_selector[d]"],
        "The number of distinct values in the range.",
    ),
    m(
        "drop_common_labels",
        &["q1", "...", "qN"],
        "The series without the labels they all share.",
    ),
    m("drop_empty_series", &["q"], "The series without the empty ones."),
    m(
        "duration_over_time",
        &["series_selector[d]", "max_interval"],
        "How long each series had samples in the range.",
    ),
    m("end", &[], "The end of the query's time range, in seconds."),
    m(
        "first_over_time",
        &["series_selector[d]"],
        "The first sample of each series in the range.",
    ),
    m(
        "geomean_over_time",
        &["series_selector[d]"],
        "The geometric mean over the range.",
    ),
    m(
        "histogram_over_time",
        &["series_selector[d]"],
        "A VictoriaMetrics histogram of the samples in the range.",
    ),
    m(
        "histogram_quantiles",
        &["\"phiLabel\"", "phi1", "...", "buckets"],
        "Several quantiles at once from buckets.",
    ),
    m(
        "histogram_share",
        &["le", "buckets"],
        "The share of observations at most le.",
    ),
    m(
        "hoeffding_bound_lower",
        &["phi", "series_selector[d]"],
        "The lower Hoeffding bound over the range.",
    ),
    m(
        "hoeffding_bound_upper",
        &["phi", "series_selector[d]"],
        "The upper Hoeffding bound over the range.",
    ),
    m(
        "ideriv",
        &["series_selector[d]"],
        "The per-second derivative from the last two samples.",
    ),
    m(
        "increase_prometheus",
        &["series_selector[d]"],
        "increase() as Prometheus computes it.",
    ),
    m(
        "increase_pure",
        &["series_selector[d]"],
        "increase() that assumes counters start from 0.",
    ),
    m(
        "increases_over_time",
        &["series_selector[d]"],
        "How many times each series increased in the range.",
    ),
    m("integrate", &["series_selector[d]"], "The integral over the range."),
    m("interpolate", &["q"], "Gaps filled by linear interpolation."),
    m("keep_last_value", &["q"], "Gaps filled with the last value."),
    m("keep_next_value", &["q"], "Gaps filled with the next value."),
    m(
        "label_copy",
        &["q", "\"src_label1\"", "\"dst_label1\"", "..."],
        "Labels copied to new names.",
    ),
    m(
        "label_del",
        &["q", "\"label1\"", "..."],
        "The series without the given labels.",
    ),
    m(
        "label_keep",
        &["q", "\"label1\"", "..."],
        "The series with only the given labels.",
    ),
    m(
        "label_lowercase",
        &["q", "\"label1\"", "..."],
        "Label values in lower case.",
    ),
    m(
        "label_map",
        &["q", "\"label\"", "\"src1\"", "\"dst1\"", "..."],
        "Label values mapped to others.",
    ),
    m(
        "label_match",
        &["q", "\"label\"", "\"regexp\""],
        "The series whose label matches.",
    ),
    m(
        "label_mismatch",
        &["q", "\"label\"", "\"regexp\""],
        "The series whose label does not match.",
    ),
    m(
        "label_move",
        &["q", "\"src_label1\"", "\"dst_label1\"", "..."],
        "Labels renamed.",
    ),
    m(
        "label_set",
        &["q", "\"label1\"", "\"value1\"", "..."],
        "Labels set to fixed values.",
    ),
    m(
        "label_transform",
        &["q", "\"label\"", "\"regexp\"", "\"replacement\""],
        "Label values rewritten by a regexp.",
    ),
    m(
        "label_uppercase",
        &["q", "\"label1\"", "..."],
        "Label values in upper case.",
    ),
    m(
        "label_value",
        &["q", "\"label\""],
        "A label's value as the sample value.",
    ),
    m(
        "labels_equal",
        &["q", "\"label1\"", "\"label2\"", "..."],
        "The series whose labels are equal.",
    ),
    m(
        "lag",
        &["series_selector[d]"],
        "Seconds since the last sample in the range.",
    ),
    m(
        "lifetime",
        &["series_selector[d]"],
        "Seconds between the first and last samples in the range.",
    ),
    m(
        "median_over_time",
        &["series_selector[d]"],
        "The median over the range.",
    ),
    m(
        "mode_over_time",
        &["series_selector[d]"],
        "The most frequent value over the range.",
    ),
    m("now", &[], "The current time, in seconds."),
    m(
        "outlier_iqr_over_time",
        &["series_selector[d]"],
        "The last sample when it is an outlier by IQR.",
    ),
    m(
        "prometheus_buckets",
        &["buckets"],
        "VictoriaMetrics buckets as Prometheus `le` buckets.",
    ),
    m(
        "quantiles_over_time",
        &["\"phiLabel\"", "phi1", "...", "series_selector[d]"],
        "Several quantiles at once over the range.",
    ),
    m("rand", &["[seed]"], "Random numbers from 0 to 1."),
    m(
        "rand_exponential",
        &["[seed]"],
        "Random numbers with an exponential distribution.",
    ),
    m("rand_normal", &["[seed]"], "Random numbers with a normal distribution."),
    m(
        "range_avg",
        &["q"],
        "The average of each series over the query's time range.",
    ),
    m(
        "range_first",
        &["q"],
        "The first value of each series over the time range.",
    ),
    m(
        "range_last",
        &["q"],
        "The last value of each series over the time range.",
    ),
    m(
        "range_linear_regression",
        &["q"],
        "A linear regression over the time range.",
    ),
    m(
        "range_mad",
        &["q"],
        "The median absolute deviation over the time range.",
    ),
    m("range_max", &["q"], "The largest value over the time range."),
    m("range_median", &["q"], "The median over the time range."),
    m("range_min", &["q"], "The smallest value over the time range."),
    m(
        "range_normalize",
        &["q1", "..."],
        "The series scaled to 0..1 over the time range.",
    ),
    m(
        "range_over_time",
        &["series_selector[d]"],
        "The difference between the largest and smallest sample.",
    ),
    m("range_quantile", &["phi", "q"], "The φ-quantile over the time range."),
    m("range_stddev", &["q"], "The standard deviation over the time range."),
    m("range_stdvar", &["q"], "The variance over the time range."),
    m("range_sum", &["q"], "The sum over the time range."),
    m(
        "range_trim_outliers",
        &["k", "q"],
        "Samples further than k MADs from the median dropped.",
    ),
    m("range_trim_spikes", &["phi", "q"], "The φ share of spikes dropped."),
    m(
        "range_trim_zscore",
        &["z", "q"],
        "Samples with |z-score| over z dropped.",
    ),
    m(
        "range_zscore",
        &["q"],
        "The z-score of each sample over the time range.",
    ),
    m(
        "rate_over_sum",
        &["series_selector[d]"],
        "The per-second rate of the sum of samples in the range.",
    ),
    m("remove_resets", &["q"], "Counter resets removed."),
    m(
        "rollup",
        &["series_selector[d]"],
        "min, max and avg over the range, labelled by `rollup`.",
    ),
    m(
        "rollup_candlestick",
        &["series_selector[d]"],
        "open, close, low and high over the range.",
    ),
    m(
        "rollup_delta",
        &["series_selector[d]"],
        "min, max and avg of the deltas.",
    ),
    m(
        "rollup_deriv",
        &["series_selector[d]"],
        "min, max and avg of the derivatives.",
    ),
    m(
        "rollup_increase",
        &["series_selector[d]"],
        "min, max and avg of the increases.",
    ),
    m("rollup_rate", &["series_selector[d]"], "min, max and avg of the rates."),
    m(
        "rollup_scrape_interval",
        &["series_selector[d]"],
        "min, max and avg of the scrape intervals.",
    ),
    m("ru", &["free", "max"], "Resource use in percent, from free and max."),
    m("running_avg", &["q"], "The running average of each series."),
    m("running_max", &["q"], "The running maximum of each series."),
    m("running_min", &["q"], "The running minimum of each series."),
    m("running_sum", &["q"], "The running sum of each series."),
    m(
        "scrape_interval",
        &["series_selector[d]"],
        "The average scrape interval in the range.",
    ),
    m(
        "share_eq_over_time",
        &["series_selector[d]", "eq"],
        "The share of samples equal to eq.",
    ),
    m(
        "share_gt_over_time",
        &["series_selector[d]", "gt"],
        "The share of samples greater than gt.",
    ),
    m(
        "share_le_over_time",
        &["series_selector[d]", "le"],
        "The share of samples at most le.",
    ),
    m(
        "smooth_exponential",
        &["q", "sf"],
        "Exponential smoothing with factor sf.",
    ),
    m(
        "sort_by_label_numeric",
        &["q", "\"label1\"", "..."],
        "The series sorted by label values as numbers.",
    ),
    m(
        "sort_by_label_numeric_desc",
        &["q", "\"label1\"", "..."],
        "As sort_by_label_numeric, descending.",
    ),
    m(
        "stale_samples_over_time",
        &["series_selector[d]"],
        "The number of stale samples in the range.",
    ),
    m("start", &[], "The start of the query's time range, in seconds."),
    m("step", &[], "The query's step, in seconds."),
    m(
        "sum_eq_over_time",
        &["series_selector[d]", "eq"],
        "The sum of samples equal to eq.",
    ),
    m(
        "sum_gt_over_time",
        &["series_selector[d]", "gt"],
        "The sum of samples greater than gt.",
    ),
    m(
        "sum_le_over_time",
        &["series_selector[d]", "le"],
        "The sum of samples at most le.",
    ),
    m(
        "sum2_over_time",
        &["series_selector[d]"],
        "The sum of squares over the range.",
    ),
    m(
        "tfirst_over_time",
        &["series_selector[d]"],
        "When the first sample in the range was.",
    ),
    m(
        "timestamp_with_name",
        &["series_selector[d]"],
        "timestamp() keeping the metric name.",
    ),
    m(
        "timezone_offset",
        &["tz"],
        "The time zone's offset from UTC, in seconds.",
    ),
    m(
        "tlast_change_over_time",
        &["series_selector[d]"],
        "When the value last changed.",
    ),
    m(
        "tlast_over_time",
        &["series_selector[d]"],
        "When the last sample in the range was.",
    ),
    m(
        "tmax_over_time",
        &["series_selector[d]"],
        "When the largest sample in the range was.",
    ),
    m(
        "tmin_over_time",
        &["series_selector[d]"],
        "When the smallest sample in the range was.",
    ),
    m("ttf", &["free"], "Seconds until free reaches 0, from its trend."),
    m("union", &["q1", "...", "qN"], "The series of every query together."),
    m(
        "zscore_over_time",
        &["series_selector[d]"],
        "The z-score of the last sample over the range.",
    ),
    magg("any", &["q"], "Any one series of each group."),
    magg(
        "bottomk_avg",
        &["k", "q", "[\"other_label=other_value\"]"],
        "The k series with the smallest averages.",
    ),
    magg(
        "bottomk_last",
        &["k", "q", "[\"other_label=other_value\"]"],
        "The k series with the smallest last values.",
    ),
    magg(
        "bottomk_max",
        &["k", "q", "[\"other_label=other_value\"]"],
        "The k series with the smallest maxima.",
    ),
    magg(
        "bottomk_median",
        &["k", "q", "[\"other_label=other_value\"]"],
        "The k series with the smallest medians.",
    ),
    magg(
        "bottomk_min",
        &["k", "q", "[\"other_label=other_value\"]"],
        "The k series with the smallest minima.",
    ),
    magg("distinct", &["q"], "The number of distinct values in each group."),
    magg("geomean", &["q"], "The geometric mean of each group."),
    magg(
        "histogram",
        &["q"],
        "A VictoriaMetrics histogram of each group's values.",
    ),
    magg("mad", &["q"], "The median absolute deviation of each group."),
    magg("median", &["q"], "The median of each group."),
    magg("mode", &["q"], "The most frequent value of each group."),
    magg("outliers_iqr", &["q"], "The series that are outliers by IQR."),
    magg(
        "outliers_mad",
        &["tolerance", "q"],
        "The series that are outliers by MAD.",
    ),
    magg("outliersk", &["k", "q"], "The k series furthest from the median."),
    magg(
        "quantiles",
        &["\"phiLabel\"", "phi1", "...", "q"],
        "Several quantiles at once.",
    ),
    magg("share", &["q"], "Each series' share of its group's sum."),
    magg("sum2", &["q"], "The sum of squares of each group."),
    magg(
        "topk_avg",
        &["k", "q", "[\"other_label=other_value\"]"],
        "The k series with the largest averages.",
    ),
    magg(
        "topk_last",
        &["k", "q", "[\"other_label=other_value\"]"],
        "The k series with the largest last values.",
    ),
    magg(
        "topk_max",
        &["k", "q", "[\"other_label=other_value\"]"],
        "The k series with the largest maxima.",
    ),
    magg(
        "topk_median",
        &["k", "q", "[\"other_label=other_value\"]"],
        "The k series with the largest medians.",
    ),
    magg(
        "topk_min",
        &["k", "q", "[\"other_label=other_value\"]"],
        "The k series with the largest minima.",
    ),
    magg("zscore", &["q"], "The z-score of each series in its group."),
];

/// The modifiers and word operators, for hover.
pub const KEYWORDS: &[Doc] = &[
    doc(
        "by",
        &["(label, ...)"],
        "",
        "Groups an aggregation by these labels, dropping the others.",
    ),
    doc(
        "without",
        &["(label, ...)"],
        "",
        "Groups an aggregation by every label but these.",
    ),
    doc(
        "on",
        &["(label, ...)"],
        "",
        "Matches the two sides of an operator on these labels only.",
    ),
    doc(
        "ignoring",
        &["(label, ...)"],
        "",
        "Matches the two sides of an operator on every label but these.",
    ),
    doc(
        "group_left",
        &["[(label, ...)]"],
        "",
        "Many-to-one matching: each left series may match one right series; the listed labels come from the right.",
    ),
    doc(
        "group_right",
        &["[(label, ...)]"],
        "",
        "One-to-many matching: each right series may match one left series.",
    ),
    doc(
        "bool",
        &[],
        "",
        "Makes a comparison return 0 or 1 instead of filtering; needed between scalars.",
    ),
    doc(
        "offset",
        &["duration"],
        "",
        "Reads the data as it was this long before the evaluation time.",
    ),
    doc(
        "@",
        &["timestamp | start() | end()"],
        "",
        "Reads the data at a fixed time instead of the evaluation time.",
    ),
    doc(
        "and",
        &[],
        "",
        "The left series that have a match on the right (set intersection).",
    ),
    doc(
        "or",
        &[],
        "",
        "The left series, and the right series with no match on the left (set union).",
    ),
    doc(
        "unless",
        &[],
        "",
        "The left series with no match on the right (set complement).",
    ),
    doc("atan2", &[], "", "The arctangent of left / right, element by element."),
    doc(
        "keep_metric_names",
        &[],
        "",
        "Keeps the metric name a function would drop. MetricsQL only, and gridpnt's read-only check, which reads every query as PromQL, refuses it.",
    ),
    doc(
        "limit",
        &["n"],
        "",
        "Keeps at most n groups of an aggregation. MetricsQL only, and gridpnt's read-only check, which reads every query as PromQL, refuses it.",
    ),
    doc(
        "default",
        &[],
        "",
        "The left side, with gaps filled from the right. MetricsQL only, and gridpnt's read-only check, which reads every query as PromQL, refuses it.",
    ),
    doc(
        "if",
        &[],
        "",
        "The left side where the right side has a value. MetricsQL only, and gridpnt's read-only check, which reads every query as PromQL, refuses it.",
    ),
    doc(
        "ifnot",
        &[],
        "",
        "The left side where the right side has no value. MetricsQL only, and gridpnt's read-only check, which reads every query as PromQL, refuses it.",
    ),
];

/// The function called `name` in a dialect: Prometheus's, and on
/// VictoriaMetrics MetricsQL's too.
pub fn function(name: &str, metricsql: bool) -> Option<&'static Function> {
    PROMQL.iter().find(|f| f.doc.name == name).or_else(|| {
        metricsql
            .then(|| METRICSQL.iter().find(|f| f.doc.name == name))
            .flatten()
    })
}

/// Every function of a dialect.
pub fn all(metricsql: bool) -> impl Iterator<Item = &'static Function> {
    PROMQL.iter().chain(METRICSQL.iter().filter(move |_| metricsql))
}

/// Whether `name` is one of MetricsQL's own functions.
pub fn is_metricsql_only(name: &str) -> bool {
    !PROMQL.iter().any(|f| f.doc.name == name) && METRICSQL.iter().any(|f| f.doc.name == name)
}
