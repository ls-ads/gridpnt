//! PromQL's and MetricsQL's features, each from a document and a cursor
//! (`‸`).

use crate::backend::NodeKind::{Column, Table};
use crate::lsp::service::Severity;
use crate::lsp::text::testing::{Fixture, Listing, apply, complete, cursor};

/// A Prometheus server's catalog, as the backend caches it.
fn metrics() -> Vec<Listing<'static>> {
    vec![
        (
            &[],
            &[
                ("http_requests_total", Table, "counter"),
                ("http_request_duration_seconds_bucket", Table, "histogram"),
                ("up", Table, "gauge"),
            ],
        ),
        (
            &["http_requests_total"],
            &[
                ("code", Column, "label"),
                ("job", Column, "label"),
                ("method", Column, "label"),
                ("timestamp", Column, "time"),
                ("value", Column, "float"),
            ],
        ),
        (&["up"], &[("instance", Column, "label"), ("job", Column, "label")]),
    ]
}

fn complete_in(marked: &str) -> Vec<String> {
    complete("promql", marked, &metrics())
}

#[test]
fn values_offer_metrics_then_functions() {
    let found = complete_in("‸");
    assert_eq!(
        &found[..3],
        ["http_request_duration_seconds_bucket", "http_requests_total", "up"]
    );
    assert!(found.contains(&"rate".to_string()) && found.contains(&"sum".to_string()));
    assert!(!found.contains(&"rollup".to_string()));
    assert_eq!(
        complete_in("rate(http_req‸"),
        ["http_request_duration_seconds_bucket", "http_requests_total"]
    );
    // MetricsQL's own functions only in a MetricsQL document.
    assert!(complete("metricsql", "rol‸", &metrics()).contains(&"rollup".to_string()));
}

#[test]
fn labels_and_values_inside_selectors() {
    assert_eq!(
        complete_in("http_requests_total{‸"),
        ["code", "job", "method", "__name__"]
    );
    assert_eq!(complete_in("up{job=\"api\", i‸"), ["instance"]);
    // Values the document gives the label elsewhere.
    let found = complete_in("up{job=\"api\"} or up{job=\"db\"} or up{job=‸");
    assert_eq!(found, ["\"api\"", "\"db\""]);
    let found = complete_in("up{job=\"api\"} or up{job=\"a‸\"}");
    assert_eq!(found, ["api"]);
    // `by (...)` offers the labels of the metrics aggregated.
    assert_eq!(
        complete_in("sum by (‸) (rate(http_requests_total[5m]))"),
        ["code", "job", "method", "__name__"]
    );
}

#[test]
fn durations_modifiers_and_operators() {
    let found = complete_in("rate(up[‸");
    assert_eq!(&found[..3], ["1m", "5m", "10m"]);
    assert_eq!(complete_in("up offset 1‸")[..2], ["1m", "10m"]);
    assert_eq!(complete_in("up @ ‸"), ["end()", "start()"]);
    assert_eq!(complete_in("sum ‸"), ["by", "without"]);
    let found = complete_in("sum(rate(up[5m])) ‸");
    assert!(
        found.contains(&"by".to_string()) && found.contains(&"and".to_string()),
        "{found:?}"
    );
    let found = complete_in("up > ‸");
    assert!(found.contains(&"bool".to_string()) && found.contains(&"up".to_string()));
    // The `# range` line.
    assert_eq!(complete_in("# range 6h ‸\nup"), ["step"]);
}

/// MetricsQL's `default`, `if`, `ifnot`, `limit` and `keep_metric_names`,
/// and `or` between label matchers: the read-only check reads every query
/// as PromQL and refuses each.
const REFUSED_WORDS: &[&str] = &["default", "if", "ifnot", "limit", "keep_metric_names"];

#[test]
fn metricsql_completion_offers_nothing_the_check_refuses() {
    for text in [
        "up default 0",
        "up if up",
        "up ifnot up",
        "sum(up) limit 5",
        "rate(up[5m]) keep_metric_names",
        "up{job=\"a\" or job=\"b\"}",
    ] {
        let verdict = crate::guard::classify_in(crate::guard::QueryLanguage::PromQl, text);
        assert!(!verdict.allowed_read_only(), "{text}: {verdict:?}");
    }
    for marked in [
        "up ‸",
        "up d‸",
        "up i‸",
        "sum(up) ‸",
        "sum(up) by (job) l‸",
        "rate(up[5m]) ‸",
        "rate(up[5m]) k‸",
    ] {
        let found = complete("metricsql", marked, &metrics());
        for word in REFUSED_WORDS {
            assert!(!found.contains(&word.to_string()), "{marked}: {found:?}");
        }
    }
    let found = complete("metricsql", "up{job=\"a\" ‸", &metrics());
    assert!(!found.contains(&"or".to_string()), "{found:?}");
}

fn fixture(dialect: &str, marked: &str) -> (Fixture, usize) {
    let (text, at) = cursor(marked);
    (Fixture::with_catalog(dialect, &text, &metrics()), at)
}

#[test]
fn hover_explains_metrics_functions_durations_and_the_range_line() {
    let (f, at) = fixture("promql", "rate(http_requests‸_total[5m])");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(
        card.contains("counter") && card.contains("`job`") && !card.contains("`value`"),
        "{card}"
    );
    let (f, at) = fixture("promql", "ra‸te(x[5m])");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(card.contains("rate(range) → instant vector"), "{card}");
    let (f, at) = fixture("promql", "rate(x[1h3‸0m])");
    assert_eq!(
        f.service().hover(&f.query(), at).unwrap().markdown,
        "1h30m: 1 hour 30 minutes"
    );
    let (f, at) = fixture("promql", "# range 6h st‸ep 5m\nup");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(
        card.contains("over the last 6 hours, a point every 5 minutes"),
        "{card}"
    );
    let (f, at) = fixture("promql", "sum b‸y (job) (up)");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("Groups an aggregation")
    );
}

#[test]
fn signature_help_and_parameter_hints() {
    let (f, at) = fixture("promql", "histogram_quantile(0.9, ‸");
    let help = f.service().signature_help(&f.query(), at).unwrap();
    assert_eq!(
        help.signatures[0].label,
        "histogram_quantile(phi, buckets) → instant vector"
    );
    assert_eq!(help.active_parameter, 1);
    let text = "label_replace(up, \"a\", \"$1\", \"job\", \"(.*)\")";
    let f = Fixture::new("promql", text);
    let hints = f.service().inlay_hints(&f.query(), 0..text.len());
    let labels: Vec<&str> = hints.iter().map(|h| h.label.as_str()).collect();
    assert_eq!(labels, ["v:", "dst_label:", "replacement:", "src_label:", "regex:"]);
}

#[test]
fn diagnostics_check_types_names_and_metricsql() {
    let text = "rate(http_requests_total)\n\nhttp_request_total{jobb=\"x\"}\n\nup{jobb=\"x\"}\n\nsum(x) limit 5";
    let f = Fixture::with_catalog("promql", text, &metrics());
    let found = f.service().diagnostics(&f.query());
    let messages: Vec<(&str, Severity)> = found.iter().map(|d| (d.message.as_str(), d.severity)).collect();
    assert!(
        messages.contains(&(
            "`rate` needs a range vector here, not an instant vector",
            Severity::Error
        )),
        "{messages:?}"
    );
    assert!(messages.contains(&(
        "no metric `http_request_total` in the catalog cache of `test`; did you mean `http_requests_total`?",
        Severity::Warning
    )));
    assert!(messages.contains(&(
        "`up` has no label `jobb` in the catalog cache; did you mean `job`?",
        Severity::Warning
    )));
    assert!(
        messages
            .iter()
            .any(|(m, s)| m.contains("MetricsQL") && *s == Severity::Error)
    );
    // A quick fix adds the range.
    let at = text.find("http_requests_total").unwrap();
    let actions = f.service().code_actions(&f.query(), at..at);
    let range = actions.iter().find(|a| a.title == "Add a range: `[5m]`").unwrap();
    assert!(apply(text, &range.edits).starts_with("rate(http_requests_total[5m])"));
    // A range query must not return a range vector.
    let f = Fixture::new("promql", "# range 1h\nup[5m]");
    let found = f.service().diagnostics(&f.query());
    assert!(found[0].message.starts_with("a range query"), "{found:?}");
    // MetricsQL takes what Prometheus refuses.
    let f = Fixture::new("metricsql", "rate(x) keep_metric_names\n\nsum(x) by (a) limit 5");
    assert!(f.service().diagnostics(&f.query()).is_empty());
}
