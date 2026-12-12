//! Connection settings for Apache Druid. (DB-027)
//!
//! ```ini
//! [events]
//! type = druid
//! host = https://druid.example.com   ; the Router (or a Broker)
//! user = analyst                     ; optional; password from DRUID_PASSWORD
//! pin = druid, sys.segments          ; optional schemas or schema.table
//! ```
//!
//! Secrets never live here: `DRUID_PASSWORD` (for `user`) or `DRUID_TOKEN`
//! (a bearer token) come from the environment. Plain HTTP goes only to this
//! machine unless `sslmode = disable`.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Druid {
    /// The Router's (or a Broker's) address: a URL such as
    /// `https://druid.example.com`, or a host name (port 8888 unless set).
    pub host: String,
    pub port: Option<u16>,
    /// The user for HTTP Basic authentication; the password comes from
    /// `DRUID_PASSWORD`.
    pub user: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Schema names, or `schema.table`, to list instead of everything.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use DRUID_PASSWORD or DRUID_TOKEN"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    Ok(Kind::Druid(Druid {
        host,
        port: port(name, setting("port"))?,
        user: setting("user"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}

/// An optional `port` setting.
pub(super) fn port(name: &str, raw: Option<String>) -> Result<Option<u16>, String> {
    raw.map(|raw| {
        raw.parse::<u16>()
            .map_err(|_| format!("connection [{name}] has invalid `port` value `{raw}`"))
    })
    .transpose()
}
