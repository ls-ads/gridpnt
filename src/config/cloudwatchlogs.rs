//! Connection settings for Amazon CloudWatch Logs Insights. (DB-045)
//!
//! ```ini
//! [aws_logs]
//! type = cloudwatchlogs                 ; or cloudwatch, logs-insights
//! region = eu-west-1                    ; or AWS_REGION / ~/.aws/config
//! profile = reader                      ; optional AWS profile (SSO and roles work)
//! log_groups = /aws/lambda/api, /ecs/web ; optional: for queries that name none
//! pin = /aws/lambda/                    ; optional log group name prefixes to list
//! ```
//!
//! Credentials never live here: they are AWS environment variables, a
//! `~/.aws` profile or the AWS CLI. `host` replaces the endpoint (a VPC
//! endpoint under amazonaws.com, or a test server on this machine).

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};
use crate::guard::logs::{MAX_LOG_GROUPS, is_log_group_name};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudWatchLogs {
    pub region: Option<String>,
    pub profile: Option<String>,
    /// A custom endpoint: an `https://` URL under amazonaws.com, or one on
    /// this machine.
    pub host: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// The log groups a query reads when it names none.
    pub log_groups: Vec<String>,
    /// Log group name prefixes to list instead of every log group.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    let secrets = [
        "aws_secret_access_key",
        "secret_access_key",
        "aws_access_key_id",
        "access_key_id",
        "aws_session_token",
        "session_token",
        "password",
        "token",
    ];
    if secrets.iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store AWS credentials in connections.ini; use the AWS environment variables, ~/.aws, or `profile = ...`"
        ));
    }
    let log_groups = parse_pins(section.get("log_groups"));
    if let Some(bad) = log_groups.iter().find(|group| !is_log_group_name(group)) {
        return Err(format!(
            "connection [{name}] has invalid log group `{bad}` in `log_groups` (1 to 512 letters, digits and `_ - / . #`)"
        ));
    }
    if log_groups.len() > MAX_LOG_GROUPS {
        return Err(format!(
            "connection [{name}] names more than {MAX_LOG_GROUPS} log groups; a Logs Insights query reads at most that many"
        ));
    }
    Ok(Kind::CloudWatchLogs(CloudWatchLogs {
        region: setting("region"),
        profile: setting("profile"),
        host: setting("host"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        log_groups,
        pins: parse_pins(section.get("pin")),
    }))
}
