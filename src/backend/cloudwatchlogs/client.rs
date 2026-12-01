//! Signed requests to CloudWatch Logs' JSON 1.1 API, and only these
//! actions: DescribeLogGroups and GetLogGroupFields for the catalog, and
//! StartQuery, GetQueryResults and StopQuery to run Logs Insights. (D-042)
//!
//! Requests are signed with SigV4 for service `logs` and go only to an
//! amazonaws.com host over HTTPS, or to a test server on this machine.
//! Every error starts with a fixed `[CloudWatch <ExceptionName>]` prefix,
//! from `__type`, so privacy mode never reads the server's message.
//! (SAFE-009, D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::cloud_auth::{self, AwsCredentials};
use crate::backend::gcp::host_name;
use crate::backend::{Result, endpoint};
use crate::config;

/// A reply holds at most 10,000 rows; this only stops a hostile one.
const MAX_BODY_BYTES: u64 = 128 * 1024 * 1024;

pub struct Credentials {
    /// `https://logs.<region>.amazonaws.com`, or a custom endpoint.
    pub base_url: String,
    pub region: String,
    pub aws: AwsCredentials,
    pub trust_server_certificate: bool,
}

impl Credentials {
    /// AWS credentials from the environment, `~/.aws` or the AWS CLI. A test
    /// server on this machine takes any signature, so it works without them.
    pub fn from_config(cfg: &config::CloudWatchLogs) -> Result<Self> {
        let custom = cfg
            .host
            .as_deref()
            .map(|host| endpoint::base_url("CloudWatch Logs", host, None, cfg.sslmode, 443))
            .transpose()?;
        let local = custom
            .as_deref()
            .is_some_and(|url| endpoint::is_loopback(host_name(url)));
        // A signature goes only to AWS's own hosts.
        if let Some(url) = &custom
            && !local
            && !(url.starts_with("https://") && is_aws_host(host_name(url)))
        {
            return Err(format!(
                "refusing to sign requests for `{}`: CloudWatch Logs is under amazonaws.com",
                host_name(url)
            ));
        }
        let (aws, region) = match cloud_auth::resolve_aws_from_system(cfg.profile.as_deref(), cfg.region.as_deref()) {
            Ok(found) => found,
            Err(_) if local => (
                AwsCredentials {
                    access_key_id: "local".into(),
                    secret_access_key: "local".into(),
                    session_token: None,
                },
                cfg.region.clone().unwrap_or_else(|| "us-east-1".into()),
            ),
            Err(e) => return Err(e),
        };
        if region.is_empty()
            || !region
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!("`{region}` is not an AWS region"));
        }
        let base_url = custom.unwrap_or_else(|| {
            let domain = if region.starts_with("cn-") {
                "amazonaws.com.cn"
            } else {
                "amazonaws.com"
            };
            format!("https://logs.{region}.{domain}")
        });
        Ok(Credentials {
            base_url,
            region,
            aws,
            trust_server_certificate: cfg.trust_server_certificate,
        })
    }
}

fn is_aws_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host.ends_with(".amazonaws.com") || host.ends_with(".amazonaws.com.cn")
}

/// The actions gridpnt calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    DescribeLogGroups,
    GetLogGroupFields,
    StartQuery,
    GetQueryResults,
    StopQuery,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Action::DescribeLogGroups => "DescribeLogGroups",
            Action::GetLogGroupFields => "GetLogGroupFields",
            Action::StartQuery => "StartQuery",
            Action::GetQueryResults => "GetQueryResults",
            Action::StopQuery => "StopQuery",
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
            agent: endpoint::agent(creds.trust_server_certificate),
            creds: Arc::new(creds),
        }
    }

    /// Call one action and return its JSON reply.
    pub fn call(&self, action: Action, body: &Json, timeout: Duration) -> Result<Json> {
        let payload = body.to_string();
        let target = format!("Logs_20140328.{}", action.name());
        let content_type = "application/x-amz-json-1.1";
        let rest = self.creds.base_url.split_once("://").map_or("", |(_, rest)| rest);
        let host = rest.split('/').next().unwrap_or(rest).to_string();
        let path = match rest.split_once('/') {
            Some((_, path)) => format!("/{path}"),
            None => "/".to_string(),
        };
        let signature = cloud_auth::sign_aws_v4(
            &self.creds.aws,
            &self.creds.region,
            "logs",
            "POST",
            &path,
            &[],
            &[
                ("content-type", content_type),
                ("host", &host),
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
            .header("Host", &host)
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
            other => format!("cannot reach CloudWatch Logs at {}: {other}", self.creds.base_url),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("could not read the reply from CloudWatch Logs: {other}"),
            })?;
        let json: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        if !(200..300).contains(&status) {
            return Err(error_message(status, &json, &bytes));
        }
        if !json.is_object() {
            return Err("[CloudWatch bad_reply] the reply was not a JSON object".into());
        }
        Ok(json)
    }
}

/// `[CloudWatch <ExceptionName>] message`. The name comes from `__type`
/// (`com.amazonaws.logs#MalformedQueryException` or just the name), kept
/// to letters and digits so it is safe as a prefix.
fn error_message(status: u16, json: &Json, bytes: &[u8]) -> String {
    let kind = json["__type"]
        .as_str()
        .map(|t| t.rsplit('#').next().unwrap_or(t))
        .map(|t| t.chars().filter(char::is_ascii_alphanumeric).collect::<String>())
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
    format!("[CloudWatch {kind}] {message}").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn errors_take_the_exception_name_from_type() {
        let reply = json!({"__type": "com.amazonaws.logs#MalformedQueryException", "message": "bad"});
        assert_eq!(
            error_message(400, &reply, b""),
            "[CloudWatch MalformedQueryException] bad"
        );
        let reply = json!({"__type": "ResourceNotFoundException]x y"});
        assert!(error_message(400, &reply, b"").starts_with("[CloudWatch ResourceNotFoundExceptionxy]"));
        assert_eq!(error_message(503, &Json::Null, b"down"), "[CloudWatch http_503] down");
        assert!(is_aws_host("logs.eu-west-1.amazonaws.com") && is_aws_host("vpce-1.logs.cn-north-1.amazonaws.com.cn"));
        assert!(!is_aws_host("amazonaws.com.evil.example") && !is_aws_host("evilamazonaws.com"));
    }
}
