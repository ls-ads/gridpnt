//! Connection settings for a Salesforce org, read with SOQL. (DB-049)
//!
//! ```ini
//! [crm]
//! type = salesforce
//! org = my-org              ; an alias or username the Salesforce CLI knows (sf org login web)
//! ; or: instance_url = https://acme.my.salesforce.com with SF_ACCESS_TOKEN
//! api_version = 62.0        ; optional: the REST API version
//! pin = Account, Contact    ; optional objects to list
//! ```
//!
//! The token comes from the Salesforce CLI or `SF_ACCESS_TOKEN`, never from
//! here.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Salesforce {
    /// An org alias or username the Salesforce CLI (`sf`) has logged in to.
    pub org: Option<String>,
    /// The org's own URL, for a token from `SF_ACCESS_TOKEN`.
    pub instance_url: Option<String>,
    /// The REST API version, such as `62.0`; the CLI's or gridpnt's own
    /// default when unset.
    pub api_version: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Object names to list instead of every queryable object.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if [
        "token",
        "access_token",
        "password",
        "security_token",
        "client_secret",
        "consumer_secret",
        "refresh_token",
        "sfdx_auth_url",
    ]
    .iter()
    .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use `org` (the Salesforce CLI) or SF_ACCESS_TOKEN"
        ));
    }
    let org = setting("org").or_else(|| setting("target_org"));
    let instance_url = setting("instance_url");
    match (&org, &instance_url) {
        (Some(org), None) => check_org(org).map_err(|e| format!("connection [{name}]: {e}"))?,
        (None, Some(_)) => {}
        _ => {
            return Err(format!(
                "connection [{name}] needs one of `org = <alias>` (the Salesforce CLI) or `instance_url = https://<domain>.my.salesforce.com` (with SF_ACCESS_TOKEN)"
            ));
        }
    }
    let api_version = setting("api_version");
    if let Some(version) = &api_version {
        check_api_version(version).map_err(|e| format!("connection [{name}]: {e}"))?;
    }
    Ok(Kind::Salesforce(Salesforce {
        org,
        instance_url,
        api_version,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}

/// An org alias or username: it is passed to `sf` as one argument, so it
/// may not look like an option, and holds only what aliases and usernames
/// hold.
pub fn check_org(org: &str) -> Result<(), String> {
    let valid = !org.is_empty()
        && org.len() <= 255
        && !org.starts_with('-')
        && org
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b'+' | b'-'));
    if valid {
        Ok(())
    } else {
        Err(format!("`{org}` is not a Salesforce CLI alias or username"))
    }
}

/// A REST API version such as `62.0`.
pub fn check_api_version(version: &str) -> Result<(), String> {
    let valid = version.split_once('.').is_some_and(|(major, minor)| {
        (2..=3).contains(&major.len())
            && minor.len() == 1
            && major.bytes().chain(minor.bytes()).all(|b| b.is_ascii_digit())
    });
    if valid {
        Ok(())
    } else {
        Err(format!("`{version}` is not a Salesforce API version (such as 62.0)"))
    }
}
