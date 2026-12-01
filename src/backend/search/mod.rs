//! Elasticsearch and OpenSearch over their REST APIs. (DB-019, D-032)
//!
//! Elasticsearch is queried with ES|QL (`POST /_query`, 8.11 and later) and
//! OpenSearch with its SQL plugin (`POST /_plugins/_sql`). Neither endpoint
//! has a statement that changes data; OpenSearch's optional SQL `DELETE` is
//! refused by the guard, and every query is checked again here in case a
//! caller skipped `exec`. (SAFE-002, SAFE-004)
//!
//! - Caps: ES|QL gets `| LIMIT <cap + 1>` on its own line. Both engines stop
//!   at 10,000 rows on their own, so a full 10,000 is reported as possibly
//!   cut off. OpenSearch is never sent `fetch_size`: with it, OpenSearch cuts
//!   aggregations to 200 rows without saying so. (SAFE-005)
//! - Cancel and timeout: each query carries an `X-Opaque-Id`. Cancel stops
//!   its root task through the tasks API (where the user may manage tasks);
//!   a timeout closes the connection, which stops the query as well.
//! - Credentials come from the environment or AWS, never the config. An AWS
//!   signature (OpenSearch's `auth = aws`) goes only to an HTTPS host under
//!   amazonaws.com, or to a test server on this machine, and that is checked
//!   before any AWS credential is read. (SAFE-009)

mod client;
mod mapping;
mod rows;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value as Json, json};

use client::{ADMIN_TIMEOUT, Client};
pub use client::{Auth, Credentials};

use super::enterprise::Operation;
use super::enterprise::http;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet};
use crate::config::SearchEngine;
use crate::guard;

static NEXT_QUERY: AtomicU64 = AtomicU64::new(1);

pub struct Search {
    client: Client,
    label: String,
    /// Index, alias or data stream names (patterns allowed) to list.
    pins: Vec<String>,
    /// Raised by cancel; a running operation notices within one poll.
    epoch: Arc<AtomicU64>,
}

impl Search {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Search {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    fn engine(&self) -> SearchEngine {
        self.client.engine()
    }

    /// `GET` a catalog endpoint, cancellable like a query.
    fn admin(&self, segments: &[&str], query: &[(&str, &str)]) -> Result<Json> {
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let client = self.client.clone();
        let segments: Vec<String> = segments.iter().map(|s| s.to_string()).collect();
        let query: Vec<(String, String)> = query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        http::run(&op, move |op, _| {
            let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
            let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            client.send("GET", &segments, &query, None, None, op.remaining()?)
        })
    }

    /// Indices, aliases and data streams. Names starting with `.` belong to
    /// the cluster itself and are left out unless a pin asks for them.
    fn relations(&self) -> Result<Vec<CatalogNode>> {
        let pattern = if self.pins.is_empty() {
            "*".to_string()
        } else {
            self.pins.join(",")
        };
        let reply = self.admin(&["_resolve", "index", &pattern], &[("expand_wildcards", "open")])?;
        let shown = |name: &str| !name.is_empty() && (!self.pins.is_empty() || !name.starts_with('.'));
        let mut nodes = Vec::new();
        let mut add = |name: &str, kind, detail: String| {
            if shown(name) {
                nodes.push(CatalogNode {
                    name: name.to_string(),
                    kind,
                    detail,
                    has_children: true,
                });
            }
        };
        for index in reply["indices"].as_array().into_iter().flatten() {
            // A data stream's backing indices appear under the stream's name.
            if index.get("data_stream").is_none() {
                add(index["name"].as_str().unwrap_or(""), NodeKind::Table, "index".into());
            }
        }
        for stream in reply["data_streams"].as_array().into_iter().flatten() {
            add(
                stream["name"].as_str().unwrap_or(""),
                NodeKind::Table,
                "data stream".into(),
            );
        }
        for alias in reply["aliases"].as_array().into_iter().flatten() {
            let targets: Vec<&str> = alias["indices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Json::as_str)
                .collect();
            add(
                alias["name"].as_str().unwrap_or(""),
                NodeKind::View,
                format!("alias of {}", targets.join(", ")),
            );
        }
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn fields(&self, name: &str) -> Result<Vec<CatalogNode>> {
        let reply = self.admin(&[name, "_mapping"], &[])?;
        Ok(mapping::columns(&reply)
            .into_iter()
            .map(|(name, detail)| CatalogNode {
                name,
                kind: NodeKind::Column,
                detail,
                has_children: false,
            })
            .collect())
    }

    /// Send one query, tagged so that cancel can find and stop it on the server.
    fn send_query(
        &self,
        path: &'static [&'static str],
        format: &'static str,
        body: Json,
        cap: usize,
        op: &Operation,
    ) -> Result<ResultSet> {
        let client = self.client.clone();
        let engine = self.engine();
        http::run(op, move |op, job| {
            let tag = format!(
                "gridpnt-{}-{}",
                std::process::id(),
                NEXT_QUERY.fetch_add(1, Ordering::SeqCst)
            );
            let stopper = client.clone();
            let stop_tag = tag.clone();
            job.track(move || stopper.cancel_task(&stop_tag))?;
            let reply = client.send(
                "POST",
                path,
                &[("format", format)],
                Some(&body),
                Some(&tag),
                op.remaining()?,
            );
            // A query gridpnt gave up on is cancelled on the server too.
            job.finished(&op, &reply);
            let reply = reply?;
            match engine {
                SearchEngine::Elasticsearch => {
                    if reply["is_partial"] == true {
                        return Err(
                            "[Elasticsearch partial_result] some shards failed, so the result is incomplete".into(),
                        );
                    }
                    rows::esql(&reply, cap)
                }
                SearchEngine::OpenSearch => {
                    let mut result = rows::jdbc(&reply, cap)?;
                    // A cursor means more rows than one page holds. Close it
                    // rather than leave it open on the server.
                    if let Some(cursor) = reply["cursor"].as_str() {
                        result.truncated = true;
                        let body = json!({ "cursor": cursor });
                        let _ = client.send(
                            "POST",
                            &["_plugins", "_sql", "close"],
                            &[],
                            Some(&body),
                            None,
                            ADMIN_TIMEOUT,
                        );
                    }
                    Ok(result)
                }
            }
        })
    }
}

/// `name` as an ES|QL source: bare when it is a plain index name, else quoted.
fn esql_source(name: &str) -> String {
    let plain = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-' | '+'));
    if plain {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

fn backticks(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

impl Backend for Search {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.relations(),
            [name] => self.fields(name),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        backticks(name)
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [name] = path else { return None };
        Some(match self.engine() {
            SearchEngine::Elasticsearch => esql_source(name),
            SearchEngine::OpenSearch => {
                let plain = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if plain { name.clone() } else { backticks(name) }
            }
        })
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let relation = self.relation_sql(path)?;
        Some(match self.engine() {
            SearchEngine::Elasticsearch => format!("FROM {relation}"),
            SearchEngine::OpenSearch => format!("SELECT * FROM {relation}"),
        })
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        match self.engine() {
            SearchEngine::Elasticsearch if columns.is_empty() => format!("FROM {relation}\n| LIMIT 100"),
            SearchEngine::Elasticsearch => format!("FROM {relation}\n| KEEP {}\n| LIMIT 100", columns.join(", ")),
            SearchEngine::OpenSearch if columns.is_empty() => format!("SELECT *\nFROM {relation}\nLIMIT 100"),
            SearchEngine::OpenSearch => format!("SELECT\n    {}\nFROM {relation}\nLIMIT 100", columns.join(",\n    ")),
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(self.query_language(), text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let op = Operation::new(&self.epoch, limits.timeout);
        let cap = limits.row_cap;
        match self.engine() {
            SearchEngine::Elasticsearch => {
                // On its own line, so that a trailing `//` comment cannot swallow it.
                let body = json!({ "query": format!("{text}\n| LIMIT {}", cap.saturating_add(1)) });
                self.send_query(&["_query"], "json", body, cap, &op)
            }
            SearchEngine::OpenSearch => {
                let body = json!({ "query": text });
                self.send_query(&["_plugins", "_sql"], "jdbc", body, cap, &op)
            }
        }
    }

    fn query_language(&self) -> QueryLanguage {
        match self.engine() {
            SearchEngine::Elasticsearch => QueryLanguage::EsQl,
            SearchEngine::OpenSearch => QueryLanguage::Sql,
        }
    }

    /// Distinct counts here are approximate, so profiling would mislead.
    fn supports_sql_profiling(&self) -> bool {
        false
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
    fn index_names_are_quoted_only_when_needed() {
        assert_eq!(esql_source("logs-2024.01"), "logs-2024.01");
        assert_eq!(esql_source("My Index"), "\"My Index\"");
        assert_eq!(esql_source("we\"ird"), "\"we\\\"ird\"");
        assert_eq!(esql_source(".hidden"), "\".hidden\"");
        assert_eq!(backticks("a`b"), "`a``b`");
    }
}
