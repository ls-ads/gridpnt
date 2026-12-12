//! HTTP requests to a Kusto cluster or Fabric Eventhouse. Every error the
//! server reports starts with a fixed `[Kusto <code>]` prefix, so privacy
//! mode can classify it without reading the server's message. (SAFE-009,
//! D-024)
//!
//! Credentials are borrowed: `KUSTO_TOKEN` from the environment, or else a
//! Microsoft Entra ID token from the Azure CLI. A token is only ever sent
//! over TLS; a plain `http://` address (the local emulator) gets none.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use super::rows;
use crate::backend::{Result, ResultSet, auth_ext, cloud_auth, endpoint};
use crate::config;

/// The most bytes read from one reply. Reading stops at the row cap long
/// before this; it only bounds one enormous row.
const MAX_BODY_BYTES: u64 = 128 * 1024 * 1024;
/// The most bytes read from an error reply.
const MAX_ERROR_BYTES: u64 = 1024 * 1024;
/// How long one catalog or cancel request may take.
pub(super) const ADMIN_TIMEOUT: Duration = Duration::from_secs(30);
/// Azure CLI tokens last about an hour; ask for a new one well before.
const TOKEN_REFRESH: Duration = Duration::from_secs(45 * 60);
/// The Entra ID resource for Kusto when the cluster's own address cannot
/// serve as one, as for Fabric Eventhouse.
const KUSTO_RESOURCE: &str = "https://api.kusto.windows.net";
/// The local emulator's port, for a bare loopback host.
const EMULATOR_PORT: u16 = 8080;

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

/// Where credentials come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Auth {
    /// No token: a plain `http://` address, such as the local emulator.
    None,
    /// A bearer token, used as given (`KUSTO_TOKEN`).
    Token(String),
    /// Tokens for this Entra ID resource from the Azure CLI (`az login`),
    /// asked for when first needed and again before they expire.
    AzureCli { resource: String },
}

pub struct Credentials {
    /// `https://host[:port]`, with no trailing slash.
    pub base_url: String,
    /// The database queries run in.
    pub database: String,
    pub auth: Auth,
    pub trust_server_certificate: bool,
}

impl Credentials {
    pub fn from_config(cfg: &config::Kusto) -> Result<Self> {
        let host = cfg.host.trim();
        let default_port = if !host.contains("://") && is_loopback_host(host) {
            EMULATOR_PORT
        } else {
            443
        };
        let base_url = endpoint::base_url("Kusto", host, cfg.port, cfg.sslmode, default_port)?;
        let auth = if base_url.starts_with("http://") {
            Auth::None
        } else if let Some(token) = std::env::var("KUSTO_TOKEN").ok().filter(|t| !t.trim().is_empty()) {
            Auth::Token(token.trim().to_string())
        } else {
            Auth::AzureCli {
                resource: cfg.resource.clone().unwrap_or_else(|| default_resource(&base_url)),
            }
        };
        Ok(Credentials {
            base_url,
            database: cfg.database.clone(),
            auth,
            trust_server_certificate: cfg.trust_server_certificate,
        })
    }
}

/// Whether a bare `host` or `host:port` names this machine.
fn is_loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host.split(':').next().unwrap_or(host),
    };
    endpoint::is_loopback(name)
}

/// The cluster's own address (scheme and host) is the Entra ID resource for
/// Azure Data Explorer; Fabric Eventhouse uses Kusto's shared resource.
fn default_resource(base_url: &str) -> String {
    let rest = base_url.strip_prefix("https://").unwrap_or(base_url);
    let host = rest.split(['/', ':']).next().unwrap_or(rest).to_ascii_lowercase();
    if host.ends_with(".fabric.microsoft.com") {
        KUSTO_RESOURCE.to_string()
    } else {
        format!("https://{host}")
    }
}

/// Which endpoint a request goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Endpoint {
    /// `/v2/rest/query`: KQL queries.
    Query,
    /// `/v1/rest/mgmt`: control commands such as `.show tables`.
    Mgmt,
}

/// One request: text to run in a database, tagged with an id.
pub(super) struct Call<'a> {
    pub endpoint: Endpoint,
    pub database: &'a str,
    pub csl: &'a str,
    pub request_id: &'a str,
    /// Client request properties, sent as `properties.Options`.
    pub options: Json,
    /// Ask the server to run the request read-only (all but `.cancel query`).
    pub read_only: bool,
}

/// Request properties for a query. Kusto does not let a `set` statement in
/// the text change the read-only ones or the timeout.
pub(super) fn query_options(cap: usize, timeout: Duration) -> Json {
    let mut options = command_options(timeout);
    let extra = json!({
        // Nothing leaves the cluster: no callouts (http_request, sql_request
        // ...), no external data or tables, no other clusters, no sandboxed
        // code, and no use of the caller's identity downstream.
        "request_callout_disabled": true,
        "request_external_data_disabled": true,
        "request_external_table_disabled": true,
        "request_remote_entities_disabled": true,
        "request_sandboxed_execution_disabled": true,
        "request_impersonation_disabled": true,
        // Always KQL, never T-SQL.
        "query_language": "csl",
        // The server stops one row past the cap. (SAFE-005)
        "query_take_max_records": cap.saturating_add(1),
        "results_progressive_enabled": false,
    });
    if let (Some(all), Json::Object(extra)) = (options.as_object_mut(), extra) {
        all.extend(extra);
    }
    options
}

/// Request properties for gridpnt's own `.show` commands, and for `.show`
/// commands a user types (which the guard limits to six reads).
pub(super) fn command_options(timeout: Duration) -> Json {
    json!({
        // The server refuses any write for this request. (SAFE-004)
        "request_readonly": true,
        "request_readonly_hardline": true,
        // The server gives up when gridpnt does. (SAFE-005)
        "servertimeout": timespan(timeout),
        "request_app_name": "gridpnt",
    })
}

/// A duration as a Kusto timespan, `[d.]hh:mm:ss`, rounded up to a second.
pub(super) fn timespan(duration: Duration) -> String {
    let mut seconds = duration.as_secs();
    if duration.subsec_nanos() > 0 {
        seconds += 1;
    }
    let seconds = seconds.max(1);
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    let clock = format!("{:02}:{:02}:{:02}", rest / 3600, rest % 3600 / 60, rest % 60);
    if days > 0 { format!("{days}.{clock}") } else { clock }
}

/// A new id for `x-ms-client-request-id`, unique enough that `.cancel query`
/// stops only this request.
pub(super) fn request_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        let n = NEXT_REQUEST.fetch_add(1, Ordering::SeqCst);
        bytes[..8].copy_from_slice(&n.to_le_bytes());
        bytes[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    }
    let hex = cloud_auth::hex_lower(&bytes);
    format!(
        "gridpnt;{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    inner: Arc<Inner>,
}

struct Inner {
    base_url: String,
    auth: Auth,
    /// The last Azure CLI token and when it was fetched.
    token: Mutex<Option<(String, Instant)>>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .disable_verification(creds.trust_server_certificate)
            .build();
        let agent = Agent::new_with_config(
            Agent::config_builder()
                // The proxy the definition names, never one an allowed
                // connection's environment would choose (IFACE-023).
                .proxy(crate::backend::proxy::for_agent())
                .tls_config(tls)
                .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION")))
                // A redirect could carry the token to another host.
                .max_redirects(0)
                .http_status_as_error(false)
                .build(),
        );
        Client {
            agent,
            inner: Arc::new(Inner {
                base_url: creds.base_url,
                auth: creds.auth,
                token: Mutex::new(None),
            }),
        }
    }

    /// The `Authorization` value, asking the Azure CLI again when `fresh`
    /// or when the remembered token is old.
    fn authorization(&self, fresh: bool) -> Result<Option<String>> {
        let resource = match &self.inner.auth {
            Auth::None => return Ok(None),
            Auth::Token(token) => return Ok(Some(format!("Bearer {token}"))),
            Auth::AzureCli { resource } => resource,
        };
        let mut remembered = self.inner.token.lock().unwrap();
        let stale = remembered
            .as_ref()
            .is_none_or(|(_, fetched)| fresh || fetched.elapsed() >= TOKEN_REFRESH);
        if stale {
            let token = auth_ext::az_access_token(&["--resource", resource]).map_err(|e| {
                format!("no token for Kusto: {e} (or set KUSTO_TOKEN, or `oauth_resource` for an unusual cluster)")
            })?;
            *remembered = Some((token, Instant::now()));
        }
        Ok(remembered.as_ref().map(|(token, _)| format!("Bearer {token}")))
    }

    /// Send `call` and read at most `cap` rows of its result. A token the
    /// server refuses (it may have expired) is replaced once.
    pub fn send(&self, call: &Call, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let path = match call.endpoint {
            Endpoint::Query => "/v2/rest/query",
            Endpoint::Mgmt => "/v1/rest/mgmt",
        };
        let url = format!("{}{path}", self.inner.base_url);
        let body = json!({
            "db": call.database,
            "csl": call.csl,
            "properties": { "Options": call.options },
        })
        .to_string();
        let can_refresh = matches!(self.inner.auth, Auth::AzureCli { .. });
        let mut fresh = false;
        loop {
            let authorization = self.authorization(fresh)?;
            let mut request = self
                .agent
                .post(&url)
                .config()
                .timeout_global(Some(timeout))
                .build()
                .header("Accept", "application/json")
                .header("Content-Type", "application/json; charset=utf-8")
                .header("x-ms-app", "gridpnt")
                .header("x-ms-client-version", concat!("gridpnt/", env!("CARGO_PKG_VERSION")))
                .header("x-ms-client-request-id", call.request_id);
            if call.read_only {
                // The header form of `request_readonly`, in case a server
                // reads one and not the other. (SAFE-004)
                request = request.header("x-ms-readonly", "true");
            }
            if let Some(value) = &authorization {
                request = request.header("Authorization", value);
            }
            let mut response = request.send(&body).map_err(|e| self.unreachable(e))?;
            let status = response.status().as_u16();
            if status == 401 && can_refresh && !fresh {
                fresh = true;
                continue;
            }
            if !(200..300).contains(&status) {
                let bytes = response
                    .body_mut()
                    .with_config()
                    .limit(MAX_ERROR_BYTES)
                    .read_to_vec()
                    .unwrap_or_default();
                return Err(error_message(status, &bytes));
            }
            let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
            return match call.endpoint {
                Endpoint::Query => rows::read_v2(reader, cap),
                Endpoint::Mgmt => rows::read_v1(reader, cap),
            };
        }
    }

    fn unreachable(&self, error: ureq::Error) -> String {
        if let ureq::Error::Timeout(_) = error {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            return "request timed out".into();
        }
        let mut message = format!("cannot reach Kusto at {}: {error}", self.inner.base_url);
        // Plain HTTP to a TLS port gets a reply that is not HTTP at all.
        if self.inner.base_url.starts_with("http://") && message.contains("invalid HTTP version") {
            message.push_str(" (the server may expect TLS: use https:// or `sslmode = require`)");
        }
        message
    }

    /// Ask the server to stop the request tagged `request_id`. Best effort:
    /// users may always cancel their own queries; without that right, or if
    /// the query already finished, only the client stops waiting.
    pub fn cancel(&self, database: &str, request_id: &str) {
        // The id holds only letters, digits, `-` and `;`, so it cannot end the string.
        let command = format!(".cancel query \"{request_id}\"");
        let id = request_id_for_cancel();
        let call = Call {
            endpoint: Endpoint::Mgmt,
            database,
            csl: &command,
            request_id: &id,
            options: json!({ "servertimeout": timespan(ADMIN_TIMEOUT), "request_app_name": "gridpnt" }),
            read_only: false,
        };
        let _ = self.send(&call, 10, ADMIN_TIMEOUT);
    }
}

fn request_id_for_cancel() -> String {
    request_id().replacen("gridpnt;", "gridpnt.cancel;", 1)
}

/// `[Kusto <code>] message` for an HTTP error. A reply without a Kusto
/// error gets `http_<status>` as its code.
fn error_message(status: u16, bytes: &[u8]) -> String {
    let json: Json = serde_json::from_slice(bytes).unwrap_or(Json::Null);
    if json.get("error").is_some()
        && let Some(text) = rows::error_text(&json)
    {
        return text;
    }
    match status {
        401 => "[Kusto http_401] the cluster did not accept the credentials (HTTP 401); \
                set KUSTO_TOKEN or run `az login`"
            .into(),
        403 => "[Kusto http_403] access denied (HTTP 403)".into(),
        _ => {
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
                .trim()
                .to_string();
            format!("[Kusto http_{status}] HTTP {status} {text}")
                .trim_end()
                .to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(host: &str) -> config::Kusto {
        config::Kusto {
            host: host.into(),
            port: None,
            database: "Logs".into(),
            sslmode: None,
            trust_server_certificate: false,
            resource: None,
            pins: Vec::new(),
        }
    }

    #[test]
    fn hosts_resources_and_plain_http_tokens() {
        let creds = |host: &str| Credentials::from_config(&settings(host));
        // The emulator: plain HTTP on this machine, and never a token.
        let local = creds("localhost").unwrap();
        assert_eq!(local.base_url, "http://localhost:8080");
        assert_eq!(local.auth, Auth::None);
        assert_eq!(creds("http://127.0.0.1:8080").unwrap().auth, Auth::None);
        assert!(
            creds("http://help.kusto.windows.net").is_err(),
            "plain HTTP to another host"
        );
        assert!(creds("https://user:pw@help.kusto.windows.net").is_err());
        assert_eq!(
            creds("help.kusto.windows.net").unwrap().base_url,
            "https://help.kusto.windows.net:443"
        );
        assert_eq!(
            default_resource("https://Help.WestUS.kusto.windows.net:443/x"),
            "https://help.westus.kusto.windows.net"
        );
        assert_eq!(
            default_resource("https://trd-abc.z1.kusto.fabric.microsoft.com"),
            "https://api.kusto.windows.net"
        );
    }

    #[test]
    fn timeouts_and_request_ids_have_kusto_shapes() {
        assert_eq!(timespan(Duration::from_secs(600)), "00:10:00");
        assert_eq!(timespan(Duration::from_millis(120)), "00:00:01");
        assert_eq!(timespan(Duration::from_millis(1500)), "00:00:02");
        assert_eq!(timespan(Duration::from_secs(90_061)), "1.01:01:01");
        let (a, b) = (request_id(), request_id());
        assert_ne!(a, b);
        assert!(a.starts_with("gridpnt;") && a.len() == 8 + 36, "{a}");
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ';'));
        assert!(request_id_for_cancel().starts_with("gridpnt.cancel;"));
    }

    #[test]
    fn query_options_turn_on_every_server_side_limit() {
        let options = query_options(10, Duration::from_secs(5));
        for key in [
            "request_readonly",
            "request_readonly_hardline",
            "request_callout_disabled",
            "request_external_data_disabled",
            "request_external_table_disabled",
            "request_remote_entities_disabled",
            "request_sandboxed_execution_disabled",
            "request_impersonation_disabled",
        ] {
            assert_eq!(options[key], true, "{key}");
        }
        assert_eq!(options["query_take_max_records"], 11);
        assert_eq!(options["servertimeout"], "00:00:05");
        assert_eq!(options["query_language"], "csl");
    }

    #[test]
    fn errors_keep_only_a_code_in_the_prefix() {
        let body = br#"{"error":{"code":"General_BadRequest","message":"Request is invalid","@message":"Semantic error: SEM0100: 'x'","innererror":{"code":"SEM0100","message":"m"}}}"#;
        assert_eq!(error_message(400, body), "[Kusto SEM0100] Semantic error: SEM0100: 'x'");
        assert!(error_message(401, b"Unauthorized").starts_with("[Kusto http_401]"));
        assert_eq!(error_message(404, b""), "[Kusto http_404] HTTP 404");
        assert_eq!(
            error_message(502, b"<html>bad gateway</html>"),
            "[Kusto http_502] HTTP 502 <html>bad gateway</html>"
        );
    }
}
