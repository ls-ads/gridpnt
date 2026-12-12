//! Connection settings for Neo4j. (DB-009)
//!
//! ```ini
//! [graph]
//! type = neo4j
//! host = localhost            ; or https://xxxxxxxx.databases.neo4j.io (Aura)
//! user = reader               ; the password comes from NEO4J_PASSWORD
//! database = neo4j
//! pin = Person, Movie
//! ```
//!
//! Credentials never live here: `NEO4J_TOKEN` (a bearer token) or
//! `NEO4J_PASSWORD` come from the environment. Plain HTTP goes only to this
//! machine unless `sslmode = disable`.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neo4j {
    /// A host name, an `http(s)://` URL, or an Aura `neo4j+s://` address.
    pub host: String,
    pub port: Option<u16>,
    /// The user for a password; `neo4j` when not set.
    pub user: Option<String>,
    /// The database to query; `neo4j` when not set.
    pub database: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Labels and relationship types to list instead of all of them.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use NEO4J_PASSWORD or NEO4J_TOKEN"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let port = match setting("port") {
        Some(raw) => Some(
            raw.parse::<u16>()
                .map_err(|_| format!("connection [{name}] has invalid `port` value `{raw}`"))?,
        ),
        None => None,
    };
    Ok(Kind::Neo4j(Neo4j {
        host,
        port,
        user: setting("user"),
        database: setting("database"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
