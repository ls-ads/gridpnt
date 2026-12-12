//! HTTP requests to a Neo4j server, with its credentials. Every error starts
//! with a fixed `[Neo4j <status code>]` prefix so privacy mode can classify it
//! without reading the server's message. (SAFE-009, D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value as Json, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use super::rows::{self, Api, Reply};
use crate::backend::{Result, cloud_auth, endpoint};
use crate::config;

/// The most bytes read from one reply. Reading stops at the row cap long
/// before this; it only bounds one enormous row.
const MAX_BODY_BYTES: u64 = 128 * 1024 * 1024;
/// The most bytes read from an error reply.
const MAX_ERROR_BYTES: u64 = 1024 * 1024;
/// How long one catalog or cancel request may take.
pub(super) const ADMIN_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Credentials {
    /// `https://host:port`, with no trailing slash.
    pub base_url: String,
    pub database: String,
    /// A complete `Authorization` header value, if credentials are set.
    pub authorization: Option<String>,
    pub trust_server_certificate: bool,
}

impl Credentials {
    /// Borrow credentials from the environment: `NEO4J_TOKEN` (a bearer
    /// token) or `NEO4J_PASSWORD` (with `user`, else `NEO4J_USERNAME`, else
    /// `neo4j`). Neither set means no credentials.
    pub fn from_config(cfg: &config::Neo4j) -> Result<Self> {
        let host = http_host(&cfg.host)?;
        let mut base_url = endpoint::base_url("Neo4j", &host, cfg.port, cfg.sslmode, 7474)?;
        // A bare host over TLS: Neo4j serves HTTPS on 7473, not 7474.
        if cfg.port.is_none()
            && !host.contains("://")
            && base_url.starts_with("https://")
            && let Some(without_port) = base_url.strip_suffix(":7474")
        {
            base_url = format!("{without_port}:7473");
        }
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let authorization = if let Some(token) = env("NEO4J_TOKEN") {
            Some(format!("Bearer {}", token.trim()))
        } else if let Some(password) = env("NEO4J_PASSWORD") {
            let user = cfg
                .user
                .clone()
                .or_else(|| env("NEO4J_USERNAME"))
                .unwrap_or_else(|| "neo4j".into());
            if user.contains(':') {
                return Err("the Neo4j user name contains a colon, which HTTP Basic cannot carry".into());
            }
            Some(format!(
                "Basic {}",
                cloud_auth::base64_encode(format!("{user}:{password}").as_bytes())
            ))
        } else {
            None
        };
        Ok(Credentials {
            base_url,
            database: cfg.database.clone().unwrap_or_else(|| "neo4j".into()),
            authorization,
            trust_server_certificate: cfg.trust_server_certificate,
        })
    }
}

/// Aura shows its address as `neo4j+s://<id>.databases.neo4j.io`, which is
/// for the Bolt protocol; its HTTP API is the same host over HTTPS.
fn http_host(host: &str) -> Result<String> {
    let host = host.trim();
    if let Some(rest) = host.strip_prefix("neo4j+s://") {
        if rest.contains(':') {
            return Err("a neo4j+s:// address with a port is a Bolt address; give the HTTP address instead".into());
        }
        return Ok(format!("https://{}", rest.trim_end_matches('/')));
    }
    if ["neo4j://", "neo4j+ssc://", "bolt://", "bolt+s://", "bolt+ssc://"]
        .iter()
        .any(|scheme| host.starts_with(scheme))
    {
        return Err(
            "gridpnt talks to Neo4j over HTTP: give the server's HTTP address (port 7474, or 7473 with TLS) or an https:// URL"
                .into(),
        );
    }
    Ok(host.to_string())
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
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
                // A redirect could carry the credentials to another host.
                .max_redirects(0)
                .http_status_as_error(false)
                .build(),
        );
        Client {
            agent,
            creds: Arc::new(creds),
        }
    }

    /// Run one statement through `api` and read at most `cap` rows of it.
    ///
    /// Every statement runs in a read transaction, so the server cannot
    /// change anything even if the guard missed something (SAFE-004):
    /// `accessMode: READ` for the Query API, the `access-mode: READ` header
    /// for the transaction API.
    pub fn run(&self, api: Api, statement: &str, parameters: &Json, cap: usize, timeout: Duration) -> Result<Reply> {
        let database = encode(&self.creds.database);
        let (url, body) = match api {
            Api::Query => {
                let body = json!({ "statement": statement, "parameters": parameters, "accessMode": "READ" });
                (format!("{}/db/{database}/query/v2", self.creds.base_url), body)
            }
            Api::Transaction => {
                let body = json!({ "statements": [{
                    "statement": statement,
                    "parameters": parameters,
                    "resultDataContents": ["row"],
                }] });
                (format!("{}/db/{database}/tx/commit", self.creds.base_url), body)
            }
        };
        let accept = match api {
            Api::Query => "application/vnd.neo4j.query",
            Api::Transaction => "application/json",
        };
        let mut request = self
            .agent
            .post(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", accept)
            .header("Content-Type", "application/json");
        if api == Api::Transaction {
            request = request.header("access-mode", "READ");
        }
        if let Some(value) = &self.creds.authorization {
            request = request.header("Authorization", value);
        }
        let mut response = request.send(body.to_string()).map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => {
                let mut message = format!("cannot reach Neo4j at {}: {other}", self.creds.base_url);
                // Plain HTTP to a TLS port gets a reply that is not HTTP at all.
                if self.creds.base_url.starts_with("http://") && message.contains("invalid HTTP version") {
                    message.push_str(" (the server may expect TLS: use https:// or `sslmode = require`)");
                }
                message
            }
        })?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            return Err(error_message(status, &bytes));
        }
        let body = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        let reply = rows::read(api, body, cap)?;
        // The transaction API reports a failed statement inside a 200 reply.
        if let Some(error) = reply.errors.first() {
            return Err(format!("[Neo4j {}] {}", safe_code(&error.code), error.message));
        }
        Ok(reply)
    }
}

/// `[Neo4j <code>] message` for an HTTP error. A reply without a Neo4j status
/// code gets `http_<status>`; a 404 of that kind means the API is missing.
fn error_message(status: u16, bytes: &[u8]) -> String {
    let json: Json = serde_json::from_slice(bytes).unwrap_or(Json::Null);
    let error = &json["errors"][0];
    let code = error["code"].as_str().map(safe_code).filter(|c| !c.is_empty());
    let message = error["message"].as_str().map(str::to_string).unwrap_or_else(|| {
        String::from_utf8_lossy(&bytes[..bytes.len().min(500)])
            .trim()
            .to_string()
    });
    match code {
        Some(code) => format!("[Neo4j {code}] {message}"),
        None if status == 401 => format!("[Neo4j Neo.ClientError.Security.Unauthorized] HTTP 401 {message}")
            .trim_end()
            .to_string(),
        None if message.is_empty() => format!("[Neo4j http_{status}] HTTP {status}"),
        None => format!("[Neo4j http_{status}] {message}"),
    }
}

/// Whether `error` says this server has no Query API (Neo4j before 5.19).
pub(super) fn is_missing_api(error: &str) -> bool {
    error.starts_with("[Neo4j http_404]") || error.starts_with("[Neo4j http_405]")
}

/// A status code made safe to use as a prefix, so a `]` in it cannot end the
/// prefix early.
fn safe_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_'))
        .collect()
}

/// Percent-encode everything except RFC 3986's unreserved characters.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aura_addresses_become_https() {
        assert_eq!(
            http_host("neo4j+s://abcd1234.databases.neo4j.io").unwrap(),
            "https://abcd1234.databases.neo4j.io"
        );
        assert!(http_host("neo4j+s://abcd1234.databases.neo4j.io:7687").is_err());
        assert!(http_host("bolt://localhost:7687").is_err());
        assert_eq!(http_host(" localhost ").unwrap(), "localhost");
    }

    #[test]
    fn errors_keep_only_a_safe_code_in_the_prefix() {
        let body = br#"{"errors":[{"code":"Neo.ClientError.Statement.SyntaxError] fake","message":"Invalid input"}]}"#;
        assert_eq!(
            error_message(400, body),
            "[Neo4j Neo.ClientError.Statement.SyntaxErrorfake] Invalid input"
        );
        assert_eq!(error_message(404, b""), "[Neo4j http_404] HTTP 404");
        assert!(is_missing_api(&error_message(404, b"<html>Not Found</html>")));
        let missing_db = br#"{"errors":[{"code":"Neo.ClientError.Database.DatabaseNotFound","message":"x"}]}"#;
        assert!(!is_missing_api(&error_message(404, missing_db)));
        assert!(error_message(401, b"").starts_with("[Neo4j Neo.ClientError.Security.Unauthorized]"));
    }

    #[test]
    fn database_names_are_encoded_in_the_path() {
        assert_eq!(encode("my db/x"), "my%20db%2Fx");
    }
}
