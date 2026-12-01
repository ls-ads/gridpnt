//! Prometheus and VictoriaMetrics over the Prometheus HTTP API, queried with
//! PromQL. (DB-033, D-035)
//!
//! - Read-only: PromQL cannot write, gridpnt calls only the query, label and
//!   metadata APIs, and the PromQL validator checks every query, here as
//!   well as in `exec`. (SAFE-002, SAFE-004)
//! - Caps: a query asks for at most one series past the cap (`limit`, where
//!   the server takes it), and the table stops at the cap. (SAFE-005)
//! - Cancel and timeout: every query carries a server-side `timeout`; cancel
//!   stops waiting, and the server stops at that timeout.
//! - Credentials: a bearer token or a password from the environment. (SAFE-009)
//!
//! A query is instant (now), or a range query when its first line is
//! `# range <duration> [step <duration>]`. The catalog is the metric names
//! (with their type) and, under each, its label names.

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use client::Client;
pub use client::{Credentials, Managed};
pub(in crate::backend) use client::{encode, table};
use serde_json::Value as Json;

use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet};
use crate::config;
use crate::guard::{self, promql};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_METRICS: usize = 20_000;
/// How far back label names are looked up.
const LABEL_WINDOW_SECS: f64 = 86_400.0;
/// Range queries without a step get about this many points per series.
const DEFAULT_POINTS: u32 = 250;

pub struct Prometheus {
    client: Client,
    label: String,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Prometheus {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Prometheus {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Prometheus) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn get(&self, path: &'static str, params: Vec<(&'static str, String)>, timeout: Duration) -> Result<Json> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.get(path, &params, op.remaining()?))
    }

    fn metrics(&self) -> Result<Vec<CatalogNode>> {
        let names = self.get("/api/v1/label/__name__/values", Vec::new(), CATALOG_TIMEOUT)?;
        // Types are a nicety; a server without metadata still lists names.
        let metadata = self
            .get("/api/v1/metadata", Vec::new(), CATALOG_TIMEOUT)
            .unwrap_or(Json::Null);
        Ok(names
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .filter(|name| self.pins.is_empty() || self.pins.iter().any(|p| name.starts_with(p.as_str())))
            .take(MAX_METRICS)
            .map(|name| CatalogNode {
                name: name.to_string(),
                kind: NodeKind::Table,
                detail: metadata[name][0]["type"].as_str().unwrap_or("").to_string(),
                has_children: true,
            })
            .collect())
    }

    /// A metric's label names, then its timestamp and value.
    fn labels(&self, metric: &str) -> Result<Vec<CatalogNode>> {
        let now = now();
        let params = vec![
            ("match[]", selector(metric)),
            ("start", format!("{:.3}", now - LABEL_WINDOW_SECS)),
            ("end", format!("{now:.3}")),
        ];
        let labels = self.get("/api/v1/labels", params, CATALOG_TIMEOUT)?;
        let mut nodes: Vec<CatalogNode> = labels
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .filter(|l| *l != "__name__")
            .map(|l| column(l, "label"))
            .collect();
        nodes.push(column("timestamp", "time"));
        nodes.push(column("value", "float"));
        Ok(nodes)
    }

    fn run(&self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let directive = promql::directive(text)?;
        let seconds = timeout.as_secs().max(1);
        let mut params = vec![("query", text.to_string()), ("timeout", format!("{seconds}s"))];
        if self.client.creds.series_limit {
            // One series past the cap shows the result was cut off.
            params.push(("limit", cap.saturating_add(1).to_string()));
        }
        let path = match directive {
            None => "/api/v1/query",
            Some(range) => {
                let end = now();
                let step = range
                    .step
                    .unwrap_or_else(|| (range.range / DEFAULT_POINTS).max(Duration::from_secs(1)));
                params.push(("start", format!("{:.3}", end - range.range.as_secs_f64())));
                params.push(("end", format!("{end:.3}")));
                params.push(("step", format!("{:.3}", step.as_secs_f64())));
                "/api/v1/query_range"
            }
        };
        let data = self.get(path, params, timeout)?;
        client::table(&data, cap).map_err(|e| format!("[{} bad_reply] {e}", self.client.creds.engine))
    }
}

fn column(name: &str, detail: &str) -> CatalogNode {
    CatalogNode {
        name: name.to_string(),
        kind: NodeKind::Column,
        detail: detail.to_string(),
        has_children: false,
    }
}

/// A selector for `metric`: its plain name, or `{__name__="..."}` for a
/// name PromQL cannot write bare.
fn selector(metric: &str) -> String {
    let mut chars = metric.chars();
    let plain = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == ':')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
        && ![
            "by",
            "without",
            "on",
            "ignoring",
            "group_left",
            "group_right",
            "bool",
            "offset",
            "and",
            "or",
            "unless",
        ]
        .contains(&metric);
    if plain {
        metric.to_string()
    } else {
        let escaped = metric.replace('\\', "\\\\").replace('"', "\\\"");
        format!("{{__name__=\"{escaped}\"}}")
    }
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

impl Backend for Prometheus {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.metrics(),
            [metric] => self.labels(metric),
            _ => Ok(Vec::new()),
        }
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [metric] = path else { return None };
        Some(selector(metric))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        self.relation_sql(path)
    }

    /// A selector is the whole query; PromQL has no column list.
    fn select_skeleton(&self, relation: &str, _columns: &[String]) -> String {
        relation.to_string()
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::PromQl, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(text, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::PromQl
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
    use super::*;

    #[test]
    fn selectors_quote_names_promql_cannot_write_bare() {
        assert_eq!(selector("http_requests_total"), "http_requests_total");
        assert_eq!(selector("job:rate5m"), "job:rate5m");
        assert_eq!(selector("we\"ird"), "{__name__=\"we\\\"ird\"}");
        assert_eq!(selector("by"), "{__name__=\"by\"}");
        assert_eq!(selector("9lives"), "{__name__=\"9lives\"}");
        for s in [selector("we\"ird"), selector("by")] {
            assert!(guard::classify_in(QueryLanguage::PromQl, &s).allowed_read_only(), "{s}");
        }
    }
}
