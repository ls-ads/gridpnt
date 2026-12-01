//! Grafana Loki over its HTTP API, queried with LogQL. (DB-044, D-042)
//!
//! - Read-only: LogQL cannot write, the LogQL guard checks every query (here
//!   as well as in `exec`), and gridpnt sends only the `GET`s in `client`.
//!   On the server, a tenant (or a Grafana Cloud access policy) that may only
//!   read logs keeps it so. (SAFE-002, SAFE-004)
//! - Queries: a log query (one that starts with a stream selector) goes to
//!   `query_range` with `direction=backward`, newest lines first; a metric
//!   query goes to `query` at now, or to `query_range` with a step when the
//!   query opens with `# range` (see `guard::logs`). Without that line a log
//!   query covers the last hour, as Loki itself would.
//! - Caps: a log query asks for one entry past the cap (`limit`), but never
//!   for more than 5,000, the most Loki returns unless configured otherwise
//!   (`max_entries_limit_per_query`); a full reply of 5,000 then counts as
//!   cut off. Metric results stop at the cap. (SAFE-005)
//! - Cancel and timeout stop waiting; Loki's own `query_timeout` bounds the
//!   work it has started.
//! - Credentials: `LOKI_TOKEN`, or `user` with `LOKI_PASSWORD`, and `tenant`
//!   as `X-Scope-OrgID`. (SAFE-009)
//!
//! Log lines become rows, newest first: `timestamp` (ISO 8601 UTC, to the
//! nanosecond), the stream's labels, then `line`. A label a parser named
//! `timestamp` or `line` (a JSON log's own `timestamp`, say) shows as
//! `timestamp_extracted` or `line_extracted`, as Loki names a parsed label
//! that meets a stream label. Metric results read as Prometheus's do: the
//! labels, then `timestamp` and `value`.
//!
//! The catalog lists label names; under each its values, each the stream
//! selector `{label="value"}` (a table); under that the labels of those
//! streams. Stream labels are Loki's index and name where logs come from (an
//! app, a namespace, a pod), so their values are listed like table names.
//! The lines, and labels parsed out of them, are data: privacy mode never
//! shows them, and names a parser takes from the lines become positional.
//! (D-024)

mod client;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub use client::Credentials;
use client::{Client, Endpoint};
use serde_json::{Map, Value as Json};

use super::enterprise::{Operation, http};
use super::logs::{self, CATALOG_CAP, CATALOG_TIMEOUT, CATALOG_WINDOW, Table};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value, prometheus};
use crate::config;
use crate::guard::{self, logql};

/// The most entries Loki returns unless configured otherwise.
const MAX_ENTRIES: usize = 5_000;
/// Range queries without a step get about this many points per series.
const DEFAULT_POINTS: u32 = 250;

pub struct Loki {
    client: Client,
    label: String,
    /// Label names to list instead of every label.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Loki {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Loki {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Loki) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn get(&self, endpoint: Endpoint, params: Vec<(&'static str, String)>, timeout: Duration) -> Result<Json> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.get(&endpoint, &params, op.remaining()?))
    }

    fn label_names(&self) -> Result<Vec<CatalogNode>> {
        let data = self.get(Endpoint::Labels, window(), CATALOG_TIMEOUT)?;
        Ok(strings(&data)
            .filter(|name| logql::is_label_name(name) && !internal(name))
            .filter(|name| self.pins.is_empty() || self.pins.iter().any(|p| p == name))
            .map(|name| CatalogNode {
                name: name.to_string(),
                kind: NodeKind::Schema,
                detail: "label".into(),
                has_children: true,
            })
            .collect())
    }

    /// The values of `label`, each the streams that carry it.
    fn label_values(&self, label: &str) -> Result<Vec<CatalogNode>> {
        let data = self.get(Endpoint::LabelValues(label.to_string()), window(), CATALOG_TIMEOUT)?;
        Ok(strings(&data)
            .take(CATALOG_CAP)
            .map(|value| CatalogNode {
                name: value.to_string(),
                kind: NodeKind::Table,
                detail: "stream".into(),
                has_children: true,
            })
            .collect())
    }

    /// The labels of the streams `{label="value"}` matches, between the
    /// time and the line.
    fn columns(&self, label: &str, value: &str) -> Result<Vec<CatalogNode>> {
        let selector = selector(label, value).ok_or("[Loki bad_label] not a plain LogQL label name")?;
        let mut params = window();
        params.push(("match[]", selector));
        let data = self.get(Endpoint::Series, params, CATALOG_TIMEOUT)?;
        let mut labels: BTreeSet<&str> = BTreeSet::new();
        for set in data.as_array().into_iter().flatten() {
            labels.extend(
                set.as_object()
                    .into_iter()
                    .flatten()
                    .map(|(name, _)| name.as_str())
                    .filter(|name| !internal(name)),
            );
        }
        let mut nodes = vec![column("timestamp", "timestamp")];
        nodes.extend(labels.into_iter().map(|name| column(&label_column(name), "label")));
        nodes.push(column("line", "text"));
        Ok(nodes)
    }

    fn run(&self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let (header, query) = guard::logs::split(text)?;
        let now = logs::now();
        let mut params = vec![("query", query.trim().to_string())];
        let (endpoint, asked) = if logql::is_log_query(text) {
            let range = header.range.map_or(logs::DEFAULT_RANGE, |r| r.range);
            // One entry past the cap shows the result was cut off.
            let limit = cap.saturating_add(1).min(MAX_ENTRIES);
            params.push(("start", nanos(now.saturating_sub(range))));
            params.push(("end", nanos(now)));
            params.push(("limit", limit.to_string()));
            params.push(("direction", "backward".into()));
            (Endpoint::QueryRange, limit)
        } else if let Some(range) = header.range {
            let step = range
                .step
                .unwrap_or_else(|| (range.range / DEFAULT_POINTS).max(Duration::from_secs(1)));
            params.push(("start", nanos(now.saturating_sub(range.range))));
            params.push(("end", nanos(now)));
            params.push(("step", format!("{:.3}", step.as_secs_f64())));
            (Endpoint::QueryRange, cap)
        } else {
            params.push(("time", nanos(now)));
            (Endpoint::Query, cap)
        };
        let data = self.get(endpoint, params, timeout)?;
        let result = match data["resultType"].as_str() {
            Some("streams") => streams(&data["result"], cap, asked),
            _ => prometheus::table(&data, cap),
        };
        result.map_err(|e| format!("[Loki bad_reply] {e}"))
    }
}

/// The catalog's time window, in Loki's nanoseconds.
fn window() -> Vec<(&'static str, String)> {
    let now = logs::now();
    vec![
        ("start", nanos(now.saturating_sub(CATALOG_WINDOW))),
        ("end", nanos(now)),
    ]
}

fn nanos(since_epoch: Duration) -> String {
    since_epoch.as_nanos().to_string()
}

fn strings(data: &Json) -> impl Iterator<Item = &str> {
    data.as_array().into_iter().flatten().filter_map(Json::as_str)
}

/// Loki's own labels, such as `__stream_shard__`.
fn internal(name: &str) -> bool {
    name.len() > 4 && name.starts_with("__") && name.ends_with("__")
}

fn column(name: &str, detail: &str) -> CatalogNode {
    CatalogNode {
        name: name.to_string(),
        kind: NodeKind::Column,
        detail: detail.to_string(),
        has_children: false,
    }
}

/// The column for label `name`; gridpnt's own `timestamp` and `line` keep
/// their names, so a label called that gets Loki's `_extracted` suffix.
fn label_column(name: &str) -> String {
    match name {
        "timestamp" | "line" => format!("{name}_extracted"),
        _ => name.to_string(),
    }
}

/// The selector for the streams whose `label` is `value`, or `None` for a
/// label name LogQL cannot write bare.
fn selector(label: &str, value: &str) -> Option<String> {
    logql::is_label_name(label).then(|| format!("{{{label}={}}}", logs::quote(value)))
}

/// One log line: its time in nanoseconds, its stream's labels, the line.
type Entry<'a> = (i128, Option<&'a Map<String, Json>>, &'a str);

/// Log lines from every stream, newest first: `timestamp`, the labels,
/// `line`. `asked` is the `limit` sent, for telling a cut-off reply.
fn streams(result: &Json, cap: usize, asked: usize) -> std::result::Result<ResultSet, String> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut labels: BTreeSet<String> = BTreeSet::new();
    for stream in result.as_array().into_iter().flatten() {
        let set = stream["stream"].as_object();
        labels.extend(set.into_iter().flatten().map(|(name, _)| label_column(name)));
        for value in stream["values"].as_array().into_iter().flatten() {
            let nanos = value[0]
                .as_str()
                .and_then(|t| t.parse::<i128>().ok())
                .ok_or("an entry has no timestamp")?;
            let line = value[1].as_str().ok_or("an entry has no line")?;
            entries.push((nanos, set, line));
        }
    }
    // Loki sorts within a stream; merge the streams, keeping its order for
    // equal times (the sort is stable).
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    let total = entries.len();
    let mut table = Table::new("timestamp", "line", "label");
    table.declare(
        std::iter::once("timestamp".to_string())
            .chain(labels)
            .chain(["line".to_string()]),
    );
    for (nanos, set, line) in entries.into_iter().take(cap) {
        let mut fields = vec![("timestamp".to_string(), Value::Text(logs::iso_nanos(nanos)))];
        fields.extend(set.into_iter().flatten().map(|(name, value)| {
            let text = value.as_str().map_or_else(|| value.to_string(), str::to_string);
            (label_column(name), Value::Text(text))
        }));
        fields.push(("line".to_string(), Value::Text(line.to_string())));
        if !table.push(fields) {
            return Ok(table.finish(true));
        }
    }
    Ok(table.finish(logs::cut_off(total, cap, asked)))
}

impl Backend for Loki {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.label_names(),
            [label] => self.label_values(label),
            [label, value] => self.columns(label, value),
            _ => Ok(Vec::new()),
        }
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [label, value] = path else { return None };
        selector(label, value)
    }

    /// A selector alone is a log query: the newest lines of those streams.
    fn preview_sql(&self, path: &[String]) -> Option<String> {
        self.relation_sql(path)
    }

    /// A selector is the whole query; LogQL has no column list.
    fn select_skeleton(&self, relation: &str, _columns: &[String]) -> String {
        relation.to_string()
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::LogQl, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(text, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::LogQl
    }

    fn column_names_from_values(&self, text: &str, _columns: &[String]) -> bool {
        logql::names_labels_from_lines(text)
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn streams_merge_newest_first_with_labels_between_time_and_line() {
        let result = json!([
            {"stream": {"app": "api", "timestamp": "from the line"},
             "values": [["1700000000000000003", "c"], ["1700000000000000001", "a"]]},
            {"stream": {"app": "web", "level": "warn"},
             "values": [["1700000000000000002", "b"]]},
        ]);
        let rs = streams(&result, 10, 11).unwrap();
        assert_eq!(rs.columns, ["timestamp", "app", "level", "timestamp_extracted", "line"]);
        let lines: Vec<&Value> = rs.rows.iter().map(|r| &r[4]).collect();
        assert_eq!(
            lines,
            [
                &Value::Text("c".into()),
                &Value::Text("b".into()),
                &Value::Text("a".into())
            ]
        );
        assert_eq!(rs.rows[0][0], Value::Text("2023-11-14T22:13:20.000000003Z".into()));
        assert_eq!(rs.rows[1][2], Value::Text("warn".into()));
        assert_eq!(rs.rows[0][2], Value::Null);
        assert!(!rs.truncated);
        let capped = streams(&result, 2, 3).unwrap();
        assert!(capped.truncated && capped.rows.len() == 2);
        // No rows still has the columns a log query shows.
        assert_eq!(streams(&json!([]), 5, 6).unwrap().columns, ["timestamp", "line"]);
        assert!(streams(&json!([{"stream": {}, "values": [[1, "x"]]}]), 5, 6).is_err());
    }

    #[test]
    fn selectors_quote_values_and_refuse_odd_label_names() {
        assert_eq!(selector("app", "we\"ird").unwrap(), "{app=\"we\\\"ird\"}");
        assert_eq!(selector("a.b", "x"), None);
        let s = selector("app", "line\u{2028}sep").unwrap();
        assert!(guard::classify_in(QueryLanguage::LogQl, &s).allowed_read_only(), "{s}");
    }
}
