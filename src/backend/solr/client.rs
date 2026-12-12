//! Requests to Solr's HTTP API, and only these (D-042):
//!
//! - `GET /admin/collections?action=LIST`: a SolrCloud cluster's collections;
//! - `GET /admin/cores?action=STATUS&indexInfo=false`: a standalone server's
//!   cores;
//! - `GET /<collection>/schema/fields`: a collection's fields;
//! - `POST /<collection>/select` with a JSON request;
//! - `POST /<collection>/sql` with SQL (SolrCloud only).
//!
//! Every path is fixed here and every request carries `wt=json`; the query
//! requests also carry `expandMacros=false`. Only a plain Solr name is ever
//! placed in a path, so nothing a user or server writes can turn a request
//! into another one, such as a core `UNLOAD` or an `/update`.
//!
//! Errors start with a fixed `[Solr <kind>]` prefix: the simple name of the
//! root exception class for a failed query (`SyntaxError`), or
//! `http_<status>`; privacy mode never reads the message. (D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::endpoint::encode;
use crate::backend::json_stream::{self, Reply, Shape};
use crate::backend::{Result, endpoint};
use crate::config;
use crate::guard::solr::check_collection;

/// Replies are bounded by the row limit; this only stops a hostile one.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Solr's usual root, added to a server address that has no path.
const ROOT: &str = "/solr";

pub struct Credentials {
    /// Solr's root, such as `https://search.example.com/solr`.
    pub base_url: String,
    pub authorization: Option<String>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Solr) -> Result<Self> {
        let mut base_url = endpoint::base_url("Solr", &cfg.host, cfg.port, cfg.sslmode, 8983)?;
        if !base_url.split_once("://").is_some_and(|(_, rest)| rest.contains('/')) {
            base_url.push_str(ROOT);
        }
        Ok(Credentials {
            base_url,
            authorization: endpoint::authorization("Solr", cfg.user.as_deref(), "SOLR_PASSWORD", "SOLR_TOKEN")?,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

/// The requests gridpnt sends.
pub(super) enum Endpoint {
    /// SolrCloud's collections.
    Collections,
    /// A standalone server's cores.
    Cores,
    /// A collection's fields, from the Schema API.
    Fields(String),
    /// A JSON request to the search handler.
    Select(String),
    /// SQL to the SQL handler.
    Sql(String),
}

impl Endpoint {
    fn path(&self) -> Result<String> {
        let plain = |name: &str| check_collection(name).map_err(|e| format!("[Solr bad_collection] {e}"));
        Ok(match self {
            Endpoint::Collections => "/admin/collections?action=LIST&wt=json".into(),
            Endpoint::Cores => "/admin/cores?action=STATUS&indexInfo=false&wt=json".into(),
            Endpoint::Fields(name) => {
                plain(name)?;
                format!("/{name}/schema/fields?wt=json")
            }
            Endpoint::Select(name) => {
                plain(name)?;
                format!("/{name}/select?wt=json&expandMacros=false")
            }
            Endpoint::Sql(name) => {
                plain(name)?;
                format!("/{name}/sql?wt=json&expandMacros=false")
            }
        })
    }

    fn is_query(&self) -> bool {
        matches!(self, Endpoint::Select(_) | Endpoint::Sql(_))
    }
}

/// A request body and its media type.
pub(super) struct Body {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

impl Body {
    pub fn json(value: &Json) -> Self {
        Body {
            content_type: "application/json",
            bytes: value.to_string().into_bytes(),
        }
    }

    pub fn form(pairs: &[(&str, &str)]) -> Self {
        let encoded: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
        Body {
            content_type: "application/x-www-form-urlencoded",
            bytes: encoded.join("&").into_bytes(),
        }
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

    /// Send a request; `extra` adds query string parameters (only to the
    /// query endpoints, whose paths already have some).
    fn send(
        &self,
        endpoint: &Endpoint,
        extra: &[(&str, String)],
        body: Option<Body>,
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let mut url = format!("{}{}", self.creds.base_url, endpoint.path()?);
        if endpoint.is_query() {
            for (key, value) in extra {
                url.push_str(&format!("&{key}={}", encode(value)));
            }
        }
        macro_rules! prepared {
            ($request:expr) => {{
                let request = $request
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json");
                match &self.creds.authorization {
                    Some(value) => request.header("Authorization", value),
                    None => request,
                }
            }};
        }
        let response = match body {
            Some(body) => prepared!(self.agent.post(&url))
                .header("Content-Type", body.content_type)
                .send(&body.bytes[..]),
            None => prepared!(self.agent.get(&url)).call(),
        };
        response.map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach Solr: {other}"),
        })
    }

    /// `GET` an endpoint and return its JSON reply.
    pub fn get(&self, endpoint: &Endpoint, timeout: Duration) -> Result<Json> {
        let mut response = self.send(endpoint, &[], None, timeout)?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("could not read the reply from Solr: {other}"),
            })?;
        let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        if (200..300).contains(&status) && reply.is_object() {
            return Ok(reply);
        }
        Err(error_message(status, &reply, &bytes))
    }

    /// `POST` a query and read its rows as they arrive, at most `cap + 1`.
    pub fn rows(
        &self,
        endpoint: &Endpoint,
        extra: &[(&str, String)],
        body: Body,
        shape: Shape,
        cap: usize,
        timeout: Duration,
    ) -> Result<Reply> {
        let mut response = self.send(endpoint, extra, Some(body), timeout)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_BODY_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
            return Err(error_message(status, &reply, &bytes));
        }
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        json_stream::read("Solr", reader, shape, cap)
    }
}

/// `[Solr <kind>] message`. The kind is the simple name of the reply's root
/// exception class when that says more than Solr's own `SolrException`
/// (`SyntaxError`, say), else `http_<status>`; a reply that is not Solr's
/// JSON (a proxy's page) keeps only its first line.
pub(super) fn error_message(status: u16, reply: &Json, bytes: &[u8]) -> String {
    let error = &reply["error"];
    let class = error["metadata"].as_array().and_then(|pairs| {
        pairs
            .chunks(2)
            .find(|pair| pair[0] == "root-error-class")
            .and_then(|pair| pair.get(1)?.as_str())
    });
    // Solr 10 names the class at the start of the message instead.
    let opening = error["msg"]
        .as_str()
        .and_then(|msg| msg.split_once(':'))
        .map(|(head, _)| head)
        .filter(|head| head.contains('.') && !head.contains(' '));
    let kind = class
        .into_iter()
        .chain(opening)
        .filter_map(|class| class.rsplit(['.', '$']).next())
        .find(|name| {
            !name.is_empty()
                && name.len() <= 40
                && *name != "SolrException"
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .filter(|_| !matches!(status, 401 | 403 | 404))
        .map_or_else(|| format!("http_{status}"), str::to_string);
    let message = error["msg"].as_str().map(str::to_string).unwrap_or_else(|| {
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
        if text.trim_start().starts_with('<') {
            // A web server's own page (Jetty's 404, a proxy's 502).
            format!("Solr answered HTTP {status}")
        } else {
            text.lines().next().unwrap_or("").trim().to_string()
        }
    });
    format!("[Solr {kind}] {message}").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn errors_are_named_by_exception_or_status() {
        let syntax = json!({"error": {"metadata": ["error-class", "org.apache.solr.common.SolrException",
            "root-error-class", "org.apache.solr.search.SyntaxError"], "msg": "Cannot parse 'a:('", "code": 400}});
        assert_eq!(
            error_message(400, &syntax, b""),
            "[Solr SyntaxError] Cannot parse 'a:('"
        );
        let plain = json!({"error": {"metadata": ["error-class", "org.apache.solr.common.SolrException",
            "root-error-class", "org.apache.solr.common.SolrException"], "msg": "undefined field x", "code": 400}});
        assert_eq!(error_message(400, &plain, b""), "[Solr http_400] undefined field x");
        let named = json!({"error": {"metadata": ["error-class", "org.apache.solr.common.SolrException",
            "root-error-class", "org.apache.solr.common.SolrException"],
            "msg": "org.apache.solr.search.SyntaxError: Cannot parse 'a:('", "code": 400}});
        assert!(error_message(400, &named, b"").starts_with("[Solr SyntaxError] org.apache"));
        let spaced = json!({"error": {"msg": "no such field: a.b", "code": 400}});
        assert!(error_message(400, &spaced, b"").starts_with("[Solr http_400] "));
        assert_eq!(error_message(401, &syntax, b""), "[Solr http_401] Cannot parse 'a:('");
        assert_eq!(
            error_message(502, &Json::Null, b"<html>Bad Gateway</html>\nmore"),
            "[Solr http_502] Solr answered HTTP 502"
        );
        assert_eq!(
            error_message(503, &Json::Null, b"no healthy upstream\nmore"),
            "[Solr http_503] no healthy upstream"
        );
        let odd = json!({"error": {"metadata": ["root-error-class", "a.Bad Name]"], "msg": "x"}});
        assert!(error_message(500, &odd, b"").starts_with("[Solr http_500] "));
    }

    #[test]
    fn paths_are_fixed_and_hold_only_plain_collection_names() {
        assert_eq!(
            Endpoint::Select("people".into()).path().unwrap(),
            "/people/select?wt=json&expandMacros=false"
        );
        assert_eq!(
            Endpoint::Fields("people".into()).path().unwrap(),
            "/people/schema/fields?wt=json"
        );
        for name in ["../admin/cores", "a/b", "a?action=UNLOAD", "", "..", "-x"] {
            assert!(Endpoint::Select(name.into()).path().is_err(), "{name}");
            assert!(Endpoint::Sql(name.into()).path().is_err(), "{name}");
        }
    }

    #[test]
    fn a_bare_server_gets_solrs_root() {
        let settings = |host: &str| config::Solr {
            tls: Default::default(),
            host: host.into(),
            port: None,
            user: None,
            collection: None,
            sslmode: None,
            trust_server_certificate: false,
            pins: vec![],
        };
        let base = |host: &str| Credentials::from_config(&settings(host)).unwrap().base_url;
        assert_eq!(base("localhost"), "http://localhost:8983/solr");
        assert_eq!(base("https://search.example.com"), "https://search.example.com/solr");
        assert_eq!(
            base("https://search.example.com/custom/solr/"),
            "https://search.example.com/custom/solr"
        );
    }
}
