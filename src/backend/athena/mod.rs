//! Amazon Athena backend over blocking AWS SigV4 HTTPS JSON-RPC (`AmazonAthena.*`).
//! (DB-014, D-032)
//!
//! Safety & cost guarantees:
//! - Catalog browsing (`ListDataCatalogs`, `ListDatabases`, `ListTableMetadata`,
//!   `GetTableMetadata`) uses Athena's metadata API at zero query cost. (SAFE-008)
//! - Supports Athena `workgroup` (which enforces server-side bytes-scanned
//!   cutoffs and S3 result locations) and optional `output_location`.
//! - Every query is signed with pure-Rust AWS SigV4 (`cloud_auth`, zero extra
//!   crates) borrowing credentials from env vars, `~/.aws/credentials`, or
//!   `aws configure export-credentials` (SSO / assume-role). (SAFE-009)
//! - Cancelling (`Ctrl-c` / quit) or timing out immediately calls
//!   `AmazonAthena.StopQueryExecution` on the server. (SAFE-005)
//! - Errors carry a fixed `[Athena <code>]` prefix so MCP privacy mode classifies
//!   without exposing cell values.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value as Json, json};
use ureq::Agent;

use super::cloud_auth::{AwsCredentials, resolve_aws_from_system, sign_aws_v4};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value, billing};
use crate::config;

/// Upper bound on pages fetched for metadata or query results.
const MAX_PAGES: usize = 500;
/// Cap in-memory cell bytes kept from Athena results (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// Largest HTTP response body read from Athena (64 MiB).
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Credentials {
    pub base_url: String,
    pub host_header: String,
    pub region: String,
    pub aws: AwsCredentials,
    pub catalog: Option<String>,
    pub database: Option<String>,
    pub workgroup: Option<String>,
    pub output_location: Option<String>,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Athena) -> Result<Self> {
        let (aws, region) = resolve_aws_from_system(cfg.profile.as_deref(), cfg.region.as_deref())?;
        let base_url = match &cfg.host {
            Some(h) => normalise_endpoint(h)?,
            None => format!("https://athena.{region}.amazonaws.com"),
        };
        let host_header = extract_host_header(&base_url);
        Ok(Credentials {
            tls: cfg.tls.clone(),
            base_url,
            host_header,
            region,
            aws,
            catalog: cfg.catalog.clone(),
            database: cfg.database.clone(),
            workgroup: cfg.workgroup.clone(),
            output_location: cfg.output_location.clone(),
        })
    }
}

struct Pin {
    catalog: String,
    database: Option<String>,
}

#[derive(Default)]
struct Running {
    execution_id: Mutex<Option<String>>,
    cancel_requested: AtomicBool,
}

struct ActiveExecution<'a>(&'a Running);

impl Drop for ActiveExecution<'_> {
    fn drop(&mut self) {
        *self.0.execution_id.lock().unwrap() = None;
    }
}

// --- Amazon Athena JSON-RPC 1.1 response shapes ----------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct ListDataCatalogsReply {
    #[serde(rename = "DataCatalogsSummary")]
    catalogs: Vec<CatalogSummary>,
    #[serde(rename = "NextToken")]
    next_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CatalogSummary {
    #[serde(rename = "CatalogName")]
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ListDatabasesReply {
    #[serde(rename = "DatabaseList")]
    databases: Vec<DatabaseInfo>,
    #[serde(rename = "NextToken")]
    next_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DatabaseInfo {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Description")]
    description: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ListTableMetadataReply {
    #[serde(rename = "TableMetadataList")]
    tables: Vec<TableMetadata>,
    #[serde(rename = "NextToken")]
    next_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GetTableMetadataReply {
    #[serde(rename = "TableMetadata")]
    table: TableMetadata,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TableMetadata {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "TableType")]
    table_type: Option<String>,
    #[serde(rename = "Columns")]
    columns: Vec<ColumnMeta>,
    #[serde(rename = "PartitionKeys")]
    partition_keys: Vec<ColumnMeta>,
    #[serde(rename = "Parameters")]
    parameters: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ColumnMeta {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Type")]
    col_type: String,
    #[serde(rename = "Comment")]
    comment: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StartQueryReply {
    #[serde(rename = "QueryExecutionId")]
    execution_id: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GetQueryExecutionReply {
    #[serde(rename = "QueryExecution")]
    execution: QueryExecution,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct QueryExecution {
    #[serde(rename = "Status")]
    status: ExecutionStatus,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ExecutionStatus {
    #[serde(rename = "State")]
    state: String,
    #[serde(rename = "StateChangeReason")]
    reason: Option<String>,
    #[serde(rename = "AthenaError")]
    athena_error: Option<AthenaError>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AthenaError {
    #[serde(rename = "ErrorType")]
    error_type: Option<i64>,
    #[serde(rename = "ErrorMessage")]
    error_message: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GetQueryResultsReply {
    #[serde(rename = "ResultSet")]
    result_set: AthenaResultSet,
    #[serde(rename = "NextToken")]
    next_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AthenaResultSet {
    #[serde(rename = "Rows")]
    rows: Vec<AthenaRow>,
    #[serde(rename = "ResultSetMetadata")]
    metadata: AthenaResultMeta,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AthenaResultMeta {
    #[serde(rename = "ColumnInfo")]
    columns: Vec<AthenaColInfo>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AthenaColInfo {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Type")]
    col_type: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AthenaRow {
    #[serde(rename = "Data")]
    data: Vec<AthenaDatum>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AthenaDatum {
    #[serde(rename = "VarCharValue")]
    value: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AwsErrorEnvelope {
    #[serde(rename = "__type")]
    err_type: String,
    message: String,
    #[serde(rename = "Message")]
    cap_message: String,
}

// ---------------------------------------------------------------------------

pub struct Athena {
    agent: Agent,
    creds: Arc<Credentials>,
    label: String,
    pins: Vec<Pin>,
    running: Arc<Running>,
    write_enabled: bool,
}

impl Athena {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        let agent = crate::backend::tls::http::agent(
            Agent::config_builder()
                // The proxy the definition names, never one an allowed
                // connection's environment would choose (IFACE-023).
                .proxy(crate::backend::proxy::for_agent())
                .timeout_global(Some(Duration::from_secs(60)))
                .http_status_as_error(false)
                .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION"))),
            false,
            &creds.tls,
        );
        let pins = pins
            .iter()
            .map(|p| match p.split_once('.') {
                Some((cat, db)) => Pin {
                    catalog: cat.to_string(),
                    database: Some(db.to_string()),
                },
                None => Pin {
                    catalog: p.clone(),
                    database: None,
                },
            })
            .collect();
        Athena {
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

    fn rpc<T: DeserializeOwned>(&self, action: &str, body: &Json) -> Result<T> {
        rpc_call(&self.agent, &self.creds, action, body)
    }

    fn execute(&self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        self.running.cancel_requested.store(false, Ordering::SeqCst);
        *self.running.execution_id.lock().unwrap() = None;
        let _active = ActiveExecution(&self.running);

        let started = Instant::now();
        let mut req_body = Map::new();
        req_body.insert("QueryString".into(), Json::String(sql.to_string()));
        if self.creds.catalog.is_some() || self.creds.database.is_some() {
            let mut ctx = Map::new();
            if let Some(c) = &self.creds.catalog {
                ctx.insert("Catalog".into(), Json::String(c.clone()));
            }
            if let Some(d) = &self.creds.database {
                ctx.insert("Database".into(), Json::String(d.clone()));
            }
            req_body.insert("QueryExecutionContext".into(), Json::Object(ctx));
        }
        if let Some(wg) = &self.creds.workgroup {
            req_body.insert("WorkGroup".into(), Json::String(wg.clone()));
        }
        if let Some(out) = &self.creds.output_location {
            req_body.insert("ResultConfiguration".into(), json!({ "OutputLocation": out }));
        }

        let start: StartQueryReply = self
            .rpc("StartQueryExecution", &Json::Object(req_body))
            .map_err(|e| self.map_cancel_err(e))?;
        let exec_id = start.execution_id;
        if exec_id.is_empty() {
            return Err("Athena did not return a QueryExecutionId".into());
        }
        *self.running.execution_id.lock().unwrap() = Some(exec_id.clone());

        if self.running.cancel_requested.load(Ordering::SeqCst) {
            stop_on_server(&self.agent, &self.creds, &exec_id);
            return Err("cancelled".into());
        }

        // Poll GetQueryExecution until SUCCEEDED / FAILED / CANCELLED.
        let mut poll_ms = 100u64;
        loop {
            if self.running.cancel_requested.load(Ordering::SeqCst) {
                stop_on_server(&self.agent, &self.creds, &exec_id);
                return Err("cancelled".into());
            }
            let Some(remaining) = limits.timeout.checked_sub(started.elapsed()) else {
                stop_on_server(&self.agent, &self.creds, &exec_id);
                return Err(format!("timed out after {} s", limits.timeout.as_secs()));
            };

            let status_reply: GetQueryExecutionReply = self
                .rpc("GetQueryExecution", &json!({ "QueryExecutionId": exec_id }))
                .map_err(|e| self.map_cancel_err(e))?;
            let st = status_reply.execution.status;
            match st.state.as_str() {
                "SUCCEEDED" => break,
                "CANCELLED" => return Err("cancelled".into()),
                "FAILED" => {
                    let msg = st
                        .athena_error
                        .as_ref()
                        .and_then(|e| e.error_message.as_deref())
                        .or(st.reason.as_deref())
                        .unwrap_or("query failed");
                    let code = classify_athena_failure(st.athena_error.as_ref().and_then(|e| e.error_type), msg);
                    return Err(format!("[Athena {code}] {msg}"));
                }
                _ => {
                    if sleep_interruptible(
                        Duration::from_millis(poll_ms).min(remaining),
                        &self.running.cancel_requested,
                    ) {
                        stop_on_server(&self.agent, &self.creds, &exec_id);
                        return Err("cancelled".into());
                    }
                    poll_ms = (poll_ms + 100).min(500);
                }
            }
        }

        // Paginate GetQueryResults up to row_cap and 16 MiB.
        let mut columns = Vec::new();
        let mut column_types = Vec::new();
        let mut rows = Vec::new();
        let mut bytes_kept = 0usize;
        let mut truncated = false;
        let mut next_token: Option<String> = None;

        for page_idx in 0..MAX_PAGES {
            if self.running.cancel_requested.load(Ordering::SeqCst) {
                return Err("cancelled".into());
            }
            if started.elapsed() >= limits.timeout {
                return Err(format!("timed out after {} s", limits.timeout.as_secs()));
            }
            let mut body = Map::new();
            body.insert("QueryExecutionId".into(), Json::String(exec_id.clone()));
            body.insert("MaxResults".into(), json!(1000));
            if let Some(ref tok) = next_token {
                body.insert("NextToken".into(), Json::String(tok.clone()));
            }
            let page: GetQueryResultsReply = self
                .rpc("GetQueryResults", &Json::Object(body))
                .map_err(|e| self.map_cancel_err(e))?;

            if page_idx == 0 {
                columns = page
                    .result_set
                    .metadata
                    .columns
                    .iter()
                    .map(|c| c.name.clone())
                    .collect();
                column_types = page
                    .result_set
                    .metadata
                    .columns
                    .iter()
                    .map(|c| c.col_type.clone())
                    .collect();
            }

            let mut page_rows = page.result_set.rows.into_iter().peekable();
            // Athena returns the header labels as row 0 of page 0 on SELECT queries.
            if page_idx == 0 && !columns.is_empty() && page_rows.peek().is_some_and(|r| is_header_row(r, &columns)) {
                page_rows.next();
            }

            let mut hit_cap = false;
            for raw_row in page_rows {
                let mut decoded = Vec::with_capacity(columns.len().max(raw_row.data.len()));
                let mut row_bytes = 0usize;
                for (i, datum) in raw_row.data.into_iter().enumerate() {
                    let ty = column_types.get(i).map(String::as_str).unwrap_or("");
                    let val = decode_athena_cell(datum.value, ty);
                    row_bytes += value_bytes(&val);
                    decoded.push(val);
                }
                if decoded.len() < columns.len() {
                    decoded.resize(columns.len(), Value::Null);
                }
                if rows.len() >= limits.row_cap || (bytes_kept + row_bytes > RESULT_BYTE_LIMIT && !rows.is_empty()) {
                    truncated = true;
                    hit_cap = true;
                    break;
                }
                bytes_kept += row_bytes;
                rows.push(decoded);
            }

            next_token = page.next_token.filter(|t| !t.is_empty());
            if hit_cap {
                break;
            }
            if next_token.is_none() {
                break;
            }
            if rows.len() >= limits.row_cap {
                truncated = true;
                break;
            }
            if page_idx + 1 == MAX_PAGES {
                truncated = true;
            }
        }

        Ok(ResultSet {
            columns,
            column_types,
            rows,
            truncated,
        })
    }

    fn map_cancel_err(&self, err: String) -> String {
        if self.running.cancel_requested.load(Ordering::SeqCst) {
            "cancelled".into()
        } else {
            err
        }
    }

    fn catalogs(&self) -> Result<Vec<CatalogNode>> {
        if !self.pins.is_empty() {
            let mut names: Vec<&str> = self.pins.iter().map(|p| p.catalog.as_str()).collect();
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
        let mut nodes = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut body = Map::new();
            if let Some(ref t) = token {
                body.insert("NextToken".into(), Json::String(t.clone()));
            }
            let reply: ListDataCatalogsReply = self.rpc("ListDataCatalogs", &Json::Object(body))?;
            for c in reply.catalogs {
                if !c.name.is_empty() {
                    nodes.push(CatalogNode {
                        name: c.name,
                        kind: NodeKind::Catalog,
                        detail: String::new(),
                        has_children: true,
                    });
                }
            }
            token = reply.next_token.filter(|t| !t.is_empty());
            if token.is_none() {
                break;
            }
        }
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn databases(&self, catalog: &str) -> Result<Vec<CatalogNode>> {
        if !self.pins.is_empty() {
            let pinned_all = self.pins.iter().any(|p| p.catalog == catalog && p.database.is_none());
            if !pinned_all {
                let mut names: Vec<&str> = self
                    .pins
                    .iter()
                    .filter(|p| p.catalog == catalog)
                    .filter_map(|p| p.database.as_deref())
                    .collect();
                names.sort_unstable();
                names.dedup();
                return Ok(names
                    .into_iter()
                    .map(|name| CatalogNode {
                        name: name.to_string(),
                        kind: NodeKind::Schema,
                        detail: String::new(),
                        has_children: true,
                    })
                    .collect());
            }
        }
        let mut nodes = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut body = Map::new();
            body.insert("CatalogName".into(), Json::String(catalog.to_string()));
            if let Some(ref t) = token {
                body.insert("NextToken".into(), Json::String(t.clone()));
            }
            let reply: ListDatabasesReply = self.rpc("ListDatabases", &Json::Object(body))?;
            for d in reply.databases {
                if !d.name.is_empty() {
                    nodes.push(CatalogNode {
                        name: d.name,
                        kind: NodeKind::Schema,
                        detail: d.description.unwrap_or_default(),
                        has_children: true,
                    });
                }
            }
            token = reply.next_token.filter(|t| !t.is_empty());
            if token.is_none() {
                break;
            }
        }
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn tables(&self, catalog: &str, database: &str) -> Result<Vec<CatalogNode>> {
        let mut nodes = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut body = Map::new();
            body.insert("CatalogName".into(), Json::String(catalog.to_string()));
            body.insert("DatabaseName".into(), Json::String(database.to_string()));
            if let Some(ref t) = token {
                body.insert("NextToken".into(), Json::String(t.clone()));
            }
            let reply: ListTableMetadataReply = self.rpc("ListTableMetadata", &Json::Object(body))?;
            for t in reply.tables {
                if t.name.is_empty() {
                    continue;
                }
                let kind = if t
                    .table_type
                    .as_deref()
                    .is_some_and(|tt| tt.to_ascii_uppercase().contains("VIEW"))
                {
                    NodeKind::View
                } else {
                    NodeKind::Table
                };
                let detail = t.parameters.get("comment").cloned().unwrap_or_default();
                nodes.push(CatalogNode {
                    name: t.name,
                    kind,
                    detail,
                    has_children: true,
                });
            }
            token = reply.next_token.filter(|t| !t.is_empty());
            if token.is_none() {
                break;
            }
        }
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn columns(&self, catalog: &str, database: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let reply: GetTableMetadataReply = self.rpc(
            "GetTableMetadata",
            &json!({
                "CatalogName": catalog,
                "DatabaseName": database,
                "TableName": table
            }),
        )?;
        let mut cols = Vec::with_capacity(reply.table.columns.len() + reply.table.partition_keys.len());
        for c in reply.table.columns {
            let mut detail = c.col_type;
            if let Some(comment) = c.comment.filter(|s| !s.is_empty()) {
                detail.push_str(" -- ");
                detail.push_str(&comment);
            }
            cols.push(CatalogNode {
                name: c.name,
                kind: NodeKind::Column,
                detail,
                has_children: false,
            });
        }
        for pk in reply.table.partition_keys {
            cols.push(CatalogNode {
                name: pk.name,
                kind: NodeKind::Column,
                detail: format!("{} partition", pk.col_type),
                has_children: false,
            });
        }
        Ok(cols)
    }
}

impl Backend for Athena {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        Some(billing::Cost::Billed(billing::ATHENA))
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.catalogs(),
            [catalog] => self.databases(catalog),
            [catalog, database] => self.tables(catalog, database),
            [catalog, database, table] => self.columns(catalog, database, table),
            _ => Ok(Vec::new()),
        }
    }

    fn is_comparable_type(&self, col_detail: &str) -> bool {
        if !crate::profile::is_comparable_type(col_detail) {
            return false;
        }
        let type_part = col_detail.split(" -- ").next().unwrap_or(col_detail);
        !type_part
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| {
                word.eq_ignore_ascii_case("array")
                    || word.eq_ignore_ascii_case("struct")
                    || word.eq_ignore_ascii_case("row")
            })
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [catalog, database, table] => Some(format!("{}.{}.{}", quote(catalog), quote(database), quote(table))),
            _ => None,
        }
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        self.execute(sql, limits)
    }

    fn execute_write(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        if !self.write_enabled {
            return Err("refused (read-only): writes are not enabled on this connection".into());
        }
        self.execute(sql, limits)
    }

    fn canceller(&self) -> Cancel {
        let agent = self.agent.clone();
        let creds = Arc::clone(&self.creds);
        let running = Arc::clone(&self.running);
        Box::new(move || {
            running.cancel_requested.store(true, Ordering::SeqCst);
            let id = running.execution_id.lock().unwrap().clone();
            if let Some(id) = id {
                stop_on_server(&agent, &creds, &id);
            }
        })
    }
}

// ---------------------------------------------------------------------------
// SigV4 Transport, Decoding & Helpers
// ---------------------------------------------------------------------------

fn rpc_call<T: DeserializeOwned>(agent: &Agent, creds: &Credentials, action: &str, body: &Json) -> Result<T> {
    let payload = body.to_string();
    let target = format!("AmazonAthena.{action}");
    let content_type = "application/x-amz-json-1.1";
    let sig = sign_aws_v4(
        &creds.aws,
        &creds.region,
        "athena",
        "POST",
        "/",
        &[],
        &[
            ("content-type", content_type),
            ("host", &creds.host_header),
            ("x-amz-target", &target),
        ],
        payload.as_bytes(),
    )?;

    let mut req = agent
        .post(&format!("{}/", creds.base_url))
        .header("Host", &creds.host_header)
        .header("Content-Type", content_type)
        .header("X-Amz-Target", &target)
        .header("X-Amz-Date", &sig.amz_date)
        .header("X-Amz-Content-Sha256", &sig.content_sha256)
        .header("Authorization", &sig.authorization);
    if let Some(tok) = &sig.session_token {
        req = req.header("X-Amz-Security-Token", tok);
    }

    let mut resp = req
        .send(&payload)
        .map_err(|e| format!("cannot reach Amazon Athena at {}: {e}", creds.base_url))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .with_config()
        .limit(MAX_BODY_BYTES)
        .read_to_string()
        .map_err(|e| format!("could not read reply from Amazon Athena: {e}"))?;

    if !(200..300).contains(&status) {
        return Err(format_aws_error(status, &text));
    }
    let clean = if text.trim().is_empty() { "{}" } else { &text };
    serde_json::from_str(clean).map_err(|e| format!("unexpected reply from Amazon Athena: {e}"))
}

fn stop_on_server(agent: &Agent, creds: &Credentials, execution_id: &str) {
    let _: Result<Json> = rpc_call(
        agent,
        creds,
        "StopQueryExecution",
        &json!({ "QueryExecutionId": execution_id }),
    );
}

fn is_header_row(row: &AthenaRow, columns: &[String]) -> bool {
    row.data.len() == columns.len()
        && row
            .data
            .iter()
            .zip(columns)
            .all(|(datum, col)| datum.value.as_deref() == Some(col.as_str()))
}

fn decode_athena_cell(raw: Option<String>, col_type: &str) -> Value {
    let Some(text) = raw else { return Value::Null };
    let base = col_type
        .split('(')
        .next()
        .unwrap_or(col_type)
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "bigint" | "integer" | "int" | "smallint" | "tinyint" => {
            text.parse::<i64>().map(Value::Integer).unwrap_or(Value::Decimal(text))
        }
        "decimal" => Value::Decimal(text),
        "double" | "float" | "real" => match text.as_str() {
            "NaN" | "nan" => Value::Real(f64::NAN),
            "Infinity" | "+Infinity" | "inf" => Value::Real(f64::INFINITY),
            "-Infinity" | "-inf" => Value::Real(f64::NEG_INFINITY),
            _ => text.parse::<f64>().map(Value::Real).unwrap_or(Value::Text(text)),
        },
        "boolean" => Value::Text(text.to_ascii_lowercase()),
        "varbinary" | "binary" => {
            let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            if !compact.is_empty() && compact.bytes().all(|b| b.is_ascii_hexdigit()) && compact.len().is_multiple_of(2)
            {
                Value::Text(format!("X'{}'", compact.to_ascii_uppercase()))
            } else {
                Value::Text(text)
            }
        }
        _ => Value::Text(text),
    }
}

fn classify_athena_failure(error_type: Option<i64>, message: &str) -> &'static str {
    let upper = message.to_ascii_uppercase();
    if upper.contains("TABLE_NOT_FOUND") || upper.contains("SCHEMA_NOT_FOUND") {
        "TABLE_NOT_FOUND"
    } else if upper.contains("COLUMN_NOT_FOUND") {
        "COLUMN_NOT_FOUND"
    } else if upper.contains("SYNTAX_ERROR") {
        "SYNTAX_ERROR"
    } else if upper.contains("INVALID_CAST_ARGUMENT") || upper.contains("TYPE_MISMATCH") {
        "INVALID_CAST_ARGUMENT"
    } else if upper.contains("DIVISION_BY_ZERO") {
        "DIVISION_BY_ZERO"
    } else if upper.contains("PERMISSION_DENIED") || upper.contains("ACCESS DENIED") {
        "PERMISSION_DENIED"
    } else if upper.contains("BYTES SCANNED") || upper.contains("DATA_SCANNED_LIMIT") {
        "BYTES_SCANNED_LIMIT"
    } else if matches!(error_type, Some(1000..=1999)) {
        "INVALID_QUERY"
    } else {
        "QUERY_FAILED"
    }
}

fn format_aws_error(status: u16, body: &str) -> String {
    if let Ok(env) = serde_json::from_str::<AwsErrorEnvelope>(body)
        && !env.err_type.is_empty()
    {
        let code = env.err_type.rsplit('#').next().unwrap_or(&env.err_type);
        let msg = if !env.message.trim().is_empty() {
            env.message.trim()
        } else if !env.cap_message.trim().is_empty() {
            env.cap_message.trim()
        } else {
            "no details given"
        };
        return format!("[Athena {code}] {msg}");
    }
    format!("Amazon Athena returned HTTP {status}")
}

fn normalise_endpoint(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let host = rest.split('/').next().unwrap_or(rest).split(':').next().unwrap_or(rest);
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return Err(format!("refusing plain HTTP to non-local Athena endpoint `{host}`"));
        }
        return Ok(trimmed.to_string());
    }
    if trimmed.starts_with("https://") {
        return Ok(trimmed.to_string());
    }
    Ok(format!("https://{trimmed}"))
}

fn extract_host_header(base_url: &str) -> String {
    base_url
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
        .unwrap_or(base_url)
        .to_string()
}

fn quote(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn value_bytes(v: &Value) -> usize {
    match v {
        Value::Null => 4,
        Value::Integer(_) | Value::Real(_) => 16,
        Value::Decimal(s) | Value::Text(s) => s.len(),
        Value::Blob(_) => 16,
    }
}

fn sleep_interruptible(duration: Duration, cancel: &AtomicBool) -> bool {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        if cancel.load(Ordering::SeqCst) {
            return true;
        }
        let step = end
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        thread::sleep(step);
    }
    cancel.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_athena_values_and_hex_varbinary() {
        assert_eq!(decode_athena_cell(Some("42".into()), "bigint"), Value::Integer(42));
        assert_eq!(
            decode_athena_cell(Some("19.95".into()), "decimal(10,2)"),
            Value::Decimal("19.95".into())
        );
        assert_eq!(
            decode_athena_cell(Some("de ad".into()), "varbinary"),
            Value::Text("X'DEAD'".into())
        );
        assert_eq!(decode_athena_cell(None, "varchar"), Value::Null);
    }
}
