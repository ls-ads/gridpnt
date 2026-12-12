//! Trino and Presto backend over the blocking `/v1/statement` HTTP REST API.
//! (DB-013, D-032)
//!
//! Safety guarantees:
//! - Supports both `X-Trino-*` and legacy `X-Presto-*` header dialects.
//! - Same-origin validation on every `nextUri` prevents credential leakage or
//!   SSRF if a server redirects to a different host.
//! - Cancelling (`Ctrl-c` / quit), timing out, or stopping early at `row_cap` /
//!   16 MiB sends `DELETE <nextUri>` so the coordinator terminates the query.
//! - Credentials are borrowed from `TRINO_PASSWORD` / `TRINO_TOKEN` (or
//!   `PRESTO_PASSWORD` / `PRESTO_TOKEN`), never stored in `connections.ini`.
//! - Errors carry a fixed `[Trino <errorName>]` prefix so MCP privacy mode
//!   classifies by error name alone without inspecting user data.
//! - Read queries run inside `START TRANSACTION READ ONLY`, rolled back
//!   afterwards, so the server itself refuses writes too. Whether the server
//!   allows that is decided once, by the first `START`, before any query
//!   runs in it: only if the server answers that `START` itself is not
//!   supported (`NOT_SUPPORTED`, in a reply it gave as an answer) do reads
//!   run in autocommit, with `server_read_only_off` saying why. A query's
//!   own error never decides it; a busy server (HTTP 429 or 5xx, a full
//!   queue, too few resources) is retried, then the query is refused; any
//!   other failure of `START` refuses the query and decides nothing.
//!   (SAFE-004)

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value as Json;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use super::cloud_auth::base64_encode;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, Value};
use crate::config::{self, SslMode};

/// Upper bound on `nextUri` hops for a single query.
const MAX_HOPS: usize = 20_000;
/// Cap in-memory cell bytes kept from Trino/Presto results (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// Largest HTTP response body read from Trino/Presto (64 MiB).
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Metadata query timeout.
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum rows read for one catalog listing.
const METADATA_ROW_CAP: usize = 50_000;
/// How long to wait for a transaction to start or roll back.
const TRANSACTION_TIMEOUT: Duration = Duration::from_secs(30);
/// The transaction-id header value that asks the server to allow a
/// `START TRANSACTION` on this request.
const NO_TRANSACTION_YET: &str = "NONE";
/// How many times to send `START TRANSACTION READ ONLY` when the server
/// fails transiently (HTTP 429 or 5xx, a dropped connection, a busy
/// coordinator). (SAFE-004)
const START_ATTEMPTS: u32 = 3;
/// The wait before the first retry; it doubles after each one.
const START_RETRY_DELAY: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HeaderDialect {
    #[default]
    Trino,
    Presto,
}

impl HeaderDialect {
    fn prefix(self) -> &'static str {
        match self {
            HeaderDialect::Trino => "X-Trino",
            HeaderDialect::Presto => "X-Presto",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Auth {
    None,
    Basic(String),
    Bearer(String),
}

#[derive(Debug, Clone)]
pub struct Credentials {
    /// Coordinator base URL (`https://trino.example.com` or `http://127.0.0.1:8080`), no trailing slash.
    pub base_url: String,
    pub user: String,
    pub auth: Auth,
    pub catalog: Option<String>,
    pub schema: Option<String>,
    pub role: Option<String>,
    pub dialect: HeaderDialect,
    pub trust_server_certificate: bool,
}

impl Credentials {
    pub fn from_config(cfg: &config::Trino) -> Result<Self> {
        let base_url = normalise_endpoint(&cfg.host, cfg.port, cfg.sslmode)?;
        let dialect = if cfg.presto_headers {
            HeaderDialect::Presto
        } else {
            HeaderDialect::Trino
        };
        let user = cfg
            .user
            .clone()
            .or_else(|| std::env::var("TRINO_USER").ok().filter(|v| !v.is_empty()))
            .or_else(|| std::env::var("PRESTO_USER").ok().filter(|v| !v.is_empty()))
            .or_else(|| std::env::var("USER").ok().filter(|v| !v.is_empty()))
            .or_else(|| std::env::var("USERNAME").ok().filter(|v| !v.is_empty()))
            .unwrap_or_else(|| "gridpnt".into());

        let token = std::env::var("TRINO_TOKEN")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var("PRESTO_TOKEN").ok().filter(|v| !v.is_empty()));
        let password = std::env::var("TRINO_PASSWORD")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var("PRESTO_PASSWORD").ok().filter(|v| !v.is_empty()));

        let auth = if let Some(tok) = token {
            Auth::Bearer(tok)
        } else if let Some(pw) = password {
            Auth::Basic(base64_encode(format!("{user}:{pw}").as_bytes()))
        } else {
            Auth::None
        };

        Ok(Credentials {
            base_url,
            user,
            auth,
            catalog: cfg.catalog.clone(),
            schema: cfg.schema.clone(),
            role: cfg.role.clone(),
            dialect,
            trust_server_certificate: cfg.trust_server_certificate,
        })
    }
}

struct Pin {
    catalog: String,
    schema: Option<String>,
}

#[derive(Default)]
struct Running {
    next_uri: Mutex<Option<String>>,
    cancel_requested: AtomicBool,
    /// Whether the last statement failed in a way worth retrying: an HTTP
    /// 429 or 5xx, a dropped connection, or an error saying the server is
    /// busy, rather than an answer about the statement.
    transient_failure: AtomicBool,
    /// Whether the last statement's error came with an HTTP status other
    /// than 2xx: from a proxy, or a server not answering the statement.
    http_failure: AtomicBool,
}

struct ActiveUri<'a>(&'a Running);

impl Drop for ActiveUri<'_> {
    fn drop(&mut self) {
        *self.0.next_uri.lock().unwrap() = None;
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StatementReply {
    #[serde(rename = "nextUri")]
    next_uri: Option<String>,
    columns: Option<Vec<TrinoColumn>>,
    data: Option<Vec<Vec<Json>>>,
    error: Option<TrinoError>,
    /// The `{prefix}-Started-Transaction-Id` response header, when present.
    #[serde(skip)]
    started_transaction_id: Option<String>,
}

/// What a finished statement gave back.
struct Finished {
    rows: ResultSet,
    /// The id of the transaction it started, if it was `START TRANSACTION`.
    started_transaction_id: Option<String>,
}

/// How starting the read-only transaction went. (SAFE-004)
enum ReadOnlyStart {
    Started(String),
    /// The server refused it; the reason says why.
    Refused(String),
}

/// Whether reads run in a read-only transaction on this connection.
/// Decided once, by the first `START TRANSACTION READ ONLY`. (SAFE-004)
enum ReadOnlyMode {
    /// No `START` has been answered yet.
    Undecided,
    /// The server started one: every read runs in one from now on.
    On,
    /// The server refused it; reads run in autocommit, and this says why.
    Off(String),
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct TrinoColumn {
    name: String,
    #[serde(rename = "type")]
    type_name: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TrinoError {
    #[serde(rename = "errorName")]
    error_name: String,
    #[serde(rename = "errorType")]
    error_type: String,
    message: String,
}

impl TrinoError {
    /// Whether the error says the server is busy rather than anything about
    /// the statement: worth sending again after a wait. (SAFE-004)
    fn is_busy(&self) -> bool {
        const BUSY: &[&str] = &[
            "QUERY_QUEUE_FULL",
            "SERVER_STARTING_UP",
            "SERVER_SHUTTING_DOWN",
            "NO_NODES_AVAILABLE",
            "TOO_MANY_REQUESTS_FAILED",
            "CLUSTER_OUT_OF_MEMORY",
        ];
        self.error_type == "INSUFFICIENT_RESOURCES" || BUSY.contains(&self.error_name.as_str())
    }
}

pub struct Trino {
    agent: Agent,
    creds: Arc<Credentials>,
    label: String,
    pins: Vec<Pin>,
    running: Arc<Running>,
    write_enabled: bool,
    /// Whether reads run in a read-only transaction. (SAFE-004)
    read_only: ReadOnlyMode,
}

impl Trino {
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
                .timeout_global(Some(Duration::from_secs(60)))
                .http_status_as_error(false)
                .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION")))
                .build(),
        );
        let pins = pins
            .iter()
            .map(|p| match p.split_once('.') {
                Some((cat, sch)) => Pin {
                    catalog: cat.to_string(),
                    schema: Some(sch.to_string()),
                },
                None => Pin {
                    catalog: p.clone(),
                    schema: None,
                },
            })
            .collect();
        Trino {
            agent,
            creds: Arc::new(creds),
            label,
            pins,
            running: Arc::new(Running::default()),
            write_enabled: false,
            read_only: ReadOnlyMode::Undecided,
        }
    }

    pub fn with_write_enabled(mut self, enabled: bool) -> Self {
        self.write_enabled = enabled;
        self
    }

    /// Run one statement in autocommit, clearing any earlier cancel first.
    fn execute(&self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        self.running.cancel_requested.store(false, Ordering::SeqCst);
        Ok(self.run_statement(sql, limits, None)?.rows)
    }

    /// Run a read inside `START TRANSACTION READ ONLY` and roll it back
    /// afterwards, so the server refuses any write as well as gridpnt's
    /// guard. Returns `Ok(None)` when the first `START` on this connection is
    /// refused, with the reason kept in `read_only`; the read then runs in
    /// autocommit. The read's own error is returned as it is: SQL can be
    /// written to fail in any way, so it must never turn read-only off.
    /// (SAFE-004)
    fn query_read_only(&mut self, sql: &str, limits: &Limits) -> Result<Option<ResultSet>> {
        let transaction_id = match self.start_read_only_retrying(limits)? {
            ReadOnlyStart::Started(id) => id,
            ReadOnlyStart::Refused(reason) => {
                if matches!(self.read_only, ReadOnlyMode::On) {
                    // Read-only worked on this connection, so a refusal now
                    // is a failure, not a reason to drop it.
                    return Err(format!("{reason}; the query was not run"));
                }
                self.read_only = ReadOnlyMode::Off(reason);
                return Ok(None);
            }
        };
        self.read_only = ReadOnlyMode::On;
        let result = self.run_statement(sql, limits, Some(&transaction_id));
        self.roll_back(&transaction_id);
        result.map(|finished| Some(finished.rows))
    }

    /// `start_read_only`, sent again after a transient failure. A failure
    /// that lasts is returned as an error, never taken as a refusal, so a
    /// struggling server cannot turn read-only off. (SAFE-004)
    fn start_read_only_retrying(&self, limits: &Limits) -> Result<ReadOnlyStart> {
        let mut delay = START_RETRY_DELAY;
        let mut attempt = 1;
        loop {
            match self.start_read_only(limits) {
                Err(_) if attempt < START_ATTEMPTS && self.running.transient_failure.load(Ordering::SeqCst) => {
                    if sleep_interruptible(delay, &self.running.cancel_requested) {
                        return Err("cancelled".into());
                    }
                    delay *= 2;
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    /// Send `START TRANSACTION READ ONLY` and return the id the server gave it.
    fn start_read_only(&self, limits: &Limits) -> Result<ReadOnlyStart> {
        let limits = Limits {
            row_cap: limits.row_cap,
            timeout: limits.timeout.min(TRANSACTION_TIMEOUT),
        };
        let finished = match self.run_statement("START TRANSACTION READ ONLY", &limits, Some(NO_TRANSACTION_YET)) {
            Ok(finished) => finished,
            // Only the server answering that START itself is not supported
            // is a refusal. A transient failure, cancel, timeout, an
            // unreachable server, a proxy's status or any other error is
            // not, and is returned as it is, so the query is refused.
            Err(err)
                if error_category(&err) == "NOT_SUPPORTED"
                    && !self.running.http_failure.load(Ordering::SeqCst)
                    && !self.running.transient_failure.load(Ordering::SeqCst) =>
            {
                // The category only: `status` shows this reason. (SAFE-004)
                return Ok(ReadOnlyStart::Refused(
                    "Trino refused START TRANSACTION READ ONLY (NOT_SUPPORTED)".into(),
                ));
            }
            Err(err) => return Err(err),
        };
        match finished.started_transaction_id {
            Some(id) => Ok(ReadOnlyStart::Started(id)),
            None => Err("Trino gave no transaction id for START TRANSACTION READ ONLY; the query was not run".into()),
        }
    }

    /// End the read-only transaction. Best effort: a transaction left open
    /// only ever read, and the server drops it when it times out.
    fn roll_back(&self, transaction_id: &str) {
        // The query is over, so a cancel meant for it must not stop the rollback.
        self.running.cancel_requested.store(false, Ordering::SeqCst);
        let limits = Limits {
            row_cap: 1,
            timeout: TRANSACTION_TIMEOUT,
        };
        let _ = self.run_statement("ROLLBACK", &limits, Some(transaction_id));
    }

    /// Send one statement and follow `nextUri` until it is done. With
    /// `transaction_id`, every request carries `{prefix}-Transaction-Id`.
    /// A cancel requested before this starts still applies.
    fn run_statement(&self, sql: &str, limits: &Limits, transaction_id: Option<&str>) -> Result<Finished> {
        *self.running.next_uri.lock().unwrap() = None;
        self.running.transient_failure.store(false, Ordering::SeqCst);
        self.running.http_failure.store(false, Ordering::SeqCst);
        let _active = ActiveUri(&self.running);

        let started = Instant::now();
        let stmt_url = format!("{}/v1/statement", self.creds.base_url);
        if self.running.cancel_requested.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let mut reply = self
            .post_statement(&stmt_url, sql, transaction_id)
            .map_err(|e| self.map_cancel_err(e))?;
        let mut started_transaction_id = None;

        let mut columns: Vec<String> = Vec::new();
        let mut column_types: Vec<String> = Vec::new();
        let mut rows: Vec<Vec<Value>> = Vec::new();
        let mut bytes_kept = 0usize;
        let mut truncated = false;
        let mut hops = 0usize;
        let mut poll_ms = 50u64;

        loop {
            if let Some(err) = reply.error {
                if err.is_busy() {
                    self.running.transient_failure.store(true, Ordering::SeqCst);
                }
                return Err(self.map_cancel_err(format_trino_error(&err)));
            }
            if reply.started_transaction_id.is_some() {
                started_transaction_id = reply.started_transaction_id.take();
            }
            if columns.is_empty()
                && let Some(cols) = reply.columns
            {
                columns = cols.iter().map(|c| c.name.clone()).collect();
                column_types = cols.iter().map(|c| c.type_name.clone()).collect();
            }

            let had_rows = reply.data.as_ref().is_some_and(|d| !d.is_empty());
            if let Some(data) = reply.data
                && !append_trino_rows(
                    data,
                    &column_types,
                    limits.row_cap,
                    &mut rows,
                    &mut bytes_kept,
                    &mut truncated,
                )
            {
                if let Some(uri) = reply.next_uri.filter(|u| same_origin(&self.creds.base_url, u)) {
                    cancel_uri(&self.agent, &self.creds, &uri);
                }
                break;
            }

            let Some(next_uri) = reply.next_uri.filter(|u| !u.is_empty()) else {
                break;
            };
            if !same_origin(&self.creds.base_url, &next_uri) {
                return Err("refused Trino redirect to a different host".into());
            }
            *self.running.next_uri.lock().unwrap() = Some(next_uri.clone());

            if self.running.cancel_requested.load(Ordering::SeqCst) {
                cancel_uri(&self.agent, &self.creds, &next_uri);
                return Err("cancelled".into());
            }
            let Some(remaining) = limits.timeout.checked_sub(started.elapsed()) else {
                cancel_uri(&self.agent, &self.creds, &next_uri);
                return Err(format!("timed out after {} s", limits.timeout.as_secs()));
            };
            hops += 1;
            if hops >= MAX_HOPS {
                cancel_uri(&self.agent, &self.creds, &next_uri);
                truncated = true;
                break;
            }

            if !had_rows {
                if sleep_interruptible(
                    Duration::from_millis(poll_ms).min(remaining),
                    &self.running.cancel_requested,
                ) {
                    cancel_uri(&self.agent, &self.creds, &next_uri);
                    return Err("cancelled".into());
                }
                poll_ms = (poll_ms + 50).min(300);
            } else {
                poll_ms = 50;
            }

            reply = self
                .get_next(&next_uri, transaction_id)
                .map_err(|e| self.map_cancel_err(e))?;
        }

        if self.running.cancel_requested.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }

        Ok(Finished {
            rows: ResultSet {
                columns,
                column_types,
                rows,
                truncated,
            },
            started_transaction_id,
        })
    }

    fn post_statement(&self, url: &str, sql: &str, transaction_id: Option<&str>) -> Result<StatementReply> {
        let p = self.creds.dialect.prefix();
        let mut req = self
            .agent
            .post(url)
            .header(&format!("{p}-User"), &self.creds.user)
            .header(&format!("{p}-Source"), "gridpnt")
            .header("Accept", "application/json")
            .content_type("text/plain; charset=utf-8");
        if let Some(cat) = &self.creds.catalog {
            req = req.header(&format!("{p}-Catalog"), cat);
        }
        if let Some(sch) = &self.creds.schema {
            req = req.header(&format!("{p}-Schema"), sch);
        }
        if let Some(role) = &self.creds.role {
            req = req.header(&format!("{p}-Role"), role);
        }
        if let Some(id) = transaction_id {
            req = req.header(&format!("{p}-Transaction-Id"), id);
        }
        req = apply_auth(req, &self.creds.auth);
        self.read_reply(req.send(sql), p)
    }

    /// Read a reply, noting in `transient_failure` whether a failure is one
    /// worth retrying: no answer at all, HTTP 429 or 5xx from the coordinator
    /// or a proxy in front of it, or an error saying the server is busy; and
    /// in `http_failure` whether it came with a status other than 2xx.
    /// (SAFE-004)
    fn read_reply(
        &self,
        sent: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
        prefix: &str,
    ) -> Result<StatementReply> {
        let mut resp = match sent {
            Ok(resp) => resp,
            // A refused certificate is not transient: asking again gets the
            // same certificate.
            Err(e) if crate::backend::endpoint::certificate_refused(&e) => {
                return Err(format!(
                    "{} by Trino at {}: {e}; the operating system's trust store does not trust it",
                    crate::backend::endpoint::CERTIFICATE_REFUSED,
                    self.creds.base_url
                ));
            }
            Err(e) => {
                self.running.transient_failure.store(true, Ordering::SeqCst);
                return Err(format!("cannot reach Trino at {}: {e}", self.creds.base_url));
            }
        };
        let status = resp.status();
        let server_failed = status.is_server_error() || status.as_u16() == 429;
        if !status.is_success() {
            self.running.http_failure.store(true, Ordering::SeqCst);
        }
        let reply = parse_statement_response(&mut resp, prefix);
        if let Err(err) = &reply
            && (server_failed || err.starts_with("could not read reply"))
        {
            self.running.transient_failure.store(true, Ordering::SeqCst);
        }
        reply
    }

    fn get_next(&self, url: &str, transaction_id: Option<&str>) -> Result<StatementReply> {
        let p = self.creds.dialect.prefix();
        let mut req = self
            .agent
            .get(url)
            .header(&format!("{p}-User"), &self.creds.user)
            .header(&format!("{p}-Source"), "gridpnt")
            .header("Accept", "application/json");
        if let Some(id) = transaction_id {
            req = req.header(&format!("{p}-Transaction-Id"), id);
        }
        req = apply_auth(req, &self.creds.auth);
        self.read_reply(req.call(), p)
    }

    fn map_cancel_err(&self, err: String) -> String {
        if self.running.cancel_requested.load(Ordering::SeqCst) {
            "cancelled".into()
        } else {
            err
        }
    }

    fn run_metadata(&self, sql: &str) -> Result<ResultSet> {
        let limits = Limits {
            row_cap: METADATA_ROW_CAP,
            timeout: METADATA_TIMEOUT,
        };
        self.execute(sql, &limits)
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
        let rs = self.run_metadata("SHOW CATALOGS")?;
        let mut nodes: Vec<CatalogNode> = rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, 0)?;
                Some(CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Catalog,
                    detail: String::new(),
                    has_children: true,
                })
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn schemas(&self, catalog: &str) -> Result<Vec<CatalogNode>> {
        if !self.pins.is_empty() {
            let pinned_all = self.pins.iter().any(|p| p.catalog == catalog && p.schema.is_none());
            if !pinned_all {
                let mut names: Vec<&str> = self
                    .pins
                    .iter()
                    .filter(|p| p.catalog == catalog)
                    .filter_map(|p| p.schema.as_deref())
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
        let rs = self.run_metadata(&format!("SHOW SCHEMAS FROM {}", quote(catalog)))?;
        let mut nodes: Vec<CatalogNode> = rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, 0)?;
                if name.eq_ignore_ascii_case("information_schema") {
                    return None;
                }
                Some(CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Schema,
                    detail: String::new(),
                    has_children: true,
                })
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn relations(&self, catalog: &str, schema: &str) -> Result<Vec<CatalogNode>> {
        let info_sql = format!(
            "SELECT table_name, table_type FROM {}.information_schema.tables \
             WHERE table_schema = '{}' ORDER BY table_name",
            quote(catalog),
            escape_literal(schema)
        );
        if let Ok(rs) = self.run_metadata(&info_sql) {
            let mut nodes: Vec<CatalogNode> = rs
                .rows
                .iter()
                .filter_map(|row| {
                    let name = cell_str(row, 0)?;
                    let ty = cell_str(row, 1).unwrap_or("");
                    let kind = if ty.to_ascii_uppercase().contains("VIEW") {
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
                .collect();
            nodes.sort_by(|a, b| a.name.cmp(&b.name));
            return Ok(nodes);
        }

        // Fallback when a custom connector does not expose `information_schema`.
        let rs = self.run_metadata(&format!("SHOW TABLES FROM {}.{}", quote(catalog), quote(schema)))?;
        let mut nodes: Vec<CatalogNode> = rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, 0)?;
                Some(CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Table,
                    detail: String::new(),
                    has_children: true,
                })
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn columns(&self, catalog: &str, schema: &str, table: &str) -> Result<Vec<CatalogNode>> {
        let rs = self.run_metadata(&format!(
            "DESCRIBE {}.{}.{}",
            quote(catalog),
            quote(schema),
            quote(table)
        ))?;
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let name = cell_str(row, 0)?.to_string();
                let ty = cell_str(row, 1).unwrap_or("").to_string();
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail: ty,
                    has_children: false,
                })
            })
            .collect())
    }
}

impl Backend for Trino {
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
            [] => self.catalogs(),
            [catalog] => self.schemas(catalog),
            [catalog, schema] => self.relations(catalog, schema),
            [catalog, schema, table] => self.columns(catalog, schema, table),
            _ => Ok(Vec::new()),
        }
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
                    || word.eq_ignore_ascii_case("row")
                    || word.eq_ignore_ascii_case("hyperloglog")
                    || word.eq_ignore_ascii_case("p4hyperloglog")
                    || word.eq_ignore_ascii_case("qdigest")
                    || word.eq_ignore_ascii_case("tdigest")
                    || word.eq_ignore_ascii_case("sphericalgeography")
                    || word.eq_ignore_ascii_case("bingtile")
            })
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [catalog, schema, table] => Some(format!("{}.{}.{}", quote(catalog), quote(schema), quote(table))),
            _ => None,
        }
    }

    /// Reads run in a read-only transaction unless the server refused the
    /// first one on this connection; then they run in autocommit, which
    /// gridpnt's statement guard already limits to a single read. (SAFE-004)
    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        // Cleared once here, not per statement, so a cancel that lands
        // between starting the transaction and sending the read still counts.
        self.running.cancel_requested.store(false, Ordering::SeqCst);
        if !matches!(self.read_only, ReadOnlyMode::Off(_))
            && let Some(rows) = self.query_read_only(sql, limits)?
        {
            return Ok(rows);
        }
        Ok(self.run_statement(sql, limits, None)?.rows)
    }

    fn server_read_only_off(&self) -> Option<String> {
        match &self.read_only {
            ReadOnlyMode::Off(reason) => Some(reason.clone()),
            ReadOnlyMode::Undecided | ReadOnlyMode::On => None,
        }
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
            let uri = running.next_uri.lock().unwrap().clone();
            if let Some(uri) = uri {
                cancel_uri(&agent, &creds, &uri);
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Helpers & Decoding
// ---------------------------------------------------------------------------

fn apply_auth<B>(req: ureq::RequestBuilder<B>, auth: &Auth) -> ureq::RequestBuilder<B> {
    match auth {
        Auth::None => req,
        Auth::Basic(b64) => req.header("Authorization", &format!("Basic {b64}")),
        Auth::Bearer(tok) => req.header("Authorization", &format!("Bearer {tok}")),
    }
}

fn cancel_uri(agent: &Agent, creds: &Credentials, uri: &str) {
    let p = creds.dialect.prefix();
    let req = agent
        .delete(uri)
        .config()
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .header(&format!("{p}-User"), &creds.user)
        .header(&format!("{p}-Source"), "gridpnt");
    let _ = apply_auth(req, &creds.auth).call();
}

/// Read a `/v1/statement` reply; `prefix` names its headers (`X-Trino`).
fn parse_statement_response(resp: &mut ureq::http::Response<ureq::Body>, prefix: &str) -> Result<StatementReply> {
    let status = resp.status().as_u16();
    let started_transaction_id = resp
        .headers()
        .get(format!("{prefix}-Started-Transaction-Id"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let text = resp
        .body_mut()
        .with_config()
        .limit(MAX_BODY_BYTES)
        .read_to_string()
        .map_err(|e| format!("could not read reply from Trino: {e}"))?;
    if !(200..300).contains(&status) {
        if let Ok(parsed) = serde_json::from_str::<StatementReply>(&text)
            && let Some(err) = parsed.error
        {
            return Err(format_trino_error(&err));
        }
        let msg = text.trim();
        return Err(if msg.is_empty() {
            format!("Trino returned HTTP {status}")
        } else {
            format!("Trino returned HTTP {status}: {msg}")
        });
    }
    let clean = if text.trim().is_empty() { "{}" } else { &text };
    let mut reply: StatementReply =
        serde_json::from_str(clean).map_err(|e| format!("unexpected reply from Trino: {e}"))?;
    reply.started_transaction_id = started_transaction_id;
    Ok(reply)
}

/// The error name in `[Trino <name>] <message>`.
fn trino_error_name(err: &str) -> Option<&str> {
    err.strip_prefix("[Trino ")?.split_once(']').map(|(name, _)| name)
}

/// An error's name, such as `NOT_SUPPORTED`, when it is one; otherwise
/// `ERROR`. Only names made of capitals and underscores pass, so no text
/// from the server reaches `status`. (SAFE-004)
fn error_category(err: &str) -> &str {
    trino_error_name(err)
        .filter(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
        .unwrap_or("ERROR")
}

fn format_trino_error(err: &TrinoError) -> String {
    let name = if err.error_name.is_empty() {
        "ERROR"
    } else {
        err.error_name.as_str()
    };
    let msg = if err.message.trim().is_empty() {
        "no details given"
    } else {
        err.message.trim()
    };
    format!("[Trino {name}] {msg}")
}

fn append_trino_rows(
    raw_rows: Vec<Vec<Json>>,
    column_types: &[String],
    row_cap: usize,
    rows: &mut Vec<Vec<Value>>,
    bytes_kept: &mut usize,
    truncated: &mut bool,
) -> bool {
    let col_count = column_types.len();
    for raw in raw_rows {
        let mut decoded = Vec::with_capacity(col_count.max(raw.len()));
        let mut row_bytes = 0usize;
        for (i, cell) in raw.into_iter().enumerate() {
            let ty = column_types.get(i).map(String::as_str).unwrap_or("");
            let val = decode_trino_cell(cell, ty);
            row_bytes += value_bytes(&val);
            decoded.push(val);
        }
        if decoded.len() < col_count {
            decoded.resize(col_count, Value::Null);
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

fn decode_trino_cell(cell: Json, declared_type: &str) -> Value {
    if cell.is_null() {
        return Value::Null;
    }
    let base = declared_type
        .split('(')
        .next()
        .unwrap_or(declared_type)
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "bigint" | "integer" | "smallint" | "tinyint" => match &cell {
            Json::Number(n) => n
                .as_i64()
                .map(Value::Integer)
                .unwrap_or_else(|| Value::Decimal(n.to_string())),
            Json::String(s) => s
                .parse::<i64>()
                .map(Value::Integer)
                .unwrap_or_else(|_| Value::Decimal(s.clone())),
            _ => Value::Text(cell.to_string()),
        },
        "decimal" => match cell {
            Json::String(s) => Value::Decimal(s),
            Json::Number(n) => Value::Decimal(n.to_string()),
            other => Value::Text(other.to_string()),
        },
        "double" | "real" => match &cell {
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
            _ => Value::Text(cell.to_string()),
        },
        "boolean" => match cell {
            Json::Bool(b) => Value::Text(if b { "true" } else { "false" }.into()),
            Json::String(s) => Value::Text(s.to_ascii_lowercase()),
            other => Value::Text(other.to_string()),
        },
        "varbinary" => match cell.as_str().and_then(decode_b64_to_hex) {
            Some(hex) => Value::Text(format!("X'{hex}'")),
            None => Value::Text(cell.as_str().map(str::to_string).unwrap_or_else(|| cell.to_string())),
        },
        _ => match cell {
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
        },
    }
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

pub fn normalise_endpoint(host: &str, port: Option<u16>, sslmode: Option<SslMode>) -> Result<String> {
    let trimmed = host.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Trino/Presto host cannot be empty".into());
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        return Ok(append_port_if_missing("https", rest, port));
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let host_only = host_part(rest);
        let allow_plain = is_loopback(host_only) || matches!(sslmode, Some(SslMode::Disable));
        if !allow_plain {
            return Err(format!(
                "refusing plain HTTP to non-local Trino host `{host_only}` (use `https://` or explicitly set `sslmode = disable`)"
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
    let default_port = port.or(Some(if use_http { 8080 } else { 443 }));
    Ok(append_port_if_missing(scheme, trimmed, default_port))
}

fn same_origin(base_url: &str, target: &str) -> bool {
    fn origin(u: &str) -> Option<(&str, &str)> {
        let (scheme, rest) = u.split_once("://")?;
        let auth = rest.split('/').next()?;
        Some((scheme, auth))
    }
    match (origin(base_url), origin(target)) {
        (Some((s1, a1)), Some((s2, a2))) => s1.eq_ignore_ascii_case(s2) && a1.eq_ignore_ascii_case(a2),
        _ => false,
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

fn escape_literal(text: &str) -> String {
    text.replace('\'', "''")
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
    fn normalises_trino_endpoints_and_checks_same_origin() {
        assert_eq!(
            normalise_endpoint("127.0.0.1", None, None).unwrap(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            normalise_endpoint("trino.corp.internal", Some(8443), None).unwrap(),
            "https://trino.corp.internal:8443"
        );
        assert!(normalise_endpoint("http://trino.corp.internal:8080", None, None).is_err());
        assert!(same_origin(
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8080/v1/statement/queued/1"
        ));
        assert!(!same_origin(
            "http://127.0.0.1:8080",
            "http://evil.example.com:8080/v1/statement/queued/1"
        ));
    }

    #[test]
    fn decodes_trino_json_types() {
        assert_eq!(decode_trino_cell(serde_json::json!(42), "bigint"), Value::Integer(42));
        assert_eq!(
            decode_trino_cell(serde_json::json!("19.95"), "decimal(10,2)"),
            Value::Decimal("19.95".into())
        );
        assert_eq!(
            decode_trino_cell(serde_json::json!("3q0="), "varbinary"),
            Value::Text("X'DEAD'".into())
        );
        assert!(matches!(
            decode_trino_cell(serde_json::json!("NaN"), "double"),
            Value::Real(x) if x.is_nan()
        ));
    }
}
