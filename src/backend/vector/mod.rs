//! Vector databases over HTTP(S): Qdrant, Weaviate, Chroma, Milvus (and
//! Zilliz Cloud) and Pinecone. (DB-037, D-035)
//!
//! - Read-only: every query is one vector query (`guard/vector.rs`), which
//!   can name only reads, and each store is asked only through its read
//!   endpoints; a read-only API key is the server-side layer where the store
//!   has one (Qdrant, Pinecone). (SAFE-002, SAFE-004)
//! - Caps: each read asks for at most one record past the cap. A store that
//!   answers no more than a fixed number at once (Weaviate 10,000, a
//!   Pinecone search 10,000, Milvus and Zilliz 16,384) is asked for that
//!   many when more are wanted, and a reply that fills it counts as cut off.
//!   (SAFE-005)
//! - Cancel and timeout: gridpnt stops waiting; Qdrant is told the timeout.
//! - Credentials: the store's API key or token from the environment.
//!   (SAFE-009)
//! - Records become rows: `id`, then `score` or `distance` for a search, the
//!   payload's fields, and each vector shown as `<vector Nd>`.

mod chroma;
mod milvus;
mod pinecone;
mod qdrant;
mod weaviate;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use super::enterprise::{Operation, http};
use super::{
    Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, billing, documents, endpoint,
};
use crate::config::{self, VectorEngine};
use crate::guard::vector::{self, Search, VectorQuery};

const MAX_BODY_BYTES: u64 = 256 * 1024 * 1024;
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// Records read to learn a collection's payload fields.
const SAMPLE: usize = 50;
const PREVIEW_LIMIT: usize = 100;

pub struct Credentials {
    pub engine: VectorEngine,
    pub base_url: String,
    pub key: Option<String>,
    /// Milvus database, or Chroma database.
    pub database: Option<String>,
    /// Chroma tenant.
    pub tenant: Option<String>,
    /// The collection for queries that name none.
    pub collection: Option<String>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Vector) -> Result<Self> {
        let engine = cfg.engine;
        let key = std::env::var(engine.key_variable())
            .ok()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
        Ok(Credentials {
            engine,
            base_url: endpoint::base_url(engine.name(), &cfg.host, cfg.port, cfg.sslmode, engine.default_port())?,
            key,
            database: cfg.database.clone(),
            tenant: cfg.tenant.clone(),
            collection: cfg.collection.clone(),
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
}

impl Client {
    fn engine(&self) -> &'static str {
        self.creds.engine.name()
    }

    /// Send a request to `url` (a path on this store, or a full URL such as
    /// a Pinecone index's host) and return the status and the JSON reply (a
    /// reply that is not JSON comes back as a string).
    fn send(&self, method: &str, url: &str, body: Option<&Json>, timeout: Duration) -> Result<(u16, Json)> {
        let url = if url.starts_with("http://") || url.starts_with("https://") {
            url.to_string()
        } else {
            format!("{}{url}", self.creds.base_url)
        };
        macro_rules! prepared {
            ($request:expr) => {{
                let mut request = $request
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json")
                    .header("Content-Type", "application/json");
                if let Some(key) = &self.creds.key {
                    request = match self.creds.engine {
                        VectorEngine::Qdrant => request.header("api-key", key),
                        VectorEngine::Pinecone => request.header("Api-Key", key),
                        VectorEngine::Chroma => request
                            .header("X-Chroma-Token", key)
                            .header("Authorization", &format!("Bearer {key}")),
                        _ => request.header("Authorization", &format!("Bearer {key}")),
                    };
                }
                if self.creds.engine == VectorEngine::Pinecone {
                    request = request.header("X-Pinecone-API-Version", pinecone::API_VERSION);
                }
                request
            }};
        }
        let response = match (method, body) {
            ("POST", Some(body)) => prepared!(self.agent.post(&url)).send(body.to_string()),
            ("POST", None) => prepared!(self.agent.post(&url)).send_empty(),
            _ => prepared!(self.agent.get(&url)).call(),
        };
        let engine = self.engine();
        let mut response = response.map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach {engine}: {other}"),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("could not read the reply from {engine}: {other}"),
            })?;
        let reply = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Json::String(String::from_utf8_lossy(&bytes[..bytes.len().min(300)]).into_owned()));
        Ok((status, reply))
    }
}

/// What one read gives: records as JSON objects, and their keys in order.
#[derive(Debug, Default)]
pub(super) struct Records {
    pub rows: Vec<Json>,
    pub order: Vec<String>,
    /// The store's own ceiling may have left records out (see `full_at_ceiling`).
    pub cut: bool,
}

impl Records {
    /// Add a record, noting new keys in the order given.
    fn push(&mut self, keys: impl IntoIterator<Item = (String, Json)>) {
        let mut row = serde_json::Map::new();
        for (key, value) in keys {
            if !self.order.contains(&key) {
                self.order.push(key.clone());
            }
            row.insert(key, value);
        }
        self.rows.push(Json::Object(row));
    }
}

/// `<vector 768d>` for a dense vector, `<sparse vector 12>` for a sparse
/// one, and each of several named vectors likewise.
pub(super) fn vector_cell(value: &Json) -> Json {
    match value {
        Json::Array(numbers) => Json::String(format!("<vector {}d>", numbers.len())),
        Json::Object(fields) if fields.contains_key("indices") && fields.contains_key("values") => {
            let n = fields["indices"].as_array().map_or(0, Vec::len);
            Json::String(format!("<sparse vector {n}>"))
        }
        Json::Object(named) => Json::Object(named.iter().map(|(k, v)| (k.clone(), vector_cell(v))).collect()),
        other => other.clone(),
    }
}

/// How many records to ask for: the query's own limit, at most one past the cap.
pub(super) fn wanted(query: &VectorQuery, cap: usize) -> usize {
    let cap = cap.saturating_add(1);
    query.limit.map_or(cap, |limit| (limit as usize).min(cap))
}

/// Whether a store that answers at most `ceiling` records at once may have
/// left some out: more were `wanted` than it would give, and it gave all it
/// would. One record past the cap cannot be asked for there, so a full
/// reply counts as cut off, as Virtuoso's does. (SAFE-005)
pub(super) fn full_at_ceiling(wanted: usize, ceiling: usize, got: usize) -> bool {
    wanted > ceiling && got >= ceiling
}

/// Whether the query asked for payload field `key`, for stores that return
/// every field (Chroma, Pinecone).
pub(super) fn selected(query: &VectorQuery, key: &str) -> bool {
    query
        .fields
        .as_ref()
        .is_none_or(|fields| fields.iter().any(|f| f == key))
}

fn column(name: String, detail: String) -> CatalogNode {
    CatalogNode {
        name,
        kind: NodeKind::Column,
        detail,
        has_children: false,
    }
}

/// Payload fields and their types, from sampled records.
pub(super) fn sampled_fields(payloads: &[Json]) -> Vec<CatalogNode> {
    documents::fields(payloads)
        .into_iter()
        .map(|(name, detail)| column(name, detail))
        .collect()
}

pub struct VectorStore {
    client: Client,
    label: String,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl VectorStore {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        VectorStore {
            client: Client {
                agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
                creds: Arc::new(creds),
            },
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Vector) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn engine(&self) -> VectorEngine {
        self.client.creds.engine
    }

    /// Run `work` against the store within `timeout`, stopping on cancel.
    fn within<T: Send + 'static>(
        &self,
        timeout: Duration,
        work: impl FnOnce(&Client, Duration) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| work(&client, op.remaining()?))
    }
}

impl Backend for VectorStore {
    fn label(&self) -> String {
        self.label.clone()
    }

    /// Pinecone and Zilliz Cloud bill reads by what they use, as Chroma's
    /// cloud does; Qdrant and Weaviate bill their clusters by the hour, and
    /// a store of one's own bills nothing.
    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        match self.client.creds.engine {
            VectorEngine::Pinecone => Some(billing::Cost::Billed(billing::PINECONE)),
            VectorEngine::Zilliz => Some(billing::Cost::Billed(billing::ZILLIZ)),
            _ => billing::by_host(&self.client.creds.base_url).map(billing::Cost::Billed),
        }
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let engine = self.engine();
        let top = path.is_empty();
        let path = path.to_vec();
        let nodes = self.within(CATALOG_TIMEOUT, move |client, timeout| {
            match (engine, path.as_slice()) {
                (_, []) => match engine {
                    VectorEngine::Qdrant => qdrant::collections(client, timeout),
                    VectorEngine::Weaviate => weaviate::collections(client, timeout),
                    VectorEngine::Chroma => chroma::collections(client, timeout),
                    VectorEngine::Milvus | VectorEngine::Zilliz => milvus::collections(client, timeout),
                    VectorEngine::Pinecone => pinecone::collections(client, timeout),
                },
                (_, [collection]) => match engine {
                    VectorEngine::Qdrant => qdrant::fields(client, collection, timeout),
                    VectorEngine::Weaviate => weaviate::fields(client, collection, timeout),
                    VectorEngine::Chroma => chroma::fields(client, collection, timeout),
                    VectorEngine::Milvus | VectorEngine::Zilliz => milvus::fields(client, collection, timeout),
                    VectorEngine::Pinecone => pinecone::fields(client, collection, timeout),
                },
                _ => Ok(Vec::new()),
            }
        })?;
        // Pins name collections.
        Ok(nodes
            .into_iter()
            .filter(|n| !top || self.pins.is_empty() || self.pins.contains(&n.name))
            .collect())
    }

    fn quote_ident(&self, name: &str) -> String {
        Json::from(name).to_string()
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [collection] = path else { return None };
        Some(self.quote_ident(collection))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let collection = self.relation_sql(path)?;
        Some(format!("{{\"collection\": {collection}, \"limit\": {PREVIEW_LIMIT}}}"))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        let fields: Vec<String> = columns
            .iter()
            .filter(|c| !matches!(c.as_str(), "id" | "vector" | "score" | "distance"))
            .map(|c| Json::from(c.as_str()).to_string())
            .collect();
        if fields.is_empty() {
            format!("{{\"collection\": {relation}, \"limit\": {PREVIEW_LIMIT}}}")
        } else {
            format!(
                "{{\"collection\": {relation}, \"fields\": [{}], \"limit\": {PREVIEW_LIMIT}}}",
                fields.join(", ")
            )
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let query = vector::parse(text).map_err(|reason| format!("refused (read-only): {reason}"))?;
        let collection = query
            .collection
            .clone()
            .or_else(|| self.client.creds.collection.clone())
            .ok_or(
                "say which collection to read: add \"collection\" to the query or `collection = ...` to the connection",
            )?;
        let (engine, cap) = (self.engine(), limits.row_cap);
        let records = self.within(limits.timeout, move |client, timeout| match engine {
            VectorEngine::Qdrant => qdrant::read(client, &collection, &query, cap, timeout),
            VectorEngine::Weaviate => weaviate::read(client, &collection, &query, cap, timeout),
            VectorEngine::Chroma => chroma::read(client, &collection, &query, cap, timeout),
            VectorEngine::Milvus | VectorEngine::Zilliz => milvus::read(client, &collection, &query, cap, timeout),
            VectorEngine::Pinecone => pinecone::read(client, &collection, &query, cap, timeout),
        })?;
        let mut result = documents::table(&records.rows, &records.order, cap);
        result.truncated |= records.cut;
        Ok(result)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Vector
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}

/// A collection node.
pub(super) fn collection(name: String, detail: String) -> CatalogNode {
    CatalogNode {
        name,
        kind: NodeKind::Table,
        detail,
        has_children: true,
    }
}

/// `[<engine> <code>] message`, for privacy mode.
pub(super) fn failure(engine: &str, code: &str, message: &str) -> String {
    let message = message.lines().next().unwrap_or(message).trim();
    let message = match message {
        "" if code.ends_with("404") || code == "NOT_FOUND" => "not found",
        "" => "the request failed",
        message => message,
    };
    format!("[{engine} {code}] {message}")
}

/// A payload field's column: renamed when it would hide a record's own
/// `id`, `score`, `distance` or `vector`.
pub(super) fn field_name(key: &str) -> String {
    match key {
        "id" | "score" | "distance" | "vector" => format!("payload.{key}"),
        _ => key.to_string(),
    }
}

/// A URL path segment for a collection name.
pub(super) fn encode(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A filter applies to a scan or a search, not to records fetched by id.
pub(super) fn no_filter_with_ids(query: &VectorQuery) -> Result<()> {
    if query.filter.is_some() && matches!(query.search, Search::Ids(_)) {
        return Err("a filter applies to a scan or a vector search, not to `ids`".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::full_at_ceiling;

    #[test]
    fn only_a_full_reply_to_a_lowered_request_counts_as_cut_off() {
        // One past a 10,000 cap was wanted; the store gave its 10,000.
        assert!(full_at_ceiling(10_001, 10_000, 10_000));
        // It gave fewer than it could: that was everything.
        assert!(!full_at_ceiling(10_001, 10_000, 9_999));
        // No more than the ceiling was wanted, so nothing was lowered.
        assert!(!full_at_ceiling(10_000, 10_000, 10_000));
        assert!(!full_at_ceiling(6, 10_000, 6));
    }
}
