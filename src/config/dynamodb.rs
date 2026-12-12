//! Connection settings for Amazon DynamoDB. (DB-022)
//!
//! ```ini
//! [orders]
//! type = dynamodb
//! region = eu-west-1            ; or AWS_REGION / ~/.aws/config
//! profile = reader              ; optional AWS profile (SSO and roles work)
//! pin = orders, customers       ; optional table names
//! ; host = http://127.0.0.1:8000 for DynamoDB Local
//! ```
//!
//! Credentials never live here: they come from the AWS environment variables,
//! `~/.aws`, or the AWS CLI (SSO, roles). Plain HTTP goes only to this machine
//! unless `sslmode = disable`.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamoDb {
    pub region: Option<String>,
    pub profile: Option<String>,
    /// A custom endpoint: an `https://` URL, or `http://` on this machine for
    /// DynamoDB Local.
    pub host: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Table names to list instead of every table.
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
    Ok(Kind::DynamoDb(DynamoDb {
        region: setting("region"),
        profile: setting("profile"),
        host: setting("host"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
