//! Blocking HTTPS client for the Snowflake SQL REST API v2 (`/api/v2/statements`).
//!
//! Verifies TLS certificates against the OS trust store, honours proxy
//! environment variables, transparently decodes gzip-compressed result
//! partitions (`?partition=1..N`), and refreshes short-lived JWT / Entra tokens
//! once on HTTP 401 or age.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use super::auth::{Credentials, JWT_REFRESH_AFTER_SECS, TokenSource};
use crate::backend::Result;

/// Per-HTTP-request network timeout. Statements run with `async=true` and are
/// polled in short calls, so individual requests never block for minutes.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Largest response body accepted for one HTTP exchange.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;

struct CachedToken {
    value: String,
    minted_at: Instant,
}

pub struct Client {
    agent: Agent,
    host: String,
    source: TokenSource,
    token: Mutex<Option<CachedToken>>,
}

/// Error body Snowflake returns on 4xx/422/5xx responses.
#[derive(Deserialize, Default)]
#[serde(default)]
struct ErrorBody {
    code: String,
    #[serde(rename = "sqlState")]
    sql_state: String,
    message: String,
}

/// Raw HTTP reply with its status code so callers can distinguish `200 OK`
/// (statement finished) from `202 Accepted` (still running).
pub struct ApiReply<T> {
    pub status: u16,
    pub body: T,
}

impl Client {
    pub fn new(credentials: &Credentials) -> Self {
        let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
        let config = Agent::config_builder()
            // The proxy the definition names, never one an allowed
            // connection's environment would choose (IFACE-023).
            .proxy(crate::backend::proxy::for_agent())
            .tls_config(tls)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .http_status_as_error(false)
            .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION")))
            .build();
        Client {
            agent: Agent::new_with_config(config),
            host: credentials.host.clone(),
            source: credentials.source.clone(),
            token: Mutex::new(None),
        }
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<ApiReply<T>> {
        self.request(path, query, None)
    }

    pub fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        body: &serde_json::Value,
    ) -> Result<ApiReply<T>> {
        self.request(path, query, Some(body.to_string()))
    }

    fn request<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        body: Option<String>,
    ) -> Result<ApiReply<T>> {
        let (mut status, mut text) = self.attempt(path, query, body.as_deref())?;

        // Refresh once on 401 when using short-lived JWT or Azure CLI tokens.
        if status == 401 && self.source.can_refresh() {
            *self.token.lock().unwrap() = None;
            (status, text) = self.attempt(path, query, body.as_deref())?;
        }

        if !(200..300).contains(&status) {
            return Err(format_error(status, &text));
        }
        let text = if text.trim().is_empty() { "{}" } else { &text };
        let parsed = serde_json::from_str(text).map_err(|e| format!("unexpected reply from Snowflake: {e}"))?;
        Ok(ApiReply { status, body: parsed })
    }

    fn attempt(&self, path: &str, query: &[(&str, &str)], body: Option<&str>) -> Result<(u16, String)> {
        let token = self.current_token()?;
        let url = format!("{}{path}", self.host);
        let bearer = format!("Bearer {token}");
        let token_type = self.source.token_type_header();

        let sent = match body {
            None => {
                let mut request = self
                    .agent
                    .get(&url)
                    .header("Authorization", &bearer)
                    .header("X-Snowflake-Authorization-Token-Type", token_type)
                    .header("Accept", "application/json");
                for (key, value) in query {
                    request = request.query(key, value);
                }
                request.call()
            }
            Some(json) => {
                let mut request = self
                    .agent
                    .post(&url)
                    .header("Authorization", &bearer)
                    .header("X-Snowflake-Authorization-Token-Type", token_type)
                    .header("Accept", "application/json")
                    .content_type("application/json");
                for (key, value) in query {
                    request = request.query(key, value);
                }
                request.send(json)
            }
        };
        let mut response = sent.map_err(|e| format!("cannot reach {}: {e}", self.host))?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_string()
            .map_err(|e| format!("could not read the reply from Snowflake: {e}"))?;
        Ok((status, text))
    }

    fn current_token(&self) -> Result<String> {
        let mut guard = self.token.lock().unwrap();
        let expired = guard.as_ref().is_some_and(|cached| {
            self.source.can_refresh() && cached.minted_at.elapsed().as_secs() >= JWT_REFRESH_AFTER_SECS
        });
        if guard.is_none() || expired {
            let fresh = self.source.token()?;
            *guard = Some(CachedToken {
                value: fresh,
                minted_at: Instant::now(),
            });
        }
        Ok(guard.as_ref().map(|c| c.value.clone()).unwrap_or_default())
    }
}

/// Format Snowflake HTTP / SQL errors with a fixed `[Snowflake <code>]` prefix
/// whenever Snowflake returns a structured error code, so privacy mode can
/// classify solely on the prefix without inspecting user data in `message`.
fn format_error(status: u16, body: &str) -> String {
    let parsed = serde_json::from_str::<ErrorBody>(body).unwrap_or_default();
    let msg = parsed.message.trim();
    if !parsed.code.is_empty() {
        let detail = if msg.is_empty() { "no details given" } else { msg };
        if parsed.sql_state.is_empty() {
            format!("[Snowflake {}] {detail}", parsed.code)
        } else {
            format!("[Snowflake {}] (SQLSTATE {}) {detail}", parsed.code, parsed.sql_state)
        }
    } else if !msg.is_empty() {
        format!("Snowflake said no (HTTP {status}): {msg}")
    } else {
        format!("Snowflake said no (HTTP {status}): no details given")
    }
}

/// Escape text for one URL path segment.
pub fn path_segment(text: &str) -> String {
    let mut escaped = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            escaped.push(byte as char);
        } else {
            escaped.push_str(&format!("%{byte:02X}"));
        }
    }
    escaped
}
