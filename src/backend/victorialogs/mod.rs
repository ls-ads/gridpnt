//! VictoriaLogs over its HTTP API, queried with LogsQL. (DB-044, D-042)
//!
//! - Read-only: LogsQL cannot write, the LogsQL guard checks every query
//!   (here as well as in `exec`), and gridpnt sends only the `GET`s in
//!   `client`, all under `/select/`. On the server, a proxy such as vmauth
//!   that lets the credentials reach only `/select/` keeps it so.
//!   (SAFE-002, SAFE-004)
//! - Queries go to `/select/logsql/query` with `limit` = cap + 1 (the most
//!   recent logs, newest first) and gridpnt's timeout as `timeout`, which
//!   bounds the work on the server too. The time range is the query's own
//!   `_time` filter; a `# range` line (see `guard::logs`) adds `start` and
//!   `end` around it. (SAFE-005)
//! - Cancel stops waiting; the server stops at the `timeout` it was sent.
//! - Credentials: `VICTORIALOGS_TOKEN`, or `user` with
//!   `VICTORIALOGS_PASSWORD`, and `tenant` as the `AccountID` and
//!   `ProjectID` headers. (SAFE-009)
//!
//! Logs become rows: `_time` (ISO 8601 UTC, to the nanosecond), the other
//! fields in the order VictoriaLogs sent them, then `_msg`.
//!
//! The catalog lists stream field names; under each its values, each the
//! stream filter `_stream:{field="value"}` (a table); under that the field
//! names of those logs. Stream fields name where logs come from, so their
//! values are listed like table names; the logs are data, and privacy mode
//! never shows them. Fields an `unpack_*` pipe names after the logs' own
//! keys become positional. (D-024)

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub use client::Credentials;
use client::{Client, Endpoint};

use super::enterprise::{Operation, http};
use super::logs::{self, CATALOG_CAP, CATALOG_TIMEOUT, CATALOG_WINDOW};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet};
use crate::config;
use crate::guard::{self, logql, logsql};

pub struct VictoriaLogs {
    client: Client,
    label: String,
    /// Stream field names to list instead of every one.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl VictoriaLogs {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        VictoriaLogs {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::VictoriaLogs) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    /// The names or values a metadata endpoint lists for logs matching
    /// `query` in the catalog's window.
    fn values(&self, endpoint: Endpoint, query: String, extra: Vec<(&'static str, String)>) -> Result<Vec<String>> {
        let now = logs::now();
        let mut params = vec![
            ("query", query),
            ("start", seconds(now.saturating_sub(CATALOG_WINDOW))),
            ("end", seconds(now)),
        ];
        params.extend(extra);
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.values(endpoint, &params, op.remaining()?))
    }

    fn stream_fields(&self) -> Result<Vec<CatalogNode>> {
        let names = self.values(Endpoint::StreamFieldNames, "*".into(), Vec::new())?;
        Ok(names
            .into_iter()
            .filter(|name| self.pins.is_empty() || self.pins.contains(name))
            .map(|name| CatalogNode {
                name,
                kind: NodeKind::Schema,
                detail: "stream field".into(),
                has_children: true,
            })
            .collect())
    }

    /// The values of stream field `field`, each the logs that carry it.
    fn stream_values(&self, field: &str) -> Result<Vec<CatalogNode>> {
        let extra = vec![("field", field.to_string()), ("limit", CATALOG_CAP.to_string())];
        let values = self.values(Endpoint::StreamFieldValues, "*".into(), extra)?;
        Ok(values
            .into_iter()
            .take(CATALOG_CAP)
            .map(|name| CatalogNode {
                name,
                kind: NodeKind::Table,
                detail: "stream".into(),
                has_children: true,
            })
            .collect())
    }

    /// The fields of the logs whose `field` is `value`: `_time` first and
    /// `_msg` last, as a query shows them.
    fn fields(&self, field: &str, value: &str) -> Result<Vec<CatalogNode>> {
        let mut names = self.values(Endpoint::FieldNames, stream_filter(field, value), Vec::new())?;
        let place = |name: &str| match name {
            "_time" => 0,
            "_msg" => 2,
            _ => 1,
        };
        names.sort_by(|a, b| place(a).cmp(&place(b)).then_with(|| a.cmp(b)));
        Ok(names
            .into_iter()
            .map(|name| {
                let detail = match name.as_str() {
                    "_time" => "time",
                    "_msg" => "message",
                    "_stream" => "stream",
                    "_stream_id" => "stream id",
                    _ => "field",
                };
                CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail: detail.into(),
                    has_children: false,
                }
            })
            .collect())
    }

    fn run(&self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let (header, query) = guard::logs::split(text)?;
        let mut params = vec![
            ("query", query.trim().to_string()),
            // One log past the cap shows the result was cut off.
            ("limit", cap.saturating_add(1).to_string()),
            ("timeout", format!("{}s", timeout.as_secs().max(1))),
        ];
        if let Some(range) = header.range {
            let now = logs::now();
            params.push(("start", seconds(now.saturating_sub(range.range))));
            params.push(("end", seconds(now)));
        }
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.query(&params, cap, op.remaining()?))
    }
}

/// Unix seconds, as VictoriaLogs takes `start` and `end`.
fn seconds(since_epoch: Duration) -> String {
    format!("{:.3}", since_epoch.as_secs_f64())
}

/// The filter for logs whose stream field `field` is `value`: a stream
/// filter for a plain name, else the same match on the field itself.
fn stream_filter(field: &str, value: &str) -> String {
    if logql::is_label_name(field) {
        format!("_stream:{{{field}={}}}", logs::quote(value))
    } else {
        format!("{}:={}", logs::quote(field), logs::quote(value))
    }
}

impl Backend for VictoriaLogs {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.stream_fields(),
            [field] => self.stream_values(field),
            [field, value] => self.fields(field, value),
            _ => Ok(Vec::new()),
        }
    }

    /// A field name in LogsQL's own quotes.
    fn quote_ident(&self, name: &str) -> String {
        logs::quote(name)
    }

    fn ident_needs_quoting(&self, name: &str) -> bool {
        !logql::is_label_name(name)
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [field, value] = path else { return None };
        Some(stream_filter(field, value))
    }

    /// A filter alone is a query: the newest logs it matches.
    fn preview_sql(&self, path: &[String]) -> Option<String> {
        self.relation_sql(path)
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            relation.to_string()
        } else {
            format!("{relation} | fields {}", columns.join(", "))
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::LogsQl, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(text, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::LogsQl
    }

    fn column_names_from_values(&self, text: &str, _columns: &[String]) -> bool {
        logsql::names_fields_from_data(text)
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
    fn stream_filters_quote_values_and_pass_the_guard() {
        assert_eq!(stream_filter("app", "we\"ird"), "_stream:{app=\"we\\\"ird\"}");
        assert_eq!(stream_filter("k8s.pod", "p-1"), "\"k8s.pod\":=\"p-1\"");
        for filter in [stream_filter("app", "a\u{2028}b"), stream_filter("odd name", "x")] {
            assert!(
                guard::classify_in(QueryLanguage::LogsQl, &filter).allowed_read_only(),
                "{filter}"
            );
        }
    }
}
