//! ClickHouse backend over the blocking HTTP/HTTPS interface. (DB-011, D-032)
//!
//! Safety guarantees:
//! - Read queries pass `readonly=2` (engine-level read-only that still permits
//!   per-query timeout and row-cap settings), with automatic fallback to bare
//!   `default_format=JSONCompact` when the server user profile already locks
//!   `readonly=1`. (SAFE-003)
//! - ClickHouse's HTTP endpoint rejects multi-statement payloads by default.
//! - Every query carries a unique `query_id` so `Ctrl-c` / quit / timeout
//!   immediately sends `KILL QUERY WHERE query_id = '...'` to the server. (SAFE-005)
//! - Credentials are borrowed from `CLICKHOUSE_PASSWORD` / `CLICKHOUSE_API_KEY`
//!   via headers (`X-ClickHouse-User` / `X-ClickHouse-Key`), never in URLs or
//!   `connections.ini`. (SAFE-009)
//! - Errors carry a fixed `[ClickHouse <code>]` prefix from the
//!   `X-ClickHouse-Exception-Code` header so MCP privacy mode classifies by code
//!   alone without leaking cell values.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value as Json;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value};
use crate::config::{self, SslMode};

/// Cap in-memory cell bytes kept from ClickHouse results (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// Largest HTTP response body read from ClickHouse (64 MiB).
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Metadata query timeout.
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum rows read for one catalog listing.
const METADATA_ROW_CAP: usize = 50_000;

static NEXT_QUERY_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct Credentials {
    /// Base URL (`https://host:8443` or `http://127.0.0.1:8123`), no trailing slash.
    pub base_url: String,
    pub user: String,
    pub password: Option<String>,
    pub database: Option<String>,
    pub trust_server_certificate: bool,
}

impl Credentials {
    pub fn from_config(cfg: &config::ClickHouse) -> Result<Self> {
        let base_url = normalise_endpoint(&cfg.host, cfg.port, cfg.sslmode)?;
        let user = cfg
            .user
            .clone()
            .or_else(|| std::env::var("CLICKHOUSE_USER").ok().filter(|v| !v.is_empty()))
            .unwrap_or_else(|| "default".into());
        let password = std::env::var("CLICKHOUSE_PASSWORD")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var("CLICKHOUSE_API_KEY").ok().filter(|v| !v.is_empty()));
        Ok(Credentials {
            base_url,
            user,
            password,
            database: cfg.database.clone(),
            trust_server_certificate: cfg.trust_server_certificate,
        })
    }
}

struct Pin {
    database: String,
    table: Option<String>,
}

#[derive(Default)]
struct Running {
    query_id: Mutex<Option<String>>,
    cancel_requested: AtomicBool,
}

struct ActiveQuery<'a>(&'a Running);

impl Drop for ActiveQuery<'_> {
    fn drop(&mut self) {
        *self.0.query_id.lock().unwrap() = None;
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct JsonCompactReply {
    meta: Vec<MetaCol>,
    data: Vec<Vec<Json>>,
    rows_before_limit_at_least: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct MetaCol {
    name: String,
    #[serde(rename = "type")]
    type_name: String,
}

pub struct ClickHouse {
    agent: Agent,
    creds: Arc<Credentials>,
    label: String,
    pins: Vec<Pin>,
    running: Arc<Running>,
    write_enabled: bool,
}

impl ClickHouse {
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
        let pins = pins
            .iter()
            .map(|p| match p.split_once('.') {
                Some((db, tbl)) => Pin {
                    database: db.to_string(),
                    table: Some(tbl.to_string()),
                },
                None => Pin {
                    database: p.clone(),
                    table: None,
                },
            })
            .collect();
        ClickHouse {
            agent,
            creds: Arc::new(creds),
            label,
            pins,
            running: Arc::new(Running::default()),
            write_enabled: false,
        }
    }

    pub fn with_write_enabled(mut self, enabled: bool) -> Self {
        self.write_enabled = enabled;
        self
    }

    fn execute(&self, sql: &str, limits: &Limits, read_only: bool) -> Result<ResultSet> {
        self.running.cancel_requested.store(false, Ordering::SeqCst);
        let qid = format!(
            "gridpnt-{}-{}",
            std::process::id(),
            NEXT_QUERY_SEQ.fetch_add(1, Ordering::SeqCst)
        );
        *self.running.query_id.lock().unwrap() = Some(qid.clone());
        let _active = ActiveQuery(&self.running);

        let timeout_secs = limits.timeout.as_secs().max(1);
        let max_rows = limits.row_cap.saturating_add(1);

        let result = if read_only {
            match self.send_query(sql, &qid, limits.timeout, true, Some((timeout_secs, max_rows))) {
                // ClickHouse user profiles locked to `readonly=1` refuse setting
                // changes with exception code 164 ("Cannot modify '<setting>'
                // setting in readonly mode"). Only retry on setting-modification
                // refusals — NEVER when ClickHouse refused a write/DDL query!
                Err(ref err)
                    if err.starts_with("[ClickHouse 164]")
                        && err.contains("Cannot modify")
                        && !self.running.cancel_requested.load(Ordering::SeqCst) =>
                {
                    let qid2 = format!(
                        "gridpnt-{}-{}",
                        std::process::id(),
                        NEXT_QUERY_SEQ.fetch_add(1, Ordering::SeqCst)
                    );
                    *self.running.query_id.lock().unwrap() = Some(qid2.clone());
                    self.send_query(sql, &qid2, limits.timeout, false, None)
                }
                other => other,
            }
        } else {
            self.send_query(sql, &qid, limits.timeout, false, Some((timeout_secs, max_rows)))
        };

        let body = match result {
            Ok(b) => b,
            Err(err) => {
                if self.running.cancel_requested.load(Ordering::SeqCst) || err.starts_with("[ClickHouse 394]") {
                    return Err("cancelled".into());
                }
                if err.starts_with("[ClickHouse 159]") || err.starts_with("timed out after ") {
                    let kill_id = self.running.query_id.lock().unwrap().clone();
                    if let Some(id) = kill_id {
                        kill_on_server(&self.agent, &self.creds, &id);
                    }
                    return Err(format!("timed out after {} s", limits.timeout.as_secs()));
                }
                return Err(err);
            }
        };

        if self.running.cancel_requested.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }

        decode_json_compact(&body, limits.row_cap)
    }

    fn send_query(
        &self,
        sql: &str,
        query_id: &str,
        http_timeout: Duration,
        set_readonly_2: bool,
        server_limits: Option<(u64, usize)>,
    ) -> Result<String> {
        let mut req = self
            .agent
            .post(&format!("{}/", self.creds.base_url))
            .config()
            .timeout_global(Some(http_timeout))
            .build()
            .header("X-ClickHouse-User", &self.creds.user)
            .header("Accept-Encoding", "gzip")
            .content_type("text/plain; charset=utf-8")
            .query("query_id", query_id)
            .query("default_format", "JSONCompact");

        if let Some(pw) = &self.creds.password {
            req = req.header("X-ClickHouse-Key", pw);
        }
        if let Some(db) = &self.creds.database {
            req = req.query("database", db);
        }
        if set_readonly_2 {
            req = req.query("readonly", "2");
        }
        if let Some((timeout_secs, max_rows)) = server_limits {
            req = req
                .query("max_execution_time", timeout_secs.to_string())
                .query("timeout_overflow_mode", "throw")
                .query("max_result_rows", max_rows.to_string())
                .query("result_overflow_mode", "break")
                .query("output_format_json_quote_64bit_integers", "1")
                .query("output_format_json_quote_decimals", "1")
                .query("output_format_json_quote_denormals", "1");
        }

        let mut resp = req.send(sql).map_err(|e| {
            let msg = e.to_string();
            if msg.to_ascii_lowercase().contains("timeout") {
                format!("timed out after {} s", http_timeout.as_secs())
            } else {
                format!("cannot reach ClickHouse at {}: {e}", self.creds.base_url)
            }
        })?;

        let status = resp.status().as_u16();
        let header_code = resp
            .headers()
            .get("x-clickhouse-exception-code")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let text = resp
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_string()
            .map_err(|e| format!("could not read reply from ClickHouse: {e}"))?;

        if !(200..300).contains(&status) {
            return Err(format_error(status, header_code.as_deref(), &text));
        }
        Ok(text)
    }

    fn run_metadata(&self, sql: &str) -> Result<ResultSet> {
        let limits = Limits {
            row_cap: METADATA_ROW_CAP,
            timeout: METADATA_TIMEOUT,
        };
        self.execute(sql, &limits, true)
    }

    fn databases(&self) -> Result<Vec<CatalogNode>> {
        if !self.pins.is_empty() {
            let mut names: Vec<&str> = self.pins.iter().map(|p| p.database.as_str()).collect();
            names.sort_unstable();
            names.dedup();
            return Ok(names
                .into_iter()
                .map(|name| CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Catalog,
                    detail: String::new(),
                    has_children: true,
                })
                .collect());
        }
        let rs = self.run_metadata(
            "SELECT name, comment FROM system.databases \
             WHERE name NOT IN ('INFORMATION_SCHEMA', 'information_schema') \
             ORDER BY name",
        )?;
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, 0)?.to_string();
                let detail = cell_str(row, 1).unwrap_or("").to_string();
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Catalog,
                    detail,
                    has_children: true,
                })
            })
            .collect())
    }

    fn relations(&self, database: &str) -> Result<Vec<CatalogNode>> {
        let pinned_tables: Option<Vec<&str>> = if !self.pins.is_empty() {
            let pinned_whole = self.pins.iter().any(|p| p.database == database && p.table.is_none());
            if pinned_whole {
                None
            } else {
                let mut names: Vec<&str> = self
                    .pins
                    .iter()
                    .filter(|p| p.database == database)
                    .filter_map(|p| p.table.as_deref())
                    .collect();
                names.sort_unstable();
                names.dedup();
                Some(names)
            }
        } else {
            None
        };

        let db_lit = escape_literal(database);
        let rs = self.run_metadata(&format!(
            "SELECT name, engine, comment FROM system.tables \
             WHERE database = '{db_lit}' ORDER BY name"
        ))?;
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, 0)?;
                if let Some(allowed) = &pinned_tables
                    && !allowed.contains(&name)
                {
                    return None;
                }
                let engine = cell_str(row, 1).unwrap_or("");
                let kind = if engine.ends_with("View") {
                    NodeKind::View
                } else {
                    NodeKind::Table
                };
                let detail = cell_str(row, 2).unwrap_or("").to_string();
                Some(CatalogNode {
                    name: name.to_string(),
                    kind,
                    detail,
                    has_children: true,
                })
            })
            .collect())
    }

    fn columns(&self, database: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let db_lit = escape_literal(database);
        let tbl_lit = escape_literal(table);
        // With each column's comment (CAT-001); a server without the
        // `comment` column gets the same list without it.
        let query = |comment: &str| {
            format!(
                "SELECT name, type, is_in_primary_key{comment} FROM system.columns \
                 WHERE database = '{db_lit}' AND table = '{tbl_lit}' ORDER BY position"
            )
        };
        let rs = match self.run_metadata(&query(", comment")) {
            Ok(rs) => rs,
            Err(_) => self.run_metadata(&query(""))?,
        };
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, 0)?.to_string();
                let ty = cell_str(row, 1).unwrap_or("");
                let is_pk = matches!(row.get(2), Some(Value::Integer(1)))
                    || cell_str(row, 2).is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                let nullable = ty.starts_with("Nullable(");
                let mut detail = ty.to_string();
                if is_pk {
                    detail.push_str(" pk");
                }
                if !nullable {
                    detail.push_str(" not null");
                }
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail: super::with_comment(detail, cell_str(row, 3)),
                    has_children: false,
                })
            })
            .collect())
    }
}

impl Backend for ClickHouse {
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
            [database] => self.relations(database),
            [database, table] => self.columns(database, table),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        format!("`{}`", name.replace('`', "``"))
    }

    fn is_comparable_type(&self, col_detail: &str) -> bool {
        if !crate::profile::is_comparable_type(col_detail) {
            return false;
        }
        let type_part = col_detail.split(" fk -> ").next().unwrap_or(col_detail);
        !type_part
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| {
                word.eq_ignore_ascii_case("array")
                    || word.eq_ignore_ascii_case("tuple")
                    || word.eq_ignore_ascii_case("nested")
                    || word.eq_ignore_ascii_case("object")
                    || word.eq_ignore_ascii_case("dynamic")
                    || word.eq_ignore_ascii_case("point")
                    || word.eq_ignore_ascii_case("ring")
                    || word.eq_ignore_ascii_case("polygon")
                    || word.eq_ignore_ascii_case("multipolygon")
            })
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [database, table] => Some(format!("{}.{}", self.quote_ident(database), self.quote_ident(table))),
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
        let agent = self.agent.clone();
        let creds = Arc::clone(&self.creds);
        let running = Arc::clone(&self.running);
        Box::new(move || {
            running.cancel_requested.store(true, Ordering::SeqCst);
            let qid = running.query_id.lock().unwrap().clone();
            if let Some(qid) = qid {
                kill_on_server(&agent, &creds, &qid);
            }
        })
    }
}

fn kill_on_server(agent: &Agent, creds: &Credentials, query_id: &str) {
    let kill_sql = format!("KILL QUERY WHERE query_id = '{}' ASYNC", escape_literal(query_id));
    let mut req = agent
        .post(&format!("{}/", creds.base_url))
        .config()
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .header("X-ClickHouse-User", &creds.user)
        .content_type("text/plain; charset=utf-8");
    if let Some(pw) = &creds.password {
        req = req.header("X-ClickHouse-Key", pw);
    }
    let _ = req.send(&kill_sql);
}

// ---------------------------------------------------------------------------
// JSONCompact Decoding & Helpers
// ---------------------------------------------------------------------------

pub fn decode_json_compact(body: &str, row_cap: usize) -> Result<ResultSet> {
    if body.trim().is_empty() {
        return Ok(ResultSet::default());
    }
    let parsed: JsonCompactReply =
        serde_json::from_str(body).map_err(|e| format!("unexpected JSONCompact reply from ClickHouse: {e}"))?;

    let columns: Vec<String> = parsed.meta.iter().map(|m| m.name.clone()).collect();
    let column_types: Vec<String> = parsed.meta.iter().map(|m| m.type_name.clone()).collect();
    let col_count = columns.len();

    let mut rows = Vec::with_capacity(parsed.data.len().min(row_cap));
    let mut bytes_kept = 0usize;
    let mut truncated = false;

    for raw_row in parsed.data {
        let mut decoded = Vec::with_capacity(col_count.max(raw_row.len()));
        let mut row_bytes = 0usize;
        for (i, cell) in raw_row.into_iter().enumerate() {
            let ty = column_types.get(i).map(String::as_str).unwrap_or("");
            let val = decode_cell(cell, ty);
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

    if !truncated
        && let Some(before) = parsed.rows_before_limit_at_least
        && before > row_cap as u64
    {
        truncated = true;
    }

    Ok(ResultSet {
        columns,
        column_types,
        rows,
        truncated,
    })
}

fn decode_cell(cell: Json, declared_type: &str) -> Value {
    if cell.is_null() {
        return Value::Null;
    }
    let base = unwrap_ch_type(declared_type);
    if is_ch_integer(base) {
        return match &cell {
            Json::Number(n) => n
                .as_i64()
                .map(Value::Integer)
                .unwrap_or_else(|| Value::Decimal(n.to_string())),
            Json::String(s) => s
                .parse::<i64>()
                .map(Value::Integer)
                .unwrap_or_else(|_| Value::Decimal(s.clone())),
            _ => Value::Text(cell.to_string()),
        };
    }
    if base.starts_with("Decimal") {
        return match cell {
            Json::String(s) => Value::Decimal(s),
            Json::Number(n) => Value::Decimal(n.to_string()),
            other => Value::Text(other.to_string()),
        };
    }
    if matches!(base, "Float32" | "Float64" | "BFloat16") {
        return match &cell {
            Json::Number(n) => n.as_f64().map(Value::Real).unwrap_or(Value::Text(n.to_string())),
            Json::String(s) => match s.as_str() {
                "nan" | "NaN" | "-nan" | "-NaN" => Value::Real(f64::NAN),
                "inf" | "Inf" | "+inf" | "Infinity" => Value::Real(f64::INFINITY),
                "-inf" | "-Inf" | "-Infinity" => Value::Real(f64::NEG_INFINITY),
                _ => s
                    .parse::<f64>()
                    .map(Value::Real)
                    .unwrap_or_else(|_| Value::Text(s.clone())),
            },
            _ => Value::Text(cell.to_string()),
        };
    }
    if base == "Bool" {
        return match cell {
            Json::Bool(b) => Value::Text(if b { "true" } else { "false" }.into()),
            Json::Number(n) => Value::Text(if n.as_i64() == Some(0) { "false" } else { "true" }.into()),
            Json::String(s) => Value::Text(s),
            other => Value::Text(other.to_string()),
        };
    }
    match cell {
        Json::String(s) => Value::Text(s),
        Json::Bool(b) => Value::Text(if b { "true" } else { "false" }.into()),
        Json::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Integer(i)
            } else if let Some(f) = n.as_f64() {
                Value::Real(f)
            } else {
                Value::Decimal(n.to_string())
            }
        }
        other => Value::Text(other.to_string()),
    }
}

fn unwrap_ch_type(mut ty: &str) -> &str {
    loop {
        if let Some(inner) = ty.strip_prefix("Nullable(").and_then(|s| s.strip_suffix(')')) {
            ty = inner;
        } else if let Some(inner) = ty.strip_prefix("LowCardinality(").and_then(|s| s.strip_suffix(')')) {
            ty = inner;
        } else {
            return ty;
        }
    }
}

fn is_ch_integer(base: &str) -> bool {
    matches!(
        base,
        "Int8"
            | "Int16"
            | "Int32"
            | "Int64"
            | "Int128"
            | "Int256"
            | "UInt8"
            | "UInt16"
            | "UInt32"
            | "UInt64"
            | "UInt128"
            | "UInt256"
    )
}

fn value_bytes(v: &Value) -> usize {
    match v {
        Value::Null => 4,
        Value::Integer(_) | Value::Real(_) => 16,
        Value::Decimal(s) | Value::Text(s) => s.len(),
        Value::Blob(_) => 16,
    }
}

pub fn normalise_endpoint(host: &str, port: Option<u16>, sslmode: Option<SslMode>) -> Result<String> {
    let trimmed = host.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("ClickHouse host cannot be empty".into());
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let url = append_port_if_missing("https", rest, port);
        return Ok(url);
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let host_only = host_part(rest);
        let allow_plain = is_loopback(host_only) || matches!(sslmode, Some(SslMode::Disable));
        if !allow_plain {
            return Err(format!(
                "refusing plain HTTP to non-local ClickHouse host `{host_only}` (use `https://` or explicitly set `sslmode = disable`)"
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
    let default_port = port.or(Some(if use_http { 8123 } else { 8443 }));
    Ok(append_port_if_missing(scheme, trimmed, default_port))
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

fn format_error(status: u16, header_code: Option<&str>, body: &str) -> String {
    let code = header_code.map(str::to_string).or_else(|| extract_code_from_body(body));
    let trimmed = body.trim();
    match code {
        Some(c) => {
            if trimmed.is_empty() {
                format!("[ClickHouse {c}] HTTP {status}")
            } else {
                format!("[ClickHouse {c}] {trimmed}")
            }
        }
        None => {
            if trimmed.is_empty() {
                format!("ClickHouse returned HTTP {status}")
            } else {
                format!("ClickHouse returned HTTP {status}: {trimmed}")
            }
        }
    }
}

fn extract_code_from_body(body: &str) -> Option<String> {
    let rest = body.trim_start().strip_prefix("Code: ")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    (!digits.is_empty()).then_some(digits)
}

fn escape_literal(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\'', "\\'")
}

fn cell_str(row: &[Value], idx: usize) -> Option<&str> {
    match row.get(idx)? {
        Value::Text(s) => Some(s.as_str()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_clickhouse_endpoints_and_blocks_remote_http() {
        assert_eq!(
            normalise_endpoint("127.0.0.1", None, None).unwrap(),
            "http://127.0.0.1:8123"
        );
        assert_eq!(
            normalise_endpoint("abc.clickhouse.cloud", None, None).unwrap(),
            "https://abc.clickhouse.cloud:8443"
        );
        assert_eq!(
            normalise_endpoint("https://abc.clickhouse.cloud:8443/", None, None).unwrap(),
            "https://abc.clickhouse.cloud:8443"
        );
        assert!(normalise_endpoint("http://remote.example.com:8123", None, None).is_err());
        assert_eq!(
            normalise_endpoint("http://remote.example.com:8123", None, Some(SslMode::Disable)).unwrap(),
            "http://remote.example.com:8123"
        );
    }

    #[test]
    fn decodes_clickhouse_json_compact_types() {
        let body = r#"{
            "meta": [
                {"name": "i", "type": "Int64"},
                {"name": "u64", "type": "UInt64"},
                {"name": "d", "type": "Nullable(Decimal(18, 4))"},
                {"name": "f", "type": "Float64"},
                {"name": "b", "type": "Bool"},
                {"name": "s", "type": "LowCardinality(Nullable(String))"},
                {"name": "a", "type": "Array(Int32)"}
            ],
            "data": [
                ["42", "18446744073709551615", "19.9500", "nan", true, null, [1, 2]]
            ]
        }"#;
        let rs = decode_json_compact(body, 100).unwrap();
        assert_eq!(rs.rows.len(), 1);
        assert_eq!(rs.rows[0][0], Value::Integer(42));
        assert_eq!(rs.rows[0][1], Value::Decimal("18446744073709551615".into()));
        assert_eq!(rs.rows[0][2], Value::Decimal("19.9500".into()));
        assert!(matches!(rs.rows[0][3], Value::Real(x) if x.is_nan()));
        assert_eq!(rs.rows[0][4], Value::Text("true".into()));
        assert_eq!(rs.rows[0][5], Value::Null);
        assert_eq!(rs.rows[0][6], Value::Text("[1,2]".into()));
    }
}
