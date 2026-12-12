//! libSQL / Turso backend over blocking Hrana v2/v3 HTTP pipelines (`/v2/pipeline`).
//! (DB-015, D-032)
//!
//! Safety guarantees:
//! - Every read query executes inside an atomic Hrana `BEGIN READONLY` /
//!   `ROLLBACK` pipeline (supported natively by `libsql-server` / Turso) and
//!   additionally refuses any response reporting `affected_row_count > 0` or
//!   `rows_written > 0`, ensuring zero writes persist even if the guard is
//!   bypassed. (SAFE-003)
//! - Accepts `libsql://`, `https://`, or loopback `http://` endpoints; plain
//!   HTTP to remote hosts is refused unless `sslmode = disable` is set.
//! - Auth tokens are borrowed from `TURSO_AUTH_TOKEN` or `LIBSQL_AUTH_TOKEN`
//!   (never stored in `connections.ini`, `SAFE-009`).
//! - Errors carry a fixed `[libSQL <code>]` prefix so MCP privacy mode classifies
//!   by error code alone without leaking cell values.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value as Json, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value, billing};
use crate::config::{self, SslMode};

/// Cap in-memory cell bytes kept from libSQL results (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// Largest HTTP response body read from libSQL (64 MiB).
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Metadata query timeout.
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum rows read for one catalog listing.
const METADATA_ROW_CAP: usize = 50_000;

#[derive(Debug, Clone)]
pub struct Credentials {
    /// Base HTTP(S) URL (`https://mydb-org.turso.io` or `http://127.0.0.1:8080`), no trailing slash.
    pub base_url: String,
    pub auth_token: Option<String>,
    pub trust_server_certificate: bool,
}

impl Credentials {
    pub fn from_config(cfg: &config::LibSql) -> Result<Self> {
        let base_url = normalise_endpoint(&cfg.host, cfg.port, cfg.sslmode)?;
        let auth_token = std::env::var("TURSO_AUTH_TOKEN")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var("LIBSQL_AUTH_TOKEN").ok().filter(|v| !v.is_empty()));
        Ok(Credentials {
            base_url,
            auth_token,
            trust_server_certificate: cfg.trust_server_certificate,
        })
    }
}

// --- Hrana v2/v3 HTTP pipeline JSON shapes ---------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct PipelineResponse {
    results: Vec<StreamResult>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum StreamResult {
    #[serde(rename = "ok")]
    Ok { response: StreamResponse },
    #[serde(rename = "error")]
    Error { error: HranaError },
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum StreamResponse {
    #[serde(rename = "execute")]
    Execute { result: ExecResult },
    #[serde(rename = "close")]
    Close {},
    #[serde(other)]
    Other,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ExecResult {
    cols: Vec<HranaCol>,
    rows: Vec<Vec<HranaValue>>,
    affected_row_count: u64,
    rows_written: u64,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HranaCol {
    name: Option<String>,
    decltype: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HranaValue {
    #[serde(rename = "type")]
    kind: String,
    value: Option<Json>,
    base64: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HranaError {
    message: String,
    code: Option<String>,
}

// ---------------------------------------------------------------------------

pub struct LibSql {
    agent: Agent,
    creds: Arc<Credentials>,
    label: String,
    pins: Vec<String>,
    cancel_requested: Arc<AtomicBool>,
    write_enabled: bool,
}

impl LibSql {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        let tls = if creds.trust_server_certificate {
            TlsConfig::builder().disable_verification(true).build()
        } else {
            TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build()
        };
        let agent = Agent::new_with_config(
            Agent::config_builder()
                // The proxy the definition names, never one an allowed
                // connection's environment would choose (IFACE-023).
                .proxy(crate::backend::proxy::for_agent())
                .tls_config(tls)
                .http_status_as_error(false)
                .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION")))
                .build(),
        );
        LibSql {
            agent,
            creds: Arc::new(creds),
            label,
            pins: pins.to_vec(),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            write_enabled: false,
        }
    }

    pub fn with_write_enabled(mut self, enabled: bool) -> Self {
        self.write_enabled = enabled;
        self
    }

    fn execute(&self, sql: &str, limits: &Limits, read_only: bool) -> Result<ResultSet> {
        self.cancel_requested.store(false, Ordering::SeqCst);

        // Wrap every read query in an atomic `BEGIN READONLY` ... `ROLLBACK`
        // Hrana pipeline so no write can ever commit even if the guard were
        // bypassed (`libsql-server` supports `BEGIN READONLY` natively while
        // rejecting `PRAGMA query_only = ON`). (SAFE-003)
        let mut requests = Vec::with_capacity(4);
        let result_idx = if read_only {
            requests.push(json!({ "type": "execute", "stmt": { "sql": "BEGIN READONLY" } }));
            requests.push(json!({ "type": "execute", "stmt": { "sql": sql } }));
            requests.push(json!({ "type": "execute", "stmt": { "sql": "ROLLBACK" } }));
            requests.push(json!({ "type": "close" }));
            1
        } else {
            requests.push(json!({ "type": "execute", "stmt": { "sql": sql } }));
            requests.push(json!({ "type": "close" }));
            0
        };

        let payload = json!({ "requests": requests }).to_string();
        let url = format!("{}/v2/pipeline", self.creds.base_url);
        let agent = self.agent.clone();
        let creds = Arc::clone(&self.creds);
        let timeout = limits.timeout;
        let started = Instant::now();

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut req = agent
                .post(&url)
                .config()
                .timeout_global(Some(timeout))
                .build()
                .header("Accept", "application/json")
                .content_type("application/json");
            if let Some(tok) = &creds.auth_token {
                req = req.header("Authorization", &format!("Bearer {tok}"));
            }
            let outcome = match req.send(&payload) {
                Ok(mut resp) => {
                    let status = resp.status().as_u16();
                    match resp.body_mut().with_config().limit(MAX_BODY_BYTES).read_to_string() {
                        Ok(text) => Ok((status, text)),
                        Err(e) => Err(format!("could not read reply from libSQL: {e}")),
                    }
                }
                Err(e) => {
                    let msg = e.to_string();
                    if msg.to_ascii_lowercase().contains("timeout") {
                        Err(format!("timed out after {} s", timeout.as_secs()))
                    } else {
                        Err(format!("cannot reach libSQL at {}: {e}", creds.base_url))
                    }
                }
            };
            let _ = tx.send(outcome);
        });

        let (status, text) = loop {
            if self.cancel_requested.load(Ordering::SeqCst) {
                return Err("cancelled".into());
            }
            let Some(remaining) = timeout.checked_sub(started.elapsed()) else {
                return Err(format!("timed out after {} s", timeout.as_secs()));
            };
            match rx.recv_timeout(Duration::from_millis(50).min(remaining)) {
                Ok(Ok(pair)) => break pair,
                Ok(Err(err)) => {
                    if self.cancel_requested.load(Ordering::SeqCst) {
                        return Err("cancelled".into());
                    }
                    return Err(err);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("libSQL request worker stopped".into()),
            }
        };

        if self.cancel_requested.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }

        if !(200..300).contains(&status) {
            return Err(format_http_error(status, &text));
        }

        let parsed: PipelineResponse =
            serde_json::from_str(&text).map_err(|e| format!("unexpected Hrana reply from libSQL: {e}"))?;

        // Check if BEGIN READONLY failed on the stream.
        if read_only && let Some(StreamResult::Error { error }) = parsed.results.first() {
            return Err(format_hrana_error(error));
        }

        match parsed.results.into_iter().nth(result_idx) {
            Some(StreamResult::Ok {
                response: StreamResponse::Execute { result },
            }) => {
                if read_only && (result.affected_row_count > 0 || result.rows_written > 0) {
                    return Err(
                        "[libSQL SQLITE_READONLY] statement attempted writes in read-only mode (rolled back)".into(),
                    );
                }
                Ok(decode_exec_result(result, limits.row_cap))
            }
            Some(StreamResult::Error { error }) => Err(format_hrana_error(&error)),
            _ => Ok(ResultSet::default()),
        }
    }

    fn run_metadata(&self, sql: &str) -> Result<ResultSet> {
        let limits = Limits {
            row_cap: METADATA_ROW_CAP,
            timeout: METADATA_TIMEOUT,
        };
        self.execute(sql, &limits, true)
    }

    fn relations(&self) -> Result<Vec<CatalogNode>> {
        let rs = self.run_metadata(
            "SELECT name, type FROM sqlite_master \
             WHERE type IN ('table', 'view') \
               AND name NOT LIKE 'sqlite_%' \
               AND name NOT LIKE '_litestream_%' \
               AND name NOT LIKE 'libsql_%' \
             ORDER BY name",
        )?;
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, 0)?;
                if !self.pins.is_empty() && !self.pins.iter().any(|p| p == name) {
                    return None;
                }
                let kind = if cell_str(row, 1).is_some_and(|t| t.eq_ignore_ascii_case("view")) {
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

    fn columns(&self, table: &str) -> Result<Vec<CatalogNode>> {
        let quoted = quote(table);
        let rs = self.run_metadata(&format!("PRAGMA table_info({quoted})"))?;
        let mut fks: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Ok(fk_rs) = self.run_metadata(&format!("PRAGMA foreign_key_list({quoted})")) {
            for row in &fk_rs.rows {
                // PRAGMA foreign_key_list: (id, seq, table, from, to, ...)
                if let (Some(target_tbl), Some(from_col)) = (cell_str(row, 2), cell_str(row, 3)) {
                    let target = match cell_str(row, 4).filter(|s| !s.is_empty()) {
                        Some(to_col) => format!("{target_tbl}.{to_col}"),
                        None => target_tbl.to_string(),
                    };
                    let entry = fks.entry(from_col.to_string()).or_default();
                    if !entry.contains(&target) {
                        entry.push(target);
                    }
                }
            }
        }

        // PRAGMA table_info: (cid, name, type, notnull, dflt_value, pk)
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, 1)?.to_string();
                let ty = cell_str(row, 2).unwrap_or("").to_ascii_lowercase();
                let not_null = matches!(row.get(3), Some(Value::Integer(n)) if *n != 0);
                let is_pk = matches!(row.get(5), Some(Value::Integer(n)) if *n != 0);
                let mut detail = if ty.is_empty() { "any".into() } else { ty };
                if is_pk {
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

impl Backend for LibSql {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    /// Turso's cloud bills each query by the rows it reads; a libSQL
    /// server of one's own does not, but only a host plainly one's own
    /// says so, since Turso may sit behind a custom domain.
    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        billing::may_bill(&self.creds.base_url, billing::MAY_BE_LIBSQL)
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
        match path {
            [table] => Some(quote(table)),
            _ => None,
        }
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        self.execute(sql, limits, true)
    }

    fn execute_write(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        if !self.write_enabled {
            return Err("refused (read-only): writes are not enabled on this connection".into());
        }
        self.execute(sql, limits, false)
    }

    fn canceller(&self) -> Cancel {
        let flag = Arc::clone(&self.cancel_requested);
        Box::new(move || {
            flag.store(true, Ordering::SeqCst);
        })
    }
}

// ---------------------------------------------------------------------------
// Hrana Value Decoding & Helpers
// ---------------------------------------------------------------------------

fn decode_exec_result(exec: ExecResult, row_cap: usize) -> ResultSet {
    let columns: Vec<String> = exec
        .cols
        .iter()
        .enumerate()
        .map(|(i, c)| c.name.clone().unwrap_or_else(|| format!("col_{i}")))
        .collect();
    let column_types: Vec<String> = exec
        .cols
        .iter()
        .map(|c| c.decltype.clone().unwrap_or_default())
        .collect();
    let col_count = columns.len();

    let mut rows = Vec::with_capacity(exec.rows.len().min(row_cap));
    let mut bytes_kept = 0usize;
    let mut truncated = false;

    for raw_row in exec.rows {
        let mut decoded = Vec::with_capacity(col_count.max(raw_row.len()));
        let mut row_bytes = 0usize;
        for cell in raw_row {
            let val = decode_hrana_value(cell);
            row_bytes += value_bytes(&val);
            decoded.push(val);
        }
        if decoded.len() < col_count {
            decoded.resize(col_count, Value::Null);
        }
        if rows.len() >= row_cap || (bytes_kept + row_bytes > RESULT_BYTE_LIMIT && !rows.is_empty()) {
            truncated = true;
            break;
        }
        bytes_kept += row_bytes;
        rows.push(decoded);
    }

    ResultSet {
        columns,
        column_types,
        rows,
        truncated,
    }
}

fn decode_hrana_value(v: HranaValue) -> Value {
    match v.kind.as_str() {
        "null" => Value::Null,
        "integer" => match v.value {
            Some(Json::String(s)) => s.parse::<i64>().map(Value::Integer).unwrap_or(Value::Decimal(s)),
            Some(Json::Number(n)) => n
                .as_i64()
                .map(Value::Integer)
                .unwrap_or_else(|| Value::Decimal(n.to_string())),
            _ => Value::Null,
        },
        "float" => match v.value {
            Some(Json::Number(n)) => n.as_f64().map(Value::Real).unwrap_or(Value::Text(n.to_string())),
            Some(Json::String(s)) => s.parse::<f64>().map(Value::Real).unwrap_or(Value::Text(s)),
            _ => Value::Null,
        },
        "text" => match v.value {
            Some(Json::String(s)) => Value::Text(s),
            Some(other) => Value::Text(other.to_string()),
            None => Value::Null,
        },
        "blob" => match v.base64.as_deref().and_then(base64_decoded_len) {
            Some(len) => Value::Blob(len),
            None => Value::Blob(0),
        },
        _ => match v.value {
            None | Some(Json::Null) => Value::Null,
            Some(Json::String(s)) => Value::Text(s),
            Some(other) => Value::Text(other.to_string()),
        },
    }
}

fn base64_decoded_len(b64: &str) -> Option<usize> {
    let clean: Vec<u8> = b64.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() {
        return Some(0);
    }
    let pad = clean.iter().rev().take(2).filter(|&&b| b == b'=').count();
    Some((clean.len() * 3 / 4).saturating_sub(pad))
}

pub fn normalise_endpoint(host: &str, port: Option<u16>, sslmode: Option<SslMode>) -> Result<String> {
    let trimmed = host.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("libSQL / Turso host cannot be empty".into());
    }
    if let Some(rest) = trimmed.strip_prefix("libsql://") {
        let host_only = host_part(rest);
        let scheme = if matches!(sslmode, Some(SslMode::Disable))
            || (is_loopback(host_only) && !matches!(sslmode, Some(SslMode::Require)))
        {
            "http"
        } else {
            "https"
        };
        return Ok(append_port_if_missing(scheme, rest, port));
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        return Ok(append_port_if_missing("https", rest, port));
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let host_only = host_part(rest);
        let allow_plain = is_loopback(host_only) || matches!(sslmode, Some(SslMode::Disable));
        if !allow_plain {
            return Err(format!(
                "refusing plain HTTP to non-local libSQL host `{host_only}` (use `https://` / `libsql://` or explicitly set `sslmode = disable`)"
            ));
        }
        return Ok(append_port_if_missing("http", rest, port));
    }
    let host_only = host_part(trimmed);
    let use_http = match sslmode {
        Some(SslMode::Disable) => true,
        Some(SslMode::Require) => false,
        Some(SslMode::Prefer) | None => is_loopback(host_only),
    };
    let scheme = if use_http { "http" } else { "https" };
    let default_port = port.or(use_http.then_some(8080));
    Ok(append_port_if_missing(scheme, trimmed, default_port))
}

fn format_hrana_error(err: &HranaError) -> String {
    let raw_code = err.code.as_deref().filter(|s| !s.is_empty());
    let code = match raw_code {
        None | Some("SQLITE_ERROR") | Some("SQLITE_UNKNOWN") => classify_sqlite_message(&err.message),
        Some(specific) => specific,
    };
    let msg = if err.message.trim().is_empty() {
        "no details given"
    } else {
        err.message.trim()
    };
    format!("[libSQL {code}] {msg}")
}

fn classify_sqlite_message(msg: &str) -> &'static str {
    let trimmed = msg.trim();
    let stripped = trimmed
        .strip_prefix("SQLite error:")
        .or_else(|| trimmed.strip_prefix("sqlite error:"))
        .unwrap_or(trimmed)
        .trim();
    let low = stripped.to_ascii_lowercase();
    if low.starts_with("no such table:") {
        "SQLITE_ERROR_NO_TABLE"
    } else if low.starts_with("no such column:") {
        "SQLITE_ERROR_NO_COLUMN"
    } else if low.starts_with("near ") && low.contains("syntax error") {
        "SQLITE_ERROR_SYNTAX"
    } else if low.starts_with("attempt to write a readonly database") {
        "SQLITE_READONLY"
    } else if low.starts_with("no such function:") {
        "SQLITE_ERROR_NO_FUNCTION"
    } else {
        "SQLITE_ERROR"
    }
}

fn format_http_error(status: u16, body: &str) -> String {
    if status == 401 || status == 403 {
        return format!("[libSQL UNAUTHORIZED] HTTP {status}");
    }
    let msg = body.trim();
    if msg.is_empty() {
        format!("libSQL returned HTTP {status}")
    } else {
        format!("libSQL returned HTTP {status}: {msg}")
    }
}

fn host_part(authority_and_path: &str) -> &str {
    let auth = authority_and_path.split('/').next().unwrap_or(authority_and_path);
    if auth.starts_with('[') {
        auth.split(']')
            .next()
            .map(|s| s.trim_start_matches('['))
            .unwrap_or(auth)
    } else {
        auth.split(':').next().unwrap_or(auth)
    }
}

fn append_port_if_missing(scheme: &str, rest: &str, port: Option<u16>) -> String {
    let (auth, path) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, String::new()),
    };
    let has_port = if let Some(after_bracket) = auth.strip_prefix('[').and_then(|s| s.split_once(']')) {
        after_bracket.1.starts_with(':')
    } else {
        auth.contains(':')
    };
    match port {
        Some(p) if !has_port => format!("{scheme}://{auth}:{p}{path}"),
        _ => format!("{scheme}://{auth}{path}"),
    }
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn quote(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn cell_str(row: &[Value], idx: usize) -> Option<&str> {
    match row.get(idx)? {
        Value::Text(s) => Some(s.as_str()),
        _ => None,
    }
}

fn value_bytes(v: &Value) -> usize {
    match v {
        Value::Null => 4,
        Value::Integer(_) | Value::Real(_) => 16,
        Value::Decimal(s) | Value::Text(s) => s.len(),
        Value::Blob(_) => 16,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_libsql_and_turso_endpoints() {
        assert_eq!(
            normalise_endpoint("libsql://mydb-org.turso.io", None, None).unwrap(),
            "https://mydb-org.turso.io"
        );
        assert_eq!(
            normalise_endpoint("127.0.0.1", None, None).unwrap(),
            "http://127.0.0.1:8080"
        );
        assert!(normalise_endpoint("http://mydb-org.turso.io", None, None).is_err());
    }

    #[test]
    fn decodes_hrana_values() {
        assert_eq!(
            decode_hrana_value(HranaValue {
                kind: "integer".into(),
                value: Some(json!("42")),
                base64: None,
            }),
            Value::Integer(42)
        );
        assert_eq!(
            decode_hrana_value(HranaValue {
                kind: "blob".into(),
                value: None,
                base64: Some("3q0=".into()),
            }),
            Value::Blob(2)
        );
    }
}
