//! Amazon Redshift Data API backend over blocking AWS SigV4 HTTPS JSON-RPC
//! (`RedshiftData.*`). (DB-015, D-032)
//!
//! Works with both **Redshift Serverless** (`workgroup = ...`) and
//! **Redshift Provisioned** (`cluster = ...` with `db_user` or Secrets Manager
//! `secret_arn`), over pure HTTPS without requiring VPC Postgres port 5439
//! access.
//!
//! Safety & cost guarantees:
//! - Catalog browsing uses `ListSchemas`, `ListTables`, and `DescribeTable`
//!   Data API calls at zero warehouse-SQL overhead. (SAFE-008)
//! - Every request is signed with pure-Rust AWS SigV4 (`cloud_auth`, service
//!   `redshift-data`, zero extra crates) borrowing credentials from env vars,
//!   `~/.aws/credentials`, or `aws configure export-credentials` (SSO /
//!   assume-role). (SAFE-009)
//! - Cancelling (`Ctrl-c` / quit) or timing out immediately calls
//!   `RedshiftData.CancelStatement` on the server. (SAFE-005)
//! - Errors carry a fixed `[Redshift <code>]` prefix so MCP privacy mode
//!   classifies without exposing cell values.
//! - Read queries run inside `BEGIN READ ONLY` so Redshift itself refuses
//!   writes too; if the server refuses that form, reads run as before and
//!   `server_read_only_off` says why. (SAFE-004)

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
/// Cap in-memory cell bytes kept from Redshift results (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// Largest HTTP response body read from Redshift Data API (64 MiB).
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Metadata request timeout.
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct Credentials {
    pub base_url: String,
    pub host_header: String,
    pub region: String,
    pub aws: AwsCredentials,
    pub database: String,
    pub workgroup: Option<String>,
    pub cluster: Option<String>,
    pub db_user: Option<String>,
    pub secret_arn: Option<String>,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Redshift) -> Result<Self> {
        let (aws, region) = resolve_aws_from_system(cfg.profile.as_deref(), cfg.region.as_deref())?;
        let base_url = match &cfg.host {
            Some(h) => normalise_endpoint(h)?,
            None => default_endpoint(&region),
        };
        let host_header = extract_host_header(&base_url);
        Ok(Credentials {
            tls: cfg.tls.clone(),
            base_url,
            host_header,
            region,
            aws,
            database: cfg.database.clone(),
            workgroup: cfg.workgroup.clone(),
            cluster: cfg.cluster.clone(),
            db_user: cfg.db_user.clone(),
            secret_arn: cfg.secret_arn.clone(),
        })
    }
}

struct Pin {
    schema: String,
    table: Option<String>,
}

#[derive(Default)]
struct Running {
    statement_id: Mutex<Option<String>>,
    cancel_requested: AtomicBool,
}

struct ActiveStatement<'a>(&'a Running);

impl Drop for ActiveStatement<'_> {
    fn drop(&mut self) {
        *self.0.statement_id.lock().unwrap() = None;
    }
}

// --- Amazon Redshift Data API JSON-RPC 1.1 response shapes -----------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct ListSchemasReply {
    #[serde(rename = "Schemas")]
    schemas: Vec<String>,
    #[serde(rename = "NextToken")]
    next_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ListTablesReply {
    #[serde(rename = "Tables")]
    tables: Vec<TableMember>,
    #[serde(rename = "NextToken")]
    next_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TableMember {
    name: String,
    schema: Option<String>,
    #[serde(rename = "type")]
    table_type: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DescribeTableReply {
    #[serde(rename = "ColumnList")]
    columns: Vec<ColumnMetadata>,
    #[serde(rename = "NextToken")]
    next_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ColumnMetadata {
    name: String,
    label: Option<String>,
    #[serde(rename = "typeName")]
    type_name: String,
    nullable: i32,
    length: i32,
    precision: i32,
    scale: i32,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ExecuteStatementReply {
    #[serde(rename = "Id")]
    id: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DescribeStatementReply {
    #[serde(rename = "Status")]
    status: String,
    #[serde(rename = "Error")]
    error: Option<String>,
    #[serde(rename = "HasResultSet")]
    has_result_set: bool,
    /// One entry per statement of a `BatchExecuteStatement`; empty otherwise.
    #[serde(rename = "SubStatements")]
    sub_statements: Vec<SubStatement>,
}

impl DescribeStatementReply {
    /// The batch's statement at 1-based `position`; its Id is `<batch id>:<position>`.
    fn sub_statement(&self, position: usize) -> Option<&SubStatement> {
        let suffix = format!(":{position}");
        self.sub_statements.iter().find(|s| s.id.ends_with(&suffix))
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SubStatement {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Status")]
    status: String,
    #[serde(rename = "Error")]
    error: Option<String>,
    #[serde(rename = "HasResultSet")]
    has_result_set: bool,
}

/// How a read went when sent inside `BEGIN READ ONLY`. (SAFE-004)
enum ReadOnlyRun {
    Done(ResultSet),
    /// The server refused `BEGIN READ ONLY` itself; the reason says why.
    Refused(String),
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GetStatementResultReply {
    #[serde(rename = "ColumnMetadata")]
    columns: Vec<ColumnMetadata>,
    #[serde(rename = "Records")]
    records: Vec<Vec<Field>>,
    #[serde(rename = "NextToken")]
    next_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Field {
    #[serde(rename = "isNull")]
    is_null: Option<bool>,
    #[serde(rename = "longValue")]
    long_value: Option<i64>,
    #[serde(rename = "doubleValue")]
    double_value: Option<f64>,
    #[serde(rename = "booleanValue")]
    boolean_value: Option<bool>,
    #[serde(rename = "stringValue")]
    string_value: Option<String>,
    #[serde(rename = "blobValue")]
    blob_value: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AwsErrorEnvelope {
    #[serde(rename = "__type")]
    kind: Option<String>,
    message: Option<String>,
    #[serde(rename = "Message")]
    message_upper: Option<String>,
}

// ---------------------------------------------------------------------------

pub struct Redshift {
    agent: Agent,
    creds: Arc<Credentials>,
    label: String,
    pins: Vec<Pin>,
    running: Arc<Running>,
    write_enabled: bool,
    /// Why reads no longer run inside `BEGIN READ ONLY`, once the server
    /// refused it on this connection. (SAFE-004)
    read_only_off: Option<String>,
}

impl Redshift {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        let agent = crate::backend::tls::http::agent(
            Agent::config_builder()
                // The proxy the definition names, never one an allowed
                // connection's environment would choose (IFACE-023).
                .proxy(crate::backend::proxy::for_agent())
                .http_status_as_error(false)
                .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION"))),
            false,
            &creds.tls,
        );
        Redshift {
            agent,
            creds: Arc::new(creds),
            label,
            pins: parse_pins(pins),
            running: Arc::new(Running::default()),
            write_enabled: false,
            read_only_off: None,
        }
    }

    pub fn with_write_enabled(mut self, enabled: bool) -> Self {
        self.write_enabled = enabled;
        self
    }

    fn base_target_params(&self) -> Map<String, Json> {
        let mut body = Map::new();
        body.insert("Database".into(), json!(self.creds.database));
        if let Some(wg) = &self.creds.workgroup {
            body.insert("WorkgroupName".into(), json!(wg));
        }
        if let Some(cl) = &self.creds.cluster {
            body.insert("ClusterIdentifier".into(), json!(cl));
        }
        if let Some(user) = &self.creds.db_user {
            body.insert("DbUser".into(), json!(user));
        }
        if let Some(arn) = &self.creds.secret_arn {
            body.insert("SecretArn".into(), json!(arn));
        }
        body
    }

    fn rpc<T: DeserializeOwned>(&self, action: &str, body: &Json, timeout: Duration) -> Result<T> {
        rpc_with(&self.agent, &self.creds, action, body, timeout)
    }

    fn cancel_statement(&self, id: &str) {
        let _ = rpc_with::<Json>(
            &self.agent,
            &self.creds,
            "CancelStatement",
            &json!({ "Id": id }),
            Duration::from_secs(5),
        );
    }

    fn list_schemas(&self) -> Result<Vec<CatalogNode>> {
        if !self.pins.is_empty() {
            let mut seen = Vec::new();
            for pin in &self.pins {
                if !seen.contains(&pin.schema) {
                    seen.push(pin.schema.clone());
                }
            }
            seen.sort();
            return Ok(seen
                .into_iter()
                .map(|name| CatalogNode {
                    name,
                    kind: NodeKind::Schema,
                    detail: String::new(),
                    has_children: true,
                })
                .collect());
        }

        let mut schemas = Vec::new();
        let mut next_token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut body = self.base_target_params();
            body.insert("MaxResults".into(), json!(1000));
            if let Some(tok) = &next_token {
                body.insert("NextToken".into(), json!(tok));
            }
            let reply: ListSchemasReply = self.rpc("ListSchemas", &Json::Object(body), METADATA_TIMEOUT)?;
            for name in reply.schemas {
                if is_system_schema(&name) {
                    continue;
                }
                schemas.push(CatalogNode {
                    name,
                    kind: NodeKind::Schema,
                    detail: String::new(),
                    has_children: true,
                });
            }
            match reply.next_token.filter(|t| !t.is_empty()) {
                Some(t) => next_token = Some(t),
                None => break,
            }
        }
        schemas.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(schemas)
    }

    fn list_tables(&self, schema: &str) -> Result<Vec<CatalogNode>> {
        let mut tables = Vec::new();
        let mut next_token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut body = self.base_target_params();
            body.insert("SchemaPattern".into(), json!(schema));
            body.insert("MaxResults".into(), json!(1000));
            if let Some(tok) = &next_token {
                body.insert("NextToken".into(), json!(tok));
            }
            let reply: ListTablesReply = self.rpc("ListTables", &Json::Object(body), METADATA_TIMEOUT)?;
            for tbl in reply.tables {
                // SchemaPattern is a LIKE pattern; verify exact schema match client-side.
                if let Some(s) = &tbl.schema
                    && s != schema
                {
                    continue;
                }
                if !self.table_allowed(schema, &tbl.name) {
                    continue;
                }
                let kind = match tbl.table_type.as_deref().map(str::to_ascii_uppercase).as_deref() {
                    Some("VIEW" | "MATERIALIZED VIEW" | "LATE BINDING VIEW") => NodeKind::View,
                    _ => NodeKind::Table,
                };
                tables.push(CatalogNode {
                    name: tbl.name,
                    kind,
                    detail: String::new(),
                    has_children: true,
                });
            }
            match reply.next_token.filter(|t| !t.is_empty()) {
                Some(t) => next_token = Some(t),
                None => break,
            }
        }
        tables.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(tables)
    }

    fn describe_table(&self, schema: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let mut cols = Vec::new();
        let mut next_token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut body = self.base_target_params();
            body.insert("Schema".into(), json!(schema));
            body.insert("Table".into(), json!(table));
            body.insert("MaxResults".into(), json!(1000));
            if let Some(tok) = &next_token {
                body.insert("NextToken".into(), json!(tok));
            }
            let reply: DescribeTableReply = self.rpc("DescribeTable", &Json::Object(body), METADATA_TIMEOUT)?;
            for col in reply.columns {
                cols.push(CatalogNode {
                    name: col.name.clone(),
                    kind: NodeKind::Column,
                    detail: format_column_detail(&col),
                    has_children: false,
                });
            }
            match reply.next_token.filter(|t| !t.is_empty()) {
                Some(t) => next_token = Some(t),
                None => break,
            }
        }
        Ok(cols)
    }

    fn table_allowed(&self, schema: &str, table: &str) -> bool {
        let schema_pins: Vec<&Pin> = self.pins.iter().filter(|p| p.schema == schema).collect();
        if schema_pins.is_empty() {
            return self.pins.is_empty();
        }
        if schema_pins.iter().any(|p| p.table.is_none()) {
            return true;
        }
        schema_pins.iter().any(|p| p.table.as_deref() == Some(table))
    }

    /// Run one statement as it is, with no transaction around it.
    fn execute(&self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let started = self.start_run();
        let mut body = self.base_target_params();
        body.insert("Sql".into(), json!(sql));
        let stmt_id = self.submit("ExecuteStatement", body, limits)?;
        let _active = self.track(&stmt_id);

        let desc = self.wait_until_done(&stmt_id, limits, started)?;
        if desc.status == "FAILED" {
            return Err(format_statement_error(desc.error.as_deref().unwrap_or("")));
        }
        if !desc.has_result_set {
            return Ok(ResultSet::default());
        }
        self.fetch_results(&stmt_id, &stmt_id, limits, started)
    }

    /// Run a read as the batch `BEGIN READ ONLY; <sql>; END`, so the server
    /// refuses any write as well as gridpnt's guard. The batch runs as one
    /// transaction, and the read's rows are sub-statement 2's. (SAFE-004)
    fn execute_read_only(&self, sql: &str, limits: &Limits) -> Result<ReadOnlyRun> {
        let started = self.start_run();
        let mut body = self.base_target_params();
        body.insert("Sqls".into(), json!(["BEGIN READ ONLY", sql, "END"]));
        let batch_id = self.submit("BatchExecuteStatement", body, limits)?;
        let _active = self.track(&batch_id);

        let desc = self.wait_until_done(&batch_id, limits, started)?;
        if desc.status == "FAILED" {
            // Only a failed BEGIN means the server refused the read-only
            // form; any other failure is the read's own error.
            if desc.sub_statement(1).is_some_and(|s| s.status == "FAILED") {
                // The category only: `status` shows this reason, and the
                // server's own text can quote names or values.
                return Ok(ReadOnlyRun::Refused("Redshift refused BEGIN READ ONLY".into()));
            }
            let error = desc
                .sub_statement(2)
                .and_then(|s| s.error.as_deref())
                .or(desc.error.as_deref());
            return Err(format_statement_error(error.unwrap_or("")));
        }
        if !desc.sub_statement(2).is_some_and(|s| s.has_result_set) {
            return Ok(ReadOnlyRun::Done(ResultSet::default()));
        }
        let rows = self.fetch_results(&batch_id, &format!("{batch_id}:2"), limits, started)?;
        Ok(ReadOnlyRun::Done(rows))
    }

    /// Clear any earlier cancel and start the clock for a new statement.
    fn start_run(&self) -> Instant {
        self.running.cancel_requested.store(false, Ordering::SeqCst);
        Instant::now()
    }

    /// Send `ExecuteStatement` or `BatchExecuteStatement`; returns the statement Id.
    fn submit(&self, action: &str, body: Map<String, Json>, limits: &Limits) -> Result<String> {
        let reply: ExecuteStatementReply = self.rpc(action, &Json::Object(body), limits.timeout)?;
        if reply.id.is_empty() {
            return Err("Redshift Data API returned an empty statement Id".into());
        }
        Ok(reply.id)
    }

    /// Make the statement the one the canceller stops, until the guard drops.
    fn track(&self, stmt_id: &str) -> ActiveStatement<'_> {
        *self.running.statement_id.lock().unwrap() = Some(stmt_id.to_string());
        ActiveStatement(&self.running)
    }

    /// Poll `DescribeStatement` until the statement is `FINISHED` or
    /// `FAILED`, and return that last reply. Cancel and timeout stop the
    /// statement on the server and come back as errors.
    fn wait_until_done(&self, stmt_id: &str, limits: &Limits, started: Instant) -> Result<DescribeStatementReply> {
        let mut delay = Duration::from_millis(50);
        loop {
            if self.running.cancel_requested.load(Ordering::SeqCst) {
                self.cancel_statement(stmt_id);
                return Err("cancelled".into());
            }
            let Some(remaining) = limits.timeout.checked_sub(started.elapsed()) else {
                self.cancel_statement(stmt_id);
                return Err(format!("timed out after {} s", limits.timeout.as_secs()));
            };
            let desc: DescribeStatementReply = self.rpc("DescribeStatement", &json!({ "Id": stmt_id }), remaining)?;
            match desc.status.as_str() {
                "FINISHED" | "FAILED" => return Ok(desc),
                "ABORTED" => return Err("cancelled".into()),
                "SUBMITTED" | "PICKED" | "STARTED" => {
                    if self.running.cancel_requested.load(Ordering::SeqCst) {
                        self.cancel_statement(stmt_id);
                        return Err("cancelled".into());
                    }
                    let Some(rem) = limits.timeout.checked_sub(started.elapsed()) else {
                        self.cancel_statement(stmt_id);
                        return Err(format!("timed out after {} s", limits.timeout.as_secs()));
                    };
                    thread::sleep(delay.min(rem));
                    delay = (delay * 2).min(Duration::from_millis(500));
                }
                other => return Err(format!("unexpected Redshift statement status `{other}`")),
            }
        }
    }

    /// Read the rows of `result_id`. A batch's rows sit under a
    /// sub-statement Id, but cancelling goes to the whole batch, `stmt_id`.
    fn fetch_results(&self, stmt_id: &str, result_id: &str, limits: &Limits, started: Instant) -> Result<ResultSet> {
        let mut columns = Vec::new();
        let mut column_types = Vec::new();
        let mut rows = Vec::new();
        let mut bytes_kept = 0usize;
        let mut truncated = false;
        let mut next_token: Option<String> = None;

        for _ in 0..MAX_PAGES {
            if self.running.cancel_requested.load(Ordering::SeqCst) {
                self.cancel_statement(stmt_id);
                return Err("cancelled".into());
            }
            let Some(remaining) = limits.timeout.checked_sub(started.elapsed()) else {
                self.cancel_statement(stmt_id);
                return Err(format!("timed out after {} s", limits.timeout.as_secs()));
            };

            let mut req = Map::new();
            req.insert("Id".into(), json!(result_id));
            if let Some(tok) = &next_token {
                req.insert("NextToken".into(), json!(tok));
            }
            let page: GetStatementResultReply = self.rpc("GetStatementResult", &Json::Object(req), remaining)?;

            if columns.is_empty() && !page.columns.is_empty() {
                for (i, c) in page.columns.iter().enumerate() {
                    let name = c
                        .label
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .or((!c.name.is_empty()).then_some(c.name.as_str()))
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("col_{i}"));
                    columns.push(name);
                    column_types.push(c.type_name.clone());
                }
            }
            let col_count = columns.len();

            for raw_row in page.records {
                let mut decoded = Vec::with_capacity(col_count.max(raw_row.len()));
                let mut row_bytes = 0usize;
                for (i, field) in raw_row.into_iter().enumerate() {
                    let ty = column_types.get(i).map(String::as_str).unwrap_or("");
                    let val = decode_field(field, ty);
                    row_bytes += value_bytes(&val);
                    decoded.push(val);
                }
                if decoded.len() < col_count {
                    decoded.resize(col_count, Value::Null);
                }
                if rows.len() >= limits.row_cap || (bytes_kept + row_bytes > RESULT_BYTE_LIMIT && !rows.is_empty()) {
                    truncated = true;
                    break;
                }
                bytes_kept += row_bytes;
                rows.push(decoded);
            }

            if truncated {
                break;
            }
            match page.next_token.filter(|t| !t.is_empty()) {
                Some(tok) => {
                    if rows.len() >= limits.row_cap {
                        truncated = true;
                        break;
                    }
                    next_token = Some(tok);
                }
                None => break,
            }
        }

        Ok(ResultSet {
            columns,
            column_types,
            rows,
            truncated,
        })
    }
}

impl Backend for Redshift {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    /// A serverless workgroup bills the compute each query runs on; a
    /// provisioned cluster runs, and bills, whether queried or not.
    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        self.creds
            .workgroup
            .is_some()
            .then_some(billing::Cost::Billed(billing::REDSHIFT_SERVERLESS))
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.list_schemas(),
            [schema] => self.list_tables(schema),
            [schema, table] => self.describe_table(schema, table),
            _ => Ok(Vec::new()),
        }
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [schema, table] => Some(format!("{}.{}", quote(schema), quote(table))),
            _ => None,
        }
    }

    fn is_comparable_type(&self, detail: &str) -> bool {
        if !crate::profile::is_comparable_type(detail) {
            return false;
        }
        let type_part = detail.split(" fk -> ").next().unwrap_or(detail);
        !type_part
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|w| w.eq_ignore_ascii_case("super") || w.eq_ignore_ascii_case("hllsketch"))
    }

    /// Reads run inside `BEGIN READ ONLY` until the server refuses that
    /// form; from then on they run as before, which gridpnt's statement
    /// guard already limits to a single read. (SAFE-004)
    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        if self.read_only_off.is_none() {
            match self.execute_read_only(sql, limits)? {
                ReadOnlyRun::Done(rows) => return Ok(rows),
                ReadOnlyRun::Refused(reason) => self.read_only_off = Some(reason),
            }
        }
        self.execute(sql, limits)
    }

    fn server_read_only_off(&self) -> Option<String> {
        self.read_only_off.clone()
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
            let id = running.statement_id.lock().unwrap().clone();
            if let Some(id) = id {
                let _ = rpc_with::<Json>(
                    &agent,
                    &creds,
                    "CancelStatement",
                    &json!({ "Id": id }),
                    Duration::from_secs(5),
                );
            }
        })
    }
}

// ---------------------------------------------------------------------------
// SigV4 RPC, Decoding & Helpers
// ---------------------------------------------------------------------------

fn rpc_with<T: DeserializeOwned>(
    agent: &Agent,
    creds: &Credentials,
    action: &str,
    body: &Json,
    timeout: Duration,
) -> Result<T> {
    let payload = body.to_string();
    let target = format!("RedshiftData.{action}");
    let content_type = "application/x-amz-json-1.1";
    let sig = sign_aws_v4(
        &creds.aws,
        &creds.region,
        "redshift-data",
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
        .config()
        .timeout_global(Some(timeout))
        .build()
        .header("Host", &creds.host_header)
        .header("Accept", "application/json")
        .header("Content-Type", content_type)
        .header("X-Amz-Target", &target)
        .header("X-Amz-Date", &sig.amz_date)
        .header("X-Amz-Content-Sha256", &sig.content_sha256)
        .header("Authorization", &sig.authorization);
    if let Some(tok) = &sig.session_token {
        req = req.header("X-Amz-Security-Token", tok);
    }

    let mut resp = req.send(&payload).map_err(|e| {
        let msg = e.to_string();
        if msg.to_ascii_lowercase().contains("timeout") {
            format!("timed out after {} s", timeout.as_secs())
        } else {
            format!("cannot reach Amazon Redshift Data API at {}: {e}", creds.base_url)
        }
    })?;

    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .with_config()
        .limit(MAX_BODY_BYTES)
        .read_to_string()
        .map_err(|e| format!("could not read reply from Amazon Redshift Data API: {e}"))?;

    if !(200..300).contains(&status) {
        return Err(format_aws_error(status, &text));
    }

    serde_json::from_str(&text).map_err(|e| format!("unexpected reply from Amazon Redshift Data API ({action}): {e}"))
}

fn decode_field(field: Field, type_name: &str) -> Value {
    if field.is_null == Some(true) {
        return Value::Null;
    }
    if let Some(n) = field.long_value {
        return Value::Integer(n);
    }
    if let Some(f) = field.double_value {
        return Value::Real(f);
    }
    if let Some(b) = field.boolean_value {
        return Value::Text(if b { "true" } else { "false" }.into());
    }
    if let Some(b64) = field.blob_value {
        return Value::Blob(base64_decoded_len(&b64));
    }
    if let Some(s) = field.string_value {
        let low = type_name.to_ascii_lowercase();
        if low.starts_with("numeric") || low.starts_with("decimal") {
            return Value::Decimal(s);
        }
        return Value::Text(s);
    }
    Value::Null
}

fn format_column_detail(col: &ColumnMetadata) -> String {
    let base = col.type_name.trim().to_ascii_lowercase();
    let mut detail = if base.is_empty() {
        "unknown".into()
    } else if (base == "numeric" || base == "decimal") && col.precision > 0 {
        format!("{base}({},{})", col.precision, col.scale)
    } else if (base == "varchar" || base == "char" || base == "bpchar" || base == "character varying")
        && col.length > 0
        && col.length < 65_536
    {
        format!("{base}({})", col.length)
    } else {
        base
    };
    if col.nullable == 0 {
        detail.push_str(" not null");
    }
    detail
}

fn format_aws_error(status: u16, body: &str) -> String {
    if let Ok(env) = serde_json::from_str::<AwsErrorEnvelope>(body) {
        let code = env
            .kind
            .as_deref()
            .and_then(|t| t.rsplit('#').next())
            .filter(|s| !s.is_empty())
            .unwrap_or("AWS_ERROR");
        let msg = env
            .message
            .or(env.message_upper)
            .unwrap_or_else(|| format!("HTTP {status}"));
        return format!("[Redshift {code}] {}", msg.trim());
    }
    format!("[Redshift HTTP_{status}] {}", body.trim())
}

fn format_statement_error(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("ERROR:")
        .or_else(|| trimmed.strip_prefix("error:"))
        .unwrap_or(trimmed)
        .trim();
    let low = stripped.to_ascii_lowercase();
    let code = if low.starts_with("relation ") && low.contains("does not exist") {
        "RELATION_NOT_FOUND"
    } else if low.starts_with("column ") && low.contains("does not exist") {
        "COLUMN_NOT_FOUND"
    } else if low.starts_with("syntax error") {
        "SYNTAX_ERROR"
    } else if low.starts_with("invalid input syntax") || low.starts_with("cannot cast") {
        "CAST_INVALID_INPUT"
    } else if low.starts_with("division by zero") || low.starts_with("divide by zero") {
        "DIVISION_BY_ZERO"
    } else if low.starts_with("permission denied") {
        "PERMISSION_DENIED"
    } else if low.starts_with("function ") && low.contains("does not exist") {
        "FUNCTION_NOT_FOUND"
    } else {
        "QUERY_FAILED"
    };
    let msg = if trimmed.is_empty() {
        "statement failed"
    } else {
        trimmed
    };
    format!("[Redshift {code}] {msg}")
}

fn default_endpoint(region: &str) -> String {
    if region.starts_with("cn-") {
        format!("https://redshift-data.{region}.amazonaws.com.cn")
    } else {
        format!("https://redshift-data.{region}.amazonaws.com")
    }
}

pub fn normalise_endpoint(host: &str) -> Result<String> {
    let trimmed = host.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Redshift Data API host cannot be empty".into());
    }
    if trimmed.starts_with("https://") {
        return Ok(trimmed.to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let host_only = rest.split('/').next().unwrap_or(rest).split(':').next().unwrap_or(rest);
        if matches!(host_only, "127.0.0.1" | "localhost" | "[::1]") {
            return Ok(trimmed.to_string());
        }
        return Err(format!(
            "refusing plain HTTP to non-local Redshift Data API host `{host_only}` (use `https://`)"
        ));
    }
    Ok(format!("https://{trimmed}"))
}

fn extract_host_header(url: &str) -> String {
    let without_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    without_scheme.split('/').next().unwrap_or(without_scheme).to_string()
}

fn parse_pins(pins: &[String]) -> Vec<Pin> {
    pins.iter()
        .filter_map(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            match trimmed.split_once('.') {
                Some((s, t)) => Some(Pin {
                    schema: s.trim().to_string(),
                    table: (!t.trim().is_empty()).then(|| t.trim().to_string()),
                }),
                None => Some(Pin {
                    schema: trimmed.to_string(),
                    table: None,
                }),
            }
        })
        .collect()
}

fn is_system_schema(name: &str) -> bool {
    matches!(name, "pg_catalog" | "pg_internal" | "information_schema")
        || name.starts_with("pg_toast")
        || name.starts_with("pg_temp")
}

fn base64_decoded_len(b64: &str) -> usize {
    let clean: Vec<u8> = b64.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() {
        return 0;
    }
    let pad = clean.iter().rev().take(2).filter(|&&b| b == b'=').count();
    (clean.len() * 3 / 4).saturating_sub(pad)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_redshift_endpoints_and_regions() {
        assert_eq!(
            default_endpoint("us-east-1"),
            "https://redshift-data.us-east-1.amazonaws.com"
        );
        assert_eq!(
            default_endpoint("cn-north-1"),
            "https://redshift-data.cn-north-1.amazonaws.com.cn"
        );
        assert_eq!(
            normalise_endpoint("http://127.0.0.1:9999/").unwrap(),
            "http://127.0.0.1:9999"
        );
        assert!(normalise_endpoint("http://redshift-data.us-east-1.amazonaws.com").is_err());
    }

    #[test]
    fn decodes_redshift_data_api_fields() {
        assert_eq!(
            decode_field(
                Field {
                    is_null: Some(true),
                    ..Default::default()
                },
                "int8"
            ),
            Value::Null
        );
        assert_eq!(
            decode_field(
                Field {
                    long_value: Some(42),
                    ..Default::default()
                },
                "int8"
            ),
            Value::Integer(42)
        );
        assert_eq!(
            decode_field(
                Field {
                    double_value: Some(9.5),
                    ..Default::default()
                },
                "float8"
            ),
            Value::Real(9.5)
        );
        assert_eq!(
            decode_field(
                Field {
                    string_value: Some("123.45".into()),
                    ..Default::default()
                },
                "numeric"
            ),
            Value::Decimal("123.45".into())
        );
        assert_eq!(
            decode_field(
                Field {
                    blob_value: Some("3q0=".into()),
                    ..Default::default()
                },
                "varbyte"
            ),
            Value::Blob(2)
        );
    }

    #[test]
    fn classifies_statement_errors_by_prefix_only() {
        let err = format_statement_error("ERROR: relation \"secret_table\" does not exist");
        assert!(err.starts_with("[Redshift RELATION_NOT_FOUND]"), "{err}");
        let cast = format_statement_error("ERROR: invalid input syntax for integer: \"CANARY\"");
        assert!(cast.starts_with("[Redshift CAST_INVALID_INPUT]"), "{cast}");
    }
}
