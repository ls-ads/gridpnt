//! Dremio over its REST API: SQL as jobs, the catalog as sources, spaces,
//! folders and datasets. (DB-028, D-035)
//!
//! - Read-only: the SQL guard checks every statement, here as well as in
//!   `exec`. Dremio has no read-only session, so a user whose privileges
//!   only allow `SELECT` is the server-side layer. (SAFE-002, SAFE-004)
//! - Caps: results are read 500 rows a page and only up to one row past the
//!   cap; the job's row count shows whether more exist. (SAFE-005)
//! - Cancel and timeout cancel the job (`POST /job/<id>/cancel`).
//! - Credentials: a personal access token from `DREMIO_TOKEN`, or a login
//!   with `DREMIO_PASSWORD`. (SAFE-009)
//!
//! The catalog nests to any depth (source, folder, folder, dataset), so a
//! path alone does not say whether it names a dataset. The backend
//! remembers what its listings showed and looks up any other path before a
//! preview.

mod client;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use client::Client;
pub use client::Credentials;
use serde_json::Value as Json;

use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet};
use crate::config;
use crate::guard;

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// The most children asked for in one listing.
const MAX_CHILDREN: usize = 10_000;

pub struct Dremio {
    client: Client,
    label: String,
    /// Top-level sources or spaces to list instead of all of them.
    pins: Vec<String>,
    /// Paths the catalog showed as datasets (tables or views).
    datasets: HashSet<Vec<String>>,
    /// Paths the catalog showed as sources, spaces or folders.
    containers: HashSet<Vec<String>>,
    epoch: Arc<AtomicU64>,
}

impl Dremio {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Dremio {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            datasets: HashSet::new(),
            containers: HashSet::new(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Dremio) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn get(&self, path: String) -> Result<Json> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.call("GET", &path, None, op.remaining()?))
    }

    /// The catalog entity at `path`: a container with `children`, or a
    /// dataset with `fields`.
    fn entity(&self, path: &[String]) -> Result<Json> {
        let segments: Vec<String> = path.iter().map(|s| encode(s)).collect();
        self.get(format!(
            "/catalog/by-path/{}?maxChildren={MAX_CHILDREN}",
            segments.join("/")
        ))
    }

    /// Sources, spaces and the home space.
    fn roots(&mut self) -> Result<Vec<CatalogNode>> {
        let reply = self.get("/catalog".into())?;
        let mut nodes = Vec::new();
        for item in reply["data"].as_array().into_iter().flatten() {
            let Some(name) = item["path"][0].as_str() else { continue };
            if !self.pins.is_empty() && !self.pins.iter().any(|p| p == name) {
                continue;
            }
            self.containers.insert(vec![name.to_string()]);
            nodes.push(CatalogNode {
                name: name.to_string(),
                kind: NodeKind::Catalog,
                detail: item["containerType"].as_str().unwrap_or("").to_ascii_lowercase(),
                has_children: true,
            });
        }
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    /// What is under `path`: folders and datasets, or a dataset's columns.
    fn below(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let entity = self.entity(path)?;
        if let Some(fields) = entity["fields"].as_array() {
            self.datasets.insert(path.to_vec());
            return Ok(fields
                .iter()
                .filter_map(|field| {
                    Some(CatalogNode {
                        name: field["name"].as_str()?.to_string(),
                        kind: NodeKind::Column,
                        detail: client::type_name(&field["type"]).to_ascii_lowercase(),
                        has_children: false,
                    })
                })
                .collect());
        }
        self.containers.insert(path.to_vec());
        let mut nodes = Vec::new();
        for child in entity["children"].as_array().into_iter().flatten() {
            let Some(name) = child["path"].as_array().and_then(|p| p.last()).and_then(Json::as_str) else {
                continue;
            };
            let mut child_path = path.to_vec();
            child_path.push(name.to_string());
            let kind = match (child["type"].as_str(), child["datasetType"].as_str()) {
                (Some("CONTAINER"), _) => {
                    self.containers.insert(child_path);
                    NodeKind::Schema
                }
                (Some("DATASET"), Some("VIRTUAL")) => {
                    self.datasets.insert(child_path);
                    NodeKind::View
                }
                (Some("DATASET"), _) => {
                    self.datasets.insert(child_path);
                    NodeKind::Table
                }
                // A file that is not yet a dataset: querying it would make
                // Dremio promote it, which changes the catalog.
                _ => continue,
            };
            nodes.push(CatalogNode {
                name: name.to_string(),
                kind,
                detail: String::new(),
                has_children: true,
            });
        }
        Ok(nodes)
    }
}

/// Percent-encode one catalog path segment for a URL.
fn encode(segment: &str) -> String {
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

impl Backend for Dremio {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.roots(),
            [root, ..] if !self.pins.is_empty() && !self.pins.contains(root) => Ok(Vec::new()),
            _ => self.below(path),
        }
    }

    /// `"source"."folder"."dataset"`, for a path the catalog showed as a
    /// dataset, or one not seen yet below the top level (a cached catalog).
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let known = self.datasets.contains(path);
        let unseen = path.len() >= 2 && !self.containers.contains(path);
        if !(known || unseen) {
            return None;
        }
        let quoted: Vec<String> = path.iter().map(|s| self.quote_ident(s)).collect();
        Some(quoted.join("."))
    }

    /// Learn whether an unseen path is a dataset before previewing it.
    fn prepare_relation(&mut self, path: &[String]) -> Result<()> {
        if path.len() >= 2 && !self.datasets.contains(path) && !self.containers.contains(path) {
            self.below(path)?;
        }
        Ok(())
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify(sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let op = Operation::new(&self.epoch, limits.timeout);
        let client = self.client.clone();
        let (sql, cap) = (sql.to_string(), limits.row_cap);
        http::run(&op, move |op, job| client.query(&sql, cap, &op, &job))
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

    fn dremio() -> Dremio {
        let creds = Credentials {
            tls: Default::default(),
            base_url: "http://127.0.0.1:1".into(),
            project_id: None,
            token: Some("t".into()),
            login: None,
            trust_server_certificate: false,
        };
        Dremio::new("lake".into(), creds, &[])
    }

    #[test]
    fn only_datasets_and_unseen_deep_paths_are_relations() {
        let mut d = dremio();
        let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(d.relation_sql(&path(&["Samples"])).is_none());
        // A path from a cached catalog, not listed yet in this session.
        assert_eq!(
            d.relation_sql(&path(&["Samples", "samples.dremio.com", "zip\"s"]))
                .unwrap(),
            "\"Samples\".\"samples.dremio.com\".\"zip\"\"s\""
        );
        d.containers.insert(path(&["Samples", "samples.dremio.com"]));
        assert!(d.relation_sql(&path(&["Samples", "samples.dremio.com"])).is_none());
        assert_eq!(encode("samples.dremio.com"), "samples.dremio.com");
        assert_eq!(encode("a b/c"), "a%20b%2Fc");
    }
}
