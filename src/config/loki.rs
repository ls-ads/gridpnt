//! Connection settings for Grafana Loki. (DB-044)
//!
//! ```ini
//! [logs]
//! type = loki
//! host = https://loki.example.com   ; or a host name (port 3100)
//! tenant = team-a                   ; optional, sent as X-Scope-OrgID
//! pin = service_name, namespace     ; optional label names to list
//! ```
//!
//! Secrets never live here: a bearer token from `LOKI_TOKEN`, or `user` with
//! `LOKI_PASSWORD` (Grafana Cloud: the stack's user ID and an access policy
//! token). Plain HTTP goes only to this machine unless `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loki {
    /// A URL, or a host name (port 3100).
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// The tenant sent as `X-Scope-OrgID`.
    pub tenant: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Label names to list instead of every label.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use LOKI_TOKEN or LOKI_PASSWORD"
        ));
    }
    Ok(Kind::Loki(Loki {
        host: setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?,
        port: port(name, setting("port"))?,
        user: setting("user"),
        tenant: setting("tenant"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
