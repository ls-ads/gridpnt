//! Requests to etcd's v3 JSON gateway, and only these (D-042):
//!
//! - `POST /v3/kv/range`: read one key or a range of keys;
//! - `POST /v3/auth/authenticate`: sign in, when the connection names a
//!   user, for a token that later requests carry as `Authorization`.
//!
//! Both paths are fixed here and nothing a user or a server writes goes
//! into one, so no other call (`kv/put`, `kv/deleterange`, `kv/txn`,
//! `kv/compaction`, `lease/*`, `watch`, `maintenance/*` ...) can be made.
//!
//! Errors start with a fixed `[etcd <kind>]` prefix: the gRPC status the
//! gateway reports, by name (`InvalidArgument`, `PermissionDenied` ...),
//! `auth_failed` for a refused sign-in, or `http_<status>`; privacy mode
//! never reads the message. (D-024)

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use ureq::Agent;

use crate::backend::json_stream::{self, Reply, Shape};
use crate::backend::{Result, endpoint};
use crate::config;

/// Replies are bounded by the row limit; this only stops a hostile one.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// A sign-in or an error is a few hundred bytes.
const MAX_SMALL_BYTES: u64 = 1024 * 1024;

pub struct Credentials {
    /// The gateway's address, such as `https://etcd.example.com:2379`.
    pub base_url: String,
    /// The user to sign in as and its password; none for a cluster without
    /// authentication.
    pub login: Option<(String, String)>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    /// The password comes from `ETCD_PASSWORD`. (SAFE-009)
    pub fn from_config(cfg: &config::Etcd) -> Result<Self> {
        let login = match &cfg.user {
            None => None,
            Some(user) => {
                let password = std::env::var("ETCD_PASSWORD")
                    .ok()
                    .filter(|p| !p.is_empty())
                    .ok_or("etcd needs ETCD_PASSWORD for `user`")?;
                Some((user.clone(), password))
            }
        };
        Ok(Credentials {
            base_url: endpoint::base_url("etcd", &cfg.host, cfg.port, cfg.sslmode, 2379)?,
            login,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

/// The calls gridpnt makes, each a `POST` of a JSON body.
#[derive(Clone, Copy)]
enum Endpoint {
    Range,
    Authenticate,
}

impl Endpoint {
    fn path(self) -> &'static str {
        match self {
            Endpoint::Range => "/v3/kv/range",
            Endpoint::Authenticate => "/v3/auth/authenticate",
        }
    }
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
    /// The token from the last sign-in.
    token: Arc<Mutex<Option<String>>>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        Client {
            agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
            creds: Arc::new(creds),
            token: Arc::default(),
        }
    }

    /// Read a range: `body` is the gateway's range request. The keys are
    /// read as they arrive, at most `cap + 1` of them.
    pub fn range(&self, body: &Json, cap: usize, timeout: Duration) -> Result<Reply> {
        let started = Instant::now();
        let token = self.token(timeout)?;
        match self.read_range(body, token.as_deref(), cap, timeout) {
            // A token etcd has forgotten (a simple token lasts five idle
            // minutes) is replaced once.
            Err(e) if e.starts_with("[etcd Unauthenticated]") && self.creds.login.is_some() => {
                *self.token.lock().unwrap() = None;
                let remaining = timeout
                    .checked_sub(started.elapsed())
                    .filter(|t| !t.is_zero())
                    .ok_or("request timed out")?;
                let token = self.token(remaining)?;
                self.read_range(body, token.as_deref(), cap, remaining)
            }
            other => other,
        }
    }

    fn read_range(&self, body: &Json, token: Option<&str>, cap: usize, timeout: Duration) -> Result<Reply> {
        let mut response = self.post(Endpoint::Range, body, token, timeout)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_SMALL_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
            let error = format!("[etcd {}] {}", kind(status, &reply), message(&reply, &bytes));
            return Err(error.trim_end().to_string());
        }
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        json_stream::read("etcd", reader, Shape::Field("kvs"), cap)
    }

    /// The token to send, signing in first when there is none yet.
    fn token(&self, timeout: Duration) -> Result<Option<String>> {
        let Some((user, password)) = &self.creds.login else {
            return Ok(None);
        };
        let mut cached = self.token.lock().unwrap();
        if cached.is_none() {
            let body = json!({"name": user, "password": password});
            let mut response = self.post(Endpoint::Authenticate, &body, None, timeout)?;
            let status = response.status().as_u16();
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_SMALL_BYTES)
                .read_to_vec()
                .map_err(|e| format!("could not read the reply from etcd: {e}"))?;
            let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
            match reply["token"].as_str().filter(|t| !t.is_empty()) {
                Some(token) if (200..300).contains(&status) => *cached = Some(token.to_string()),
                _ => {
                    let error = format!("[etcd auth_failed] {}", message(&reply, &bytes));
                    return Err(error.trim_end().to_string());
                }
            }
        }
        Ok(cached.clone())
    }

    fn post(
        &self,
        endpoint: Endpoint,
        body: &Json,
        token: Option<&str>,
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let url = format!("{}{}", self.creds.base_url, endpoint.path());
        let mut request = self
            .agent
            .post(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json")
            .header("Content-Type", "application/json");
        if let Some(token) = token {
            // The gateway takes the token itself, with no scheme before it.
            request = request.header("Authorization", token);
        }
        request.send(body.to_string().as_bytes()).map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach etcd: {other}"),
        })
    }
}

/// The gRPC status the gateway reports (`{"code": 7, "message": ...}`), by
/// name, else `http_<status>`.
fn kind(status: u16, reply: &Json) -> String {
    let name = match reply["code"].as_u64() {
        Some(1) => "Canceled",
        Some(2) => "Unknown",
        Some(3) => "InvalidArgument",
        Some(4) => "DeadlineExceeded",
        Some(5) => "NotFound",
        Some(6) => "AlreadyExists",
        Some(7) => "PermissionDenied",
        Some(8) => "ResourceExhausted",
        Some(9) => "FailedPrecondition",
        Some(10) => "Aborted",
        Some(11) => "OutOfRange",
        Some(12) => "Unimplemented",
        Some(13) => "Internal",
        Some(14) => "Unavailable",
        Some(15) => "DataLoss",
        Some(16) => "Unauthenticated",
        _ => return format!("http_{status}"),
    };
    name.to_string()
}

/// The gateway's message (`message`, or `error` in older gateways), else
/// the first line of a reply that is not its JSON (a proxy's page).
fn message(reply: &Json, bytes: &[u8]) -> String {
    match reply["message"].as_str().or(reply["error"].as_str()) {
        Some(message) => message.to_string(),
        None => {
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
            if text.trim_start().starts_with('<') {
                "etcd answered with a web page".into()
            } else {
                text.lines().next().unwrap_or("").trim().to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_named_by_grpc_status_or_http_status() {
        let denied =
            json!({"error": "etcdserver: permission denied", "code": 7, "message": "etcdserver: permission denied"});
        assert_eq!(kind(403, &denied), "PermissionDenied");
        assert_eq!(message(&denied, b""), "etcdserver: permission denied");
        assert_eq!(kind(401, &json!({"code": 16, "message": "x"})), "Unauthenticated");
        assert_eq!(kind(502, &Json::Null), "http_502");
        assert_eq!(kind(500, &json!({"code": 99})), "http_500");
        assert_eq!(
            message(&Json::Null, b"<html>Bad Gateway</html>"),
            "etcd answered with a web page"
        );
        assert_eq!(message(&Json::Null, b"upstream down\nmore"), "upstream down");
    }
}
