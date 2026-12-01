//! Meilisearch over its HTTP API. (DB-052, D-042)
//!
//! - Read-only: a query is a search (see `guard::meilisearch` for what one
//!   may hold), checked here as well as in `exec`, and gridpnt sends only
//!   the requests in `client`. On the server, the read-only principal is an
//!   API key whose only action is `search`, on the indexes it may read (add
//!   `indexes.get` and `settings.get`, which also only read, for the
//!   catalog; with `search` alone, pin the indexes). (SAFE-002, SAFE-004)
//! - Caps: a search asks for one hit past the cap (its `limit` lowered,
//!   never raised; none for a facet search without one). Meilisearch stops
//!   at `maxTotalHits` (1,000 unless the index says otherwise) whatever the
//!   limit, so a search that got fewer hits than it asked for while the
//!   reply counts more is cut off too. (SAFE-005)
//! - Cancel only stops gridpnt waiting: the request runs on until
//!   Meilisearch answers or the timeout passes. A timeout ends the request
//!   and closes its connection.
//! - Credentials: `MEILISEARCH_API_KEY`, as a bearer token. (SAFE-009)
//!
//! Hits become rows, their fields as columns in the order Meilisearch sent
//! them. With `facets`, the rows are the facet counts instead (`facet`,
//! `value`, `count`, and `min` and `max` for numeric facets), named by the
//! request and not by the data.
//!
//! The catalog lists indexes (or the pinned ones, with no request); under
//! each, the primary key, then the fields a sample of 20 documents holds,
//! then any other filterable or sortable attributes, each marked so. A
//! search names its index (`"index"`); one that names none goes to the
//! connection's `index`.

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub use client::Credentials;
use client::{Client, Endpoint};
use serde_json::{Map, Value as Json, json};

use super::enterprise::{Operation, http};
use super::json_stream::Reply;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value, documents};
use crate::config;
use crate::guard::{self, meilisearch};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// Documents read to find an index's fields.
const SAMPLE: usize = 20;
/// Indexes per page of the index list, and the most listed.
const PAGE: usize = 100;
const CATALOG_CAP: usize = 1_000;

/// A search that names no index, on a connection without one.
pub const NEEDS_INDEX: &str =
    "name an index: add \"index\": \"<name>\" to the search, or `index = <name>` to the connection";

pub struct Meilisearch {
    client: Client,
    label: String,
    /// The index for searches that name none.
    index: Option<String>,
    /// Indexes to list instead of every index.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Meilisearch {
    pub fn new(label: String, creds: Credentials, index: Option<String>, pins: &[String]) -> Self {
        Meilisearch {
            client: Client::new(creds),
            label,
            index,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Meilisearch) -> Result<Self> {
        Ok(Self::new(
            label,
            Credentials::from_config(cfg)?,
            cfg.index.clone(),
            &cfg.pins,
        ))
    }

    fn get(&self, endpoint: Endpoint, timeout: Duration) -> Result<Json> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.get(&endpoint, op.remaining()?))
    }

    fn search(&self, index: String, body: Json, cap: usize, timeout: Duration) -> Result<Reply> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.search(&index, &body, cap, op.remaining()?))
    }

    fn run(&self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let search = meilisearch::parse(text)?;
        let index = search.index.or_else(|| self.index.clone()).ok_or(NEEDS_INDEX)?;
        let mut body = search.body;
        let facets = body.contains_key("facets");
        let most = cap as u64 + 1;
        let limit = match body.get("limit").and_then(Json::as_u64) {
            Some(own) => own.min(most),
            // Facet counts replace the hits, so fetch none.
            None if facets => 0,
            None => most,
        };
        body.insert("limit".into(), json!(limit));
        let offset = body.get("offset").and_then(Json::as_u64).unwrap_or(0);
        let reply = self.search(index, Json::Object(body), cap, timeout)?;
        if facets {
            return Ok(facet_table(&reply.other, cap));
        }
        let hits = match reply.field {
            Json::Array(hits) => hits,
            _ => Vec::new(),
        };
        let mut result = documents::table(&hits, &reply.columns, cap);
        // Past `maxTotalHits` a search returns fewer hits than asked for
        // while its count says more matched.
        let count = |key: &str| reply.other.get(key).and_then(Json::as_u64);
        let total = count("estimatedTotalHits").or_else(|| count("totalHits"));
        if limit == most && total.is_some_and(|total| total > offset + hits.len() as u64) {
            result.truncated = true;
        }
        Ok(result)
    }

    fn indexes(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        while names.len() < CATALOG_CAP {
            let page = self.get(
                Endpoint::Indexes {
                    offset: names.len(),
                    limit: PAGE,
                },
                CATALOG_TIMEOUT,
            )?;
            let found: Vec<String> = page["results"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|index| index["uid"].as_str().map(str::to_string))
                .collect();
            let done = found.len() < PAGE;
            names.extend(found);
            if done || page["total"].as_u64().is_some_and(|total| names.len() as u64 >= total) {
                break;
            }
        }
        names.sort();
        Ok(names)
    }

    /// An index's fields: the primary key, then those a sample of documents
    /// holds (with the JSON type seen), then filterable and sortable
    /// attributes no sampled document holds. Each request may be refused to
    /// a key with only the `search` action; the others still answer.
    fn fields(&self, index: &str) -> Result<Vec<CatalogNode>> {
        let info = self.get(Endpoint::Index(index.to_string()), CATALOG_TIMEOUT);
        let settings = self.get(Endpoint::Settings(index.to_string()), CATALOG_TIMEOUT);
        let sample = self.search(
            index.to_string(),
            json!({"q": "", "limit": SAMPLE}),
            SAMPLE,
            CATALOG_TIMEOUT,
        );
        let (info, settings, sample) = match (info, settings, sample) {
            (Err(_), Err(_), Err(error)) => return Err(error),
            (info, settings, sample) => (info.ok(), settings.ok(), sample.ok()),
        };
        let primary = info.as_ref().and_then(|i| i["primaryKey"].as_str()).map(str::to_string);
        let attributes = |key: &str| -> Vec<String> {
            settings
                .as_ref()
                .and_then(|s| s[key].as_array())
                .into_iter()
                .flatten()
                .flat_map(|item| match item {
                    Json::String(name) => vec![name.clone()],
                    // Filterable attributes may also be objects of patterns (1.14+).
                    other => other["attributePatterns"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|p| p.as_str().map(str::to_string))
                        .collect(),
                })
                .filter(|name| name != "*")
                .collect()
        };
        let filterable = attributes("filterableAttributes");
        let sortable = attributes("sortableAttributes");
        let (docs, order) = match sample {
            Some(reply) => match reply.field {
                Json::Array(docs) => (docs, reply.columns),
                _ => (Vec::new(), reply.columns),
            },
            None => (Vec::new(), Vec::new()),
        };
        let seen = documents::fields(&docs);
        let mut names: Vec<String> = primary.iter().cloned().collect();
        for name in order.iter().chain(&filterable).chain(&sortable) {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        Ok(names
            .into_iter()
            .map(|name| {
                let mut detail = seen
                    .iter()
                    .find(|(field, _)| *field == name)
                    .map_or_else(|| "field".to_string(), |(_, kind)| kind.clone());
                if primary.as_deref() == Some(name.as_str()) {
                    detail.push_str(" primary key");
                }
                if filterable.contains(&name) {
                    detail.push_str(" filterable");
                }
                if sortable.contains(&name) {
                    detail.push_str(" sortable");
                }
                CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail,
                    has_children: false,
                }
            })
            .collect())
    }
}

/// Facet counts as rows: `facet`, `value`, `count` for each value of each
/// facet, then `min` and `max` for each numeric facet. Every column name
/// comes from gridpnt, so none is named after data.
fn facet_table(other: &Map<String, Json>, cap: usize) -> ResultSet {
    let mut rows: Vec<Vec<Value>> = Vec::new();
    for (facet, values) in other
        .get("facetDistribution")
        .and_then(Json::as_object)
        .into_iter()
        .flatten()
    {
        for (value, count) in values.as_object().into_iter().flatten() {
            rows.push(vec![
                Value::Text(facet.clone()),
                Value::Text(value.clone()),
                documents::cell(count),
                Value::Null,
                Value::Null,
            ]);
        }
    }
    let stats = other.get("facetStats").and_then(Json::as_object);
    for (facet, stat) in stats.into_iter().flatten() {
        rows.push(vec![
            Value::Text(facet.clone()),
            Value::Null,
            Value::Null,
            documents::cell(&stat["min"]),
            documents::cell(&stat["max"]),
        ]);
    }
    let mut columns = vec!["facet", "value", "count", "min", "max"];
    if stats.is_none_or(|s| s.is_empty()) {
        columns.truncate(3);
        for row in &mut rows {
            row.truncate(3);
        }
    }
    let truncated = rows.len() > cap;
    rows.truncate(cap);
    ResultSet {
        column_types: vec![String::new(); columns.len()],
        columns: columns.into_iter().map(str::to_string).collect(),
        rows,
        truncated,
    }
}

/// A JSON string literal.
fn quoted(text: &str) -> String {
    Json::String(text.to_string()).to_string()
}

impl Backend for Meilisearch {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => {
                let names = if !self.pins.is_empty() {
                    self.pins.clone()
                } else {
                    match (self.indexes(), &self.index) {
                        (Ok(names), _) => names,
                        // A search-only key may not list indexes; the
                        // connection's own index is still there.
                        (Err(_), Some(index)) => vec![index.clone()],
                        (Err(error), None) => return Err(error),
                    }
                };
                Ok(names
                    .into_iter()
                    .map(|name| CatalogNode {
                        name,
                        kind: NodeKind::Table,
                        detail: "index".into(),
                        has_children: true,
                    })
                    .collect())
            }
            [index] => self.fields(index),
            _ => Ok(Vec::new()),
        }
    }

    /// Names in a search are JSON strings.
    fn quote_ident(&self, name: &str) -> String {
        quoted(name)
    }

    fn ident_needs_quoting(&self, _name: &str) -> bool {
        true
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [index] = path else { return None };
        Some(quoted(index))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        Some(format!("{{\"index\": {}}}", self.relation_sql(path)?))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("{{\"index\": {relation}, \"q\": \"\", \"limit\": 100}}")
        } else {
            format!(
                "{{\"index\": {relation}, \"q\": \"\", \"attributesToRetrieve\": [{}], \"limit\": 100}}",
                columns.join(", ")
            )
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Meilisearch, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(text, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Meilisearch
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
    fn facets_become_rows_named_by_gridpnt() {
        let other = json!({
            "facetDistribution": {"genres": {"Action": 5, "Drama": 10}, "year": {"2020": 3}},
            "facetStats": {"year": {"min": 1990, "max": 2020}},
        });
        let rs = facet_table(other.as_object().unwrap(), 10);
        assert_eq!(rs.columns, ["facet", "value", "count", "min", "max"]);
        assert_eq!(
            rs.rows[0],
            [
                Value::Text("genres".into()),
                Value::Text("Action".into()),
                Value::Integer(5),
                Value::Null,
                Value::Null
            ]
        );
        assert_eq!(rs.rows[3][3..], [Value::Integer(1990), Value::Integer(2020)]);
        let plain = json!({"facetDistribution": {"genres": {"Drama": 10}}});
        let rs = facet_table(plain.as_object().unwrap(), 10);
        assert_eq!((rs.columns.len(), rs.rows[0].len()), (3, 3));
        let capped = facet_table(other.as_object().unwrap(), 2);
        assert_eq!((capped.rows.len(), capped.truncated), (2, true));
    }
}
