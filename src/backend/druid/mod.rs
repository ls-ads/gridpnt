//! Apache Druid over its SQL API. (DB-027, D-035)
//!
//! - Read-only: the SQL guard checks every statement, here as well as in
//!   `exec`. Druid's SQL API cannot write either: `INSERT` and `REPLACE` go
//!   through a separate task API, which gridpnt never calls. Druid's READ
//!   permissions are the server-side layer. (SAFE-002, SAFE-004)
//! - Caps: `sqlOuterLimit` stops Druid one row past the cap, and the reply is
//!   read while it arrives. (SAFE-005)
//! - Cancel and timeout: every query carries its own `sqlQueryId` and a
//!   `timeout`; cancel sends `DELETE /druid/v2/sql/<id>`.
//! - Credentials come from `DRUID_PASSWORD` or `DRUID_TOKEN`. (SAFE-009)
//!
//! Druid counts distinct values approximately unless a query says otherwise,
//! so whole-table profiling is not offered.

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use client::Client;
pub use client::Credentials;

use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value, cloud_auth};
use crate::config;
use crate::guard;

/// Catalog requests are small; these bound them.
const CATALOG_ROWS: usize = 10_000;
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Druid {
    client: Client,
    label: String,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Druid {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Druid {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Druid) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn run(&self, sql: String, parameters: Vec<String>, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, job| {
            let id = query_id();
            let (stopper, stop_id) = (client.clone(), id.clone());
            // Cancel and timeout ask Druid to stop the query as well.
            job.track(move || stopper.cancel(&stop_id))?;
            let reply = client.query(&sql, &parameters, cap, &id, op.remaining()?);
            // A query gridpnt gave up on is cancelled on the server too.
            job.finished(&op, &reply);
            reply
        })
    }

    fn catalog(&self, sql: &str, parameters: &[&str]) -> Result<ResultSet> {
        let parameters = parameters.iter().map(|p| p.to_string()).collect();
        self.run(sql.to_string(), parameters, CATALOG_ROWS, CATALOG_TIMEOUT)
    }

    fn schemas(&self) -> Result<Vec<CatalogNode>> {
        let rs = self.catalog(
            "SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA \
             WHERE SCHEMA_NAME <> 'INFORMATION_SCHEMA' ORDER BY 1",
            &[],
        )?;
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| text(row, 0))
            .filter(|schema| self.schema_pinned(schema))
            .map(|schema| CatalogNode {
                name: schema.to_string(),
                kind: NodeKind::Schema,
                detail: String::new(),
                has_children: true,
            })
            .collect())
    }

    fn tables(&self, schema: &str) -> Result<Vec<CatalogNode>> {
        let rs = self.catalog(
            "SELECT TABLE_NAME, TABLE_TYPE FROM INFORMATION_SCHEMA.TABLES \
             WHERE TABLE_SCHEMA = ? ORDER BY 1",
            &[schema],
        )?;
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = text(row, 0)?;
                if !self.table_pinned(schema, name) {
                    return None;
                }
                let kind = if text(row, 1).is_some_and(|t| t.eq_ignore_ascii_case("VIEW")) {
                    NodeKind::View
                } else {
                    NodeKind::Table
                };
                Some(CatalogNode {
                    name: name.to_string(),
                    kind,
                    detail: String::new(),
                    has_children: true,
                })
            })
            .collect())
    }

    fn columns(&self, schema: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let rs = self.catalog(
            "SELECT COLUMN_NAME, DATA_TYPE, IS_NULLABLE FROM INFORMATION_SCHEMA.COLUMNS \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION",
            &[schema, table],
        )?;
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let mut detail = text(row, 1).unwrap_or("").to_ascii_lowercase();
                if text(row, 2).is_some_and(|n| n.eq_ignore_ascii_case("NO")) {
                    detail.push_str(" not null");
                }
                Some(CatalogNode {
                    name: text(row, 0)?.to_string(),
                    kind: NodeKind::Column,
                    detail,
                    has_children: false,
                })
            })
            .collect())
    }

    /// Whether a pin names `schema`, or a table in it.
    fn schema_pinned(&self, schema: &str) -> bool {
        self.pins.is_empty()
            || self
                .pins
                .iter()
                .any(|pin| pin == schema || pin.split_once('.').is_some_and(|(s, _)| s == schema))
    }

    fn table_pinned(&self, schema: &str, table: &str) -> bool {
        self.pins.is_empty()
            || self
                .pins
                .iter()
                .any(|pin| pin == schema || pin.split_once('.').is_some_and(|(s, t)| s == schema && t == table))
    }
}

fn text(row: &[Value], index: usize) -> Option<&str> {
    match row.get(index) {
        Some(Value::Text(s)) => Some(s),
        _ => None,
    }
}

/// A new `sqlQueryId`, unique enough that cancel stops only this query. It
/// holds only letters, digits and `-`, so it is safe in a URL path.
fn query_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        // Without randomness, the time and process still make the id unique enough.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        bytes[..12].copy_from_slice(&now.to_le_bytes()[..12]);
        bytes[12..].copy_from_slice(&std::process::id().to_le_bytes());
    }
    format!("gridpnt-{}", cloud_auth::hex_lower(&bytes))
}

impl Backend for Druid {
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
            [] => self.schemas(),
            [schema] => self.tables(schema),
            [schema, table] => self.columns(schema, table),
            _ => Ok(Vec::new()),
        }
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [schema, table] = path else { return None };
        Some(format!("{}.{}", self.quote_ident(schema), self.quote_ident(table)))
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify(sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(sql.to_string(), Vec::new(), limits.row_cap, limits.timeout)
    }

    /// `COUNT(DISTINCT ...)` is approximate on Druid by default.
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

    fn druid(pins: &[&str]) -> Druid {
        let creds = Credentials {
            tls: Default::default(),
            base_url: "http://127.0.0.1:1".into(),
            authorization: None,
            trust_server_certificate: false,
        };
        let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
        Druid::new("d".into(), creds, &pins)
    }

    #[test]
    fn pins_name_schemas_or_tables() {
        let d = druid(&["druid.wikipedia", "sys"]);
        assert!(d.schema_pinned("druid") && d.schema_pinned("sys") && !d.schema_pinned("lookup"));
        assert!(d.table_pinned("druid", "wikipedia") && !d.table_pinned("druid", "other"));
        assert!(d.table_pinned("sys", "segments"));
        let all = druid(&[]);
        assert!(all.schema_pinned("x") && all.table_pinned("x", "y"));
    }

    #[test]
    fn relations_are_quoted_and_ids_are_url_safe() {
        let d = druid(&[]);
        let path = ["druid".to_string(), "wiki\"pedia".to_string()];
        assert_eq!(d.relation_sql(&path).unwrap(), "\"druid\".\"wiki\"\"pedia\"");
        let (a, b) = (query_id(), query_id());
        assert_ne!(a, b);
        assert!(a.starts_with("gridpnt-") && a[8..].bytes().all(|c| c.is_ascii_hexdigit()));
    }
}
