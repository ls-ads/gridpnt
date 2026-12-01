//! The text engines' speed (EDIT-009) on large documents: for each of
//! Cypher, KQL, PromQL, MetricsQL, LogQL, LogsQL and Logs Insights, a
//! document of 1,000 statements over 5,000 lines. An edit breaks one
//! statement or mends it, and diagnostics must follow; completion, hover
//! and formatting the whole document are timed too.
//!
//! The targets are those of `lsp_latency` (20 ms p95 for completion, 50 ms
//! for diagnostics after an edit). The bounds asserted are far looser, so
//! a slow CI machine running a debug build does not fail; the numbers are
//! printed for the record. To see them:
//!
//! ```text
//! cargo test --release --test lsp_text_latency -- --nocapture
//! ```

#[path = "common/lsp_session.rs"]
mod session;

use std::time::{Duration, Instant};

use gridpnt::lsp::LspServer;
use serde_json::{Value as Json, json};
use session::Session;

const STATEMENTS: usize = 1_000;
const EDITS: usize = 20;

/// One statement of five lines (its separator included), numbered `i`.
fn statement(dialect: &str, i: usize) -> String {
    match dialect {
        "cypher" => format!(
            "MATCH (p:Person {{id: {i}}})-[:KNOWS]->(f:Person)\nWHERE f.age > {i}\nWITH f, count(*) AS n\nRETURN f.name AS name, n\nORDER BY n DESC;\n"
        ),
        "kql" => {
            format!("StormEvents\n| where DamageProperty > {i}\n| summarize n = count() by State\n| top 10 by n\n\n")
        }
        "promql" | "metricsql" => format!(
            "sum by (job) (\n  rate(http_requests_total{{code=\"{i}\"}}[5m])\n)\n/ on (job) sum by (job) (up)\n\n"
        ),
        "logql" => format!(
            "sum by (level) (\n  count_over_time({{app=\"api\", n=\"{i}\"}}\n    |= \"error\" | json [5m])\n)\n\n"
        ),
        "logsql" => {
            format!("_time:5m error n:{i}\n| stats by (host) count() logs\n| sort by (logs desc)\n| limit 10\n\n")
        }
        _ => format!(
            "fields @timestamp, @message, n\n| filter n = {i}\n| stats count(*) as hits by bin(5m)\n| sort hits desc\n\n"
        ),
    }
}

/// Where to ask for completion and hover in the last statement: just after
/// a `|` or a function's `(`, and on a word.
fn places(dialect: &str) -> (&'static str, &'static str) {
    match dialect {
        "cypher" => ("WHERE f.", "count"),
        "kql" => ("| where ", "summarize"),
        "promql" | "metricsql" => ("rate(", "rate"),
        "logql" => ("|= \"error\" | ", "count_over_time"),
        "logsql" => ("| stats ", "stats"),
        _ => ("| filter ", "stats"),
    }
}

fn uri(dialect: &str) -> String {
    format!(
        "file:///big.{}",
        if dialect == "logs-insights" {
            "insights"
        } else {
            dialect
        }
    )
}

fn percentile(sorted: &[Duration], percent: usize) -> Duration {
    sorted[(sorted.len() * percent / 100).min(sorted.len() - 1)]
}

fn report(what: &str, times: &mut [Duration]) -> Duration {
    times.sort();
    let p95 = percentile(times, 95);
    eprintln!(
        "{what}: n={} p50={:.2?} p95={p95:.2?} max={:.2?}",
        times.len(),
        percentile(times, 50),
        times[times.len() - 1]
    );
    p95
}

/// Where `offset` is, as LSP counts it (UTF-16 = bytes for ASCII text).
fn position(text: &str, offset: usize) -> Json {
    session::position(text, offset, false)
}

#[test]
fn large_documents_in_every_text_language_stay_quick() {
    let mut s = Session::start(LspServer::without_target());
    s.initialize(json!({}));
    for dialect in [
        "cypher",
        "kql",
        "promql",
        "metricsql",
        "logql",
        "logsql",
        "logs-insights",
    ] {
        let mut text = String::new();
        let mut starts = Vec::with_capacity(STATEMENTS);
        for i in 0..STATEMENTS {
            starts.push(text.len());
            text.push_str(&statement(dialect, i));
        }
        assert!(text.lines().count() >= STATEMENTS * 5, "{dialect}");
        let uri = uri(dialect);
        let started = Instant::now();
        s.open(&uri, dialect, &text);
        let found = s.diagnostics(&uri);
        eprintln!(
            "{dialect}: opened and checked {} bytes in {:.2?}",
            text.len(),
            started.elapsed()
        );
        assert!(found.is_empty(), "{dialect}: {found:?}");

        // Each edit puts a `|` before one statement, which none of these
        // languages takes there, or takes it away again. (A `(` would do
        // too, but an unclosed bracket joins every statement after it into
        // one, which times the statement splitter more than the engine.)
        let mut times = Vec::new();
        let mut broken = std::collections::BTreeSet::new();
        for edit in 0..EDITS {
            let which = (edit / 2 * 97) % STATEMENTS;
            let at = position(&text, starts[which]);
            let (range, new) = if broken.insert(which) {
                (json!({ "start": at, "end": at }), "|")
            } else {
                broken.remove(&which);
                let end = json!({ "line": at["line"], "character": 1 });
                (json!({ "start": at, "end": end }), "")
            };
            let version = 2 + edit as i64;
            let started = Instant::now();
            s.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": version },
                    "contentChanges": [{ "range": range, "text": new }]
                }),
            );
            let published = s.wait(|m| {
                m["method"] == "textDocument/publishDiagnostics"
                    && m["params"]["uri"] == uri.as_str()
                    && m["params"]["version"] == version
            });
            times.push(started.elapsed());
            let count = published["params"]["diagnostics"].as_array().map_or(0, Vec::len);
            assert_eq!(count > 0, !broken.is_empty(), "{dialect}: after edit {edit}");
        }
        let p95 = report(
            &format!("{dialect}: diagnostics after an edit in 5,000 lines"),
            &mut times,
        );
        assert!(p95 < Duration::from_secs(15), "{dialect}: diagnostics p95 {p95:?}");

        // Completion and hover in the last statement.
        let last = *starts.last().unwrap();
        let (complete_after, hover_on) = places(dialect);
        let complete_at = last + text[last..].find(complete_after).unwrap() + complete_after.len();
        let hover_at = last + text[last..].find(hover_on).unwrap() + 1;
        let mut completions = Vec::new();
        let mut hovers = Vec::new();
        let rounds = if cfg!(debug_assertions) { 5 } else { 20 };
        for _ in 0..rounds {
            let started = Instant::now();
            let answer = s.result(
                "textDocument/completion",
                json!({ "textDocument": { "uri": uri }, "position": position(&text, complete_at) }),
            );
            completions.push(started.elapsed());
            assert!(
                !answer["items"].as_array().unwrap().is_empty(),
                "{dialect}: no completion"
            );
            let started = Instant::now();
            let answer = s.result(
                "textDocument/hover",
                json!({ "textDocument": { "uri": uri }, "position": position(&text, hover_at) }),
            );
            hovers.push(started.elapsed());
            assert!(!answer.is_null(), "{dialect}: no hover on {hover_on}");
        }
        let p95 = report(&format!("{dialect}: completion in 5,000 lines"), &mut completions);
        assert!(p95 < Duration::from_secs(10), "{dialect}: completion p95 {p95:?}");
        let p95 = report(&format!("{dialect}: hover in 5,000 lines"), &mut hovers);
        assert!(p95 < Duration::from_secs(10), "{dialect}: hover p95 {p95:?}");

        // Formatting the whole document.
        let started = Instant::now();
        let edits = s.result("textDocument/formatting", json!({ "textDocument": { "uri": uri } }));
        let took = started.elapsed();
        eprintln!(
            "{dialect}: formatted 5,000 lines in {took:.2?} ({} edits)",
            edits.as_array().map_or(0, Vec::len)
        );
        assert!(took < Duration::from_secs(30), "{dialect}: formatting took {took:?}");
    }
    s.finish();
}
