//! Google BigQuery backend over the blocking BigQuery REST API v2. (DB-012, D-032)
//!
//! Safety & cost guarantees:
//! - Catalog browsing (`datasets`, `tables`, table `schema`/`tableConstraints`)
//!   uses BigQuery REST metadata endpoints at zero query cost. (SAFE-008)
//! - Before running a user query, a zero-cost `dryRun` checks estimated bytes
//!   to be scanned and warns once if the scan exceeds `warn_bytes` (default 1 GiB).
//!   Optional `max_bytes_billed` is enforced server-side via `maximumBytesBilled`.
//! - Every query runs asynchronously as a BigQuery Job so `Ctrl-c`, quit, and
//!   timeouts immediately call `POST .../jobs/{jobId}/cancel`. (SAFE-005)
//! - Auth borrows short-lived tokens via Service Account RS256 JWT (`ring`),
//!   Application Default Credentials, `GOOGLE_OAUTH_ACCESS_TOKEN`, or `gcloud`
//!   (zero secrets in `connections.ini`, `SAFE-009`).
//! - Errors carry a fixed `[BigQuery <reason>]` prefix so MCP privacy mode
//!   classifies by error reason without leaking cell values.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value as Json, json};
use ureq::Agent;

use super::cloud_auth::{BIGQUERY_OAUTH_SCOPE, GcpTokenSource, aws_uri_encode, is_google_api, resolve_gcp_from_system};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value, Warning, billing};
use crate::config;

/// Default BigQuery REST API base URL.
pub const DEFAULT_BASE_URL: &str = "https://bigquery.googleapis.com";
/// Default bytes-scanned threshold (1 GiB) that triggers a one-time confirmation warning.
pub const DEFAULT_WARN_BYTES: u64 = 1024 * 1024 * 1024;
/// Upper bound on pages read for metadata or result pagination.
const MAX_PAGES: usize = 500;
/// Cap in-memory cell bytes kept from BigQuery results (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// Largest HTTP response body read from BigQuery (64 MiB).
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Refresh cached OAuth2 access tokens after 45 minutes.
const TOKEN_REFRESH_SECS: u64 = 2700;

#[derive(Debug, Clone)]
pub struct Credentials {
    pub base_url: String,
    pub project: String,
    pub location: Option<String>,
    pub max_bytes_billed: Option<u64>,
    pub warn_bytes: u64,
    pub source: GcpTokenSource,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::BigQuery) -> Result<Self> {
        let base_url = match &cfg.host {
            Some(h) => normalise_base_url(h)?,
            None => DEFAULT_BASE_URL.to_string(),
        };
        // A Google token goes only to Google's API hosts. An emulator on this
        // machine gets the stand-in `owner`, as Firestore's does, and never a
        // real credential.
        let host = super::gcp::host_name(&base_url);
        let (source, file_project) = if base_url.starts_with("http://") || super::endpoint::is_loopback(host) {
            (GcpTokenSource::Bearer("owner".into()), None)
        } else if is_google_api(&base_url) {
            resolve_gcp_from_system(cfg.credentials_file.as_deref(), BIGQUERY_OAUTH_SCOPE)?
        } else {
            return Err(format!(
                "refusing to send a Google token to `{host}`: Google's APIs are under googleapis.com"
            ));
        };
        let project = cfg
            .project
            .clone()
            .or(file_project)
            .or_else(|| std::env::var("GOOGLE_CLOUD_PROJECT").ok().filter(|v| !v.is_empty()))
            .or_else(|| std::env::var("GCLOUD_PROJECT").ok().filter(|v| !v.is_empty()))
            .ok_or(
                "no BigQuery project ID configured: set `project = <gcp-project-id>` on the connection or GOOGLE_CLOUD_PROJECT",
            )?;
        Ok(Credentials {
            tls: cfg.tls.clone(),
            base_url,
            project,
            location: cfg.location.clone(),
            max_bytes_billed: cfg.max_bytes_billed,
            warn_bytes: DEFAULT_WARN_BYTES,
            source,
        })
    }
}

struct CachedToken {
    value: String,
    minted_at: Instant,
}

struct Client {
    agent: Agent,
    base_url: String,
    source: GcpTokenSource,
    token: Mutex<Option<CachedToken>>,
}

impl Client {
    fn new(base_url: String, source: GcpTokenSource, tls: &crate::config::TlsTrust) -> Self {
        let agent = crate::backend::tls::http::agent(
            Agent::config_builder()
                // The proxy the definition names, never one an allowed
                // connection's environment would choose (IFACE-023).
                .proxy(crate::backend::proxy::for_agent())
                .timeout_global(Some(Duration::from_secs(60)))
                .http_status_as_error(false)
                .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION"))),
            false,
            tls,
        );
        Client {
            agent,
            base_url,
            source,
            token: Mutex::new(None),
        }
    }

    fn current_token(&self) -> Result<String> {
        let mut guard = self.token.lock().unwrap();
        let expired = guard
            .as_ref()
            .is_some_and(|c| self.source.can_refresh() && c.minted_at.elapsed().as_secs() >= TOKEN_REFRESH_SECS);
        if guard.is_none() || expired {
            let fresh = self.source.fetch_token(&self.agent)?;
            *guard = Some(CachedToken {
                value: fresh,
                minted_at: Instant::now(),
            });
        }
        Ok(guard.as_ref().map(|c| c.value.clone()).unwrap_or_default())
    }

    fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        self.request(path, query, None)
    }

    fn post<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)], body: &Json) -> Result<T> {
        self.request(path, query, Some(body.to_string()))
    }

    fn request<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)], body: Option<String>) -> Result<T> {
        let (mut status, mut text) = self.attempt(path, query, body.as_deref())?;
        if status == 401 && self.source.can_refresh() {
            *self.token.lock().unwrap() = None;
            (status, text) = self.attempt(path, query, body.as_deref())?;
        }
        if !(200..300).contains(&status) {
            return Err(format_error(status, &text));
        }
        let clean = if text.trim().is_empty() { "{}" } else { &text };
        serde_json::from_str(clean).map_err(|e| format!("unexpected reply from BigQuery: {e}"))
    }

    fn attempt(&self, path: &str, query: &[(&str, &str)], body: Option<&str>) -> Result<(u16, String)> {
        let token = self.current_token()?;
        let url = format!("{}{path}", self.base_url);
        let bearer = format!("Bearer {token}");
        let sent = match body {
            None => {
                let mut req = self
                    .agent
                    .get(&url)
                    .header("Authorization", &bearer)
                    .header("Accept", "application/json");
                for (k, v) in query {
                    req = req.query(k, v);
                }
                req.call()
            }
            Some(json) => {
                let mut req = self
                    .agent
                    .post(&url)
                    .header("Authorization", &bearer)
                    .header("Accept", "application/json")
                    .content_type("application/json");
                for (k, v) in query {
                    req = req.query(k, v);
                }
                req.send(json)
            }
        };
        let mut resp = sent.map_err(|e| format!("cannot reach BigQuery at {}: {e}", self.base_url))?;
        let status = resp.status().as_u16();
        let text = resp
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_string()
            .map_err(|e| format!("could not read reply from BigQuery: {e}"))?;
        Ok((status, text))
    }
}

struct Pin {
    dataset: String,
    table: Option<String>,
}

#[derive(Default)]
struct Running {
    job_id: Mutex<Option<(String, Option<String>)>>,
    cancel_requested: AtomicBool,
}

struct ActiveJob<'a>(&'a Running);

impl Drop for ActiveJob<'_> {
    fn drop(&mut self) {
        *self.0.job_id.lock().unwrap() = None;
    }
}

// --- BigQuery REST API v2 JSON shapes --------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct DatasetList {
    datasets: Vec<DatasetItem>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DatasetItem {
    #[serde(rename = "datasetReference")]
    dataset_reference: DatasetRef,
    #[serde(rename = "friendlyName")]
    friendly_name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DatasetRef {
    #[serde(rename = "datasetId")]
    dataset_id: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TableList {
    tables: Vec<TableItem>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TableItem {
    #[serde(rename = "tableReference")]
    table_reference: TableRef,
    #[serde(rename = "type")]
    table_type: String,
    #[serde(rename = "friendlyName")]
    friendly_name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TableRef {
    #[serde(rename = "tableId")]
    table_id: String,
    #[serde(rename = "datasetId")]
    dataset_id: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TableResource {
    schema: Option<TableSchema>,
    #[serde(rename = "tableConstraints")]
    table_constraints: Option<TableConstraints>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct TableSchema {
    fields: Vec<SchemaField>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct SchemaField {
    name: String,
    #[serde(rename = "type")]
    field_type: String,
    mode: Option<String>,
    fields: Vec<SchemaField>,
    /// The column's comment. (CAT-001)
    description: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TableConstraints {
    #[serde(rename = "primaryKey")]
    primary_key: Option<PrimaryKey>,
    #[serde(rename = "foreignKeys")]
    foreign_keys: Vec<ForeignKey>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PrimaryKey {
    columns: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ForeignKey {
    #[serde(rename = "referencedTable")]
    referenced_table: TableRef,
    #[serde(rename = "columnReferences")]
    column_references: Vec<ColumnRef>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ColumnRef {
    #[serde(rename = "referencingColumn")]
    referencing_column: String,
    #[serde(rename = "referencedColumn")]
    referenced_column: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct JobResource {
    #[serde(rename = "jobReference")]
    job_reference: JobRef,
    statistics: Option<JobStats>,
    status: Option<JobStatus>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct JobRef {
    #[serde(rename = "jobId")]
    job_id: String,
    location: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct JobStats {
    #[serde(rename = "totalBytesProcessed")]
    total_bytes_processed: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct JobStatus {
    #[serde(rename = "errorResult")]
    error_result: Option<BqErrorDetail>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct QueryResultsReply {
    #[serde(rename = "jobComplete")]
    job_complete: Option<bool>,
    schema: Option<TableSchema>,
    rows: Vec<BqRow>,
    #[serde(rename = "pageToken")]
    page_token: Option<String>,
    #[serde(rename = "totalRows")]
    total_rows: Option<String>,
    errors: Vec<BqErrorDetail>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct BqRow {
    f: Vec<BqCell>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct BqCell {
    v: Json,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct BqErrorEnvelope {
    error: Option<BqErrorBody>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct BqErrorBody {
    message: String,
    errors: Vec<BqErrorDetail>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct BqErrorDetail {
    reason: String,
    message: String,
}

// ---------------------------------------------------------------------------

pub struct BigQuery {
    client: Arc<Client>,
    label: String,
    project: String,
    location: Option<String>,
    max_bytes_billed: Option<u64>,
    /// The person's `--budget`, which BigQuery enforces too (IFACE-015).
    budget: Option<u64>,
    warn_bytes: u64,
    /// SQL text whose bytes-scanned cost warning was already shown to the user.
    warned_sql: Option<String>,
    /// What the last refusal warned about, until it is taken.
    warning: Option<Warning>,
    pins: Vec<Pin>,
    running: Arc<Running>,
    write_enabled: bool,
}

impl BigQuery {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        let pins = pins
            .iter()
            .map(|p| match p.split_once('.') {
                Some((ds, tbl)) => Pin {
                    dataset: ds.to_string(),
                    table: Some(tbl.to_string()),
                },
                None => Pin {
                    dataset: p.clone(),
                    table: None,
                },
            })
            .collect();
        BigQuery {
            client: Arc::new(Client::new(creds.base_url, creds.source, &creds.tls)),
            label,
            project: creds.project,
            location: creds.location,
            max_bytes_billed: creds.max_bytes_billed,
            budget: None,
            warn_bytes: creds.warn_bytes,
            warned_sql: None,
            warning: None,
            pins,
            running: Arc::new(Running::default()),
            write_enabled: false,
        }
    }

    pub fn with_write_enabled(mut self, enabled: bool) -> Self {
        self.write_enabled = enabled;
        self
    }

    fn jobs_path(&self) -> String {
        format!("/bigquery/v2/projects/{}/jobs", aws_uri_encode(&self.project, true))
    }

    fn queries_path(&self, job_id: &str) -> String {
        format!(
            "/bigquery/v2/projects/{}/queries/{}",
            aws_uri_encode(&self.project, true),
            aws_uri_encode(job_id, true)
        )
    }

    fn build_job_body(&self, sql: &str, dry_run: bool) -> Json {
        let mut query_cfg = Map::new();
        query_cfg.insert("query".into(), Json::String(sql.to_string()));
        query_cfg.insert("useLegacySql".into(), Json::Bool(false));
        // The lower of the connection's cap and the person's budget.
        let cap = match (self.max_bytes_billed, self.budget) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if let Some(max_b) = cap {
            query_cfg.insert("maximumBytesBilled".into(), Json::String(max_b.to_string()));
        }
        let mut config_obj = Map::new();
        config_obj.insert("query".into(), Json::Object(query_cfg));
        if dry_run {
            config_obj.insert("dryRun".into(), Json::Bool(true));
        }
        let mut root = Map::new();
        root.insert("configuration".into(), Json::Object(config_obj));
        if let Some(loc) = &self.location {
            root.insert("jobReference".into(), json!({ "location": loc }));
        }
        Json::Object(root)
    }

    /// The bytes a free `dryRun` says the statement would process, or `None`
    /// when the dry run fails (the real job then reports why).
    fn dry_run_bytes(&mut self, sql: &str) -> Option<u64> {
        let body = self.build_job_body(sql, true);
        let job = self.client.post::<JobResource>(&self.jobs_path(), &[], &body).ok()?;
        Some(
            job.statistics
                .and_then(|s| s.total_bytes_processed)
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
        )
    }

    /// Run a zero-cost `dryRun` before executing a user query and warn once if
    /// estimated bytes processed exceeds `self.warn_bytes`. (SAFE-008)
    fn check_dry_run_cost(&mut self, sql: &str) -> Result<()> {
        if self.warn_bytes == 0 || self.warned_sql.as_deref() == Some(sql) {
            return Ok(());
        }
        // If dryRun fails (syntax error or unsupported statement), let the
        // real job submission report the exact BigQuery error.
        let Some(bytes) = self.dry_run_bytes(sql) else {
            return Ok(());
        };
        if bytes >= self.warn_bytes {
            self.warned_sql = Some(sql.to_string());
            self.warning = Some(Warning::Money);
            return Err(format!(
                "this query will scan {} on BigQuery (costs money). Run the query again to go ahead.",
                format_bytes(bytes)
            ));
        }
        Ok(())
    }

    fn execute_job(&mut self, sql: &str, limits: &Limits, check_cost: bool) -> Result<ResultSet> {
        if check_cost {
            self.check_dry_run_cost(sql)?;
        }

        self.running.cancel_requested.store(false, Ordering::SeqCst);
        *self.running.job_id.lock().unwrap() = None;
        let _active = ActiveJob(&self.running);

        let started = Instant::now();
        let body = self.build_job_body(sql, false);
        let job: JobResource = self
            .client
            .post(&self.jobs_path(), &[], &body)
            .map_err(|e| self.map_cancel_err(e))?;

        if let Some(err) = job.status.and_then(|s| s.error_result) {
            return Err(format_detail_error(&err));
        }

        let job_id = job.job_reference.job_id;
        if job_id.is_empty() {
            return Err("BigQuery did not return a jobId".into());
        }
        let loc = job.job_reference.location.or_else(|| self.location.clone());
        *self.running.job_id.lock().unwrap() = Some((job_id.clone(), loc.clone()));

        if self.running.cancel_requested.load(Ordering::SeqCst) {
            cancel_on_server(&self.client, &self.project, &job_id, loc.as_deref());
            return Err("cancelled".into());
        }

        let query_path = self.queries_path(&job_id);
        let page_size = limits.row_cap.saturating_add(1).min(10_000).to_string();

        // Poll until jobComplete == true.
        let mut poll_ms = 100u64;
        let mut reply: QueryResultsReply = loop {
            if self.running.cancel_requested.load(Ordering::SeqCst) {
                cancel_on_server(&self.client, &self.project, &job_id, loc.as_deref());
                return Err("cancelled".into());
            }
            let Some(remaining) = limits.timeout.checked_sub(started.elapsed()) else {
                cancel_on_server(&self.client, &self.project, &job_id, loc.as_deref());
                return Err(format!("timed out after {} s", limits.timeout.as_secs()));
            };
            let wait_ms = remaining.as_millis().clamp(50, 2_000).to_string();
            let mut params = vec![("maxResults", page_size.as_str()), ("timeoutMs", wait_ms.as_str())];
            if let Some(ref l) = loc {
                params.push(("location", l.as_str()));
            }
            let r: QueryResultsReply = self
                .client
                .get(&query_path, &params)
                .map_err(|e| self.map_cancel_err(e))?;
            if let Some(first_err) = r.errors.first() {
                return Err(format_detail_error(first_err));
            }
            if r.job_complete.unwrap_or(true) {
                break r;
            }
            if sleep_interruptible(
                Duration::from_millis(poll_ms).min(remaining),
                &self.running.cancel_requested,
            ) {
                cancel_on_server(&self.client, &self.project, &job_id, loc.as_deref());
                return Err("cancelled".into());
            }
            poll_ms = (poll_ms + 100).min(500);
        };

        let fields = reply.schema.map(|s| s.fields).unwrap_or_default();
        let columns: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
        let column_types: Vec<String> = fields.iter().map(format_field_type).collect();

        let mut rows = Vec::new();
        let mut bytes_kept = 0usize;
        let mut truncated = false;

        let mut page_token = reply.page_token.take().filter(|s| !s.is_empty());
        let total_rows = reply.total_rows.as_deref().and_then(|s| s.parse::<u64>().ok());
        let mut kept_all = append_bq_rows(
            reply.rows,
            &fields,
            limits.row_cap,
            &mut rows,
            &mut bytes_kept,
            &mut truncated,
        );

        let mut pages = 1usize;
        while kept_all && let Some(token) = page_token.take() {
            if pages >= MAX_PAGES {
                truncated = true;
                break;
            }
            if self.running.cancel_requested.load(Ordering::SeqCst) {
                cancel_on_server(&self.client, &self.project, &job_id, loc.as_deref());
                return Err("cancelled".into());
            }
            if started.elapsed() >= limits.timeout {
                cancel_on_server(&self.client, &self.project, &job_id, loc.as_deref());
                return Err(format!("timed out after {} s", limits.timeout.as_secs()));
            }
            if rows.len() >= limits.row_cap {
                truncated = true;
                break;
            }
            let mut params = vec![("maxResults", page_size.as_str()), ("pageToken", token.as_str())];
            if let Some(ref l) = loc {
                params.push(("location", l.as_str()));
            }
            let next: QueryResultsReply = self
                .client
                .get(&query_path, &params)
                .map_err(|e| self.map_cancel_err(e))?;
            page_token = next.page_token.filter(|s| !s.is_empty());
            kept_all = append_bq_rows(
                next.rows,
                &fields,
                limits.row_cap,
                &mut rows,
                &mut bytes_kept,
                &mut truncated,
            );
            pages += 1;
        }

        if !truncated && total_rows.is_some_and(|n| n > limits.row_cap as u64) {
            truncated = true;
        }

        self.warned_sql = None;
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

    fn datasets(&self) -> Result<Vec<CatalogNode>> {
        if !self.pins.is_empty() {
            let mut names: Vec<&str> = self.pins.iter().map(|p| p.dataset.as_str()).collect();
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
        let path = format!("/bigquery/v2/projects/{}/datasets", aws_uri_encode(&self.project, true));
        let mut nodes = Vec::new();
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut q = vec![("maxResults", "1000")];
            if let Some(ref t) = page_token {
                q.push(("pageToken", t.as_str()));
            }
            let page: DatasetList = self.client.get(&path, &q)?;
            for item in page.datasets {
                if !item.dataset_reference.dataset_id.is_empty() {
                    nodes.push(CatalogNode {
                        name: item.dataset_reference.dataset_id,
                        kind: NodeKind::Schema,
                        detail: item.friendly_name.unwrap_or_default(),
                        has_children: true,
                    });
                }
            }
            page_token = page.next_page_token.filter(|s| !s.is_empty());
            if page_token.is_none() {
                break;
            }
        }
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn tables(&self, dataset: &str) -> Result<Vec<CatalogNode>> {
        let pinned_tables: Option<Vec<&str>> = if !self.pins.is_empty() {
            let whole = self.pins.iter().any(|p| p.dataset == dataset && p.table.is_none());
            if whole {
                None
            } else {
                let mut names: Vec<&str> = self
                    .pins
                    .iter()
                    .filter(|p| p.dataset == dataset)
                    .filter_map(|p| p.table.as_deref())
                    .collect();
                names.sort_unstable();
                names.dedup();
                Some(names)
            }
        } else {
            None
        };

        let path = format!(
            "/bigquery/v2/projects/{}/datasets/{}/tables",
            aws_uri_encode(&self.project, true),
            aws_uri_encode(dataset, true)
        );
        let mut nodes = Vec::new();
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut q = vec![("maxResults", "1000")];
            if let Some(ref t) = page_token {
                q.push(("pageToken", t.as_str()));
            }
            let page: TableList = self.client.get(&path, &q)?;
            for item in page.tables {
                let name = item.table_reference.table_id;
                if name.is_empty() {
                    continue;
                }
                if let Some(allowed) = &pinned_tables
                    && !allowed.contains(&name.as_str())
                {
                    continue;
                }
                let kind = if item.table_type.eq_ignore_ascii_case("VIEW")
                    || item.table_type.eq_ignore_ascii_case("MATERIALIZED_VIEW")
                {
                    NodeKind::View
                } else {
                    NodeKind::Table
                };
                nodes.push(CatalogNode {
                    name,
                    kind,
                    detail: item.friendly_name.unwrap_or_default(),
                    has_children: true,
                });
            }
            page_token = page.next_page_token.filter(|s| !s.is_empty());
            if page_token.is_none() {
                break;
            }
        }
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn columns(&self, dataset: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let path = format!(
            "/bigquery/v2/projects/{}/datasets/{}/tables/{}",
            aws_uri_encode(&self.project, true),
            aws_uri_encode(dataset, true),
            aws_uri_encode(table, true)
        );
        let res: TableResource = self.client.get(&path, &[])?;
        let mut pks: HashSet<String> = HashSet::new();
        let mut fks: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Some(c) = res.table_constraints {
            if let Some(pk) = c.primary_key {
                pks.extend(pk.columns);
            }
            for fk in c.foreign_keys {
                for cr in fk.column_references {
                    let target =
                        if !fk.referenced_table.dataset_id.is_empty() && fk.referenced_table.dataset_id != dataset {
                            format!(
                                "{}.{}.{}",
                                fk.referenced_table.dataset_id, fk.referenced_table.table_id, cr.referenced_column
                            )
                        } else {
                            format!("{}.{}", fk.referenced_table.table_id, cr.referenced_column)
                        };
                    let entry = fks.entry(cr.referencing_column).or_default();
                    if !entry.contains(&target) {
                        entry.push(target);
                    }
                }
            }
        }

        let fields = res.schema.map(|s| s.fields).unwrap_or_default();
        Ok(fields
            .iter()
            .map(|f| {
                let mut detail = format_field_type(f).to_ascii_lowercase();
                if pks.contains(&f.name) {
                    detail.push_str(" pk");
                }
                if f.mode.as_deref().is_some_and(|m| m.eq_ignore_ascii_case("REQUIRED")) {
                    detail.push_str(" not null");
                }
                if let Some(targets) = fks.get(&f.name) {
                    detail.push_str(" fk -> ");
                    detail.push_str(&targets.join(", "));
                }
                CatalogNode {
                    name: f.name.clone(),
                    kind: NodeKind::Column,
                    detail: super::with_comment(detail, f.description.as_deref()),
                    has_children: false,
                }
            })
            .collect())
    }
}

impl Backend for BigQuery {
    fn estimate_bytes(&mut self, sql: &str) -> Option<u64> {
        self.dry_run_bytes(sql)
    }

    fn set_budget(&mut self, bytes: Option<u64>) {
        self.budget = bytes;
    }

    /// A free dry run says what a statement will bill, and BigQuery holds
    /// a job to `maximumBytesBilled` itself.
    fn honours_budget(&self) -> bool {
        true
    }

    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        Some(billing::Cost::Billed(billing::BIGQUERY))
    }

    fn take_warning(&mut self) -> Option<Warning> {
        self.warning.take()
    }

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

    fn location(&self) -> Option<String> {
        self.location.clone()
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.datasets(),
            [dataset] => self.tables(dataset),
            [dataset, table] => self.columns(dataset, table),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        format!("`{}`", name.replace('\\', "\\\\").replace('`', "\\`"))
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
                    || word.eq_ignore_ascii_case("struct")
                    || word.eq_ignore_ascii_case("record")
                    || word.eq_ignore_ascii_case("range")
            })
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [dataset, table] => Some(format!(
                "{}.{}.{}",
                self.quote_ident(&self.project),
                self.quote_ident(dataset),
                self.quote_ident(table)
            )),
            _ => None,
        }
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        self.execute_job(sql, limits, true)
    }

    fn execute_write(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        if !self.write_enabled {
            return Err("refused (read-only): writes are not enabled on this connection".into());
        }
        self.execute_job(sql, limits, false)
    }

    fn canceller(&self) -> Cancel {
        let client = Arc::clone(&self.client);
        let project = self.project.clone();
        let running = Arc::clone(&self.running);
        Box::new(move || {
            running.cancel_requested.store(true, Ordering::SeqCst);
            let active = running.job_id.lock().unwrap().clone();
            if let Some((job_id, loc)) = active {
                cancel_on_server(&client, &project, &job_id, loc.as_deref());
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Value Decoding & Helpers
// ---------------------------------------------------------------------------

fn cancel_on_server(client: &Client, project: &str, job_id: &str, location: Option<&str>) {
    let path = format!(
        "/bigquery/v2/projects/{}/jobs/{}/cancel",
        aws_uri_encode(project, true),
        aws_uri_encode(job_id, true)
    );
    let params: Vec<(&str, &str)> = location.map(|l| vec![("location", l)]).unwrap_or_default();
    let _: Result<Json> = client.post(&path, &params, &json!({}));
}

fn append_bq_rows(
    raw_rows: Vec<BqRow>,
    fields: &[SchemaField],
    row_cap: usize,
    rows: &mut Vec<Vec<Value>>,
    bytes_kept: &mut usize,
    truncated: &mut bool,
) -> bool {
    for raw in raw_rows {
        let mut decoded = Vec::with_capacity(fields.len().max(raw.f.len()));
        let mut row_bytes = 0usize;
        for (i, cell) in raw.f.into_iter().enumerate() {
            let val = match fields.get(i) {
                Some(field) => decode_bq_value(&cell.v, field),
                None => match cell.v {
                    Json::Null => Value::Null,
                    Json::String(s) => Value::Text(s),
                    other => Value::Text(other.to_string()),
                },
            };
            row_bytes += value_bytes(&val);
            decoded.push(val);
        }
        if decoded.len() < fields.len() {
            decoded.resize(fields.len(), Value::Null);
        }
        if rows.len() >= row_cap || (*bytes_kept + row_bytes > RESULT_BYTE_LIMIT && !rows.is_empty()) {
            *truncated = true;
            return false;
        }
        *bytes_kept += row_bytes;
        rows.push(decoded);
    }
    true
}

fn decode_bq_value(v: &Json, field: &SchemaField) -> Value {
    if v.is_null() {
        return Value::Null;
    }
    if field
        .mode
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("REPEATED"))
    {
        return Value::Text(decode_nested_json(v, field).to_string());
    }
    let ty = field.field_type.to_ascii_uppercase();
    match ty.as_str() {
        "RECORD" | "STRUCT" => Value::Text(decode_nested_json(v, field).to_string()),
        "INTEGER" | "INT64" => match v {
            Json::String(s) => s
                .parse::<i64>()
                .map(Value::Integer)
                .unwrap_or_else(|_| Value::Decimal(s.clone())),
            Json::Number(n) => n
                .as_i64()
                .map(Value::Integer)
                .unwrap_or_else(|| Value::Decimal(n.to_string())),
            _ => Value::Text(v.to_string()),
        },
        "NUMERIC" | "BIGNUMERIC" => match v {
            Json::String(s) => Value::Decimal(s.clone()),
            Json::Number(n) => Value::Decimal(n.to_string()),
            _ => Value::Text(v.to_string()),
        },
        "FLOAT" | "FLOAT64" => match v {
            Json::Number(n) => n.as_f64().map(Value::Real).unwrap_or(Value::Text(n.to_string())),
            Json::String(s) => match s.as_str() {
                "NaN" | "nan" => Value::Real(f64::NAN),
                "Infinity" | "+Infinity" | "inf" => Value::Real(f64::INFINITY),
                "-Infinity" | "-inf" => Value::Real(f64::NEG_INFINITY),
                _ => s
                    .parse::<f64>()
                    .map(Value::Real)
                    .unwrap_or_else(|_| Value::Text(s.clone())),
            },
            _ => Value::Text(v.to_string()),
        },
        "BOOL" | "BOOLEAN" => match v {
            Json::Bool(b) => Value::Text(if *b { "true" } else { "false" }.into()),
            Json::String(s) => Value::Text(s.to_ascii_lowercase()),
            _ => Value::Text(v.to_string()),
        },
        "BYTES" => match v.as_str().and_then(decode_b64_to_hex) {
            Some(hex) => Value::Text(format!("X'{hex}'")),
            None => Value::Text(v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())),
        },
        "TIMESTAMP" => match v.as_str().and_then(format_bq_timestamp) {
            Some(ts) => Value::Text(ts),
            None => Value::Text(v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())),
        },
        _ => match v {
            Json::String(s) => Value::Text(s.clone()),
            other => Value::Text(other.to_string()),
        },
    }
}

fn decode_nested_json(v: &Json, field: &SchemaField) -> Json {
    if v.is_null() {
        return Json::Null;
    }
    if field
        .mode
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("REPEATED"))
    {
        let mut elem_field = field.clone();
        elem_field.mode = Some("NULLABLE".into());
        if let Some(arr) = v.as_array() {
            return Json::Array(
                arr.iter()
                    .map(|item| {
                        let inner = item.get("v").unwrap_or(item);
                        decode_nested_json(inner, &elem_field)
                    })
                    .collect(),
            );
        }
    }
    if matches!(field.field_type.to_ascii_uppercase().as_str(), "RECORD" | "STRUCT")
        && let Some(cells) = v.get("f").and_then(Json::as_array)
    {
        let mut obj = Map::new();
        for (i, sub) in field.fields.iter().enumerate() {
            let sub_v = cells.get(i).and_then(|c| c.get("v")).unwrap_or(&Json::Null);
            obj.insert(sub.name.clone(), decode_nested_json(sub_v, sub));
        }
        return Json::Object(obj);
    }
    v.clone()
}

fn format_field_type(f: &SchemaField) -> String {
    let base = match f.field_type.to_ascii_uppercase().as_str() {
        "INTEGER" => "INT64".into(),
        "FLOAT" => "FLOAT64".into(),
        "BOOLEAN" => "BOOL".into(),
        "RECORD" | "STRUCT" => {
            if f.fields.is_empty() {
                "STRUCT".into()
            } else {
                let inner: Vec<String> = f
                    .fields
                    .iter()
                    .map(|sf| format!("{} {}", sf.name, format_field_type(sf)))
                    .collect();
                format!("STRUCT<{}>", inner.join(", "))
            }
        }
        other => other.to_string(),
    };
    if f.mode.as_deref().is_some_and(|m| m.eq_ignore_ascii_case("REPEATED")) {
        format!("ARRAY<{base}>")
    } else {
        base
    }
}

/// Convert BigQuery REST epoch-seconds string (including scientific notation like
/// `"1.700000000123E9"`) into `YYYY-MM-DD HH:MM:SS[.fff] +00:00`.
pub fn format_bq_timestamp(text: &str) -> Option<String> {
    let trimmed = text.trim();
    // Already formatted ISO string? Keep as-is.
    if trimmed.contains('-') && trimmed.contains(':') {
        return Some(trimmed.to_string());
    }
    let val: f64 = trimmed.parse().ok()?;
    if !val.is_finite() {
        return None;
    }
    let whole = val.floor() as i64;
    let micros = ((val - whole as f64) * 1_000_000.0).round() as i64;
    let (secs, frac_us) = if micros >= 1_000_000 {
        (whole + 1, 0)
    } else if micros < 0 {
        (whole - 1, micros + 1_000_000)
    } else {
        (whole, micros)
    };
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    if frac_us == 0 {
        Some(format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02} +00:00"))
    } else {
        let frac = format!("{frac_us:06}");
        let trimmed_frac = frac.trim_end_matches('0');
        Some(format!(
            "{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}.{trimmed_frac} +00:00"
        ))
    }
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn decode_b64_to_hex(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in text.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(((buf >> bits) & 0xff) as u8);
        }
    }
    let mut hex = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02X}");
    }
    Some(hex)
}

fn normalise_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let host = rest.split('/').next().unwrap_or(rest).split(':').next().unwrap_or(rest);
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return Err(format!("refusing plain HTTP to non-local BigQuery endpoint `{host}`"));
        }
        return Ok(trimmed.to_string());
    }
    if trimmed.starts_with("https://") {
        return Ok(trimmed.to_string());
    }
    Ok(format!("https://{trimmed}"))
}

fn format_error(status: u16, body: &str) -> String {
    if let Ok(env) = serde_json::from_str::<BqErrorEnvelope>(body)
        && let Some(err) = env.error
    {
        let reason = err
            .errors
            .first()
            .map(|e| e.reason.as_str())
            .filter(|r| !r.is_empty())
            .unwrap_or("error");
        let msg = if err.message.trim().is_empty() {
            err.errors
                .first()
                .map(|e| e.message.as_str())
                .unwrap_or("no details given")
        } else {
            err.message.trim()
        };
        return format!("[BigQuery {reason}] {msg}");
    }
    format!("BigQuery returned HTTP {status}")
}

fn format_detail_error(detail: &BqErrorDetail) -> String {
    let reason = if detail.reason.is_empty() {
        "error"
    } else {
        detail.reason.as_str()
    };
    let msg = if detail.message.trim().is_empty() {
        "no details given"
    } else {
        detail.message.trim()
    };
    format!("[BigQuery {reason}] {msg}")
}

fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB)
    } else {
        format!("{:.1} MiB", bytes as f64 / MIB)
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
    fn decodes_bigquery_rest_types_and_timestamps() {
        assert_eq!(
            format_bq_timestamp("1700000000.25").as_deref(),
            Some("2023-11-14 22:13:20.25 +00:00")
        );
        assert_eq!(
            format_bq_timestamp("1.7E9").as_deref(),
            Some("2023-11-14 22:13:20 +00:00")
        );
        let bytes_field = SchemaField {
            name: "b".into(),
            field_type: "BYTES".into(),
            mode: None,
            fields: vec![],
            description: None,
        };
        assert_eq!(
            decode_bq_value(&json!("3q0="), &bytes_field),
            Value::Text("X'DEAD'".into())
        );
        let struct_field = SchemaField {
            name: "s".into(),
            field_type: "RECORD".into(),
            mode: None,
            fields: vec![
                SchemaField {
                    name: "k".into(),
                    field_type: "STRING".into(),
                    mode: None,
                    fields: vec![],
                    description: None,
                },
                SchemaField {
                    name: "n".into(),
                    field_type: "INT64".into(),
                    mode: None,
                    fields: vec![],
                    description: None,
                },
            ],
            description: None,
        };
        assert_eq!(
            decode_bq_value(&json!({"f": [{"v": "hi"}, {"v": "7"}]}), &struct_field),
            Value::Text("{\"k\":\"hi\",\"n\":\"7\"}".into())
        );
    }
}
