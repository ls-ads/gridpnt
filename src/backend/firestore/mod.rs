//! Google Cloud Firestore over its REST API, queried with gridpnt's own
//! read-only JSON query (see `guard/firestore.rs`). (DB-025, D-035)
//!
//! - Read-only: the only request that reads documents is `runQuery`, which
//!   cannot write, and every query is checked by the Firestore guard here as
//!   well as in `exec`. (SAFE-002, SAFE-004)
//! - Caps: the query asks Firestore for at most one document past the row
//!   cap, and the streamed reply is read one document at a time and dropped
//!   there (or at 16 MiB of cells). (SAFE-005)
//! - Cancel and timeout: Firestore has no cancel request, so gridpnt stops
//!   reading and drops the connection, which ends the stream on the server.
//! - Credentials come from Google's credential files, a token in the
//!   environment, or `gcloud`; an emulator gets none. (SAFE-009)

mod rows;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value as Json, json};

use super::enterprise::{Operation, http};
use super::gcp::{self, ADMIN_TIMEOUT, Client};
pub use super::gcp::{Access, Auth};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, billing};
use crate::config;
use crate::guard;

/// The most collection ids listed.
const CATALOG_CAP: usize = 10_000;
/// Documents read to learn a collection's field names and types.
const SAMPLE: usize = 50;
/// How many documents a preview asks for.
const PREVIEW_LIMIT: usize = 100;

pub struct Firestore {
    label: String,
    client: Client,
    /// `projects/<p>/databases/<d>/documents`, the root of every path.
    root: String,
    /// Collection ids to list instead of all of them.
    pins: Vec<String>,
    /// Raised by cancel; a running query notices within one document.
    epoch: Arc<AtomicU64>,
    /// Whether listing a table's fields may read a sample of its documents,
    /// which the service bills (SAFE-008).
    sampling: bool,
}

impl Firestore {
    pub fn new(label: String, access: Access, project: &str, database: &str, pins: &[String]) -> Result<Self> {
        gcp::resource_id(project, "project")?;
        gcp::resource_id(database, "database")?;
        Ok(Firestore {
            label,
            client: Client::new(&gcp::FIRESTORE, access),
            root: format!("projects/{project}/databases/{database}/documents"),
            pins: pins.to_vec(),
            epoch: Arc::default(),
            sampling: true,
        })
    }

    pub fn from_config(label: String, cfg: &config::Firestore) -> Result<Self> {
        let (mut access, file_project) = Access::resolve(
            &gcp::FIRESTORE,
            cfg.host.as_deref(),
            cfg.sslmode,
            cfg.trust_server_certificate,
            cfg.credentials_file.as_deref(),
        )?;
        access.tls = cfg.tls.clone();
        let project = gcp::project(&gcp::FIRESTORE, cfg.project.as_deref(), file_project)?;
        Firestore::new(label, access, &project, &cfg.database, &cfg.pins)
    }

    /// `/v1/projects/<p>/databases/<d>/documents`, each id encoded.
    fn root_path(&self) -> String {
        let encoded: Vec<String> = self.root.split('/').map(gcp::encode).collect();
        format!("/v1/{}", encoded.join("/"))
    }

    /// Top-level collection ids, page by page.
    fn collections(&self) -> Result<Vec<CatalogNode>> {
        let mut ids: Vec<String> = Vec::new();
        let mut token: Option<String> = None;
        while ids.len() < CATALOG_CAP {
            let mut body = json!({ "pageSize": 300 });
            if let Some(token) = &token {
                body["pageToken"] = json!(token);
            }
            let path = format!("{}:listCollectionIds", self.root_path());
            let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
            let client = self.client.clone();
            let reply = http::run(&op, move |op, _| client.post_json(&path, &body, op.remaining()?))?;
            ids.extend(
                reply["collectionIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Json::as_str)
                    .map(str::to_string),
            );
            match reply["nextPageToken"].as_str() {
                Some(next) if !next.is_empty() => token = Some(next.to_string()),
                _ => break,
            }
        }
        ids.sort();
        Ok(ids
            .into_iter()
            .filter(|id| self.pins.is_empty() || self.pins.contains(id))
            .map(|id| CatalogNode {
                name: id,
                kind: NodeKind::Table,
                detail: String::new(),
                has_children: true,
            })
            .collect())
    }

    /// Field names and the value types seen in a sample of documents.
    /// A collection declares none, so without the sample there are none.
    fn fields(&self, collection: &str) -> Result<Vec<CatalogNode>> {
        if !self.sampling {
            return Ok(Vec::new());
        }
        let text = json!({ "collection": collection, "limit": SAMPLE }).to_string();
        let query = guard::firestore::parse(&text)?;
        let body = json!({ "structuredQuery": query.structured(&self.root, SAMPLE as u32) });
        let path = format!("{}:runQuery", self.root_path());
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let client = self.client.clone();
        let root = self.root.clone();
        let types = http::run(&op, move |op, _| {
            let reading = op.clone();
            client.post_stream(&path, &body, op.remaining()?, |reader| {
                let shape = rows::Shape {
                    root: &root,
                    group: false,
                    first: &[],
                };
                rows::sample(reader, &shape, SAMPLE, move || reading.remaining().is_err())
            })
        })?;
        Ok(types
            .into_iter()
            .map(|(name, detail)| CatalogNode {
                name,
                kind: NodeKind::Column,
                detail,
                has_children: false,
            })
            .collect())
    }

    /// Run a checked query, reading at most `cap` documents.
    fn run(&self, query: &guard::firestore::Query, cap: usize, op: &Operation) -> Result<ResultSet> {
        // Ask for one document past the cap, so a longer result shows as cut off.
        let wanted = query
            .limit()
            .map_or(cap.saturating_add(1), |l| (l as usize).min(cap.saturating_add(1)));
        let body = json!({ "structuredQuery": query.structured(&self.root, wanted.min(u32::MAX as usize) as u32) });
        let mut path = self.root_path();
        for segment in query.parent() {
            path.push('/');
            path.push_str(&gcp::encode(segment));
        }
        path.push_str(":runQuery");
        let client = self.client.clone();
        let root = self.root.clone();
        let group = query.is_group();
        let first = query.selected_fields();
        http::run(op, move |op, _| {
            let reading = op.clone();
            client.post_stream(&path, &body, op.remaining()?, |reader| {
                let shape = rows::Shape {
                    root: &root,
                    group,
                    first: &first,
                };
                rows::read(reader, &shape, cap, move || reading.remaining().is_err())
            })
        })
    }
}

/// A JSON string, which is how the query names a collection or field.
fn string(name: &str) -> String {
    Json::from(name).to_string()
}

impl Backend for Firestore {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        Some(billing::Cost::Billed(billing::FIRESTORE))
    }

    fn sampling_cost(&self, path: &[String]) -> Option<&'static str> {
        matches!(path, [_]).then_some(billing::FIRESTORE)
    }

    fn set_sampling(&mut self, allowed: bool) {
        self.sampling = allowed;
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.collections(),
            [collection] => self.fields(collection),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        string(name)
    }

    /// Field names always go into the query as JSON strings.
    fn ident_needs_quoting(&self, _name: &str) -> bool {
        true
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [collection] = path else { return None };
        Some(string(collection))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let relation = self.relation_sql(path)?;
        Some(format!("{{\"collection\": {relation}, \"limit\": {PREVIEW_LIMIT}}}"))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("{{\"collection\": {relation}, \"limit\": {PREVIEW_LIMIT}}}")
        } else {
            format!(
                "{{\"collection\": {relation},\n \"select\": [{}],\n \"limit\": {PREVIEW_LIMIT}}}",
                columns.join(", ")
            )
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Firestore, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let query = guard::firestore::parse(text).map_err(|e| format!("refused (read-only): {e}"))?;
        let op = Operation::new(&self.epoch, limits.timeout);
        self.run(&query, limits.row_cap, &op)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Firestore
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

    fn backend() -> Firestore {
        let access = Access {
            tls: Default::default(),
            base_url: "http://127.0.0.1:1".into(),
            auth: gcp::Auth::Emulator(Some("Bearer owner")),
            trust_server_certificate: false,
        };
        Firestore::new("fs".into(), access, "p", "(default)", &[]).unwrap()
    }

    #[test]
    fn previews_and_skeletons_pass_the_guard() {
        let fs = backend();
        let path = vec!["peo\"ple".to_string()];
        let preview = fs.preview_sql(&path).unwrap();
        assert_eq!(preview, r#"{"collection": "peo\"ple", "limit": 100}"#);
        let skeleton = fs.select_skeleton(&fs.relation_sql(&path).unwrap(), &[string("name"), string("a.b")]);
        for text in [preview, skeleton] {
            assert!(
                guard::classify_in(QueryLanguage::Firestore, &text).allowed_read_only(),
                "{text}"
            );
        }
        assert_eq!(fs.root_path(), "/v1/projects/p/databases/(default)/documents");
    }

    #[test]
    fn a_direct_query_is_guarded_too() {
        let mut fs = backend();
        let limits = Limits {
            row_cap: 10,
            timeout: std::time::Duration::from_secs(1),
        };
        let error = fs.query(r#"{"collection": "a", "delete": true}"#, &limits).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{error}");
    }
}
