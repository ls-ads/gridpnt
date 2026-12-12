//! Connection settings for Cloudflare D1. (DB-026)
//!
//! ```ini
//! [edge]
//! type = d1
//! account_id = 0123456789abcdef0123456789abcdef
//! database_id = 01234567-89ab-cdef-0123-456789abcdef
//! pin = users, orders           ; optional table names
//! ```
//!
//! The API token comes from `CLOUDFLARE_API_TOKEN`, never from here. A token
//! with only the "D1 Read" permission makes Cloudflare refuse writes too.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct D1 {
    pub account_id: String,
    pub database_id: String,
    /// The API's address; `https://api.cloudflare.com` unless set (tests).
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
    if ["token", "api_token", "api_key", "password", "bearer"]
        .iter()
        .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use CLOUDFLARE_API_TOKEN"
        ));
    }
    let required = |key: &str| setting(key).ok_or_else(|| format!("connection [{name}] needs `{key} = ...`"));
    let account_id = required("account_id")?;
    let database_id = required("database_id")?;
    // Both become path segments of the API URL: keep them to plain id characters.
    for (key, value) in [("account_id", &account_id), ("database_id", &database_id)] {
        if !value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(format!("connection [{name}] has an invalid `{key}`"));
        }
    }
    Ok(Kind::D1(D1 {
        account_id,
        database_id,
        host: setting("host"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
