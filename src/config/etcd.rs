//! Connection settings for etcd, read through its v3 JSON gateway. (DB-052)
//!
//! ```ini
//! [cluster]
//! type = etcd
//! host = https://etcd.example.com   ; or a host name (port 2379)
//! user = reader                     ; optional: password from ETCD_PASSWORD
//! pin = /app/, /registry/           ; optional key prefixes to list
//! ```
//!
//! Secrets never live here: with `user`, the password comes from
//! `ETCD_PASSWORD`. Plain HTTP goes only to this machine unless
//! `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Etcd {
    /// A URL, or a host name (port 2379).
    pub host: String,
    pub port: Option<u16>,
    /// The etcd user to sign in as; none for a cluster without auth.
    pub user: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Key prefixes to list instead of the ones a scan of the keys finds.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use ETCD_PASSWORD with `user`"
        ));
    }
    Ok(Kind::Etcd(Etcd {
        host: setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?,
        port: port(name, setting("port"))?,
        user: setting("user"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
