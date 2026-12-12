//! Connection settings for QuestDB's HTTP API. (DB-032)
//!
//! ```ini
//! [ticks]
//! type = questdb
//! host = https://questdb.example.com   ; or a host name (port 9000)
//! user = admin                         ; optional; password from QUESTDB_PASSWORD
//! pin = trades, quotes                 ; optional table names
//! ```
//!
//! Secrets never live here: `QUESTDB_PASSWORD` (for `user`, HTTP Basic) or
//! `QUESTDB_TOKEN` (QuestDB Enterprise) come from the environment. QuestDB
//! also speaks the PostgreSQL protocol (port 8812): `type = postgres` reaches
//! it that way. Plain HTTP goes only to this machine unless `sslmode =
//! disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestDb {
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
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
            "connection [{name}] must not store secrets in connections.ini; use QUESTDB_PASSWORD or QUESTDB_TOKEN"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    Ok(Kind::QuestDb(QuestDb {
        host,
        port: port(name, setting("port"))?,
        user: setting("user"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
