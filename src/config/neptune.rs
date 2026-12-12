//! Connection settings for Amazon Neptune, queried with openCypher. (DB-035)
//!
//! ```ini
//! [graph]
//! type = neptune
//! host = db.cluster-ro-abc.us-east-1.neptune.amazonaws.com   ; port 8182
//! region = us-east-1            ; or AWS_REGION / ~/.aws/config
//! profile = reader              ; optional AWS profile (SSO and roles work)
//! auth = iam                    ; or `none` for a cluster without IAM authentication
//! ```
//!
//! Credentials never live here: requests are signed (SigV4, `neptune-db`)
//! with credentials from the AWS environment variables, `~/.aws`, or the AWS
//! CLI, and only for Neptune's own HTTPS hosts (or a test server on this
//! machine). Plain HTTP goes only to this machine unless `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neptune {
    pub host: String,
    pub port: Option<u16>,
    pub region: Option<String>,
    pub profile: Option<String>,
    /// Sign requests with IAM credentials; off for a cluster without IAM
    /// authentication.
    pub iam: bool,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Node labels and relationship types to list instead of all of them.
    pub pins: Vec<String>,
}

/// Settings that would hold a credential. Neptune signs with credentials from
/// the AWS environment, so `type = neptune` and `type = neptune-sparql` both
/// refuse every one of these.
const CREDENTIALS: [&str; 9] = [
    "aws_access_key_id",
    "access_key_id",
    "aws_secret_access_key",
    "secret_access_key",
    "aws_session_token",
    "session_token",
    "bearer",
    "password",
    "token",
];

/// Refuse a Neptune connection, of either type, that stores a credential.
pub(super) fn refuse_credentials(section: &Section) -> Result<(), String> {
    if CREDENTIALS
        .iter()
        .any(|key| section.get(key).is_some_and(|v| !v.is_empty()))
    {
        return Err(format!(
            "connection [{}] must not store AWS credentials in connections.ini; use the AWS environment variables, ~/.aws, or `profile = ...`",
            section.name
        ));
    }
    Ok(())
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    refuse_credentials(section)?;
    let host =
        setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...` (the cluster endpoint)"))?;
    let iam = match setting("auth").map(|a| a.to_ascii_lowercase()).as_deref() {
        None | Some("iam") => true,
        Some("none") => false,
        Some(other) => return Err(format!("connection [{name}] has auth = {other}; use iam or none")),
    };
    Ok(Kind::Neptune(Neptune {
        host,
        port: port(name, setting("port"))?,
        region: setting("region"),
        profile: setting("profile"),
        iam,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
