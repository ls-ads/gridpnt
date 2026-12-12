//! What Google Cloud Spanner and Firestore share (DB-025): where the service
//! is (Google, or a local emulator), the Google access token, one HTTP
//! client, error prefixes, and reading their streamed replies. Google Sheets
//! uses the same client (DB-049), and the Firebase Realtime Database the
//! same token handling for its own hosts (DB-051).
//!
//! - Credentials are borrowed through `cloud_auth`: a service-account or ADC
//!   file, `GOOGLE_OAUTH_ACCESS_TOKEN`, or `gcloud`. (SAFE-009)
//! - A Google token goes only to Google's API hosts (under googleapis.com)
//!   over TLS; any other host is refused. An emulator (a loopback
//!   address, a plain-HTTP address, or the `*_EMULATOR_HOST` variable Google's
//!   own tools read) never gets one: the Spanner emulator gets no
//!   `Authorization` header and the Firestore emulator gets `Bearer owner`,
//!   its documented stand-in for an administrator.
//! - The OS trust store verifies certificates; `trust_server_certificate`
//!   turns that off for the database host only, never for Google's token
//!   endpoint. Redirects are not followed, since they could carry the token
//!   elsewhere. (DIST-003)
//! - Every error starts with `[Spanner <STATUS>]` or `[Firestore <STATUS>]`,
//!   Google's canonical status name, so privacy mode can classify it without
//!   reading the server's message. (D-024)

pub(super) mod stream;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value as Json;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use super::cloud_auth::{GcpTokenSource, is_google_api, resolve_gcp_from_system};
use super::{Result, endpoint};
use crate::config::SslMode;

/// The most bytes read from one streamed reply. Reading stops at the row cap
/// long before this; it only bounds one enormous row.
pub(super) const MAX_STREAM_BYTES: u64 = 128 * 1024 * 1024;
/// The most bytes read from a small reply, such as a page of collection ids.
const MAX_REPLY_BYTES: u64 = 16 * 1024 * 1024;
/// The most bytes read from an error reply.
const MAX_ERROR_BYTES: u64 = 1024 * 1024;
/// How long one catalog, session or cancel request may take.
pub(super) const ADMIN_TIMEOUT: Duration = Duration::from_secs(30);
/// Google access tokens last an hour; fetch a new one well before that.
const TOKEN_REFRESH: Duration = Duration::from_secs(45 * 60);

/// One of the two Google services, and how to reach it.
#[derive(Debug)]
pub struct Service {
    /// Shown in messages and error prefixes.
    pub name: &'static str,
    pub default_url: &'static str,
    /// The variable Google's own tools read for an emulator's `host:port`.
    pub emulator_env: &'static str,
    /// The emulator's usual port, for a bare host such as `localhost`.
    pub emulator_port: u16,
    /// The OAuth scope a Google token is asked for.
    pub scope: &'static str,
    /// What an emulator is sent in `Authorization`, if anything.
    pub emulator_authorization: Option<&'static str>,
}

pub const SPANNER: Service = Service {
    name: "Spanner",
    default_url: "https://spanner.googleapis.com",
    emulator_env: "SPANNER_EMULATOR_HOST",
    // The emulator serves gRPC on 9010 and REST on 9020; gridpnt speaks REST.
    emulator_port: 9020,
    scope: "https://www.googleapis.com/auth/spanner.data",
    emulator_authorization: None,
};

pub const FIRESTORE: Service = Service {
    name: "Firestore",
    default_url: "https://firestore.googleapis.com",
    emulator_env: "FIRESTORE_EMULATOR_HOST",
    emulator_port: 8080,
    scope: "https://www.googleapis.com/auth/datastore",
    emulator_authorization: Some("Bearer owner"),
};

/// How requests sign in.
#[derive(Debug, Clone)]
pub enum Auth {
    /// Google access tokens from this source.
    Google(GcpTokenSource),
    /// A local emulator: this fixed `Authorization` value, or none.
    Emulator(Option<&'static str>),
}

/// Where a connection goes and how it signs in.
#[derive(Debug, Clone)]
pub struct Access {
    /// Such as `https://spanner.googleapis.com` or `http://localhost:9020`,
    /// with no trailing slash.
    pub base_url: String,
    pub auth: Auth,
    pub trust_server_certificate: bool,
}

impl Access {
    /// Work out where to connect and how to sign in, reading the service's
    /// `*_EMULATOR_HOST` variable. Also returns the project named in the
    /// credentials file, if any.
    pub fn resolve(
        service: &Service,
        host: Option<&str>,
        sslmode: Option<SslMode>,
        trust_server_certificate: bool,
        credentials_file: Option<&Path>,
    ) -> Result<(Access, Option<String>)> {
        let emulator_host = env(service.emulator_env);
        Access::resolve_with(
            service,
            host,
            emulator_host.as_deref(),
            sslmode,
            trust_server_certificate,
            credentials_file,
        )
    }

    /// `resolve` with the emulator variable's value passed in, so it can be
    /// tested without changing the process environment.
    ///
    /// An explicit `host` wins, then the emulator variable, then Google.
    pub fn resolve_with(
        service: &Service,
        host: Option<&str>,
        emulator_host: Option<&str>,
        sslmode: Option<SslMode>,
        trust_server_certificate: bool,
        credentials_file: Option<&Path>,
    ) -> Result<(Access, Option<String>)> {
        let (address, from_emulator_variable) = match (host, emulator_host) {
            (Some(host), _) => (host.trim(), false),
            (None, Some(emulator)) => (emulator.trim(), true),
            (None, None) => (service.default_url, false),
        };
        let loopback = endpoint::is_loopback(host_name(address));
        let default_port = if loopback { service.emulator_port } else { 443 };
        let base_url = endpoint::base_url(service.name, address, None, sslmode, default_port)?;
        let emulator = from_emulator_variable || loopback || base_url.starts_with("http://");
        if emulator {
            let access = Access {
                base_url,
                auth: Auth::Emulator(service.emulator_authorization),
                trust_server_certificate,
            };
            return Ok((access, None));
        }
        if !is_google_api(&base_url) {
            return Err(format!(
                "refusing to send a Google token to `{}`: Google's APIs are under googleapis.com (an emulator runs on this machine, or is named by {})",
                host_name(&base_url),
                service.emulator_env
            ));
        }
        let (source, project) = resolve_gcp_from_system(credentials_file, service.scope)?;
        let access = Access {
            base_url,
            auth: Auth::Google(source),
            trust_server_certificate,
        };
        Ok((access, project))
    }
}

/// The project to use: the connection's own, else the credentials file's,
/// else `GOOGLE_CLOUD_PROJECT` or `GCLOUD_PROJECT`.
pub(super) fn project(service: &Service, configured: Option<&str>, from_file: Option<String>) -> Result<String> {
    let project = configured
        .map(str::to_string)
        .or(from_file)
        .or_else(|| env("GOOGLE_CLOUD_PROJECT"))
        .or_else(|| env("GCLOUD_PROJECT"))
        .ok_or_else(|| {
            format!(
                "no Google Cloud project for {}: set `project = ...` on the connection or GOOGLE_CLOUD_PROJECT",
                service.name
            )
        })?;
    resource_id(&project, "project")?;
    Ok(project)
}

/// Check one id from the configuration (a project, instance or database):
/// it becomes one segment of a URL path, so it may not hold a `/`.
pub(super) fn resource_id(id: &str, what: &str) -> Result<()> {
    if id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\']) || id.chars().any(char::is_control) {
        return Err(format!("the {what} id `{id}` is not valid"));
    }
    Ok(())
}

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// The host in `https://host:port/path`, `host:port` or `[v6]:port`.
pub(crate) fn host_name(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or(rest);
    match authority.strip_prefix('[') {
        Some(inside) => inside.split(']').next().unwrap_or(inside),
        None => authority.split(':').next().unwrap_or(authority),
    }
}

/// Percent-encode one URL path segment. Only RFC 3986's unreserved
/// characters and the parentheses of Firestore's `(default)` database stay
/// as they are, so an id can never add a segment, a query or a custom verb.
pub(super) fn encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'(' | b')') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The number of bytes standard base64 `text` decodes to, if it is valid.
/// Binary cells are shown by size only, so they are never decoded.
pub(super) fn base64_len(text: &str) -> Option<usize> {
    let body = text.trim_end_matches('=');
    let valid = text.len().is_multiple_of(4)
        && text.len() - body.len() <= 2
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    valid.then(|| body.len() * 3 / 4)
}

/// Signs requests in, keeping a Google token until it is nearly expired.
/// Also used by the Firebase Realtime Database, whose hosts are not
/// Google's API hosts but which takes the same tokens. (DB-051)
pub(super) struct Signer {
    auth: Auth,
    /// Fetches Google tokens. It always verifies certificates, whatever the
    /// connection says about its own server.
    agent: Agent,
    cached: Mutex<Option<(String, Instant)>>,
}

impl Signer {
    pub fn new(auth: Auth) -> Self {
        Signer {
            auth,
            agent: agent(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build()),
            cached: Mutex::new(None),
        }
    }

    /// The `Authorization` value for the next request, fetching a token
    /// when none is held or the one held is nearly expired.
    pub fn authorization(&self) -> Result<Option<String>> {
        let source = match &self.auth {
            Auth::Emulator(value) => return Ok(value.map(str::to_string)),
            Auth::Google(source) => source,
        };
        let mut cached = self.cached.lock().unwrap();
        let stale = cached
            .as_ref()
            .is_none_or(|(_, fetched)| source.can_refresh() && fetched.elapsed() >= TOKEN_REFRESH);
        if stale {
            *cached = Some((source.fetch_token(&self.agent)?, Instant::now()));
        }
        Ok(cached.as_ref().map(|(token, _)| format!("Bearer {token}")))
    }

    /// After a 401: drop the token if a fresh one can be fetched.
    pub fn forget(&self) -> bool {
        let refreshable = matches!(&self.auth, Auth::Google(source) if source.can_refresh());
        if refreshable {
            *self.cached.lock().unwrap() = None;
        }
        refreshable
    }

    /// The token already held, without fetching one.
    fn cached(&self) -> Option<String> {
        match &self.auth {
            Auth::Emulator(value) => value.map(str::to_string),
            Auth::Google(_) => self
                .cached
                .lock()
                .unwrap()
                .as_ref()
                .map(|(token, _)| format!("Bearer {token}")),
        }
    }
}

/// HTTP requests to one Google service.
#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    signer: Arc<Signer>,
    base_url: Arc<str>,
    engine: &'static str,
}

impl Client {
    pub fn new(service: &Service, access: Access) -> Self {
        Client::named(service.name, access)
    }

    /// A client for a Google API that has no emulator, such as Sheets;
    /// `engine` names it in messages and error prefixes.
    pub fn named(engine: &'static str, access: Access) -> Self {
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .disable_verification(access.trust_server_certificate)
            .build();
        Client {
            agent: agent(tls),
            // Google's token endpoint is always verified, whatever the
            // database host's `trust_server_certificate` says.
            signer: Arc::new(Signer::new(access.auth)),
            base_url: access.base_url.into(),
            engine,
        }
    }

    /// GET `path` (with its query string) and read the whole JSON reply,
    /// at most `limit` bytes of it.
    pub fn get_json(&self, path: &str, limit: u64, timeout: Duration) -> Result<Json> {
        let response = self.call("GET", path, None, timeout)?;
        let bytes = response
            .into_body()
            .into_with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|e| self.read_error(&e))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("[{} bad_reply] the reply was not JSON: {e}", self.engine))
    }

    /// POST `body` to `path` (which starts with `/v1/`) and read the whole
    /// JSON reply.
    pub fn post_json(&self, path: &str, body: &Json, timeout: Duration) -> Result<Json> {
        let response = self.call("POST", path, Some(&body.to_string()), timeout)?;
        let bytes = response
            .into_body()
            .into_with_config()
            .limit(MAX_REPLY_BYTES)
            .read_to_vec()
            .map_err(|e| self.read_error(&e))?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(Json::Object(Default::default()));
        }
        serde_json::from_slice(&bytes).map_err(|e| format!("[{} bad_reply] the reply was not JSON: {e}", self.engine))
    }

    /// POST `body` to `path` and hand the streamed reply to `read`.
    pub fn post_stream<T>(
        &self,
        path: &str,
        body: &Json,
        timeout: Duration,
        read: impl FnOnce(ureq::BodyReader<'static>) -> Result<T>,
    ) -> Result<T> {
        let response = self.call("POST", path, Some(&body.to_string()), timeout)?;
        read(response.into_body().into_with_config().limit(MAX_STREAM_BYTES).reader())
    }

    /// DELETE `path`, with the token already held (fetching none). Used to
    /// end a Spanner session, which may happen while the process exits.
    pub fn delete(&self, path: &str, timeout: Duration) -> Result<()> {
        let url = format!("{}{path}", self.base_url);
        let mut request = self
            .agent
            .delete(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json");
        if let Some(value) = self.signer.cached() {
            request = request.header("Authorization", &value);
        }
        let response = request.call().map_err(|e| self.reach_error(e))?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            Ok(())
        } else {
            let bytes = read_error_body(response);
            Err(error_message(self.engine, status, &bytes))
        }
    }

    /// Send one request. A 401 is tried once more with a fresh token when
    /// one can be fetched; any other failure becomes `[Engine STATUS]`.
    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let mut retried = false;
        loop {
            let authorization = self.signer.authorization()?;
            let url = format!("{}{path}", self.base_url);
            macro_rules! prepared {
                ($request:expr) => {{
                    let request = $request
                        .config()
                        .timeout_global(Some(timeout))
                        .build()
                        .header("Accept", "application/json")
                        // Google stops working on the request at the same deadline.
                        .header("X-Server-Timeout", &format!("{:.3}", timeout.as_secs_f64()));
                    match &authorization {
                        Some(value) => request.header("Authorization", value),
                        None => request,
                    }
                }};
            }
            let response = match method {
                "POST" => prepared!(self.agent.post(&url))
                    .header("Content-Type", "application/json")
                    .send(body.unwrap_or_default()),
                "GET" => prepared!(self.agent.get(&url)).call(),
                _ => return Err(format!("unsupported request method {method}")),
            }
            .map_err(|e| self.reach_error(e))?;
            let status = response.status().as_u16();
            if (200..300).contains(&status) {
                return Ok(response);
            }
            if status == 401 && !retried && self.signer.forget() {
                retried = true;
                continue;
            }
            let bytes = read_error_body(response);
            return Err(error_message(self.engine, status, &bytes));
        }
    }

    fn reach_error(&self, error: ureq::Error) -> String {
        match error {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".into(),
            other => {
                let mut message = format!("cannot reach {} at {}: {other}", self.engine, self.base_url);
                if self.base_url.starts_with("http://") && message.contains("invalid HTTP version") {
                    message.push_str(" (the server may expect TLS: use https:// or `sslmode = require`)");
                }
                if self.base_url.ends_with(":9010") {
                    message.push_str(
                        " (port 9010 is the Spanner emulator's gRPC port; gridpnt uses its REST port, usually 9020)",
                    );
                }
                message
            }
        }
    }

    fn read_error(&self, error: &ureq::Error) -> String {
        if matches!(error, ureq::Error::Timeout(_)) {
            "request timed out".into()
        } else {
            format!("could not read the reply from {}: {error}", self.engine)
        }
    }
}

fn agent(tls: TlsConfig) -> Agent {
    Agent::new_with_config(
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
    )
}

fn read_error_body(response: ureq::http::Response<ureq::Body>) -> Vec<u8> {
    response
        .into_body()
        .into_with_config()
        .limit(MAX_ERROR_BYTES)
        .read_to_vec()
        .unwrap_or_default()
}

/// `[Engine STATUS] message` for an error reply. Google sends
/// `{"error": {"code": 404, "message": ..., "status": "NOT_FOUND"}}`; the
/// Spanner emulator's gateway sends a bare `{"code": 5, "message": ...}`
/// (a gRPC code), or `{"error": {...}}` lines for a streamed call.
pub(super) fn error_message(engine: &str, http_status: u16, bytes: &[u8]) -> String {
    let parsed = serde_json::Deserializer::from_slice(bytes)
        .into_iter::<Json>()
        .next()
        .and_then(|first| first.ok());
    let found = parsed.as_ref().and_then(|value| match value {
        // A streamed reply that failed at once: the error is an element.
        Json::Array(items) => items.iter().find_map(status_of),
        other => status_of(other),
    });
    let (status, message) = found.unwrap_or_else(|| {
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(500)])
            .trim()
            .to_string();
        (http_status_name(http_status), text)
    });
    if message.is_empty() {
        format!("[{engine} {status}] HTTP {http_status}")
    } else {
        format!("[{engine} {status}] {message}")
    }
}

/// The status name and message in one error object, if it is one.
pub(super) fn status_of(value: &Json) -> Option<(String, String)> {
    let object = value.as_object()?;
    // `{"error": {...}}`, or a status object on its own.
    let inner = match object.get("error") {
        Some(Json::Object(inner)) => inner,
        _ => object,
    };
    let message = inner
        .get("message")
        .or_else(|| object.get("message"))
        .and_then(Json::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let named = inner.get("status").and_then(Json::as_str).map(clean_status);
    let numbered = inner
        .get("code")
        .or_else(|| object.get("code"))
        .and_then(Json::as_u64)
        .map(|code| match u16::try_from(code) {
            // gRPC codes run from 0 to 16; HTTP statuses start at 100.
            Ok(code) if code <= 16 => grpc_status_name(code),
            Ok(code) => http_status_name(code),
            Err(_) => "UNKNOWN".to_string(),
        });
    let status = named.filter(|s| !s.is_empty()).or(numbered)?;
    Some((status, message))
}

/// A status name made safe to use as a prefix: only `A-Z`, `0-9` and `_`,
/// so a `]` in it cannot end the prefix early.
fn clean_status(status: &str) -> String {
    status
        .chars()
        .map(|c| c.to_ascii_uppercase())
        .filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
        .take(40)
        .collect()
}

fn grpc_status_name(code: u16) -> String {
    match code {
        1 => "CANCELLED",
        3 => "INVALID_ARGUMENT",
        4 => "DEADLINE_EXCEEDED",
        5 => "NOT_FOUND",
        6 => "ALREADY_EXISTS",
        7 => "PERMISSION_DENIED",
        8 => "RESOURCE_EXHAUSTED",
        9 => "FAILED_PRECONDITION",
        10 => "ABORTED",
        11 => "OUT_OF_RANGE",
        12 => "UNIMPLEMENTED",
        13 => "INTERNAL",
        14 => "UNAVAILABLE",
        15 => "DATA_LOSS",
        16 => "UNAUTHENTICATED",
        _ => "UNKNOWN",
    }
    .to_string()
}

/// Google's mapping from HTTP status to canonical status, for a reply that
/// does not name one.
fn http_status_name(status: u16) -> String {
    match status {
        400 => "INVALID_ARGUMENT".into(),
        401 => "UNAUTHENTICATED".into(),
        403 => "PERMISSION_DENIED".into(),
        404 => "NOT_FOUND".into(),
        409 => "ABORTED".into(),
        412 => "FAILED_PRECONDITION".into(),
        429 => "RESOURCE_EXHAUSTED".into(),
        499 => "CANCELLED".into(),
        500 => "INTERNAL".into(),
        501 => "UNIMPLEMENTED".into(),
        503 => "UNAVAILABLE".into(),
        504 => "DEADLINE_EXCEEDED".into(),
        other => format!("HTTP_{other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_googles_status_from_every_reply_shape() {
        let google = br#"{"error": {"code": 404, "message": "Session not found", "status": "NOT_FOUND"}}"#;
        assert_eq!(
            error_message("Spanner", 404, google),
            "[Spanner NOT_FOUND] Session not found"
        );
        let gateway = br#"{"code": 3, "message": "DML statements may not be performed in single-use transactions"}"#;
        assert_eq!(
            error_message("Spanner", 400, gateway),
            "[Spanner INVALID_ARGUMENT] DML statements may not be performed in single-use transactions"
        );
        let gateway_stream = b"{\"error\": {\"code\": 5, \"message\": \"gone\", \"details\": []}}\n";
        assert_eq!(
            error_message("Spanner", 404, gateway_stream),
            "[Spanner NOT_FOUND] gone"
        );
        let in_array = br#"[{"error": {"code": 400, "message": "needs an index", "status": "FAILED_PRECONDITION"}}]"#;
        assert_eq!(
            error_message("Firestore", 400, in_array),
            "[Firestore FAILED_PRECONDITION] needs an index"
        );
        let hostile = br#"{"error": {"code": 400, "message": "x", "status": "BAD] [MySQL 1146"}}"#;
        assert_eq!(error_message("Firestore", 400, hostile), "[Firestore BADMYSQL1146] x");
        assert_eq!(
            error_message("Firestore", 503, b"<html>down</html>"),
            "[Firestore UNAVAILABLE] <html>down</html>"
        );
        assert_eq!(error_message("Spanner", 418, b""), "[Spanner HTTP_418] HTTP 418");
    }

    #[test]
    fn a_google_token_goes_only_to_googleapis() {
        for host in [
            "https://spanner.evil.example",
            "spanner.example.com",
            "https://googleapis.com.evil.example",
        ] {
            let error = Access::resolve_with(&SPANNER, Some(host), None, None, false, None).unwrap_err();
            assert!(error.contains("refusing to send a Google token"), "{host}: {error}");
        }
        let error =
            Access::resolve_with(&FIRESTORE, Some("https://evil.example"), None, None, false, None).unwrap_err();
        assert!(error.contains("FIRESTORE_EMULATOR_HOST"), "{error}");
    }

    #[test]
    fn emulators_never_get_a_google_token() {
        let resolve = |host: Option<&str>, emulator: Option<&str>, sslmode| {
            Access::resolve_with(&SPANNER, host, emulator, sslmode, false, None).map(|(access, _)| access)
        };
        for (host, emulator, url) in [
            (Some("localhost"), None, "http://localhost:9020"),
            (Some("http://127.0.0.1:9020"), None, "http://127.0.0.1:9020"),
            (Some("[::1]:9999"), None, "http://[::1]:9999"),
            (None, Some("localhost:9020"), "http://localhost:9020"),
            (None, Some("http://localhost:9021"), "http://localhost:9021"),
        ] {
            let access = resolve(host, emulator, None).unwrap();
            assert_eq!(access.base_url, url);
            assert!(matches!(access.auth, Auth::Emulator(None)), "{url}");
        }
        // An emulator elsewhere needs `sslmode = disable`, and still gets no token.
        assert!(
            resolve(None, Some("10.0.0.5:9020"), None)
                .unwrap()
                .base_url
                .starts_with("https://")
        );
        let remote = resolve(Some("http://10.0.0.5:9020"), None, Some(SslMode::Disable)).unwrap();
        assert!(matches!(remote.auth, Auth::Emulator(None)));
        assert!(resolve(Some("http://spanner.example.com"), None, None).is_err());
        assert!(resolve(Some("https://user:pw@spanner.example.com"), None, None).is_err());
        let firestore = Access::resolve_with(&FIRESTORE, None, Some("127.0.0.1:8080"), None, false, None).unwrap();
        assert!(matches!(firestore.0.auth, Auth::Emulator(Some("Bearer owner"))));
    }

    #[test]
    fn ids_cannot_add_url_segments() {
        assert_eq!(encode("(default)"), "(default)");
        assert_eq!(encode("users/../x?y#z %"), "users%2F..%2Fx%3Fy%23z%20%25");
        assert_eq!(encode("a:b\\c"), "a%3Ab%5Cc");
        assert_eq!(encode("ü"), "%C3%BC");
        for bad in ["", ".", "..", "a/b", "a\\b", "a\nb"] {
            assert!(resource_id(bad, "instance").is_err(), "{bad:?}");
        }
        assert!(resource_id("example.com:my-project", "project").is_ok());
        assert_eq!(host_name("https://[::1]:443/x"), "::1");
        assert_eq!(host_name("localhost:9020"), "localhost");
    }
}
