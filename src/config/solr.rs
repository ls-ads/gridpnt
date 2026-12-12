//! Connection settings for Apache Solr. (DB-047)
//!
//! ```ini
//! [search]
//! type = solr
//! host = https://solr.example.com   ; or a host name (port 8983); `/solr` is
//!                                   ; added when the URL has no path
//! collection = products             ; optional: for queries that name none
//! user = reader                     ; optional: password from SOLR_PASSWORD
//! pin = products, reviews           ; optional collections to list
//! ```
//!
//! Secrets never live here: a bearer token (Solr's JWT plugin) from
//! `SOLR_TOKEN`, or `user` with `SOLR_PASSWORD` (its Basic plugin). Plain
//! HTTP goes only to this machine unless `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Solr {
    /// A URL, or a host name (port 8983).
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// The collection (or core) for queries that name none.
    pub collection: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Collections to list instead of every collection.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use SOLR_TOKEN or SOLR_PASSWORD"
        ));
    }
    let collection = setting("collection");
    if let Some(collection) = &collection {
        crate::guard::solr::check_collection(collection).map_err(|e| format!("connection [{name}]: {e}"))?;
    }
    Ok(Kind::Solr(Solr {
        host: setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?,
        port: port(name, setting("port"))?,
        user: setting("user"),
        collection,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
