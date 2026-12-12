//! Firebase Realtime Database through its REST API, read with `GET` only.
//! (DB-051, D-042)
//!
//! - Read-only: a `GET` never writes, gridpnt sends no other method and no
//!   method override, and the parameters are fixed in `client`. Every query
//!   is checked by the Realtime Database guard (one JSON object naming a
//!   path and the documented filters), here as well as in `exec`. On the
//!   server, a service account holding only the Firebase Realtime Database
//!   Viewer role, or Security Rules that grant the reading identity `.read`
//!   and never `.write`, keep it so. (SAFE-002, SAFE-004)
//! - Caps: every query asks for one child past the cap (`limitToFirst`, or
//!   `limitToLast` when the query reads from the end), lowered but never
//!   raised from the query's own limit, and ordered by key unless it names
//!   an order; a reply larger than 64 MiB is refused rather than read.
//!   (SAFE-005)
//! - Timeout: each request carries `timeout`, so the database stops reading
//!   at gridpnt's deadline. Cancel only stops gridpnt waiting: the request
//!   runs on until the database answers or that deadline passes.
//! - Credentials: a service-account or ADC file (asked for the database and
//!   email scopes), `FIREBASE_DATABASE_TOKEN`, `GOOGLE_OAUTH_ACCESS_TOKEN`
//!   or `gcloud`; see `client` for where a token may go. (SAFE-009)
//!
//! A node's children are rows (see `rows`). The catalog lists the root's
//! keys (with `shallow=true`, which reads keys only), or the pinned paths,
//! and under each the fields a sample of 20 children holds. Those field
//! names may be data, so the catalog is never written to disk and privacy
//! mode lists them, like a query's, by position; `$key` and `$value` keep
//! their names.

mod client;
mod rows;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use client::Client;
pub use client::{Credentials, SCOPES, is_database_host};
use serde_json::Value as Json;

use super::enterprise::{Operation, http};
pub use super::gcp::Auth;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, billing, documents};
use crate::config;
use crate::guard;
use crate::guard::rtdb::{self, Limit, Order, Query};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// The most keys the catalog lists at the root.
const CATALOG_CAP: usize = 10_000;
/// Children read to learn a node's field names.
const SAMPLE: usize = 20;
/// How many children a preview asks for.
const PREVIEW_LIMIT: usize = 100;

pub struct Firebase {
    label: String,
    client: Arc<Client>,
    /// Paths to list instead of the root's keys.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
    /// Whether listing a table's fields may read a sample of its documents,
    /// which the service bills (SAFE-008).
    sampling: bool,
}

impl Firebase {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Firebase {
            label,
            client: Arc::new(Client::new(creds)),
            pins: pins.to_vec(),
            epoch: Arc::default(),
            sampling: true,
        }
    }

    pub fn from_config(label: String, cfg: &config::Firebase) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn get(&self, path: Vec<String>, parameters: Vec<(&'static str, String)>, op: &Operation) -> Result<Json> {
        let client = Arc::clone(&self.client);
        http::run(op, move |op, _| client.get(&path, &parameters, op.remaining()?))
    }

    /// Read a checked query, at most `cap` children.
    fn run(&self, query: &Query, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let order = query.order_by.clone().unwrap_or(Order::Key);
        let wanted = cap.saturating_add(1) as u64;
        let (last, limit) = match query.limit {
            Some(Limit::Last(n)) => (true, ("limitToLast", n.min(wanted))),
            Some(Limit::First(n)) => (false, ("limitToFirst", n.min(wanted))),
            None => (false, ("limitToFirst", wanted)),
        };
        let mut parameters = vec![("orderBy", Json::from(order.name()).to_string())];
        for (name, value) in [
            ("startAt", &query.start_at),
            ("endAt", &query.end_at),
            ("equalTo", &query.equal_to),
        ] {
            if let Some(value) = value {
                parameters.push((name, value.to_string()));
            }
        }
        parameters.push((limit.0, limit.1.to_string()));
        parameters.push(("timeout", deadline(timeout)));
        let op = Operation::new(&self.epoch, timeout);
        let reply = self.get(query.path.clone(), parameters, &op)?;
        let name = query.path.last().cloned().unwrap_or_default();
        let mut children = rows::children(reply, &name);
        rows::sort(&mut children, &order);
        Ok(rows::table(&children, last, cap))
    }

    /// The root's keys, read with `shallow=true`, which sends keys only.
    fn root_keys(&self) -> Result<Vec<String>> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let reply = self.get(Vec::new(), vec![("shallow", "true".into())], &op)?;
        let mut keys: Vec<String> = match reply {
            Json::Object(map) => map.into_iter().map(|(key, _)| key).collect(),
            _ => Vec::new(),
        };
        keys.truncate(CATALOG_CAP);
        Ok(keys)
    }

    /// The fields a sample of a node's children holds: `$key`, `$value`
    /// when a child is a plain value, then the fields of the others.
    fn fields(&self, path: &str) -> Result<Vec<CatalogNode>> {
        let segments: Vec<String> = path.split('/').map(str::to_string).collect();
        for segment in &segments {
            rtdb::check_key(segment).map_err(|e| format!("[Firebase bad_path] {e}"))?;
        }
        let column = |name: &str, detail: String| CatalogNode {
            name: name.to_string(),
            kind: NodeKind::Column,
            detail,
            has_children: false,
        };
        // Every child has its key; the rest is only in the children, whose
        // download is billed.
        if !self.sampling {
            return Ok(vec![column(rows::KEY, "key".into())]);
        }
        let parameters = vec![
            ("orderBy", Json::from("$key").to_string()),
            ("limitToFirst", SAMPLE.to_string()),
            ("timeout", deadline(CATALOG_TIMEOUT)),
        ];
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let reply = self.get(segments.clone(), parameters, &op)?;
        let children = rows::children(reply, segments.last().map_or("", String::as_str));
        let mut nodes = vec![column(rows::KEY, "key".into())];
        let plain: Vec<&str> = children
            .iter()
            .filter(|(_, v)| !v.is_object())
            .map(|(_, v)| documents::type_name(v))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !plain.is_empty() {
            nodes.push(column(rows::VALUE, plain.join(" | ")));
        }
        let objects: Vec<Json> = children.into_iter().map(|(_, v)| v).filter(Json::is_object).collect();
        nodes.extend(
            documents::fields(&objects)
                .into_iter()
                .map(|(name, types)| column(&name, types)),
        );
        Ok(nodes)
    }
}

/// The `timeout` parameter for `timeout`, in milliseconds: at least 1 and
/// at most the 15 minutes the database allows.
fn deadline(timeout: Duration) -> String {
    format!("{}ms", timeout.as_millis().clamp(1, 900_000))
}

/// A JSON string, which is how a query names a path.
fn string(text: &str) -> String {
    Json::from(text).to_string()
}

impl Backend for Firebase {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        Some(billing::Cost::Billed(billing::FIREBASE))
    }

    fn sampling_cost(&self, path: &[String]) -> Option<&'static str> {
        matches!(path, [_]).then_some(billing::FIREBASE)
    }

    fn set_sampling(&mut self, allowed: bool) {
        self.sampling = allowed;
    }

    // No `cache_name`: field names may be stored keys, so the catalog is
    // read afresh rather than written to disk.

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => {
                let names = if self.pins.is_empty() {
                    self.root_keys()?
                } else {
                    self.pins.clone()
                };
                Ok(names
                    .into_iter()
                    .map(|name| CatalogNode {
                        name,
                        kind: NodeKind::Table,
                        detail: String::new(),
                        has_children: true,
                    })
                    .collect())
            }
            [node] => self.fields(node),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        string(name)
    }

    fn ident_needs_quoting(&self, _name: &str) -> bool {
        true
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [node] = path else { return None };
        Some(string(node))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let relation = self.relation_sql(path)?;
        Some(format!("{{\"path\": {relation}, \"limitToFirst\": {PREVIEW_LIMIT}}}"))
    }

    fn select_skeleton(&self, relation: &str, _columns: &[String]) -> String {
        format!("{{\"path\": {relation}, \"orderBy\": \"$key\", \"limitToFirst\": {PREVIEW_LIMIT}}}")
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Rtdb, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let query = rtdb::parse(text).map_err(|e| format!("refused (read-only): {e}"))?;
        self.run(&query, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Rtdb
    }

    fn column_names_from_values(&self, _text: &str, columns: &[String]) -> bool {
        columns.iter().any(|c| !self.own_column_names().contains(&c.as_str()))
    }

    fn catalog_names_from_values(&self, path: &[String]) -> bool {
        path.len() == 1
    }

    fn own_column_names(&self) -> &'static [&'static str] {
        &[rows::KEY, rows::VALUE]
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
    fn previews_and_skeletons_pass_the_guard() {
        let creds = Credentials {
            tls: Default::default(),
            base_url: "http://127.0.0.1:1".into(),
            namespace: Some("db".into()),
            auth: Auth::Emulator(None),
            trust_server_certificate: false,
        };
        let fb = Firebase::new("app".into(), creds, &[]);
        let path = vec!["we\"ird key".to_string()];
        let preview = fb.preview_sql(&path).unwrap();
        assert_eq!(preview, r#"{"path": "we\"ird key", "limitToFirst": 100}"#);
        let skeleton = fb.select_skeleton(&fb.relation_sql(&path).unwrap(), &[]);
        for text in [preview, skeleton] {
            assert!(
                guard::classify_in(QueryLanguage::Rtdb, &text).allowed_read_only(),
                "{text}"
            );
        }
        assert_eq!(deadline(Duration::from_secs(600)), "600000ms");
        assert_eq!(deadline(Duration::from_secs(7200)), "900000ms");
        assert_eq!(deadline(Duration::ZERO), "1ms");
    }
}
