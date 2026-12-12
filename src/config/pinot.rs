//! Connection settings for Apache Pinot. (DB-027)
//!
//! ```ini
//! [metrics]
//! type = pinot
//! host = https://broker.example.com      ; a Broker: queries go here
//! controller = https://pinot.example.com ; the Controller: tables and schemas
//! user = analyst                         ; optional; password from PINOT_PASSWORD
//! pin = airlineStats                     ; optional table names
//! ```
//!
//! Secrets never live here: `PINOT_PASSWORD` (for `user`) or `PINOT_TOKEN`
//! (a bearer token) come from the environment. Plain HTTP goes only to this
//! machine unless `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pinot {
    /// A Broker's address: a URL, or a host name (port 8099 unless set).
    pub host: String,
    pub port: Option<u16>,
    /// The Controller's address, which lists tables and their schemas: a URL,
    /// or a host name (port 9000). Without it the catalog is empty.
    pub controller: Option<String>,
    /// The user for HTTP Basic authentication; the password comes from
    /// `PINOT_PASSWORD`.
    pub user: Option<String>,
    /// Run queries on Pinot's multi-stage engine (joins, subqueries).
    pub multistage: bool,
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
    if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use PINOT_PASSWORD or PINOT_TOKEN"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...` (a Pinot Broker)"))?;
    Ok(Kind::Pinot(Pinot {
        host,
        port: port(name, setting("port"))?,
        controller: setting("controller"),
        user: setting("user"),
        multistage: optional_bool(section, "multistage")?.unwrap_or(false),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
