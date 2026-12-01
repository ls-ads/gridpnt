//! Apache Solr over its HTTP API. (DB-047, D-042)
//!
//! - Two ways to ask, both read-only: SQL for a SolrCloud cluster's SQL
//!   handler, which runs only `SELECT`, and a JSON request for any
//!   collection's `/select` handler (see `guard::solr` for what a request may
//!   hold). The guard checks every query here as well as in `exec`, and
//!   gridpnt sends only the requests in `client`. On the server, a user with
//!   only Solr's `read` permission (with `schema-read`, and
//!   `collection-admin-read` or `core-admin-read`, for the catalog) keeps it
//!   so. (SAFE-002, SAFE-004)
//! - Caps: a JSON request asks for one document past the cap (its `limit`
//!   lowered, never raised); SQL without a `LIMIT` of its own gets
//!   `LIMIT cap + 1`, and SQL rows are read as they arrive, stopping one past
//!   the cap either way. (SAFE-005)
//! - Timeout: a JSON request carries `timeAllowed`, so Solr stops searching
//!   at the timeout and says the results are partial, which counts as cut
//!   off. Cancel and timeout stop waiting and close the connection.
//! - Credentials: `SOLR_TOKEN`, or `user` with `SOLR_PASSWORD`. (SAFE-009)
//!
//! A JSON request's documents become rows, their fields as columns in the
//! order Solr sent them; multi-valued fields show as JSON lists. With
//! `facet`, the rows are the facets instead (see `facet_table`). SQL rows
//! keep the SELECT's columns.
//!
//! The catalog lists collections (a standalone server's cores) and, under
//! each, its fields from the Schema API. A query names its collection
//! (`"collection"` in JSON, `FROM` in SQL); a JSON request that names none
//! goes to the connection's `collection`.

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub use client::Credentials;
use client::{Body, Client, Endpoint};
use serde_json::{Value as Json, json};

use super::enterprise::{Operation, http};
use super::json_stream::{Reply, Shape};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value, documents};
use crate::config;
use crate::guard::{self, solr};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// Documents read to find fields the schema does not declare.
const SAMPLE: usize = 20;

/// A JSON request that names no collection, on a connection without one.
pub const NEEDS_COLLECTION: &str =
    "name a collection: add \"collection\": \"<name>\" to the request, or `collection = <name>` to the connection";
/// SQL on a server without the SQL handler: a standalone server, or a
/// SolrCloud cluster of Solr 9 or later without its `sql` module.
pub const NO_SQL: &str = "this Solr server has no SQL (it needs SolrCloud and, from Solr 9, the `sql` module, as in SOLR_MODULES=sql); send a JSON request such as {\"query\": \"*:*\"}";

pub struct Solr {
    client: Client,
    label: String,
    /// The collection for JSON requests that name none, and the one whose
    /// SQL handler runs SQL.
    collection: Option<String>,
    /// Collections to list instead of every collection.
    pins: Vec<String>,
    /// Whether the server is SolrCloud, once the catalog has found out.
    cloud: Option<bool>,
    /// A collection to send SQL to when the connection names none.
    any_collection: Option<String>,
    epoch: Arc<AtomicU64>,
}

impl Solr {
    pub fn new(label: String, creds: Credentials, collection: Option<String>, pins: &[String]) -> Self {
        Solr {
            client: Client::new(creds),
            label,
            collection,
            pins: pins.to_vec(),
            cloud: None,
            any_collection: None,
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Solr) -> Result<Self> {
        Ok(Self::new(
            label,
            Credentials::from_config(cfg)?,
            cfg.collection.clone(),
            &cfg.pins,
        ))
    }

    fn get(&self, endpoint: Endpoint, timeout: Duration) -> Result<Json> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.get(&endpoint, op.remaining()?))
    }

    fn rows(
        &self,
        endpoint: Endpoint,
        extra: Vec<(&'static str, String)>,
        body: Body,
        shape: Shape,
        cap: usize,
        timeout: Duration,
    ) -> Result<Reply> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| {
            client.rows(&endpoint, &extra, body, shape, cap, op.remaining()?)
        })
    }

    /// The collections of a SolrCloud cluster, else the cores of a
    /// standalone server; which one answered tells whether there is SQL.
    fn collections(&mut self) -> Result<Vec<String>> {
        let (cloud, mut names) = match self.get(Endpoint::Collections, CATALOG_TIMEOUT) {
            Ok(reply) => (true, strings(&reply["collections"])),
            Err(first) => match self.get(Endpoint::Cores, CATALOG_TIMEOUT) {
                Ok(reply) => (
                    false,
                    reply["status"]
                        .as_object()
                        .map(|cores| cores.keys().cloned().collect())
                        .unwrap_or_default(),
                ),
                Err(_) => return Err(first),
            },
        };
        names.sort();
        self.cloud = Some(cloud);
        self.any_collection = names.iter().find(|name| solr::check_collection(name).is_ok()).cloned();
        Ok(names)
    }

    /// A collection's fields: those its schema declares, with their types,
    /// then those a sample of documents holds beyond them (fields matched by
    /// a dynamic pattern such as `*_s` are not declared), with the JSON type
    /// seen. Solr's internal fields (`_version_`, `_root_` ...) are left out.
    fn fields(&self, collection: &str) -> Result<Vec<CatalogNode>> {
        let schema = self.get(Endpoint::Fields(collection.to_string()), CATALOG_TIMEOUT);
        let sample = self.rows(
            Endpoint::Select(collection.to_string()),
            vec![("timeAllowed", CATALOG_TIMEOUT.as_millis().to_string())],
            Body::json(&json!({"query": "*:*", "limit": SAMPLE})),
            Shape::Nested("response", "docs"),
            SAMPLE,
            CATALOG_TIMEOUT,
        );
        let (schema, sample) = match (schema, sample) {
            (Err(error), Err(_)) => return Err(error),
            (schema, sample) => (schema.unwrap_or_default(), sample.ok()),
        };
        let mut nodes: Vec<CatalogNode> = Vec::new();
        for field in schema["fields"].as_array().into_iter().flatten() {
            let Some(name) = field["name"].as_str().filter(|name| !internal(name)) else {
                continue;
            };
            let kind = field["type"].as_str().unwrap_or("field");
            let detail = if field["multiValued"] == true {
                format!("{kind}[]")
            } else {
                kind.to_string()
            };
            nodes.push(column(name, detail));
        }
        if let Some(sample) = sample {
            let docs = match sample.field {
                Json::Array(docs) => docs,
                _ => Vec::new(),
            };
            let seen = documents::fields(&docs);
            for name in &sample.columns {
                if internal(name) || nodes.iter().any(|n| &n.name == name) {
                    continue;
                }
                let detail = seen
                    .iter()
                    .find(|(field, _)| field == name)
                    .map_or_else(|| "field".to_string(), |(_, kind)| kind.clone());
                nodes.push(column(name, detail));
            }
        }
        Ok(nodes)
    }

    fn run(&mut self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        if solr::is_json(text) {
            self.run_json(text, cap, timeout)
        } else {
            self.run_sql(text, cap, timeout)
        }
    }

    fn run_json(&self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let request = solr::parse(text)?;
        let collection = request
            .collection
            .or_else(|| self.collection.clone())
            .ok_or(NEEDS_COLLECTION)?;
        let mut body = request.body;
        let facets = body.contains_key("facet");
        let most = cap as u64 + 1;
        let limit = match body.get("limit").and_then(Json::as_u64) {
            Some(asked) => asked.min(most),
            // Facet rows replace the documents, so fetch none.
            None if facets => 0,
            None => most,
        };
        body.insert("limit".into(), json!(limit));
        body.entry("query").or_insert_with(|| json!("*:*"));
        let extra = vec![("timeAllowed", timeout.as_millis().max(1).to_string())];
        let reply = self.rows(
            Endpoint::Select(collection),
            extra,
            Body::json(&Json::Object(body)),
            Shape::Nested("response", "docs"),
            cap + 1,
            timeout,
        )?;
        let partial = reply.other["responseHeader"]["partialResults"] == true;
        let mut result = if facets {
            facet_table(reply.other.get("facets"), cap)
        } else {
            let docs = match reply.field {
                Json::Array(docs) => docs,
                _ => Vec::new(),
            };
            documents::table(&docs, &reply.columns, cap)
        };
        result.truncated |= partial;
        Ok(result)
    }

    fn run_sql(&mut self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        if self.cloud == Some(false) {
            return Err(NO_SQL.into());
        }
        let collection = match (&self.collection, &self.any_collection) {
            (Some(name), _) | (None, Some(name)) => name.clone(),
            (None, None) => {
                self.collections()?;
                if self.cloud == Some(false) {
                    return Err(NO_SQL.into());
                }
                self.any_collection.clone().ok_or(NEEDS_COLLECTION)?
            }
        };
        let statement = limited(text, cap + 1);
        let body = Body::form(&[("stmt", &statement), ("includeMetadata", "true")]);
        // The metadata and end tuples share the list with the rows, so read
        // two more than the rows wanted.
        let reply = self
            .rows(
                Endpoint::Sql(collection),
                Vec::new(),
                body,
                Shape::Nested("result-set", "docs"),
                cap + 2,
                timeout,
            )
            .map_err(|e| {
                // Solr 9 and later load the SQL handler from a module.
                if e.starts_with("[Solr ClassNotFoundException]") {
                    NO_SQL.to_string()
                } else {
                    e
                }
            })?;
        tuples(reply, cap)
    }
}

/// `text` with `LIMIT rows` added when it has no limit of its own, on a line
/// of its own so a trailing comment cannot swallow it.
fn limited(text: &str, rows: usize) -> String {
    if guard::has_top_level_limit(text) {
        return text.to_string();
    }
    let body = text.trim_end().trim_end_matches(';').trim_end();
    format!("{body}\nLIMIT {rows}")
}

/// The SQL handler's tuples: with `includeMetadata`, first the column names
/// and labels, then one tuple per row keyed by label, then an end tuple
/// (`EOF`), which carries `EXCEPTION` when the query failed.
fn tuples(reply: Reply, cap: usize) -> Result<ResultSet> {
    let tuples = match reply.field {
        Json::Array(tuples) => tuples,
        Json::Null => Vec::new(),
        _ => return Err("[Solr bad_reply] the SQL handler's reply has no tuples".into()),
    };
    let mut columns: Option<Vec<String>> = None;
    let mut rows = Vec::new();
    let mut ended = false;
    for tuple in tuples {
        if let Some(message) = tuple.get("EXCEPTION") {
            return Err(sql_error(message.as_str().unwrap_or("the query failed")));
        }
        if tuple.get("EOF").is_some() {
            ended = true;
            break;
        }
        if tuple["isMetadata"] == true {
            let names = strings(&tuple["fields"]);
            columns = Some(
                names
                    .iter()
                    .map(|name| tuple["aliases"][name].as_str().unwrap_or(name).to_string())
                    .collect(),
            );
            continue;
        }
        rows.push(tuple);
    }
    let Some(columns) = columns else {
        // A server that sent no metadata: name columns after the rows.
        return Ok(documents::table(&rows, &reply.columns, cap));
    };
    // Reading that stopped before the end tuple left rows unread.
    let truncated = rows.len() > cap || (reply.stopped && !ended);
    Ok(ResultSet {
        column_types: vec![String::new(); columns.len()],
        rows: rows
            .iter()
            .take(cap)
            .map(|row| columns.iter().map(|c| documents::cell(&row[c])).collect())
            .collect(),
        columns,
        truncated,
    })
}

/// `[Solr <kind>] message` for a failed SQL query, the kind read from the
/// shape of the message (the SQL handler sends only text).
fn sql_error(message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    if lower.contains("solr cloud") || lower.contains("solrcloud") {
        return NO_SQL.into();
    }
    let kind = if lower.contains("not found") {
        "not_found"
    } else if lower.contains("parse") || lower.contains("encountered") {
        "parse_error"
    } else {
        "sql_error"
    };
    format!("[Solr {kind}] {message}")
}

/// JSON facets as rows: one per bucket of each facet (`facet`, `bucket`,
/// `count`, then the bucket's statistics, with any sub-facet as JSON), one
/// for a facet without buckets (a query facet) or for a facet's missing
/// values, and first a row for statistics of the whole result. Facet and
/// statistic names come from the request, so no column is named after data.
fn facet_table(facets: Option<&Json>, cap: usize) -> ResultSet {
    type Row = Vec<(String, Json)>;
    fn row(facet: Json, bucket: Json, count: Json, rest: Option<&serde_json::Map<String, Json>>) -> Row {
        let mut row = vec![
            ("facet".to_string(), facet),
            ("bucket".to_string(), bucket),
            ("count".to_string(), count),
        ];
        row.extend(
            rest.into_iter()
                .flatten()
                .filter(|(key, _)| {
                    !matches!(
                        key.as_str(),
                        "val" | "count" | "buckets" | "missing" | "numBuckets" | "allBuckets"
                    )
                })
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        row
    }
    let mut rows: Vec<Row> = Vec::new();
    let mut whole = serde_json::Map::new();
    for (name, value) in facets.and_then(Json::as_object).into_iter().flatten() {
        let label = Json::String(name.clone());
        match value {
            Json::Object(result) if result.contains_key("buckets") => {
                for bucket in result["buckets"].as_array().into_iter().flatten() {
                    rows.push(row(
                        label.clone(),
                        bucket["val"].clone(),
                        bucket["count"].clone(),
                        bucket.as_object(),
                    ));
                }
                if let Some(missing) = result.get("missing").and_then(Json::as_object) {
                    rows.push(row(
                        label,
                        Json::Null,
                        missing.get("count").cloned().unwrap_or(Json::Null),
                        Some(missing),
                    ));
                }
            }
            Json::Object(result) => {
                rows.push(row(
                    label,
                    Json::Null,
                    result.get("count").cloned().unwrap_or(Json::Null),
                    Some(result),
                ));
            }
            _ if name == "count" => {}
            other => {
                whole.insert(name.clone(), other.clone());
            }
        }
    }
    if !whole.is_empty() {
        let count = facets.map_or(Json::Null, |f| f["count"].clone());
        rows.insert(0, row(Json::Null, Json::Null, count, Some(&whole)));
    }
    let mut columns: Vec<String> = Vec::new();
    for (key, _) in rows.iter().flatten() {
        if !columns.contains(key) {
            columns.push(key.clone());
        }
    }
    if columns.is_empty() {
        columns = vec!["facet".into(), "bucket".into(), "count".into()];
    }
    ResultSet {
        column_types: vec![String::new(); columns.len()],
        truncated: rows.len() > cap,
        rows: rows
            .iter()
            .take(cap)
            .map(|row| {
                columns
                    .iter()
                    .map(|c| {
                        row.iter()
                            .find(|(k, _)| k == c)
                            .map_or(Value::Null, |(_, v)| documents::cell(v))
                    })
                    .collect()
            })
            .collect(),
        columns,
    }
}

/// Solr's own fields, such as `_version_` and `_root_`.
fn internal(name: &str) -> bool {
    name.len() > 1 && name.starts_with('_') && name.ends_with('_')
}

fn column(name: &str, detail: String) -> CatalogNode {
    CatalogNode {
        name: name.to_string(),
        kind: NodeKind::Column,
        detail,
        has_children: false,
    }
}

fn strings(value: &Json) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .map(str::to_string)
        .collect()
}

/// A JSON string literal.
fn quoted(text: &str) -> String {
    Json::String(text.to_string()).to_string()
}

impl Backend for Solr {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => {
                let detail = |cloud: Option<bool>| if cloud == Some(false) { "core" } else { "collection" };
                let names = self.collections()?;
                let detail = detail(self.cloud);
                Ok(names
                    .into_iter()
                    .filter(|name| self.pins.is_empty() || self.pins.contains(name))
                    .map(|name| CatalogNode {
                        name,
                        kind: NodeKind::Table,
                        detail: detail.into(),
                        has_children: true,
                    })
                    .collect())
            }
            [collection] => self.fields(collection),
            _ => Ok(Vec::new()),
        }
    }

    /// Names in a JSON request are JSON strings.
    fn quote_ident(&self, name: &str) -> String {
        quoted(name)
    }

    fn ident_needs_quoting(&self, _name: &str) -> bool {
        true
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [collection] = path else { return None };
        Some(quoted(collection))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let relation = self.relation_sql(path)?;
        Some(format!("{{\"collection\": {relation}, \"query\": \"*:*\"}}"))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("{{\"collection\": {relation}, \"query\": \"*:*\"}}")
        } else {
            format!(
                "{{\"collection\": {relation}, \"query\": \"*:*\", \"fields\": [{}]}}",
                columns.join(", ")
            )
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Solr, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(text, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Solr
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
    fn sql_gets_a_limit_only_when_it_has_none() {
        assert_eq!(limited("SELECT a FROM b", 6), "SELECT a FROM b\nLIMIT 6");
        assert_eq!(limited("SELECT a FROM b;  ", 6), "SELECT a FROM b\nLIMIT 6");
        assert_eq!(
            limited("SELECT a FROM b -- note", 6),
            "SELECT a FROM b -- note\nLIMIT 6"
        );
        assert_eq!(limited("SELECT a FROM b LIMIT 3", 6), "SELECT a FROM b LIMIT 3");
        assert_eq!(
            limited("SELECT a FROM (SELECT a FROM b LIMIT 3) c", 6),
            "SELECT a FROM (SELECT a FROM b LIMIT 3) c\nLIMIT 6"
        );
        assert_eq!(limited("SELECT 'LIMIT' FROM b", 6), "SELECT 'LIMIT' FROM b\nLIMIT 6");
    }

    #[test]
    fn sql_tuples_keep_the_selects_columns_and_stop_at_the_cap() {
        let reply = Reply {
            field: json!([
                {"isMetadata": true, "fields": ["id", "name"], "aliases": {"id": "id", "name": "who"}},
                {"id": 1, "who": "Ada"},
                {"id": 2},
                {"id": 3, "who": "Lin"},
                {"EOF": true, "RESPONSE_TIME": 3},
            ]),
            ..Reply::default()
        };
        let rs = tuples(reply, 2).unwrap();
        assert_eq!(rs.columns, ["id", "who"]);
        assert_eq!(
            rs.rows,
            [
                [Value::Integer(1), Value::Text("Ada".into())],
                [Value::Integer(2), Value::Null]
            ]
        );
        assert!(rs.truncated);
        let empty = Reply {
            field: json!([{"isMetadata": true, "fields": ["n"], "aliases": {"n": "n"}}, {"EOF": true}]),
            ..Reply::default()
        };
        let rs = tuples(empty, 2).unwrap();
        assert_eq!((rs.columns.len(), rs.rows.len(), rs.truncated), (1, 0, false));
    }

    #[test]
    fn sql_failures_are_named_by_their_shape() {
        let failed = |message: &str| {
            let reply = Reply {
                field: json!([{"EXCEPTION": message, "EOF": true}]),
                ..Reply::default()
            };
            tuples(reply, 5).unwrap_err()
        };
        assert!(
            failed("From line 1, column 15 to line 1, column 17: Object 'nope' not found")
                .starts_with("[Solr not_found] ")
        );
        assert!(failed("Failed to parse SQL: Encountered \"FROM\" at line 1").starts_with("[Solr parse_error] "));
        assert!(failed("something else").starts_with("[Solr sql_error] "));
        assert_eq!(failed("/sql handler only works in Solr Cloud mode"), NO_SQL);
    }

    #[test]
    fn facets_become_rows_named_by_the_request() {
        let facets = json!({
            "count": 32,
            "max_price": 99.5,
            "categories": {"buckets": [
                {"val": "books", "count": 20, "avg_price": 12.5},
                {"val": "music", "count": 12, "avg_price": 7.0},
            ], "missing": {"count": 1}},
            "cheap": {"count": 4},
        });
        let rs = facet_table(Some(&facets), 10);
        assert_eq!(rs.columns, ["facet", "bucket", "count", "max_price", "avg_price"]);
        assert_eq!(
            rs.rows[0],
            [
                Value::Null,
                Value::Null,
                Value::Integer(32),
                Value::Real(99.5),
                Value::Null
            ]
        );
        assert_eq!(
            rs.rows[1][..3],
            [
                Value::Text("categories".into()),
                Value::Text("books".into()),
                Value::Integer(20)
            ]
        );
        assert_eq!(
            rs.rows[3][..3],
            [Value::Text("categories".into()), Value::Null, Value::Integer(1)]
        );
        assert_eq!(
            rs.rows[4][..3],
            [Value::Text("cheap".into()), Value::Null, Value::Integer(4)]
        );
        assert!(!rs.truncated);
        let capped = facet_table(Some(&facets), 2);
        assert_eq!((capped.rows.len(), capped.truncated), (2, true));
    }
}
