//! rqlite, a distributed SQLite, over its HTTP API. (DB-052, D-042)
//!
//! - Read-only: the SQL guard checks every statement, here as well as in
//!   `exec`, and gridpnt calls only `/db/query`, which rqlite runs on a
//!   read-only connection (a write there fails with "attempt to change
//!   database via query operation"). On the server, the read-only principal
//!   is a user whose only permission is `query`, as in `{"username":
//!   "reader", "password": "...", "perms": ["query"]}` in rqlite's
//!   credentials file. (SAFE-002, SAFE-004)
//! - Caps: SQL without a top-level `LIMIT` gets `LIMIT cap + 1` on a line of
//!   its own, and the reply is read as it arrives and dropped one row past
//!   the cap. (SAFE-005)
//! - Consistency: `level = none` by default, which reads the node asked
//!   without going through the leader; `weak`, `linearizable` or `strong`
//!   when the connection says so.
//! - Cancel only stops gridpnt waiting: the request runs on until rqlite
//!   answers or the timeout passes. A timeout ends the request and closes
//!   its connection.
//! - Credentials: `user` with `RQLITE_PASSWORD`, as HTTP Basic. (SAFE-009)
//!
//! It is SQLite, so SQLite's quoting applies, and the catalog comes from
//! `sqlite_schema`, `pragma_table_info` and `pragma_foreign_key_list`, read
//! through the same query endpoint. BLOBs, which rqlite sends as base64,
//! show by their size.

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use client::Client;
pub use client::Credentials;
use serde_json::Value as Json;

use super::cloud_auth::base64_decode;
use super::enterprise::{Operation, http};
use super::{
    Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value, documents, keep_within_budget, sql_limit,
};
use crate::config;
use crate::guard;

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
const CATALOG_ROWS: usize = 10_000;

pub struct Rqlite {
    client: Client,
    label: String,
    /// Tables to list instead of every table.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Rqlite {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Rqlite {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Rqlite) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    /// Run `sql` (already checked) and read at most `cap` rows.
    fn run(&self, sql: String, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        let reply = http::run(&op, move |op, _| client.query(&sql, cap, op.remaining()?))?;
        let strings = |key: &str| -> Vec<String> {
            reply
                .other
                .get(key)
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .map(|v| v.as_str().unwrap_or("").to_string())
                .collect()
        };
        let columns = strings("columns");
        let mut types = strings("types");
        types.resize(columns.len(), String::new());
        let rows = reply.field.as_array().map(Vec::as_slice).unwrap_or_default();
        let mut result = ResultSet::default();
        let decoded = rows
            .iter()
            .map(|row| (0..columns.len()).map(|i| cell(&row[i], &types[i])).collect());
        keep_within_budget(&mut result, decoded, cap);
        result.truncated |= reply.stopped;
        result.columns = columns;
        result.column_types = types;
        Ok(result)
    }

    fn relations(&self) -> Result<Vec<CatalogNode>> {
        let rs = self.run(
            "SELECT name, type FROM sqlite_schema \
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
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
                let view = text(row, 1).is_some_and(|t| t.eq_ignore_ascii_case("view"));
                Some(CatalogNode {
                    name: name.to_string(),
                    kind: if view { NodeKind::View } else { NodeKind::Table },
                    detail: String::new(),
                    has_children: true,
                })
            })
            .collect())
    }

    /// Columns with their type, primary key, NOT NULL and foreign keys.
    fn columns(&self, table: &str) -> Result<Vec<CatalogNode>> {
        let name = literal(table);
        let info = self.run(
            format!("SELECT name, type, \"notnull\", pk FROM pragma_table_info({name})"),
            CATALOG_ROWS,
            CATALOG_TIMEOUT,
        )?;
        let mut keys: Vec<(String, String)> = Vec::new();
        if let Ok(fks) = self.run(
            format!("SELECT \"from\", \"table\", \"to\" FROM pragma_foreign_key_list({name})"),
            CATALOG_ROWS,
            CATALOG_TIMEOUT,
        ) {
            for row in &fks.rows {
                if let (Some(from), Some(target)) = (text(row, 0), text(row, 1)) {
                    let target = match text(row, 2).filter(|to| !to.is_empty()) {
                        Some(to) => format!("{target}.{to}"),
                        None => target.to_string(),
                    };
                    keys.push((from.to_string(), target));
                }
            }
        }
        Ok(info
            .rows
            .iter()
            .filter_map(|row| {
                let name = text(row, 0)?.to_string();
                let ty = text(row, 1).unwrap_or("").to_ascii_lowercase();
                let mut detail = if ty.is_empty() { "any".to_string() } else { ty };
                if matches!(row.get(3), Some(Value::Integer(n)) if *n != 0) {
                    detail.push_str(" pk");
                }
                if matches!(row.get(2), Some(Value::Integer(n)) if *n != 0) {
                    detail.push_str(" not null");
                }
                let targets: Vec<&str> = keys
                    .iter()
                    .filter(|(from, _)| *from == name)
                    .map(|(_, target)| target.as_str())
                    .collect();
                if !targets.is_empty() {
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

/// One value: a BLOB (base64 in rqlite's reply) by its size, anything else
/// by its JSON type.
fn cell(value: &Json, ty: &str) -> Value {
    match value {
        Json::String(encoded) if ty.eq_ignore_ascii_case("blob") => match base64_decode(encoded) {
            Ok(bytes) => Value::Blob(bytes.len()),
            Err(_) => Value::Text(encoded.clone()),
        },
        other => documents::cell(other),
    }
}

fn text(row: &[Value], index: usize) -> Option<&str> {
    match row.get(index) {
        Some(Value::Text(s)) => Some(s),
        _ => None,
    }
}

/// A SQLite string literal.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl Backend for Rqlite {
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
        let statement = sql_limit::limited(sql, limits.row_cap + 1);
        self.run(statement, limits.row_cap, limits.timeout)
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
    fn blobs_show_by_their_size_and_literals_are_quoted() {
        assert_eq!(cell(&Json::String("3q0=".into()), "blob"), Value::Blob(2));
        assert_eq!(cell(&Json::String("3q0=".into()), "text"), Value::Text("3q0=".into()));
        assert_eq!(cell(&serde_json::json!(9.5), "real"), Value::Real(9.5));
        assert_eq!(literal("it's"), "'it''s'");
        assert_eq!(quote("we\"ird"), "\"we\"\"ird\"");
    }
}
