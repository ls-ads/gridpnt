//! Requests to Splunk's REST API on the management port, and only these
//! five operations under `/services/`: `POST search/v2/jobs` starts a
//! search, `GET search/v2/jobs/<sid>` reads its state, `GET
//! search/v2/jobs/<sid>/results` its results, `POST
//! search/v2/jobs/<sid>/control` cancels it, and `GET data/indexes` lists
//! the indexes. A job id goes into a path only when it is a plain Splunk
//! sid, so nothing the server sends can turn a request into another one.
//! (D-042)
//!
//! Every error starts with a fixed `[Splunk <code>]` prefix: `http_<status>`,
//! or the type of the message a failed job left (`FATAL`, `ERROR`), so
//! privacy mode never reads the server's text. (D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::endpoint::encode;
use crate::backend::json_stream::{self, Reply, Shape};
use crate::backend::{Result, endpoint};
use crate::config::{self, SslMode};

/// A job's state or the index list; this only stops a hostile reply.
const MAX_REPLY_BYTES: u64 = 64 * 1024 * 1024;
/// Results stop one past the cap; this only stops a hostile reply.
const MAX_RESULTS_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 1024 * 1024;

pub struct Credentials {
    /// Such as `https://splunk.example.com:8089`.
    pub base_url: String,
    /// `Bearer <token>`, or HTTP Basic for a user and password.
    pub authorization: String,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Splunk) -> Result<Self> {
        let base_url = Self::base_url(cfg)?;
        let authorization = endpoint::authorization("Splunk", cfg.user.as_deref(), "SPLUNK_PASSWORD", "SPLUNK_TOKEN")?
            .ok_or("Splunk needs SPLUNK_TOKEN (an authentication token), or `user` with SPLUNK_PASSWORD")?;
        Ok(Credentials {
            base_url,
            authorization,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }

    /// The management port's URL. splunkd speaks HTTPS there even on this
    /// machine, so a bare host name means HTTPS unless `sslmode` says
    /// otherwise.
    pub fn base_url(cfg: &config::Splunk) -> Result<String> {
        let sslmode = cfg.sslmode.or(Some(SslMode::Require));
        endpoint::base_url("Splunk", &cfg.host, cfg.port, sslmode, 8089)
    }
}

/// The operations gridpnt calls, each with one method and one path.
#[derive(Debug, Clone, Copy)]
pub(super) enum Endpoint<'a> {
    /// `POST`: start a search job.
    Jobs,
    /// `GET`: a job's state.
    Job(&'a str),
    /// `GET`: a finished job's results.
    Results(&'a str),
    /// `POST`: cancel a job.
    Control(&'a str),
    /// `GET`: the indexes this user may search.
    Indexes,
}

impl Endpoint<'_> {
    fn post(self) -> bool {
        matches!(self, Endpoint::Jobs | Endpoint::Control(_))
    }

    fn path(self) -> Result<String> {
        let sid = |sid: &str| {
            if is_sid(sid) {
                Ok(sid.to_string())
            } else {
                Err("[Splunk bad_sid] the job id is not a plain Splunk sid".to_string())
            }
        };
        Ok(match self {
            Endpoint::Jobs => "/services/search/v2/jobs".into(),
            Endpoint::Job(id) => format!("/services/search/v2/jobs/{}", sid(id)?),
            Endpoint::Results(id) => format!("/services/search/v2/jobs/{}/results", sid(id)?),
            Endpoint::Control(id) => format!("/services/search/v2/jobs/{}/control", sid(id)?),
            Endpoint::Indexes => "/services/data/indexes".into(),
        })
    }
}

/// Whether `sid` is a plain Splunk search id, such as `1700000000.123` or
/// `admin__admin__search__search1_1700000000.5`: letters, digits, `.`, `_`
/// and `-`, starting with a letter or digit, and never `..`.
pub(super) fn is_sid(sid: &str) -> bool {
    (1..=200).contains(&sid.len())
        && sid.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !sid.contains("..")
        && sid.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        Client {
            agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
            creds: Arc::new(creds),
        }
    }

    /// Call `endpoint` with `params`, the query string of a `GET` or the
    /// form of a `POST`; the response once Splunk answered 2xx.
    fn send(
        &self,
        endpoint: Endpoint,
        params: &[(&str, String)],
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let form = params
            .iter()
            .map(|(key, value)| format!("{key}={}", encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        let path = endpoint.path()?;
        macro_rules! prepared {
            ($request:expr) => {
                $request
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json")
                    .header("Authorization", &self.creds.authorization)
            };
        }
        let response = if endpoint.post() {
            let url = format!("{}{path}", self.creds.base_url);
            prepared!(self.agent.post(&url))
                .header("Content-Type", "application/x-www-form-urlencoded")
                .send(form)
        } else {
            let url = format!("{}{path}?{form}", self.creds.base_url);
            prepared!(self.agent.get(&url)).call()
        };
        let mut response = response.map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("[Splunk connection] cannot reach Splunk: {other}"),
        })?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            return Err(http_error(status, &bytes));
        }
        Ok(response)
    }

    /// Call `endpoint` and read its JSON reply. An empty reply is `null`:
    /// Splunk may answer a job's state with 204 and no body before the job
    /// is ready.
    pub fn json(&self, endpoint: Endpoint, params: &[(&str, String)], timeout: Duration) -> Result<Json> {
        let mut response = self.send(endpoint, params, timeout)?;
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_REPLY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("[Splunk connection] could not read the reply from Splunk: {other}"),
            })?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(Json::Null);
        }
        serde_json::from_slice(&bytes).map_err(|_| "[Splunk bad_reply] the reply was not JSON".to_string())
    }

    /// A finished job's results, read as they arrive and stopped one past
    /// `cap`, the most gridpnt asked Splunk for.
    pub fn results(&self, sid: &str, cap: usize, timeout: Duration) -> Result<Reply> {
        let params = [
            ("output_mode", "json".to_string()),
            ("count", cap.saturating_add(1).to_string()),
            ("offset", "0".to_string()),
        ];
        let mut response = self.send(Endpoint::Results(sid), &params, timeout)?;
        let reader = response.body_mut().with_config().limit(MAX_RESULTS_BYTES).reader();
        // A reply cut off while being read still carries a fixed prefix;
        // "request timed out" stays as it is for `enterprise::http::run`.
        json_stream::read("Splunk", reader, Shape::Field("results"), cap).map_err(|e| {
            if e == "request timed out" || e.starts_with("[Splunk ") {
                e
            } else {
                format!("[Splunk connection] {e}")
            }
        })
    }
}

/// `[Splunk http_<status>] message`, the message being the first of the
/// reply's `messages` when Splunk answered in JSON.
fn http_error(status: u16, bytes: &[u8]) -> String {
    let reply: Json = serde_json::from_slice(bytes).unwrap_or(Json::Null);
    let mut message = first_message(&reply["messages"]).map_or_else(
        || {
            String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
                .trim()
                .to_string()
        },
        |(_, text)| text.to_string(),
    );
    if status == 401 {
        if !message.is_empty() {
            message.push(' ');
        }
        message.push_str("(set SPLUNK_TOKEN, or `user` and SPLUNK_PASSWORD)");
    }
    format!("[Splunk http_{status}] {message}").trim_end().to_string()
}

/// The type and text of the most serious of `messages`. Splunk writes them
/// as `[{"type": "FATAL", "text": "..."}]`, or as `{"fatal": ["..."]}` in
/// some replies; both are read.
pub(super) fn first_message(messages: &Json) -> Option<(String, &str)> {
    let mut found: Vec<(String, &str)> = Vec::new();
    match messages {
        Json::Array(list) => {
            for message in list {
                if let (Some(kind), Some(text)) = (message["type"].as_str(), message["text"].as_str()) {
                    found.push((kind.to_ascii_uppercase(), text));
                }
            }
        }
        Json::Object(by_kind) => {
            for (kind, texts) in by_kind {
                let texts = texts.as_array().map(Vec::as_slice).unwrap_or_default();
                found.extend(
                    texts
                        .iter()
                        .filter_map(Json::as_str)
                        .map(|t| (kind.to_ascii_uppercase(), t)),
                );
            }
        }
        _ => {}
    }
    let rank = |kind: &str| match kind {
        "FATAL" => 0,
        "ERROR" => 1,
        _ => 2,
    };
    found.into_iter().min_by_key(|(kind, _)| rank(kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paths_hold_only_plain_sids() {
        assert_eq!(
            Endpoint::Job("1700000000.123").path().unwrap(),
            "/services/search/v2/jobs/1700000000.123"
        );
        assert_eq!(
            Endpoint::Control("admin__admin__search__search1_1700000000.5")
                .path()
                .unwrap(),
            "/services/search/v2/jobs/admin__admin__search__search1_1700000000.5/control"
        );
        for bad in [
            "",
            "..",
            "../../data/indexes",
            "a/b",
            "a?x=1",
            "a#b",
            ".hidden",
            "a b",
            "a%2F",
        ] {
            assert!(Endpoint::Results(bad).path().is_err(), "{bad}");
        }
        assert!(Endpoint::Jobs.post() && Endpoint::Control("1").post());
        assert!(!Endpoint::Job("1").post() && !Endpoint::Results("1").post() && !Endpoint::Indexes.post());
    }

    #[test]
    fn errors_are_named_by_status_and_carry_the_worst_message() {
        let body = json!({"messages": [
            {"type": "WARN", "text": "a warning"},
            {"type": "FATAL", "text": "Unknown search command 'x'."},
        ]})
        .to_string();
        assert_eq!(
            http_error(400, body.as_bytes()),
            "[Splunk http_400] Unknown search command 'x'."
        );
        assert_eq!(http_error(503, b"busy\n"), "[Splunk http_503] busy");
        assert!(http_error(401, b"").starts_with("[Splunk http_401] (set SPLUNK_TOKEN"));
        let by_kind = json!({"error": ["it broke"]});
        assert_eq!(first_message(&by_kind), Some(("ERROR".to_string(), "it broke")));
        assert_eq!(first_message(&json!([])), None);
    }
}
