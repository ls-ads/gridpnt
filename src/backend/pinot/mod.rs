//! Apache Pinot: queries on a Broker's SQL API, tables and schemas from the
//! Controller. (DB-027, D-035)
//!
//! - Read-only: the SQL guard checks every statement, here as well as in
//!   `exec`. A Broker only reads; Pinot's table-level READ permissions are
//!   the server-side layer. (SAFE-002, SAFE-004)
//! - Caps: the reply is read while it arrives and dropped one row past the
//!   cap. (SAFE-005) Pinot itself returns only 10 rows for a query without
//!   `LIMIT`, so previews and skeletons always say how many rows they want.
//! - Cancel and timeout: each query carries `timeoutMs` and a
//!   `clientQueryId`; cancel asks the Broker to stop that query.
//! - Credentials come from `PINOT_PASSWORD` or `PINOT_TOKEN`. (SAFE-009)
//!
//! Pinot's single-stage engine caps groups and has no subqueries, so
//! whole-table profiling is not offered.

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use client::Client;
pub use client::Credentials;
use serde_json::Value as Json;

use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, cloud_auth};
use crate::config;
use crate::guard;

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// How many rows a preview or skeleton asks for.
const PREVIEW_LIMIT: usize = 100;

pub struct Pinot {
    client: Client,
    label: String,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Pinot {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Pinot {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Pinot) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn controller(&self, path: String) -> Result<Json> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.controller(&path, op.remaining()?))
    }

    fn tables(&self) -> Result<Vec<CatalogNode>> {
        let reply = self.controller("/tables".into())?;
        let mut names: Vec<String> = reply["tables"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .filter(|name| self.pins.is_empty() || self.pins.iter().any(|p| p == name))
            .map(str::to_string)
            .collect();
        names.sort();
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

    /// The columns of a table's schema: dimensions, metrics and time columns.
    fn columns(&self, table: &str) -> Result<Vec<CatalogNode>> {
        let schema = self.controller(format!("/tables/{}/schema", encode(table)))?;
        let keys: Vec<&str> = schema["primaryKeyColumns"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .collect();
        let mut nodes = Vec::new();
        for (list, role) in [
            ("dimensionFieldSpecs", "dimension"),
            ("metricFieldSpecs", "metric"),
            ("dateTimeFieldSpecs", "date-time"),
        ] {
            for field in schema[list].as_array().into_iter().flatten() {
                nodes.extend(column(field, role, &keys));
            }
        }
        // The older single time column.
        if let Some(field) = schema["timeFieldSpec"]["incomingGranularitySpec"].as_object() {
            nodes.extend(column(&Json::Object(field.clone()), "time", &keys));
        }
        Ok(nodes)
    }
}

fn column(field: &Json, role: &str, keys: &[&str]) -> Option<CatalogNode> {
    let name = field["name"].as_str()?;
    let mut detail = field["dataType"].as_str().unwrap_or("").to_ascii_lowercase();
    if field["singleValueField"] == false {
        detail.push_str("[]");
    }
    detail.push_str(" · ");
    detail.push_str(role);
    if keys.contains(&name) {
        detail.push_str(" · primary key");
    }
    Some(CatalogNode {
        name: name.to_string(),
        kind: NodeKind::Column,
        detail,
        has_children: false,
    })
}

/// Percent-encode a table name for a URL path.
fn encode(name: &str) -> String {
    let mut out = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A new `clientQueryId`, unique enough that cancel stops only this query.
fn query_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        bytes[..12].copy_from_slice(&now.to_le_bytes()[..12]);
        bytes[12..].copy_from_slice(&std::process::id().to_le_bytes());
    }
    format!("gridpnt-{}", cloud_auth::hex_lower(&bytes))
}

impl Backend for Pinot {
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
            [] => self.tables(),
            [table] => self.columns(table),
            _ => Ok(Vec::new()),
        }
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [table] = path else { return None };
        Some(self.quote_ident(table))
    }

    /// Without `LIMIT`, Pinot returns only 10 rows.
    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let relation = self.relation_sql(path)?;
        Some(format!("SELECT * FROM {relation} LIMIT {PREVIEW_LIMIT}"))
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify(sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let op = Operation::new(&self.epoch, limits.timeout);
        let client = self.client.clone();
        let (sql, cap) = (sql.to_string(), limits.row_cap);
        http::run(&op, move |op, job| {
            let id = query_id();
            let (stopper, stop_id) = (client.clone(), id.clone());
            // Cancel and timeout ask the Broker to stop the query as well.
            job.track(move || stopper.cancel(&stop_id))?;
            let reply = client.query(&sql, cap, &id, op.remaining()?);
            // A query gridpnt gave up on is cancelled on the server too.
            job.finished(&op, &reply);
            reply
        })
    }

    /// Pinot caps groups and has no subqueries on its default engine.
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
    use serde_json::json;

    #[test]
    fn schema_fields_become_columns_with_their_role() {
        let keys = ["id"];
        let node = column(&json!({"name": "id", "dataType": "STRING"}), "dimension", &keys).unwrap();
        assert_eq!(node.detail, "string · dimension · primary key");
        let node = column(
            &json!({"name": "tags", "dataType": "STRING", "singleValueField": false}),
            "dimension",
            &keys,
        );
        assert_eq!(node.unwrap().detail, "string[] · dimension");
        assert!(column(&json!({"dataType": "INT"}), "metric", &keys).is_none());
    }

    #[test]
    fn previews_always_say_how_many_rows_they_want() {
        let creds = Credentials {
            tls: Default::default(),
            broker_url: "http://127.0.0.1:1".into(),
            controller_url: None,
            authorization: None,
            multistage: false,
            trust_server_certificate: false,
        };
        let pinot = Pinot::new("p".into(), creds, &[]);
        let path = ["air\"line".to_string()];
        assert_eq!(
            pinot.preview_sql(&path).unwrap(),
            "SELECT * FROM \"air\"\"line\" LIMIT 100"
        );
        assert!(pinot.select_skeleton("\"t\"", &[]).contains("LIMIT 100"));
        assert_eq!(encode("a b/c"), "a%20b%2Fc");
    }
}
