//! Azure Monitor Logs: Log Analytics workspaces (Microsoft Sentinel's
//! included) and Application Insights apps, queried with KQL over the Logs
//! query API. (DB-043)
//!
//! - Queries: `POST <api>/v1/workspaces/<id>/query` (or `/v1/apps/<id>/query`)
//!   with `{"query", "timespan"}`. The KQL guard checks every query; gridpnt
//!   appends `| take <cap + 1>`, so the server stops one row past the cap, and
//!   `Prefer: wait=<seconds>` bounds the server's work by gridpnt's timeout.
//!   The API only runs queries: Sentinel's table-writing jobs and Log
//!   Analytics' control commands live elsewhere and are never called.
//! - Catalog: `GET .../metadata`, the tables and their columns.
//! - Token: `AZURE_MONITOR_TOKEN`, or `az` for the API's own origin
//!   (`https://api.loganalytics.io`, `https://api.applicationinsights.io`, or a
//!   sovereign cloud's). It goes only to those hosts over HTTPS; a loopback
//!   address (a test server) gets one only from the variable. (SAFE-009)
//! - Errors start with `[AzureMonitor <code>]`, the innermost error code (or
//!   `http_<status>`), never the server's message. (D-024)

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use ureq::Agent;

use super::enterprise::Operation;
use super::kusto::rows::{safe_code, value};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, auth_ext, endpoint};
use crate::config::{self, MonitorTarget};
use crate::guard;

const PREVIEW_ROWS: usize = 100;
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// The Logs API returns at most 64 MB; read no more than that.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Entra tokens last an hour; mint a new one well before that.
const TOKEN_REFRESH: Duration = Duration::from_secs(45 * 60);
/// Hosts an Azure Monitor token may be sent to.
const TOKEN_HOSTS: &[&str] = &[
    "api.loganalytics.io",
    "api.applicationinsights.io",
    "api.loganalytics.us",
    "api.applicationinsights.us",
    "api.loganalytics.azure.cn",
    "api.applicationinsights.azure.cn",
];

/// How requests are authorised.
pub enum Auth {
    /// No token: a local test server.
    None,
    /// A fixed bearer token.
    Token(String),
    /// A token from `az` for this resource, minted when needed.
    AzureCli { resource: String },
}

pub struct Credentials {
    /// The API's origin.
    pub base_url: String,
    /// `/v1/workspaces/<id>` or `/v1/apps/<id>`.
    pub path: String,
    pub timespan: Option<String>,
    pub auth: Auth,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::AzureMonitor) -> Result<Self> {
        let (default_host, path) = match &cfg.target {
            MonitorTarget::Workspace(id) => ("https://api.loganalytics.io", format!("/v1/workspaces/{id}")),
            MonitorTarget::App(id) => ("https://api.applicationinsights.io", format!("/v1/apps/{id}")),
        };
        let host = cfg.host.as_deref().unwrap_or(default_host);
        let base_url = endpoint::base_url("Azure Monitor", host, None, cfg.sslmode, 443)?;
        let name = super::gcp::host_name(&base_url).to_ascii_lowercase();
        let trusted = base_url.starts_with("https://") && TOKEN_HOSTS.contains(&name.as_str());
        let variable = std::env::var("AZURE_MONITOR_TOKEN")
            .ok()
            .filter(|t| !t.trim().is_empty());
        let auth = match variable {
            Some(token) if trusted || endpoint::is_loopback(&name) => Auth::Token(token.trim().to_string()),
            None if endpoint::is_loopback(&name) => Auth::None,
            _ if trusted => Auth::AzureCli {
                resource: base_url.clone(),
            },
            _ => {
                return Err(format!(
                    "refusing to send an Azure Monitor token to `{name}`: its query API lives on api.loganalytics.io or api.applicationinsights.io"
                ));
            }
        };
        Ok(Credentials {
            base_url,
            path,
            timespan: cfg.timespan.clone(),
            auth,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

struct Client {
    agent: Agent,
    creds: Credentials,
    /// A token from `az` and when it was minted.
    token: Mutex<Option<(String, Instant)>>,
}

impl Client {
    fn authorization(&self) -> Result<Option<String>> {
        let resource = match &self.creds.auth {
            Auth::None => return Ok(None),
            Auth::Token(token) => return Ok(Some(format!("Bearer {token}"))),
            Auth::AzureCli { resource } => resource,
        };
        let mut cached = self.token.lock().unwrap();
        if cached
            .as_ref()
            .is_none_or(|(_, minted)| minted.elapsed() >= TOKEN_REFRESH)
        {
            let token = auth_ext::az_access_token(&["--resource", resource])
                .map_err(|e| format!("no token for Azure Monitor: {e} (or set AZURE_MONITOR_TOKEN)"))?;
            *cached = Some((token, Instant::now()));
        }
        Ok(cached.as_ref().map(|(token, _)| format!("Bearer {token}")))
    }

    /// Send a request to `<base><path><suffix>` and return its JSON reply.
    fn send(&self, suffix: &str, body: Option<&Json>, timeout: Duration) -> Result<Json> {
        let url = format!("{}{}{suffix}", self.creds.base_url, self.creds.path);
        let wait = timeout.as_secs().clamp(1, 600);
        let result = match body {
            Some(body) => {
                let mut request = self
                    .agent
                    .post(&url)
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json")
                    .header("Content-Type", "application/json")
                    .header("Prefer", &format!("wait={wait}"));
                if let Some(value) = self.authorization()? {
                    request = request.header("Authorization", &value);
                }
                request.send(body.to_string().as_bytes())
            }
            None => {
                let mut request = self
                    .agent
                    .get(&url)
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json");
                if let Some(value) = self.authorization()? {
                    request = request.header("Authorization", &value);
                }
                request.call()
            }
        };
        let mut response = result.map_err(|e| match e {
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach Azure Monitor: {other}"),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| format!("could not read the reply from Azure Monitor: {e}"))?;
        let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        if (200..300).contains(&status) {
            return Ok(reply);
        }
        Err(error(status, &reply))
    }
}

/// `[AzureMonitor <code>] <message>`: the code of the innermost error that
/// has one, else `http_<status>`.
fn error(status: u16, reply: &Json) -> String {
    let mut code = None;
    let mut message = reply["error"]["message"].as_str().unwrap_or("");
    let mut node = &reply["error"];
    while node.is_object() {
        if let Some(c) = node["code"].as_str().map(safe_code).filter(|c| !c.is_empty()) {
            code = Some(c);
        }
        if let Some(m) = node["message"].as_str() {
            message = m;
        }
        node = &node["innererror"];
    }
    let code = code.unwrap_or_else(|| format!("http_{status}"));
    let message = if message.is_empty() {
        format!("HTTP {status}")
    } else {
        message.to_string()
    };
    format!("[AzureMonitor {code}] {message}")
}

/// The first table of a query reply, at most `cap` rows.
fn table(reply: &Json, cap: usize) -> Result<ResultSet> {
    let primary = &reply["tables"][0];
    let columns = primary["columns"]
        .as_array()
        .ok_or("[AzureMonitor reply] the reply has no table")?;
    let types: Vec<String> = columns
        .iter()
        .map(|c| c["type"].as_str().unwrap_or("string").to_string())
        .collect();
    let rows = primary["rows"].as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(ResultSet {
        columns: columns
            .iter()
            .map(|c| c["name"].as_str().unwrap_or("").to_string())
            .collect(),
        rows: rows
            .iter()
            .take(cap)
            .map(|row| {
                let cells = row.as_array().map(Vec::as_slice).unwrap_or_default();
                types
                    .iter()
                    .enumerate()
                    .map(|(i, ty)| value(cells.get(i).unwrap_or(&Json::Null), ty))
                    .collect()
            })
            .collect(),
        truncated: rows.len() > cap,
        column_types: types,
    })
}

/// Each table's name with its columns' names and types.
type Tables = Vec<(String, Vec<(String, String)>)>;

/// A KQL name in brackets, so any table name is safe.
fn quote(name: &str) -> String {
    format!("['{}']", name.replace('\\', "\\\\").replace('\'', "\\'"))
}

pub struct AzureMonitor {
    label: String,
    client: Arc<Client>,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl AzureMonitor {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        AzureMonitor {
            label,
            client: Arc::new(Client {
                agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
                creds,
                token: Mutex::new(None),
            }),
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::AzureMonitor) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    /// Run `text` (already checked) and read at most `cap` rows.
    fn run(&self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let mut body = json!({ "query": format!("{text}\n| take {}", cap.saturating_add(1)) });
        if let Some(span) = &self.client.creds.timespan {
            body["timespan"] = json!(span);
        }
        let op = Operation::new(&self.epoch, timeout);
        let client = Arc::clone(&self.client);
        let reply =
            super::enterprise::http::run(&op, move |op, _job| client.send("/query", Some(&body), op.remaining()?))?;
        table(&reply, cap)
    }

    /// Each table's name and columns, from the metadata API.
    fn metadata(&self) -> Result<Tables> {
        let reply = self.client.send("/metadata", None, CATALOG_TIMEOUT)?;
        let mut tables: Tables = reply["tables"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| {
                let columns = t["columns"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| Some((c["name"].as_str()?.to_string(), c["type"].as_str()?.to_string())))
                    .collect();
                Some((t["name"].as_str()?.to_string(), columns))
            })
            .filter(|(name, _)| self.pins.is_empty() || self.pins.contains(name))
            .collect();
        tables.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(tables)
    }
}

impl Backend for AzureMonitor {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let tables = self.metadata()?;
        Ok(match path {
            [] => tables
                .into_iter()
                .map(|(name, _)| CatalogNode {
                    name,
                    kind: NodeKind::Table,
                    detail: String::new(),
                    has_children: true,
                })
                .collect(),
            [table] => tables
                .into_iter()
                .find(|(name, _)| name == table)
                .map(|(_, columns)| {
                    columns
                        .into_iter()
                        .map(|(name, ty)| CatalogNode {
                            name,
                            kind: NodeKind::Column,
                            detail: ty,
                            has_children: false,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        })
    }

    fn quote_ident(&self, name: &str) -> String {
        quote(name)
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [table] => Some(quote(table)),
            _ => None,
        }
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        Some(format!("{} | take {}", self.relation_sql(path)?, PREVIEW_ROWS + 1))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("{relation}\n| take 100")
        } else {
            format!("{relation}\n| project {}\n| take 100", columns.join(", "))
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Kql, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        // Log Analytics has no control commands; refuse them rather than
        // send what the server cannot run.
        if text.trim_start().starts_with('.') {
            return Err("refused (read-only): Azure Monitor runs queries, not control commands".into());
        }
        self.run(text, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Kql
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
    fn errors_name_the_innermost_code_and_tables_stop_at_the_cap() {
        let reply = json!({"error": {"code": "BadArgumentError", "message": "outer",
            "innererror": {"code": "SyntaxError", "message": "inner", "innererror": {"message": "no code"}}}});
        assert_eq!(error(400, &reply), "[AzureMonitor SyntaxError] no code");
        assert_eq!(error(503, &Json::Null), "[AzureMonitor http_503] HTTP 503");
        let reply = json!({"tables": [{"name": "PrimaryResult",
            "columns": [{"name": "n", "type": "long"}, {"name": "at", "type": "datetime"}],
            "rows": [[1, "2026-01-01T00:00:00Z"], [2, null], [3, null]]}]});
        let rs = table(&reply, 2).unwrap();
        assert_eq!(rs.columns, ["n", "at"]);
        assert_eq!(rs.rows.len(), 2);
        assert!(rs.truncated);
        assert_eq!(quote("we'ird"), "['we\\'ird']");
    }
}
