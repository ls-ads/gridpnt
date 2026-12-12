//! Requests to Loki's HTTP API, and only these: a `GET` of `query_range`,
//! `query`, `labels`, `label/<name>/values` or `series` under
//! `/loki/api/v1/`. A label name goes into a path only when it is a plain
//! LogQL name, so nothing the server sends can turn a request into another
//! one, such as `/loki/api/v1/delete` or `/ingester/shutdown`, which acts
//! even on a `GET`. (D-042)
//!
//! Errors start with a fixed `[Loki <kind>]` prefix, Loki's `errorType` or
//! `http_<status>`, so privacy mode never reads the server's message. (D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::endpoint::encode;
use crate::backend::{Result, endpoint};
use crate::config;
use crate::guard::logql::is_label_name;

/// Replies are bounded by the entry limit; this only stops a hostile one.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;

pub struct Credentials {
    pub base_url: String,
    pub authorization: Option<String>,
    /// The tenant sent as `X-Scope-OrgID`.
    pub tenant: Option<String>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Loki) -> Result<Self> {
        Ok(Credentials {
            base_url: endpoint::base_url("Loki", &cfg.host, cfg.port, cfg.sslmode, 3100)?,
            authorization: endpoint::authorization("Loki", cfg.user.as_deref(), "LOKI_PASSWORD", "LOKI_TOKEN")?,
            tenant: cfg.tenant.clone(),
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

/// The read endpoints gridpnt calls, each with `GET`.
pub(super) enum Endpoint {
    /// A log query, or a metric query sampled over a range.
    QueryRange,
    /// A metric query at one instant.
    Query,
    /// Label names.
    Labels,
    /// One label's values.
    LabelValues(String),
    /// The label sets of the streams a selector matches.
    Series,
}

impl Endpoint {
    fn path(&self) -> Result<String> {
        Ok(match self {
            Endpoint::QueryRange => "/loki/api/v1/query_range".into(),
            Endpoint::Query => "/loki/api/v1/query".into(),
            Endpoint::Labels => "/loki/api/v1/labels".into(),
            Endpoint::LabelValues(name) if is_label_name(name) => format!("/loki/api/v1/label/{name}/values"),
            Endpoint::LabelValues(_) => return Err("[Loki bad_label] not a plain LogQL label name".into()),
            Endpoint::Series => "/loki/api/v1/series".into(),
        })
    }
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

    /// `GET` an endpoint and return the reply's `data`.
    pub fn get(&self, endpoint: &Endpoint, params: &[(&str, String)], timeout: Duration) -> Result<Json> {
        let query: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
        let url = format!("{}{}?{}", self.creds.base_url, endpoint.path()?, query.join("&"));
        let mut request = self
            .agent
            .get(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json");
        if let Some(tenant) = &self.creds.tenant {
            request = request.header("X-Scope-OrgID", tenant);
        }
        if let Some(value) = &self.creds.authorization {
            request = request.header("Authorization", value);
        }
        let mut response = request.call().map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach Loki: {other}"),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("could not read the reply from Loki: {other}"),
            })?;
        let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        if (200..300).contains(&status) && reply["status"] == "success" {
            return Ok(reply["data"].clone());
        }
        Err(error_message(status, &reply, &bytes))
    }
}

/// `[Loki <kind>] message`. The kind is the reply's `errorType` when Loki
/// answers in JSON (its query frontend does), else `http_<status>`; Loki's
/// own errors are plain text.
fn error_message(status: u16, reply: &Json, bytes: &[u8]) -> String {
    let kind = reply["errorType"]
        .as_str()
        .filter(|t| !t.is_empty() && t.len() <= 30 && t.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
        .map_or_else(|| format!("http_{status}"), str::to_string);
    let message = reply["error"].as_str().map(str::to_string).unwrap_or_else(|| {
        String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
            .trim()
            .to_string()
    });
    format!("[Loki {kind}] {message}").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn errors_are_named_by_type_or_status_and_paths_hold_only_label_names() {
        let reply = json!({"status": "error", "errorType": "bad_data", "error": "parse error"});
        assert_eq!(error_message(400, &reply, b""), "[Loki bad_data] parse error");
        assert_eq!(
            error_message(400, &Json::Null, b"parse error at line 1\n"),
            "[Loki http_400] parse error at line 1"
        );
        let odd = json!({"errorType": "Bad Type]"});
        assert!(error_message(500, &odd, b"x").starts_with("[Loki http_500] "));
        assert_eq!(
            Endpoint::LabelValues("app".into()).path().unwrap(),
            "/loki/api/v1/label/app/values"
        );
        for name in ["../../ingester/shutdown", "a/b", "a?x=1", "", "a.b"] {
            assert!(Endpoint::LabelValues(name.into()).path().is_err(), "{name}");
        }
    }
}
