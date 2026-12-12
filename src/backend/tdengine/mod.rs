//! TDengine over its REST interface (taosAdapter). (DB-052, D-042)
//!
//! - Read-only: the SQL guard checks every statement, here as well as in
//!   `exec`, and refuses TDengine's own writing and acting statements
//!   (streams, topics, TSMAs, `INSERT ... FILE`, compaction, vgroup moves,
//!   kills ...; see the guard corpus). gridpnt calls only `/rest/sql`. On the
//!   server, the read-only principal is a user with read rights only:
//!   `CREATE USER reader PASS '...' SYSINFO 0` and `GRANT READ ON power.* TO
//!   reader` for each database it may see. (SAFE-002, SAFE-004)
//! - Caps: a SELECT without a top-level `LIMIT` of its own gets `LIMIT cap +
//!   1` on a line of its own, and every reply is read as it arrives and
//!   dropped one row past the cap, which also bounds `SHOW` and `DESCRIBE`,
//!   which take no limit. (SAFE-005)
//! - Cancel only stops gridpnt waiting: the request runs on until TDengine
//!   answers or the timeout passes. A timeout ends the request and closes
//!   its connection, and TDengine ends a query whose client went away.
//! - Credentials: `user` with `TDENGINE_PASSWORD`, as HTTP Basic. (SAFE-009)
//!
//! The catalog lists databases (not the two system ones unless pinned);
//! under each its super tables and normal tables (a super table's child
//! tables, one per device and possibly millions, are not listed, but can be
//! queried by name); under each table its columns from `DESCRIBE`, tags
//! marked as such. TDengine has no `COUNT(DISTINCT ...)`, so the SQL
//! profiling tools are off.

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use client::Client;
pub use client::Credentials;
use serde_json::Value as Json;

use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value, documents, sql_limit};
use crate::config;
use crate::guard;

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// The most names one catalog list holds.
const CATALOG_ROWS: usize = 10_000;
/// TDengine's own databases, listed only when pinned.
const SYSTEM_DATABASES: &[&str] = &["information_schema", "performance_schema"];

pub struct Tdengine {
    client: Client,
    label: String,
    /// The database that names without one resolve in.
    database: Option<String>,
    /// Databases to list instead of every database.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Tdengine {
    pub fn new(label: String, creds: Credentials, database: Option<String>, pins: &[String]) -> Self {
        Tdengine {
            client: Client::new(creds),
            label,
            database,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Tdengine) -> Result<Self> {
        Ok(Self::new(
            label,
            Credentials::from_config(cfg)?,
            cfg.database.clone(),
            &cfg.pins,
        ))
    }

    /// Run `statement` (already checked) and read at most `cap` rows.
    fn run(&self, statement: String, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        let database = self.database.clone();
        let reply = http::run(&op, move |op, _| {
            client.sql(&statement, database.as_deref(), cap, op.remaining()?)
        })?;
        Ok(table(&reply.field, &reply.other, cap))
    }

    /// The first column of a catalog query, as names.
    fn names(&self, statement: String) -> Result<Vec<String>> {
        let rs = self.run(statement, CATALOG_ROWS, CATALOG_TIMEOUT)?;
        let mut names: Vec<String> = rs
            .rows
            .iter()
            .filter_map(|row| text(row, 0))
            .map(str::to_string)
            .collect();
        names.sort();
        Ok(names)
    }

    fn databases(&self) -> Result<Vec<CatalogNode>> {
        let names = self.names("SELECT name FROM information_schema.ins_databases".into())?;
        Ok(names
            .into_iter()
            .filter(|name| {
                if self.pins.is_empty() {
                    !SYSTEM_DATABASES.contains(&name.as_str())
                } else {
                    self.pins.contains(name)
                }
            })
            .map(|name| CatalogNode {
                name,
                kind: NodeKind::Schema,
                detail: "database".into(),
                has_children: true,
            })
            .collect())
    }

    /// A database's super tables and normal tables.
    fn tables(&self, database: &str) -> Result<Vec<CatalogNode>> {
        let name = literal(database)?;
        let most = CATALOG_ROWS + 1;
        let supers = self.names(format!(
            "SELECT stable_name FROM information_schema.ins_stables WHERE db_name = {name} LIMIT {most}"
        ))?;
        let normal = self.names(format!(
            "SELECT table_name FROM information_schema.ins_tables WHERE db_name = {name} AND type = 'NORMAL_TABLE' LIMIT {most}"
        ))?;
        let node = |name: String, detail: &str| CatalogNode {
            name,
            kind: NodeKind::Table,
            detail: detail.into(),
            has_children: true,
        };
        let mut nodes: Vec<CatalogNode> = supers.into_iter().map(|n| node(n, "super table")).collect();
        nodes.extend(normal.into_iter().map(|n| node(n, "table")));
        Ok(nodes)
    }

    /// A table's columns from `DESCRIBE`: `field`, `type`, `length`, `note`
    /// (`TAG` for a super table's tags).
    fn columns(&self, database: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let rs = self.run(
            format!("DESCRIBE {}.{}", quote(database), quote(table)),
            CATALOG_ROWS,
            CATALOG_TIMEOUT,
        )?;
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = text(row, 0)?.to_string();
                let mut detail = text(row, 1).unwrap_or("").to_ascii_lowercase();
                let sized = ["varchar", "binary", "nchar", "varbinary", "geometry"];
                if sized.contains(&detail.as_str())
                    && let Some(Value::Integer(length)) = row.get(2)
                {
                    detail = format!("{detail}({length})");
                }
                if text(row, 3).is_some_and(|note| note.eq_ignore_ascii_case("TAG")) {
                    detail.push_str(" tag");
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

/// A reply's rows as a table of at most `cap` rows, typed by `column_meta`.
fn table(data: &Json, other: &serde_json::Map<String, Json>, cap: usize) -> ResultSet {
    let meta = other
        .get("column_meta")
        .and_then(Json::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let columns: Vec<String> = meta.iter().map(|m| m[0].as_str().unwrap_or("").to_string()).collect();
    let types: Vec<String> = meta
        .iter()
        .map(|m| match &m[1] {
            Json::String(name) => name.clone(),
            other => other.to_string(),
        })
        .collect();
    let rows = data.as_array().map(Vec::as_slice).unwrap_or_default();
    ResultSet {
        rows: rows
            .iter()
            .take(cap)
            .map(|row| {
                (0..columns.len())
                    .map(|i| cell(row.get(i).unwrap_or(&Json::Null), &types[i]))
                    .collect()
            })
            .collect(),
        truncated: rows.len() > cap,
        columns,
        column_types: types,
    }
}

/// One value by its column's type: binary types (sent as hex) by their size,
/// decimals and unsigned numbers past `i64` exactly as sent.
fn cell(value: &Json, ty: &str) -> Value {
    let ty = ty.to_ascii_uppercase();
    match value {
        Json::String(hex) if ty.starts_with("VARBINARY") || ty.starts_with("GEOMETRY") => {
            let digits = hex.trim_start_matches("\\x").trim_start_matches("0x");
            if digits.len().is_multiple_of(2) && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                Value::Blob(digits.len() / 2)
            } else {
                Value::Text(hex.clone())
            }
        }
        Json::String(text) if ty.starts_with("DECIMAL") => Value::Decimal(text.clone()),
        Json::Number(n) if ty.starts_with("DECIMAL") || (n.as_i64().is_none() && n.as_u64().is_some()) => {
            Value::Decimal(n.to_string())
        }
        other => documents::cell(other),
    }
}

fn text(row: &[Value], index: usize) -> Option<&str> {
    match row.get(index) {
        Some(Value::Text(s)) => Some(s),
        _ => None,
    }
}

/// A name in backticks, TDengine's quotes for names.
fn quote(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// A catalog name as a string literal. Names that would need escaping are
/// refused rather than escaped, since TDengine's escapes differ from SQL's.
fn literal(name: &str) -> Result<String> {
    if name.contains(['\'', '\\']) || name.chars().any(char::is_control) {
        return Err(format!("[TDengine bad_name] `{name}` cannot be listed"));
    }
    Ok(format!("'{name}'"))
}

impl Backend for Tdengine {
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
            [] => self.databases(),
            [database] => self.tables(database),
            [database, table] => self.columns(database, table),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        quote(name)
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [database, table] = path else { return None };
        Some(format!("{}.{}", quote(database), quote(table)))
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify(sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        // SHOW and DESCRIBE take no LIMIT; reading stops at the cap instead.
        let statement = if guard::first_keyword(sql).as_deref() == Some("SELECT") {
            sql_limit::limited(sql, limits.row_cap + 1)
        } else {
            sql.to_string()
        };
        self.run(statement, limits.row_cap, limits.timeout)
    }

    /// TDengine has no `COUNT(DISTINCT ...)`.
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
    fn rows_are_typed_by_their_column_meta() {
        let other = json!({"code": 0, "column_meta": [["ts", "TIMESTAMP", 8], ["n", "BIGINT UNSIGNED", 8],
            ["b", "VARBINARY", 2], ["d", "DECIMAL(10,2)", 8], ["ok", "BOOL", 1], ["tags", "JSON", 4095]]});
        let data = json!([
            ["2026-01-01T00:00:00.000Z", 18446744073709551615u64, "dead", "12.50", true, {"a": 1}],
            ["2026-01-01T00:00:01.000Z", 1, "\\x01", 3, false, null],
        ]);
        let rs = table(&data, other.as_object().unwrap(), 5);
        assert_eq!(rs.columns, ["ts", "n", "b", "d", "ok", "tags"]);
        assert_eq!(rs.column_types[1], "BIGINT UNSIGNED");
        assert_eq!(
            rs.rows[0],
            [
                Value::Text("2026-01-01T00:00:00.000Z".into()),
                Value::Decimal("18446744073709551615".into()),
                Value::Blob(2),
                Value::Decimal("12.50".into()),
                Value::Text("true".into()),
                Value::Text("{\"a\":1}".into())
            ]
        );
        assert_eq!(
            rs.rows[1][1..4],
            [Value::Integer(1), Value::Blob(1), Value::Decimal("3".into())]
        );
        let capped = table(&data, other.as_object().unwrap(), 1);
        assert_eq!((capped.rows.len(), capped.truncated), (1, true));
    }

    #[test]
    fn catalog_names_are_quoted_or_refused() {
        assert_eq!(quote("we`ird"), "`we``ird`");
        assert_eq!(literal("power").unwrap(), "'power'");
        assert!(literal("it's").is_err());
    }
}
