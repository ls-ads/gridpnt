//! Connection settings for Meilisearch. (DB-052)
//!
//! ```ini
//! [search]
//! type = meilisearch
//! host = https://search.example.com   ; or a host name (port 7700)
//! index = movies                      ; optional: for searches that name none
//! pin = movies, books                 ; optional indexes to list
//! ```
//!
//! Secrets never live here: the API key comes from `MEILISEARCH_API_KEY`.
//! Plain HTTP goes only to this machine unless `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meilisearch {
    /// A URL, or a host name (port 7700).
    pub host: String,
    pub port: Option<u16>,
    /// The index for searches that name none.
    pub index: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Indexes to list instead of every index.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["api_key", "key", "master_key", "token", "password"]
        .iter()
        .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use MEILISEARCH_API_KEY"
        ));
    }
    let index = setting("index");
    if let Some(index) = &index {
        crate::guard::meilisearch::check_index(index).map_err(|e| format!("connection [{name}]: {e}"))?;
    }
    Ok(Kind::Meilisearch(Meilisearch {
        host: setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?,
        port: port(name, setting("port"))?,
        index,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
