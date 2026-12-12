//! Requests to Meilisearch's API, and only these (D-042):
//!
//! - `GET /indexes?offset=&limit=`: the indexes, a page at a time;
//! - `GET /indexes/{index}`: one index, for its primary key;
//! - `GET /indexes/{index}/settings`: its filterable and sortable attributes;
//! - `POST /indexes/{index}/search`: a search, which only reads.
//!
//! Documents, tasks, keys, dumps, snapshots, index swaps and settings
//! changes are never called. Only a plain index name goes into a path (see
//! `guard::meilisearch::check_index`), so nothing a user or a server writes
//! can turn a request into another one.
//!
//! Errors start with a fixed `[Meilisearch <code>]` prefix: the reply's own
//! error code (`index_not_found`, `invalid_search_filter` ...), or
//! `http_<status>`; privacy mode never reads the message. (D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::json_stream::{self, Reply, Shape};
use crate::backend::{Result, endpoint};
use crate::config;
use crate::guard::meilisearch::check_index;

/// Replies are bounded by the hit limit; this only stops a hostile one.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 1024 * 1024;

pub struct Credentials {
    /// The server's address, such as `https://search.example.com`.
    pub base_url: String,
    /// The API key, sent as a bearer token; none for a server without a
    /// master key.
    pub api_key: Option<String>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    /// The key comes from `MEILISEARCH_API_KEY`. (SAFE-009)
    pub fn from_config(cfg: &config::Meilisearch) -> Result<Self> {
        Ok(Credentials {
            base_url: endpoint::base_url("Meilisearch", &cfg.host, cfg.port, cfg.sslmode, 7700)?,
            api_key: std::env::var("MEILISEARCH_API_KEY")
                .ok()
                .map(|key| key.trim().to_string())
                .filter(|key| !key.is_empty()),
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

/// The requests gridpnt sends.
pub(super) enum Endpoint {
    /// A page of the index list.
    Indexes { offset: usize, limit: usize },
    /// One index.
    Index(String),
    /// One index's settings.
    Settings(String),
    /// A search of one index.
    Search(String),
}

impl Endpoint {
    fn path(&self) -> Result<String> {
        let plain = |uid: &str| check_index(uid).map_err(|e| format!("[Meilisearch bad_index] {e}"));
        Ok(match self {
            Endpoint::Indexes { offset, limit } => format!("/indexes?offset={offset}&limit={limit}"),
            Endpoint::Index(uid) => {
                plain(uid)?;
                format!("/indexes/{uid}")
            }
            Endpoint::Settings(uid) => {
                plain(uid)?;
                format!("/indexes/{uid}/settings")
            }
            Endpoint::Search(uid) => {
                plain(uid)?;
                format!("/indexes/{uid}/search")
            }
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

    fn send(
        &self,
        endpoint: &Endpoint,
        body: Option<&Json>,
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let url = format!("{}{}", self.creds.base_url, endpoint.path()?);
        let response = match (endpoint, body) {
            (Endpoint::Search(_), Some(body)) => {
                let mut request = self
                    .agent
                    .post(&url)
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json")
                    .header("Content-Type", "application/json");
                if let Some(key) = &self.creds.api_key {
                    request = request.header("Authorization", &format!("Bearer {key}"));
                }
                request.send(body.to_string().as_bytes())
            }
            (Endpoint::Search(_), None) | (_, Some(_)) => {
                return Err("[Meilisearch bad_request] only a search sends a body".into());
            }
            (_, None) => {
                let mut request = self
                    .agent
                    .get(&url)
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json");
                if let Some(key) = &self.creds.api_key {
                    request = request.header("Authorization", &format!("Bearer {key}"));
                }
                request.call()
            }
        };
        let mut response = response.map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach Meilisearch: {other}"),
        })?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
            return Err(error_message(status, &reply, &bytes));
        }
        Ok(response)
    }

    /// `GET` an endpoint and return its JSON reply.
    pub fn get(&self, endpoint: &Endpoint, timeout: Duration) -> Result<Json> {
        let mut response = self.send(endpoint, None, timeout)?;
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("could not read the reply from Meilisearch: {other}"),
            })?;
        serde_json::from_slice(&bytes).map_err(|_| "[Meilisearch bad_reply] the reply was not JSON".to_string())
    }

    /// Search `index` with `body`, reading the hits as they arrive, at most
    /// `cap + 1` of them.
    pub fn search(&self, index: &str, body: &Json, cap: usize, timeout: Duration) -> Result<Reply> {
        let mut response = self.send(&Endpoint::Search(index.to_string()), Some(body), timeout)?;
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        json_stream::read("Meilisearch", reader, Shape::Field("hits"), cap)
    }
}

/// `[Meilisearch <code>] message`, the code being the reply's own when it is
/// a plain one (`index_not_found`), else `http_<status>`.
fn error_message(status: u16, reply: &Json, bytes: &[u8]) -> String {
    let kind = reply["code"]
        .as_str()
        .filter(|code| {
            !code.is_empty()
                && code.len() <= 60
                && code
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
        .map_or_else(|| format!("http_{status}"), str::to_string);
    let message = reply["message"].as_str().map(str::to_string).unwrap_or_else(|| {
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
        if text.trim_start().starts_with('<') {
            format!("Meilisearch answered HTTP {status}")
        } else {
            text.lines().next().unwrap_or("").trim().to_string()
        }
    });
    format!("[Meilisearch {kind}] {message}").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn errors_are_named_by_code_or_status_and_paths_hold_only_index_names() {
        let reply = json!({"message": "Index `x` not found.", "code": "index_not_found", "type": "invalid_request"});
        assert_eq!(
            error_message(404, &reply, b""),
            "[Meilisearch index_not_found] Index `x` not found."
        );
        let odd = json!({"message": "m", "code": "Bad Code]"});
        assert_eq!(error_message(400, &odd, b""), "[Meilisearch http_400] m");
        assert_eq!(
            error_message(502, &Json::Null, b"<html>Bad Gateway</html>"),
            "[Meilisearch http_502] Meilisearch answered HTTP 502"
        );
        assert_eq!(
            Endpoint::Search("movies".into()).path().unwrap(),
            "/indexes/movies/search"
        );
        assert_eq!(
            Endpoint::Indexes { offset: 20, limit: 10 }.path().unwrap(),
            "/indexes?offset=20&limit=10"
        );
        for uid in ["../keys", "a/b", "a?x=1", "", "movies/documents"] {
            assert!(Endpoint::Search(uid.into()).path().is_err(), "{uid}");
            assert!(Endpoint::Settings(uid.into()).path().is_err(), "{uid}");
        }
    }
}
