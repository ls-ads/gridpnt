//! Requests to a Realtime Database's REST API, and only these, each a `GET`
//! of `<path>.json` (D-042):
//!
//! - `shallow=true`: a node's keys, each `true` (the catalog);
//! - `orderBy`, with `startAt`, `endAt` or `equalTo` and `limitToFirst` or
//!   `limitToLast`: a node's children, filtered and limited (queries);
//! - `timeout`, so the server stops reading at gridpnt's own deadline, on
//!   every request but a shallow one, which takes no other parameter;
//! - `ns`, naming the database, to the emulator only.
//!
//! No other parameter (`print`, `callback`, `format`, `download`, `auth`,
//! `x-http-method-override` ...) and no method override header is ever
//! sent, and only keys the guard checked go into a path, each encoded.
//!
//! A Google token goes only to the database's own host over HTTPS:
//! `<name>.firebaseio.com` or `<name>.<region>.firebasedatabase.app`. The
//! emulator on this machine gets none unless `FIREBASE_DATABASE_TOKEN` is
//! set. Errors start with `[Firebase <code>]`, a fixed word read from the
//! shape of the server's message or `http_<status>`, so privacy mode never
//! reads the message. (D-024)

use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::cloud_auth::{GcpTokenSource, resolve_gcp_from_system};
use crate::backend::endpoint::encode;
use crate::backend::gcp::{self, Auth, Signer};
use crate::backend::{Result, endpoint};
use crate::config;
use crate::guard::rtdb;

/// The scopes a Google token is asked for, where the credential type takes
/// scopes: the database, and the account's email, which the database reads.
pub const SCOPES: &str =
    "https://www.googleapis.com/auth/firebase.database https://www.googleapis.com/auth/userinfo.email";
/// The emulator's usual port, for a bare host such as `localhost`.
const EMULATOR_PORT: u16 = 9000;
/// The parameters gridpnt may send.
const PARAMETERS: &[&str] = &[
    "shallow",
    "orderBy",
    "startAt",
    "endAt",
    "equalTo",
    "limitToFirst",
    "limitToLast",
    "timeout",
    "ns",
];
/// The most bytes read from one reply. The cap bounds how many children
/// come back; this bounds how large they are.
pub const MAX_REPLY_BYTES: u64 = 64 * 1024 * 1024;

pub struct Credentials {
    /// The database's origin, such as `https://my-db.firebaseio.com`.
    pub base_url: String,
    /// The emulator's name for the database, sent as `ns`.
    pub namespace: Option<String>,
    pub auth: Auth,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Firebase) -> Result<Self> {
        let emulator = env("FIREBASE_DATABASE_EMULATOR_HOST");
        Credentials::resolve(cfg, emulator.as_deref(), env("FIREBASE_DATABASE_TOKEN"))
    }

    /// `from_config` with the two variables passed in, so it can be tested
    /// without changing the process environment.
    pub fn resolve(cfg: &config::Firebase, emulator: Option<&str>, token: Option<String>) -> Result<Self> {
        let from_emulator = cfg.host.is_none() && emulator.is_some();
        let address = match (&cfg.host, emulator, &cfg.database) {
            (Some(host), _, _) => host.clone(),
            (None, Some(emulator), _) => emulator.to_string(),
            (None, None, Some(database)) => match &cfg.region {
                Some(region) => format!("https://{database}.{region}.firebasedatabase.app"),
                None => format!("https://{database}.firebaseio.com"),
            },
            (None, None, None) => return Err("Firebase needs `database` or `host`".into()),
        };
        let loopback = endpoint::is_loopback(gcp::host_name(&address));
        let port = if loopback { EMULATOR_PORT } else { 443 };
        let base_url = endpoint::base_url("Firebase", &address, None, cfg.sslmode, port)?;
        if from_emulator || loopback || base_url.starts_with("http://") {
            // The emulator names its databases by `ns` and needs no token.
            let namespace = cfg
                .database
                .clone()
                .ok_or("the Realtime Database emulator needs `database = <name>` to pick its database")?;
            let auth = match token {
                Some(token) => Auth::Google(GcpTokenSource::Bearer(token)),
                None => Auth::Emulator(None),
            };
            return Ok(Credentials {
                base_url,
                namespace: Some(namespace),
                auth,
                trust_server_certificate: cfg.trust_server_certificate,
                tls: cfg.tls.clone(),
            });
        }
        if !is_database_host(&base_url) {
            return Err(format!(
                "refusing to send a Google token to `{}`: a Realtime Database is at <name>.firebaseio.com or <name>.<region>.firebasedatabase.app",
                gcp::host_name(&base_url)
            ));
        }
        // The connection's own credentials file first, so a least-privilege
        // service account is never overridden by the environment.
        let source = match (&cfg.credentials_file, token) {
            (Some(file), _) => resolve_gcp_from_system(Some(file.as_path()), SCOPES)?.0,
            (None, Some(token)) => GcpTokenSource::Bearer(token),
            (None, None) => resolve_gcp_from_system(None, SCOPES)?.0,
        };
        Ok(Credentials {
            base_url,
            namespace: None,
            auth: Auth::Google(source),
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Whether `base_url` is a Realtime Database's own origin over HTTPS:
/// `https://<name>.firebaseio.com` or
/// `https://<name>.<region>.firebasedatabase.app`, with nothing after it.
pub fn is_database_host(base_url: &str) -> bool {
    let Some(rest) = base_url.strip_prefix("https://") else {
        return false;
    };
    if rest.contains(['/', '@', '?', '#']) {
        return false;
    }
    let host = rest.split(':').next().unwrap_or(rest).to_ascii_lowercase();
    let label = |l: &str| {
        !l.is_empty()
            && !l.starts_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let labels: Vec<&str> = host.split('.').collect();
    match labels.as_slice() {
        [name, "firebaseio", "com"] => label(name),
        [name, region, "firebasedatabase", "app"] => label(name) && label(region),
        _ => false,
    }
}

pub(super) struct Client {
    agent: Agent,
    signer: Signer,
    base_url: String,
    namespace: Option<String>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        Client {
            agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
            signer: Signer::new(creds.auth),
            base_url: creds.base_url,
            namespace: creds.namespace,
        }
    }

    /// The URL of `<path>.json` with `parameters`, each one of those
    /// gridpnt may send.
    pub fn url(&self, path: &[String], parameters: &[(&'static str, String)]) -> Result<String> {
        let mut segments = Vec::with_capacity(path.len());
        for key in path {
            rtdb::check_key(key).map_err(|e| format!("[Firebase bad_path] {e}"))?;
            segments.push(encode(key));
        }
        let mut query: Vec<String> = Vec::new();
        for (name, value) in parameters {
            if !PARAMETERS.contains(name) || *name == "ns" {
                return Err(format!(
                    "[Firebase bad_request] `{name}` is not a parameter gridpnt sends"
                ));
            }
            query.push(format!("{name}={}", encode(value)));
        }
        if let Some(namespace) = &self.namespace {
            query.push(format!("ns={}", encode(namespace)));
        }
        Ok(format!(
            "{}/{}.json?{}",
            self.base_url,
            segments.join("/"),
            query.join("&")
        ))
    }

    /// `GET` `<path>.json` and return its JSON value.
    pub fn get(&self, path: &[String], parameters: &[(&'static str, String)], timeout: Duration) -> Result<Json> {
        let url = self.url(path, parameters)?;
        let mut retried = false;
        loop {
            let mut request = self
                .agent
                .get(&url)
                .config()
                .timeout_global(Some(timeout))
                .build()
                .header("Accept", "application/json");
            if let Some(value) = self.signer.authorization()? {
                request = request.header("Authorization", &value);
            }
            let mut response = request.call().map_err(|e| match e {
                // `enterprise::http::run` turns this into the caller's own timeout message.
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("cannot reach the Realtime Database: {other}"),
            })?;
            let status = response.status().as_u16();
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_REPLY_BYTES)
                .read_to_vec()
                .map_err(|e| match e {
                    ureq::Error::Timeout(_) => "request timed out".to_string(),
                    ureq::Error::BodyExceedsLimit(_) => {
                        "[Firebase too_big] the reply passed 64 MiB; read a deeper path, filter it, or ask for fewer children"
                            .to_string()
                    }
                    other => format!("could not read the reply from the Realtime Database: {other}"),
                })?;
            if (200..300).contains(&status) {
                return serde_json::from_slice(&bytes)
                    .map_err(|e| format!("[Firebase bad_reply] the reply was not JSON: {e}"));
            }
            // An expired token: try once more with a fresh one.
            let message = error_message(status, &bytes);
            if status == 401 && !retried && !message.starts_with("[Firebase permission_denied]") && self.signer.forget()
            {
                retried = true;
                continue;
            }
            return Err(message);
        }
    }
}

/// `[Firebase <code>] message`. The server answers `{"error": "..."}`; the
/// code is a fixed word for the messages gridpnt knows, else the status.
pub(super) fn error_message(status: u16, bytes: &[u8]) -> String {
    let reply: Json = serde_json::from_slice(bytes).unwrap_or(Json::Null);
    let message = reply["error"].as_str().map(str::to_string).unwrap_or_else(|| {
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
        if text.trim_start().starts_with('<') {
            format!("the Realtime Database answered HTTP {status}")
        } else {
            text.lines().next().unwrap_or("").trim().to_string()
        }
    });
    let lower = message.to_ascii_lowercase();
    let code = if lower.starts_with("permission denied") {
        "permission_denied".to_string()
    } else if lower.starts_with("index not defined") {
        "index_not_defined".to_string()
    } else if lower.contains("exceeds the maximum size") {
        "too_big".to_string()
    } else {
        format!("http_{status}")
    };
    format!("[Firebase {code}] {message}").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(database: Option<&str>, region: Option<&str>, host: Option<&str>) -> config::Firebase {
        config::Firebase {
            tls: Default::default(),
            database: database.map(str::to_string),
            region: region.map(str::to_string),
            host: host.map(str::to_string),
            credentials_file: None,
            sslmode: None,
            trust_server_certificate: false,
            pins: vec![],
        }
    }

    #[test]
    fn databases_are_found_by_name_region_or_host() {
        let token = || Some("t0ken".to_string());
        let us = Credentials::resolve(&settings(Some("my-db"), None, None), None, token()).unwrap();
        assert_eq!(us.base_url, "https://my-db.firebaseio.com");
        assert!(us.namespace.is_none());
        let eu = Credentials::resolve(&settings(Some("my-db"), Some("europe-west1"), None), None, token()).unwrap();
        assert_eq!(eu.base_url, "https://my-db.europe-west1.firebasedatabase.app");
        let emulator =
            Credentials::resolve(&settings(Some("my-db"), None, None), Some("127.0.0.1:9000"), None).unwrap();
        assert_eq!(emulator.base_url, "http://127.0.0.1:9000");
        assert_eq!(emulator.namespace.as_deref(), Some("my-db"));
        assert!(matches!(emulator.auth, Auth::Emulator(None)));
        let local = Credentials::resolve(&settings(Some("my-db"), None, Some("localhost")), None, None).unwrap();
        assert_eq!(local.base_url, "http://localhost:9000");
        assert!(Credentials::resolve(&settings(None, None, Some("localhost")), None, None).is_err());
    }

    #[test]
    fn a_token_goes_only_to_a_database_host() {
        for host in [
            "https://my-db.firebaseio.com.evil.example",
            "https://evil.example",
            "https://a.b.firebaseio.com",
            "https://my-db.firebasedatabase.app",
            "https://my-db.firebaseio.com/users",
            "http://my-db.firebaseio.com",
        ] {
            let result = Credentials::resolve(&settings(None, None, Some(host)), None, Some("t".into()));
            assert!(result.is_err(), "{host}");
        }
        assert!(is_database_host("https://my-db.firebaseio.com"));
        assert!(is_database_host("https://my-db.asia-southeast1.firebasedatabase.app"));
    }

    #[test]
    fn urls_hold_only_checked_keys_and_allowed_parameters() {
        let client = Client::new(Credentials {
            tls: Default::default(),
            base_url: "https://my-db.firebaseio.com".into(),
            namespace: None,
            auth: Auth::Emulator(None),
            trust_server_certificate: false,
        });
        let users = vec!["users".to_string(), "Ada Ló".to_string()];
        assert_eq!(
            client
                .url(&users, &[("orderBy", "\"$key\"".into()), ("limitToFirst", "11".into())])
                .unwrap(),
            "https://my-db.firebaseio.com/users/Ada%20L%C3%B3.json?orderBy=%22%24key%22&limitToFirst=11"
        );
        assert_eq!(
            client.url(&[], &[("shallow", "true".into())]).unwrap(),
            "https://my-db.firebaseio.com/.json?shallow=true"
        );
        for bad in ["a.json", "..", "a?b", "a#b", "$key", "a/b", ""] {
            assert!(client.url(&[bad.to_string()], &[]).is_err(), "{bad}");
        }
        for parameter in ["print", "x-http-method-override", "callback", "format", "ns"] {
            assert!(client.url(&[], &[(parameter, "x".into())]).is_err(), "{parameter}");
        }
    }

    #[test]
    fn errors_are_named_by_a_fixed_word() {
        assert_eq!(
            error_message(401, br#"{"error": "Permission denied"}"#),
            "[Firebase permission_denied] Permission denied"
        );
        assert!(
            error_message(
                400,
                br#"{"error": "Index not defined, add \".indexOn\": \"age\", for path \"/users\", to the rules"}"#
            )
            .starts_with("[Firebase index_not_defined] ")
        );
        assert_eq!(
            error_message(404, b"<html>x</html>"),
            "[Firebase http_404] the Realtime Database answered HTTP 404"
        );
        assert_eq!(error_message(400, br#"{"error": "x"}"#), "[Firebase http_400] x");
    }
}
