//! Requests to an Elasticsearch or OpenSearch cluster, with its credentials.
//! Every error starts with a fixed `[Engine type]` prefix so privacy mode can
//! classify it without reading the server's message. (SAFE-009, D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use crate::backend::cloud_auth::{self, AwsCredentials};
use crate::backend::gcp::host_name;
use crate::backend::{Result, endpoint};
use crate::config::{self, SearchAuth, SearchEngine};

/// The most bytes read from one reply. A capped result is far smaller.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// How long one catalog or task-management request may take.
pub(super) const ADMIN_TIMEOUT: Duration = Duration::from_secs(30);

pub enum Auth {
    None,
    /// A complete `Authorization` header value.
    Header(String),
    /// Sign every request with AWS Signature Version 4.
    Aws {
        creds: AwsCredentials,
        region: String,
        /// `es` for a managed domain, `aoss` for Serverless.
        service: String,
    },
}

pub struct Credentials {
    pub engine: SearchEngine,
    /// `https://host:port`, with no trailing slash.
    pub base_url: String,
    pub auth: Auth,
    pub trust_server_certificate: bool,
}

impl Credentials {
    /// Borrow credentials from the environment (or AWS), as `auth` says.
    pub fn from_config(cfg: &config::Search) -> Result<Self> {
        let engine = cfg.engine;
        let prefix = engine.env_prefix();
        let base_url = endpoint::base_url(engine.name(), &cfg.host, cfg.port, cfg.sslmode, 9200)?;
        let env = |name: &str| {
            std::env::var(format!("{prefix}_{name}"))
                .ok()
                .filter(|v| !v.trim().is_empty())
        };
        let needs = |name: &str| format!("auth = {:?} needs {prefix}_{name} to be set", cfg.auth).to_lowercase();
        let basic = |password: String| {
            let default_user = match engine {
                SearchEngine::Elasticsearch => "elastic",
                SearchEngine::OpenSearch => "admin",
            };
            let user = cfg
                .user
                .clone()
                .or_else(|| env("USER"))
                .or_else(|| env("USERNAME"))
                .unwrap_or_else(|| default_user.into());
            Auth::Header(format!(
                "Basic {}",
                cloud_auth::base64_encode(format!("{user}:{password}").as_bytes())
            ))
        };
        let auth = match cfg.auth {
            SearchAuth::None => Auth::None,
            SearchAuth::Basic => basic(env("PASSWORD").ok_or_else(|| needs("PASSWORD"))?),
            SearchAuth::ApiKey => api_key(&env("API_KEY").ok_or_else(|| needs("API_KEY"))?),
            SearchAuth::Bearer => Auth::Header(format!("Bearer {}", env("TOKEN").ok_or_else(|| needs("TOKEN"))?)),
            SearchAuth::Aws => {
                // The host is checked first, so nothing is read for one that
                // may not have a signature.
                check_signing_host(&base_url)?;
                let (creds, region) =
                    cloud_auth::resolve_aws_from_system(cfg.profile.as_deref(), cfg.region.as_deref())?;
                Auth::Aws {
                    creds,
                    region,
                    service: cfg.aws_service.clone(),
                }
            }
            SearchAuth::Auto => match (env("API_KEY"), env("TOKEN"), env("PASSWORD")) {
                (Some(key), _, _) => api_key(&key),
                (None, Some(token), _) => Auth::Header(format!("Bearer {token}")),
                (None, None, Some(password)) => basic(password),
                (None, None, None) => Auth::None,
            },
        };
        Ok(Credentials {
            engine,
            base_url,
            auth,
            trust_server_certificate: cfg.trust_server_certificate,
        })
    }
}

/// An AWS signature goes only to Amazon OpenSearch Service (`es`) and
/// OpenSearch Serverless (`aoss`), whose hosts are under amazonaws.com (or
/// amazonaws.com.cn) and reached over HTTPS, or to a test server on this
/// machine, as Prometheus and CloudWatch Logs signatures do. (SAFE-009)
fn check_signing_host(base_url: &str) -> Result<()> {
    let host = host_name(base_url).to_ascii_lowercase();
    if endpoint::is_loopback(&host) || (base_url.starts_with("https://") && cloud_auth::is_aws_host(&host)) {
        return Ok(());
    }
    Err(format!(
        "refusing to sign requests for `{host}`: `auth = aws` is for Amazon OpenSearch Service and OpenSearch Serverless, which are reached over HTTPS under amazonaws.com"
    ))
}

/// Elasticsearch hands out an API key already encoded; an `id:key` pair is
/// encoded here.
fn api_key(value: &str) -> Auth {
    let value = value.trim();
    if value.contains(':') {
        Auth::Header(format!("ApiKey {}", cloud_auth::base64_encode(value.as_bytes())))
    } else {
        Auth::Header(format!("ApiKey {value}"))
    }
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

    pub fn engine(&self) -> SearchEngine {
        self.creds.engine
    }

    /// Send one request and return its JSON reply. `segments` are raw path
    /// segments, encoded here; `query` values are raw too. `opaque_id` tags
    /// the server-side task so that it can be found and cancelled.
    pub fn send(
        &self,
        method: &str,
        segments: &[&str],
        query: &[(&str, &str)],
        body: Option<&Json>,
        opaque_id: Option<&str>,
        timeout: Duration,
    ) -> Result<Json> {
        let path: String = segments.iter().map(|s| format!("/{}", encode(s))).collect();
        let query_string = query
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let mut url = format!("{}{path}", self.creds.base_url);
        if !query_string.is_empty() {
            url.push('?');
            url.push_str(&query_string);
        }
        let payload = body.map(Json::to_string).unwrap_or_default();

        let mut headers: Vec<(&str, String)> = vec![("Accept", "application/json".into())];
        if body.is_some() {
            headers.push(("Content-Type", "application/json".into()));
        }
        if let Some(id) = opaque_id {
            headers.push(("X-Opaque-Id", id.into()));
        }
        match &self.creds.auth {
            Auth::None => {}
            Auth::Header(value) => headers.push(("Authorization", value.clone())),
            Auth::Aws { creds, region, service } => {
                let (authority, prefix) = split_base(&self.creds.base_url);
                let content_sha256 = hex(&Sha256::digest(payload.as_bytes()));
                // AWS signs each path segment encoded a second time, as botocore does.
                let canonical_uri = encode_path(&format!("{prefix}{path}"));
                let signature = cloud_auth::sign_aws_v4(
                    creds,
                    region,
                    service,
                    method,
                    &canonical_uri,
                    query,
                    &[("host", authority), ("x-amz-content-sha256", &content_sha256)],
                    payload.as_bytes(),
                )?;
                headers.push(("Host", authority.into()));
                headers.push(("X-Amz-Date", signature.amz_date));
                headers.push(("X-Amz-Content-Sha256", content_sha256));
                if let Some(token) = signature.session_token {
                    headers.push(("X-Amz-Security-Token", token));
                }
                headers.push(("Authorization", signature.authorization));
            }
        }

        macro_rules! with_headers {
            ($request:expr) => {{
                let mut request = $request.config().timeout_global(Some(timeout)).build();
                for (name, value) in &headers {
                    request = request.header(*name, value);
                }
                request
            }};
        }
        let response = match method {
            "GET" => with_headers!(self.agent.get(&url)).call(),
            "POST" => with_headers!(self.agent.post(&url)).send(payload),
            "DELETE" => with_headers!(self.agent.delete(&url)).call(),
            _ => return Err(format!("unsupported HTTP method {method}")),
        };
        let mut response = response.map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!(
                "cannot reach {} at {}: {other}",
                self.engine().name(),
                self.creds.base_url
            ),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| format!("could not read the reply from {}: {e}", self.engine().name()))?;
        let json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        if !(200..300).contains(&status) {
            return Err(error_message(
                self.engine(),
                status,
                &json,
                &bytes,
                segments.first().copied(),
            ));
        }
        if json.is_null() && !bytes.is_empty() {
            return Err(format!("[{} bad_reply] the reply was not JSON", self.engine().name()));
        }
        Ok(json)
    }

    /// Cancel the request tagged `opaque_id`. Its root task is the one to
    /// stop: cancelling only a child task makes Elasticsearch return an empty
    /// result as if nothing matched. The task may not exist yet when cancel
    /// arrives early, so look a few times.
    pub fn cancel_task(&self, opaque_id: &str) {
        for _ in 0..10 {
            let Ok(reply) = self.send("GET", &["_tasks"], &[("detailed", "false")], None, None, ADMIN_TIMEOUT) else {
                return; // No permission to manage tasks, or the cluster is gone.
            };
            let roots: Vec<String> = reply["nodes"]
                .as_object()
                .into_iter()
                .flat_map(|nodes| nodes.values())
                .filter_map(|node| node["tasks"].as_object())
                .flat_map(|tasks| tasks.iter())
                .filter(|(_, task)| task["headers"]["X-Opaque-Id"] == opaque_id && task["parent_task_id"].is_null())
                .map(|(id, _)| id.clone())
                .collect();
            if !roots.is_empty() {
                for id in roots {
                    let _ = self.send("POST", &["_tasks", &id, "_cancel"], &[], None, None, ADMIN_TIMEOUT);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// `[Engine type] message`, where `type` is the server's error type made
/// safe to use as a prefix (so a `]` in it cannot end the prefix early).
fn error_message(engine: SearchEngine, status: u16, json: &Json, bytes: &[u8], first_segment: Option<&str>) -> String {
    let error = &json["error"];
    let mut reason = match (error["reason"].as_str(), error["details"].as_str()) {
        (Some(reason), Some(details)) if !details.is_empty() => format!("{reason}: {details}"),
        (Some(reason), _) => reason.to_string(),
        (None, _) => error.as_str().map(str::to_string).unwrap_or_else(|| {
            String::from_utf8_lossy(&bytes[..bytes.len().min(500)])
                .trim()
                .to_string()
        }),
    };
    if reason.is_empty() {
        reason = format!("HTTP {status}");
    }
    let kind = if status == 401 {
        "authentication_failed".to_string()
    } else {
        error["type"]
            .as_str()
            .map(|t| {
                t.chars()
                    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
                    .collect()
            })
            .filter(|t: &String| !t.is_empty())
            .unwrap_or_else(|| format!("http_{status}"))
    };
    let missing_esql = engine == SearchEngine::Elasticsearch
        && first_segment == Some("_query")
        && matches!(status, 400 | 404 | 405)
        && (reason.contains("no handler found") || reason.contains("Incorrect HTTP method"));
    if missing_esql {
        reason.push_str(" (ES|QL needs Elasticsearch 8.11 or newer; for OpenSearch use `type = opensearch`)");
    }
    format!("[{} {kind}] {reason}", engine.name())
}

/// Percent-encode everything except RFC 3986's unreserved characters.
pub(super) fn encode(text: &str) -> String {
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

/// Encode an already-encoded path again, keeping its slashes.
fn encode_path(path: &str) -> String {
    path.split('/').map(encode).collect::<Vec<_>>().join("/")
}

/// `host[:port]` and any path prefix of a base URL.
fn split_base(base_url: &str) -> (&str, &str) {
    let rest = base_url.split_once("://").map_or(base_url, |(_, rest)| rest);
    match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_encoded_once_to_send_and_twice_to_sign() {
        assert_eq!(encode("logs-*,orders"), "logs-%2A%2Corders");
        assert_eq!(encode("é"), "%C3%A9");
        assert_eq!(encode_path("/_resolve/index/logs-%2A"), "/_resolve/index/logs-%252A");
        assert_eq!(split_base("https://h.example:443/prefix"), ("h.example:443", "/prefix"));
        assert_eq!(split_base("http://127.0.0.1:9200"), ("127.0.0.1:9200", ""));
    }

    #[test]
    fn aws_signatures_go_only_to_amazon_hosts_over_https_or_this_machine() {
        for ok in [
            "https://search-logs-abc.us-east-1.es.amazonaws.com",
            "https://abc123.eu-west-1.aoss.amazonaws.com:443",
            "https://search-logs-abc.cn-north-1.es.amazonaws.com.cn",
            "http://127.0.0.1:9200",
            "http://localhost:9200",
            "https://[::1]:9200",
        ] {
            assert!(check_signing_host(ok).is_ok(), "{ok}");
        }
        for refused in [
            "https://search.example.com:9200",
            "http://search-logs-abc.us-east-1.es.amazonaws.com",
            "https://amazonaws.com.evil.example",
            "https://evilamazonaws.com",
        ] {
            let error = check_signing_host(refused).unwrap_err();
            assert!(
                error.starts_with("refusing to sign requests for `"),
                "{refused}: {error}"
            );
        }
    }

    #[test]
    fn errors_carry_a_safe_type_prefix_and_a_hint_when_esql_is_missing() {
        let json: Json =
            serde_json::json!({"error": {"type": "verification_exception]x", "reason": "Unknown column [a]"}});
        assert_eq!(
            error_message(SearchEngine::Elasticsearch, 400, &json, b"", Some("_query")),
            "[Elasticsearch verification_exceptionx] Unknown column [a]"
        );
        let unauthorized: Json =
            serde_json::json!({"error": {"type": "security_exception", "reason": "missing credentials"}});
        assert!(
            error_message(SearchEngine::OpenSearch, 401, &unauthorized, b"", Some("_plugins"))
                .starts_with("[OpenSearch authentication_failed] ")
        );
        let old = serde_json::json!({"error": "no handler found for uri [/_query] and method [POST]"});
        assert!(error_message(SearchEngine::Elasticsearch, 400, &old, b"", Some("_query")).contains("8.11 or newer"));
        assert_eq!(
            error_message(
                SearchEngine::OpenSearch,
                502,
                &Json::Null,
                b"<html>bad gateway</html>",
                None
            ),
            "[OpenSearch http_502] <html>bad gateway</html>"
        );
    }
}
