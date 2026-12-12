//! Document stores queried over HTTP: SurrealDB (SurrealQL), ArangoDB (AQL)
//! and CouchDB (Mango). (DB-035, D-035)
//!
//! - Read-only: each store's guard checks every query, here as well as in
//!   `exec` (SurrealQL reads, AQL without data modification, Mango finds);
//!   a user who may only read is the server-side layer. CouchDB's `_find`
//!   cannot write. (SAFE-002, SAFE-004)
//! - Caps: replies are read as they arrive, only to one row past the cap;
//!   ArangoDB also asks for batches of that size and CouchDB for that many
//!   documents. (SAFE-005)
//! - Cancel and timeout: ArangoDB queries carry `maxRuntime` and are killed
//!   on the server; the others stop waiting.
//! - Credentials: a password or token from the environment. (SAFE-009)
//!
//! Documents become rows through `documents::table`.

mod arango;
mod couch;
mod surreal;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use super::enterprise::{Operation, http};
use super::json_stream::{self, Shape};
use super::{Backend, Cancel, CatalogNode, Limits, QueryLanguage, Result, ResultSet, endpoint};
use crate::config::{self, DocumentStore, SurrealAuthLevel};
use crate::guard;

const MAX_BODY_BYTES: u64 = 256 * 1024 * 1024;
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// Documents read to learn a collection's fields.
const SAMPLE: usize = 50;
const PREVIEW_LIMIT: usize = 100;

pub struct Credentials {
    pub store: DocumentStore,
    pub base_url: String,
    pub namespace: Option<String>,
    pub database: Option<String>,
    /// SurrealDB only: where a password login's user is defined.
    pub auth_level: SurrealAuthLevel,
    pub authorization: Option<String>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Documents) -> Result<Self> {
        let engine = cfg.store.name();
        let (password, token) = cfg.store.variables();
        Ok(Credentials {
            store: cfg.store,
            base_url: endpoint::base_url(engine, &cfg.host, cfg.port, cfg.sslmode, cfg.store.default_port())?,
            namespace: cfg.namespace.clone(),
            database: cfg.database.clone(),
            auth_level: cfg.auth_level,
            authorization: endpoint::authorization(engine, cfg.user.as_deref(), password, token)?,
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
        self.creds.store.name()
    }

    /// One request; the reply's status and body.
    fn request(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<String>,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>)> {
        let mut response = self.send(method, path, headers, body, timeout)?;
        let status = response.status().as_u16();
        let engine = self.engine();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| format!("could not read the reply from {engine}: {e}"))?;
        Ok((status, bytes))
    }

    /// One request whose reply holds rows under `shape`, read only to one
    /// row past `cap`; also the reply's status.
    fn stream(
        &self,
        path: &str,
        headers: &[(&str, &str)],
        body: String,
        shape: Shape,
        cap: usize,
        timeout: Duration,
    ) -> Result<(u16, json_stream::Reply)> {
        let mut response = self.send("POST", path, headers, Some(body), timeout)?;
        let status = response.status().as_u16();
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        match json_stream::read(self.engine(), reader, shape, cap) {
            Ok(reply) => Ok((status, reply)),
            Err(_) if status >= 400 => Err(format!("[{} http_{status}] the request failed", self.engine())),
            Err(error) => Err(error),
        }
    }

    /// Send one request and return the reply before its body is read.
    fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<String>,
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let url = format!("{}{path}", self.creds.base_url);
        macro_rules! prepared {
            ($request:expr) => {{
                let mut request = $request
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json");
                for (key, value) in headers {
                    request = request.header(*key, *value);
                }
                match &self.creds.authorization {
                    Some(value) => request.header("Authorization", value),
                    None => request,
                }
            }};
        }
        let response = match (method, body) {
            ("GET", _) => prepared!(self.agent.get(&url)).call(),
            ("DELETE", _) => prepared!(self.agent.delete(&url)).call(),
            ("POST", Some(body)) => prepared!(self.agent.post(&url)).send(body),
            ("POST", None) => prepared!(self.agent.post(&url)).send_empty(),
            _ => unreachable!("unused HTTP method"),
        };
        let engine = self.engine();
        response.map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach {engine}: {other}"),
        })
    }
}

/// A JSON reply, or an error for one that is not JSON.
fn json(engine: &str, bytes: &[u8]) -> Result<Json> {
    serde_json::from_slice(bytes).map_err(|_| format!("[{engine} bad_reply] the reply was not JSON"))
}

pub struct DocStore {
    client: Client,
    label: String,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl DocStore {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        DocStore {
            client: Client {
                agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
                creds: Arc::new(creds),
            },
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Documents) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn store(&self) -> DocumentStore {
        self.client.creds.store
    }

    fn pinned(&self, name: &str) -> bool {
        self.pins.is_empty() || self.pins.iter().any(|p| p == name)
    }

    /// Run `text` (already checked), or a catalog request, within `timeout`.
    fn run(&self, text: String, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, job| match client.creds.store {
            DocumentStore::SurrealDb => surreal::query(&client, &text, cap, op.remaining()?),
            DocumentStore::ArangoDb => arango::query(&client, &text, cap, &op, &job),
            DocumentStore::CouchDb => couch::query(&client, &text, cap, op.remaining()?),
        })
    }
}

impl Backend for DocStore {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let top = path.is_empty();
        let (client, pins) = (self.client.clone(), self.pins.clone());
        let path = path.to_vec();
        let nodes = http::run(&op, move |op, job| match client.creds.store {
            DocumentStore::SurrealDb => surreal::children(&client, &path, op.remaining()?),
            DocumentStore::ArangoDb => arango::children(&client, &path, &op, &job),
            DocumentStore::CouchDb => couch::children(&client, &path, &pins, op.remaining()?),
        })?;
        // Pins name the top level: tables, collections or databases.
        Ok(nodes.into_iter().filter(|n| !top || self.pinned(&n.name)).collect())
    }

    fn quote_ident(&self, name: &str) -> String {
        match self.store() {
            DocumentStore::CouchDb => Json::from(name).to_string(),
            _ => format!("`{}`", name.replace('\\', "\\\\").replace('`', "\\`")),
        }
    }

    fn ident_needs_quoting(&self, _name: &str) -> bool {
        self.store() == DocumentStore::CouchDb
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [name] = path else { return None };
        Some(self.quote_ident(name))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let relation = self.relation_sql(path)?;
        Some(match self.store() {
            DocumentStore::SurrealDb => format!("SELECT * FROM {relation} LIMIT {PREVIEW_LIMIT}"),
            DocumentStore::ArangoDb => format!("FOR d IN {relation} LIMIT {PREVIEW_LIMIT} RETURN d"),
            DocumentStore::CouchDb => {
                format!("{{\"database\": {relation}, \"selector\": {{}}, \"limit\": {PREVIEW_LIMIT}}}")
            }
        })
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        match self.store() {
            DocumentStore::SurrealDb => {
                let fields = if columns.is_empty() {
                    "*".to_string()
                } else {
                    columns.join(", ")
                };
                format!("SELECT {fields} FROM {relation} LIMIT {PREVIEW_LIMIT}")
            }
            DocumentStore::ArangoDb if columns.is_empty() => {
                format!("FOR d IN {relation}\n  LIMIT {PREVIEW_LIMIT}\n  RETURN d")
            }
            DocumentStore::ArangoDb => {
                let fields: Vec<String> = columns.iter().map(|c| format!("{c}: d.{c}")).collect();
                format!(
                    "FOR d IN {relation}\n  LIMIT {PREVIEW_LIMIT}\n  RETURN {{ {} }}",
                    fields.join(", ")
                )
            }
            DocumentStore::CouchDb if columns.is_empty() => {
                format!("{{\"database\": {relation}, \"selector\": {{}}, \"limit\": {PREVIEW_LIMIT}}}")
            }
            DocumentStore::CouchDb => format!(
                "{{\"database\": {relation}, \"selector\": {{}}, \"fields\": [{}], \"limit\": {PREVIEW_LIMIT}}}",
                columns.join(", ")
            ),
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(self.query_language(), text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(text.to_string(), limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        match self.store() {
            DocumentStore::SurrealDb => QueryLanguage::SurrealQl,
            DocumentStore::ArangoDb => QueryLanguage::Aql,
            DocumentStore::CouchDb => QueryLanguage::Mango,
        }
    }

    fn column_names_from_values(&self, text: &str, columns: &[String]) -> bool {
        // One column named `value` is gridpnt's own name for plain values.
        if columns.len() == 1 && columns[0] == "value" {
            return false;
        }
        match self.store() {
            DocumentStore::SurrealDb => guard::surrealql::names_fields_from_data(text),
            DocumentStore::ArangoDb => guard::aql::names_attributes_from_data(text),
            // A Mango find cannot compute names; `fields` are written in it.
            DocumentStore::CouchDb => false,
        }
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}
