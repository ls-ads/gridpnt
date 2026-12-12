//! Cloudflare D1 over its REST API. D1 is SQLite, so the SQL guard, SQLite
//! quoting and the SQLite catalog (`sqlite_master`, `PRAGMA table_info`,
//! `PRAGMA foreign_key_list`) apply. (DB-026, D-035)
//!
//! - Read-only: the SQL guard checks every statement, here as well as in
//!   `exec`. A token with only the "D1 Read" permission makes Cloudflare
//!   refuse writes too. (SAFE-002, SAFE-004)
//! - Caps: the reply is read while it arrives and dropped one row past the
//!   cap. (SAFE-005)
//! - Cancel and timeout: the request stops waiting; D1 itself ends a query
//!   after its own time limit.
//! - The API token comes from `CLOUDFLARE_API_TOKEN`. (SAFE-009)

mod client;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use client::Client;
pub use client::Credentials;

use super::enterprise::Operation;
use super::enterprise::http;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value, billing};
use crate::config;
use crate::guard;

/// Catalog requests are small; these bound them.
const CATALOG_ROWS: usize = 10_000;
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);

pub struct D1 {
    client: Client,
    label: String,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl D1 {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        D1 {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::D1) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn run(&self, sql: String, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.raw(&sql, cap, op.remaining()?))
    }

    fn relations(&self) -> Result<Vec<CatalogNode>> {
        // `_cf_` tables are D1's own and cannot be read.
        let rs = self.run(
            "SELECT name, type FROM sqlite_master \
             WHERE type IN ('table', 'view') \
               AND name NOT LIKE 'sqlite_%' \
               AND name NOT LIKE '_cf_%' \
             ORDER BY name"
                .into(),
            CATALOG_ROWS,
            CATALOG_TIMEOUT,
        )?;
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = text(row, 0)?;
                if !self.pins.is_empty() && !self.pins.iter().any(|p| p == name) {
                    return None;
                }
                let kind = if text(row, 1).is_some_and(|t| t.eq_ignore_ascii_case("view")) {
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

    /// Columns with their type, primary key, NOT NULL and foreign keys.
    fn columns(&self, table: &str) -> Result<Vec<CatalogNode>> {
        let quoted = quote(table);
        let info = self.run(format!("PRAGMA table_info({quoted})"), CATALOG_ROWS, CATALOG_TIMEOUT)?;
        let mut fks: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Ok(rows) = self.run(
            format!("PRAGMA foreign_key_list({quoted})"),
            CATALOG_ROWS,
            CATALOG_TIMEOUT,
        ) {
            // (id, seq, table, from, to, ...)
            for row in &rows.rows {
                if let (Some(target), Some(from)) = (text(row, 2), text(row, 3)) {
                    let target = match text(row, 4).filter(|s| !s.is_empty()) {
                        Some(to) => format!("{target}.{to}"),
                        None => target.to_string(),
                    };
                    let entry = fks.entry(from.to_string()).or_default();
                    if !entry.contains(&target) {
                        entry.push(target);
                    }
                }
            }
        }
        // (cid, name, type, notnull, dflt_value, pk)
        Ok(info
            .rows
            .iter()
            .filter_map(|row| {
                let name = text(row, 1)?.to_string();
                let ty = text(row, 2).unwrap_or("").to_ascii_lowercase();
                let not_null = matches!(row.get(3), Some(Value::Integer(n)) if *n != 0);
                let pk = matches!(row.get(5), Some(Value::Integer(n)) if *n != 0);
                let mut detail = if ty.is_empty() { "any".to_string() } else { ty };
                if pk {
                    detail.push_str(" pk");
                }
                if not_null {
                    detail.push_str(" not null");
                }
                if let Some(targets) = fks.get(&name) {
                    detail.push_str(" fk -> ");
                    detail.push_str(&targets.join(", "));
                }
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail,
                    has_children: false,
                })
            })
            .collect())
    }
}

fn text(row: &[Value], index: usize) -> Option<&str> {
    match row.get(index) {
        Some(Value::Text(s)) => Some(s),
        _ => None,
    }
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl Backend for D1 {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        Some(billing::Cost::Billed(billing::D1))
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.relations(),
            [table] => self.columns(table),
            _ => Ok(Vec::new()),
        }
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [table] = path else { return None };
        Some(quote(table))
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify(sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(sql.to_string(), limits.row_cap, limits.timeout)
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}
