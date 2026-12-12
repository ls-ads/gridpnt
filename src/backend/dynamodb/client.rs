//! Signed requests to DynamoDB's JSON API. Every error starts with a fixed
//! `[DynamoDB <ExceptionName>]` prefix so privacy mode can classify it without
//! reading the server's message. (SAFE-009, D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use crate::backend::cloud_auth::{self, AwsCredentials};
use crate::backend::{Result, endpoint};
use crate::config;

/// DynamoDB pages are at most 1 MB; this only bounds a hostile reply.
const MAX_BODY_BYTES: u64 = 32 * 1024 * 1024;
/// How long one catalog request may take.
pub(super) const ADMIN_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Credentials {
    /// `https://dynamodb.<region>.amazonaws.com`, or a custom endpoint.
    pub base_url: String,
    pub region: String,
    pub aws: AwsCredentials,
    pub trust_server_certificate: bool,
}

impl Credentials {
    /// AWS credentials from the environment, `~/.aws` or the AWS CLI. DynamoDB
    /// Local checks only that requests are signed, so a loopback endpoint
    /// works without AWS credentials.
    pub fn from_config(cfg: &config::DynamoDb) -> Result<Self> {
        let local = match &cfg.host {
            Some(host) => {
                let url = endpoint::base_url("DynamoDB", host, None, cfg.sslmode, 443)?;
                Some(url)
            }
            None => None,
        };
        let is_loopback = local.as_deref().is_some_and(|url| endpoint::is_loopback(host_of(url)));
        let (aws, region) = match cloud_auth::resolve_aws_from_system(cfg.profile.as_deref(), cfg.region.as_deref()) {
            Ok(found) => found,
            Err(_) if is_loopback => (
                AwsCredentials {
                    access_key_id: "local".into(),
                    secret_access_key: "local".into(),
                    session_token: None,
                },
                cfg.region.clone().unwrap_or_else(|| "us-east-1".into()),
            ),
            Err(e) => return Err(e),
        };
        let base_url = local.unwrap_or_else(|| format!("https://dynamodb.{region}.amazonaws.com"));
        Ok(Credentials {
            base_url,
            region,
            aws,
            trust_server_certificate: cfg.trust_server_certificate,
        })
    }
}

/// The host (without the port) of a base URL.
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or(rest);
    match authority.strip_prefix('[') {
        Some(inside) => inside.split(']').next().unwrap_or(inside),
        None => authority.split(':').next().unwrap_or(authority),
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
                // A redirect could carry the signed request to another host.
                .max_redirects(0)
                .http_status_as_error(false)
                .build(),
        );
        Client {
            agent,
            creds: Arc::new(creds),
        }
    }

    /// Call one DynamoDB action, such as `ExecuteStatement`, and return its
    /// JSON reply.
    pub fn call(&self, action: &str, body: &Json, timeout: Duration) -> Result<Json> {
        let payload = body.to_string();
        let target = format!("DynamoDB_20120810.{action}");
        let content_type = "application/x-amz-json-1.0";
        let rest = self.creds.base_url.split_once("://").map_or("", |(_, rest)| rest);
        let host_header = rest.split('/').next().unwrap_or(rest).to_string();
        let path = match rest.split_once('/') {
            Some((_, path)) => format!("/{path}"),
            None => "/".to_string(),
        };
        let signature = cloud_auth::sign_aws_v4(
            &self.creds.aws,
            &self.creds.region,
            "dynamodb",
            "POST",
            &path,
            &[],
            &[
                ("content-type", content_type),
                ("host", &host_header),
                ("x-amz-target", &target),
            ],
            payload.as_bytes(),
        )?;
        let url = if path == "/" {
            format!("{}/", self.creds.base_url)
        } else {
            self.creds.base_url.clone()
        };
        let mut request = self
            .agent
            .post(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Host", &host_header)
            .header("Content-Type", content_type)
            .header("X-Amz-Target", &target)
            .header("X-Amz-Date", &signature.amz_date)
            .header("X-Amz-Content-Sha256", &signature.content_sha256)
            .header("Authorization", &signature.authorization);
        if let Some(token) = &signature.session_token {
            request = request.header("X-Amz-Security-Token", token);
        }
        let mut response = request.send(&payload).map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach DynamoDB at {}: {other}", self.creds.base_url),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("could not read the reply from DynamoDB: {other}"),
            })?;
        let json: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        if !(200..300).contains(&status) {
            return Err(error_message(status, &json, &bytes));
        }
        if !json.is_object() {
            return Err("[DynamoDB bad_reply] the reply was not a JSON object".into());
        }
        Ok(json)
    }
}

/// `[DynamoDB <ExceptionName>] message`. The name comes from `__type`
/// (`com.amazonaws.dynamodb.v20120810#ResourceNotFoundException`), made safe
/// to use as a prefix.
fn error_message(status: u16, json: &Json, bytes: &[u8]) -> String {
    let kind = json["__type"]
        .as_str()
        .map(|t| t.rsplit('#').next().unwrap_or(t))
        .map(|t| {
            t.chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| format!("http_{status}"));
    let message = json["message"]
        .as_str()
        .or_else(|| json["Message"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
                .trim()
                .to_string()
        });
    format!("[DynamoDB {kind}] {message}").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn errors_take_the_exception_name_from_type() {
        let reply = json!({"__type": "com.amazonaws.dynamodb.v20120810#ResourceNotFoundException", "message": "nope"});
        assert_eq!(
            error_message(400, &reply, b""),
            "[DynamoDB ResourceNotFoundException] nope"
        );
        let reply = json!({"__type": "com.amazon.coral.validate#ValidationException]x", "Message": "bad"});
        assert_eq!(error_message(400, &reply, b""), "[DynamoDB ValidationExceptionx] bad");
        assert_eq!(error_message(503, &Json::Null, b"down"), "[DynamoDB http_503] down");
    }

    #[test]
    fn hosts_are_found_in_urls() {
        assert_eq!(host_of("http://127.0.0.1:8000"), "127.0.0.1");
        assert_eq!(
            host_of("https://dynamodb.eu-west-1.amazonaws.com"),
            "dynamodb.eu-west-1.amazonaws.com"
        );
        assert_eq!(host_of("http://[::1]:8000/x"), "::1");
    }
}
