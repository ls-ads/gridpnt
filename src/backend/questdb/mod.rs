//! QuestDB over its HTTP API: `/api/v1/sql/execute`, or `/exec` on servers
//! without it. (DB-032, D-035)
//!
//! - Read-only: the SQL guard checks every statement, here as well as in
//!   `exec`. QuestDB's HTTP API runs any statement, so a server set
//!   read-only (`http.security.readonly`) or an Enterprise user who may only
//!   read is the server-side layer. (SAFE-002, SAFE-004)
//! - Caps: `limit` makes QuestDB return one row past the cap, and `count`
//!   says how many rows there were. (SAFE-005)
//! - Cancel and timeout: every query carries a `Statement-Timeout` and a tag
//!   in a comment; cancel finds the tagged query in `query_activity()` and
//!   runs `CANCEL QUERY` on it.
//! - Credentials: `QUESTDB_PASSWORD` for `user` (HTTP Basic), or
//!   `QUESTDB_TOKEN` (Enterprise). (SAFE-009)
//!
//! The catalog comes from `tables()` and `table_columns()`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use super::enterprise::rows::Rows;
use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value, cloud_auth, endpoint};
use crate::config;
use crate::guard;

const MAX_BODY_BYTES: u64 = 128 * 1024 * 1024;
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
const CATALOG_ROWS: usize = 10_000;
const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Credentials {
    pub base_url: String,
    pub authorization: Option<String>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    /// `QUESTDB_TOKEN`, or `QUESTDB_PASSWORD` for the connection's `user`. (SAFE-009)
    pub fn from_config(cfg: &config::QuestDb) -> Result<Self> {
        Ok(Credentials {
            base_url: endpoint::base_url("QuestDB", &cfg.host, cfg.port, cfg.sslmode, 9000)?,
            authorization: endpoint::authorization(
                "QuestDB",
                cfg.user.as_deref(),
                "QUESTDB_PASSWORD",
                "QUESTDB_TOKEN",
            )?,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

#[derive(Clone)]
struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
    /// Set once the server answers 404 for `/api/v1/sql/execute`: an older
    /// QuestDB, which has only `/exec` (and ignores `Statement-Timeout`).
    legacy: Arc<std::sync::atomic::AtomicBool>,
}

impl Client {
    /// Run `sql`, returning at most `limit` rows and the count.
    fn exec(&self, sql: &str, limit: Option<usize>, timeout: Duration) -> Result<Json> {
        if !self.legacy.load(Ordering::SeqCst) {
            match self.request("/api/v1/sql/execute", sql, limit, timeout) {
                Err(e) if e.starts_with("[QuestDB http_404]") => self.legacy.store(true, Ordering::SeqCst),
                other => return other,
            }
        }
        self.request("/exec", sql, limit, timeout)
    }

    fn request(&self, path: &str, sql: &str, limit: Option<usize>, timeout: Duration) -> Result<Json> {
        let mut url = format!("{}{path}?query={}&count=true", self.creds.base_url, encode(sql));
        if let Some(limit) = limit {
            url.push_str(&format!("&limit={}", limit.max(1)));
        }
        let millis = timeout.as_millis().clamp(1, u64::MAX as u128) as u64;
        let request = self
            .agent
            .get(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json")
            // QuestDB gives up when gridpnt does.
            .header("Statement-Timeout", millis.to_string());
        let request = match &self.creds.authorization {
            Some(value) => request.header("Authorization", value),
            None => request,
        };
        let mut response = request.call().map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach QuestDB: {other}"),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| format!("could not read the reply from QuestDB: {e}"))?;
        let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        if (200..300).contains(&status) && reply.get("error").is_none() {
            return Ok(reply);
        }
        Err(error_message(status, &reply, &bytes))
    }

    /// Find the query tagged `id` and cancel it. Best effort.
    fn cancel(&self, id: &str) {
        let find = format!(
            "SELECT query_id FROM query_activity() WHERE query LIKE '%gridpnt:{id}%' AND query NOT LIKE '%query_activity%'"
        );
        let Ok(reply) = self.exec(&find, Some(10), CANCEL_TIMEOUT) else {
            return;
        };
        for row in reply["dataset"].as_array().into_iter().flatten() {
            if let Some(query) = row[0].as_i64() {
                let _ = self.exec(&format!("CANCEL QUERY {query}"), None, CANCEL_TIMEOUT);
            }
        }
    }
}

/// `[QuestDB <kind>] message`. QuestDB's errors have no codes, so the kind is
/// a fixed name read from the shape of the message.
fn error_message(status: u16, reply: &Json, bytes: &[u8]) -> String {
    let message = reply["error"].as_str().map(str::to_string).unwrap_or_else(|| {
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
            .trim()
            .to_string();
        if text.is_empty() {
            format!("HTTP {status}")
        } else {
            text
        }
    });
    let lower = message.to_ascii_lowercase();
    let kind = if lower.contains("table does not exist") {
        "NOT_FOUND".to_string()
    } else if lower.starts_with("invalid column") {
        "COLUMN".to_string()
    } else if lower.contains("cancelled by user") {
        "CANCELLED".to_string()
    } else if lower.contains("timeout") {
        "TIMEOUT".to_string()
    } else if status == 400 {
        "INVALID".to_string()
    } else {
        format!("http_{status}")
    };
    let at = reply["position"]
        .as_i64()
        .map(|p| format!(" (at character {p})"))
        .unwrap_or_default();
    format!("[QuestDB {kind}] {message}{at}")
}

/// Percent-encode a query-string value.
fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// QuestDB's type names, as the SQL names that decide how a value is read.
fn read_as(questdb: &str) -> &str {
    match questdb {
        "BYTE" => "TINYINT",
        "SHORT" => "SMALLINT",
        "INT" => "INTEGER",
        "LONG" => "BIGINT",
        "BINARY" => "VARBINARY",
        other => other,
    }
}

/// A reply's rows, at most `cap`, cut off when `count` says there were more.
fn table(reply: &Json, cap: usize) -> Result<ResultSet> {
    let columns = reply["columns"].as_array().map(Vec::as_slice).unwrap_or_default();
    let names: Vec<Json> = columns.iter().map(|c| c["name"].clone()).collect();
    let types: Vec<String> = columns
        .iter()
        .map(|c| c["type"].as_str().unwrap_or("").to_string())
        .collect();
    let decode: Vec<Json> = types.iter().map(|t| Json::from(read_as(t))).collect();
    let mut rows = Rows::default();
    rows.page(&Json::Array(names), &Json::Array(decode), &reply["dataset"], cap)?;
    let mut result = rows.result;
    result.column_types = types;
    if reply["count"].as_u64().is_some_and(|n| n as usize > cap) {
        result.truncated = true;
    }
    Ok(result)
}

/// A new tag, unique enough that cancel finds only this query.
fn tag() -> String {
    let mut bytes = [0u8; 12];
    if getrandom::getrandom(&mut bytes).is_err() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        bytes[..8].copy_from_slice(&now.to_le_bytes()[..8]);
        bytes[8..].copy_from_slice(&std::process::id().to_le_bytes());
    }
    cloud_auth::hex_lower(&bytes)
}

pub struct QuestDb {
    client: Client,
    label: String,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl QuestDb {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        QuestDb {
            client: Client {
                agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
                creds: Arc::new(creds),
                legacy: Arc::default(),
            },
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::QuestDb) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    /// Run `sql` (already checked) and read at most `cap` rows.
    fn run(&self, sql: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        let sql = sql.to_string();
        http::run(&op, move |op, job| {
            let id = tag();
            let (stopper, stop_id) = (client.clone(), id.clone());
            // Cancel and timeout stop the query on the server as well.
            job.track(move || stopper.cancel(&stop_id))?;
            // A comment carries the tag; it cannot change what the statement does.
            let tagged = format!("/* gridpnt:{id} */ {sql}");
            let reply = client
                .exec(&tagged, Some(cap.saturating_add(1)), op.remaining()?)
                .and_then(|reply| table(&reply, cap));
            job.finished(&op, &reply);
            reply
        })
    }

    fn catalog(&self, sql: &str) -> Result<ResultSet> {
        self.run(sql, CATALOG_ROWS, CATALOG_TIMEOUT)
    }

    fn tables(&self) -> Result<Vec<CatalogNode>> {
        let rs = self.catalog("SELECT * FROM tables()")?;
        // `table_name` since QuestDB 7; `name` before.
        let name_at = rs
            .columns
            .iter()
            .position(|c| c == "table_name")
            .or_else(|| rs.columns.iter().position(|c| c == "name"))
            .ok_or("[QuestDB bad_reply] tables() has no table_name column")?;
        let view_at = rs.columns.iter().position(|c| c == "matView");
        let mut nodes: Vec<CatalogNode> = rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = text(row, name_at)?;
                if !self.pins.is_empty() && !self.pins.iter().any(|p| p == name) {
                    return None;
                }
                let view = view_at.is_some_and(|i| matches!(row.get(i), Some(Value::Text(t)) if t == "true"));
                Some(CatalogNode {
                    name: name.to_string(),
                    kind: if view { NodeKind::View } else { NodeKind::Table },
                    detail: String::new(),
                    has_children: true,
                })
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn columns(&self, table: &str) -> Result<Vec<CatalogNode>> {
        let literal = table.replace('\'', "''");
        let rs = self.catalog(&format!("SELECT * FROM table_columns('{literal}')"))?;
        let at = |name: &str| rs.columns.iter().position(|c| c == name);
        let (name_at, type_at) = (at("column").unwrap_or(0), at("type").unwrap_or(1));
        let (designated_at, indexed_at) = (at("designated"), at("indexed"));
        let flag = |row: &[Value], i: Option<usize>| {
            i.is_some_and(|i| matches!(row.get(i), Some(Value::Text(t)) if t == "true"))
        };
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let mut detail = text(row, type_at).unwrap_or("").to_ascii_lowercase();
                if flag(row, designated_at) {
                    detail.push_str(" designated timestamp");
                }
                if flag(row, indexed_at) {
                    detail.push_str(" indexed");
                }
                Some(CatalogNode {
                    name: text(row, name_at)?.to_string(),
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

impl Backend for QuestDb {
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

    /// QuestDB's `count_distinct` has no floating-point, decimal, boolean or
    /// binary form inside a query with other aggregates.
    fn is_comparable_type(&self, detail: &str) -> bool {
        let base = detail.split(['(', ' ']).next().unwrap_or("").to_ascii_lowercase();
        let unsupported = [
            "double", "float", "decimal", "boolean", "binary", "geohash", "long256", "interval", "array",
        ];
        !unsupported.contains(&base.as_str()) && !base.ends_with("[]") && crate::profile::is_comparable_type(detail)
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify(sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(sql, limits.row_cap, limits.timeout)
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
    fn replies_are_typed_and_errors_named_by_kind() {
        let reply = json!({"query": "x", "columns": [{"name": "id", "type": "LONG"}, {"name": "ts", "type": "TIMESTAMP"}],
                           "timestamp": 1, "dataset": [[1, "2024-01-01T00:00:00.000000Z"], [2, null]], "count": 7});
        let rs = table(&reply, 2).unwrap();
        assert_eq!(rs.column_types, ["LONG", "TIMESTAMP"]);
        assert_eq!(rs.rows[0][0], Value::Integer(1));
        assert!(rs.truncated);
        let err = |status, error: &str| error_message(status, &json!({"error": error, "position": 14}), b"");
        assert_eq!(
            err(400, "table does not exist [table=x]"),
            "[QuestDB NOT_FOUND] table does not exist [table=x] (at character 14)"
        );
        assert!(err(400, "Invalid column: y").starts_with("[QuestDB COLUMN] "));
        assert!(err(400, "unexpected token: FROM").starts_with("[QuestDB INVALID] "));
        assert!(err(500, "cancelled by user").starts_with("[QuestDB CANCELLED] "));
        assert!(error_message(401, &Json::Null, b"").starts_with("[QuestDB http_401] HTTP 401"));
    }
}
