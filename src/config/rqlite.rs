//! Connection settings for rqlite, read through its query endpoint only.
//! (DB-052)
//!
//! ```ini
//! [cluster]
//! type = rqlite
//! host = https://rqlite.example.com   ; or a host name (port 4001)
//! user = reader                       ; optional: password from RQLITE_PASSWORD
//! level = none                        ; optional: none (default), weak,
//!                                     ; linearizable or strong
//! pin = people, orders                ; optional tables to list
//! ```
//!
//! Secrets never live here: with `user`, the password comes from
//! `RQLITE_PASSWORD`. Plain HTTP goes only to this machine unless
//! `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

/// rqlite's read consistency levels. `none` reads the node asked, without
/// asking the leader, which is the cheapest and never redirects.
const LEVELS: &[&str] = &["none", "weak", "linearizable", "strong"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rqlite {
    /// A URL, or a host name (port 4001).
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// The read consistency level sent with every query.
    pub level: String,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Tables to list instead of every table.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use RQLITE_PASSWORD with `user`"
        ));
    }
    let level = setting("level").map_or_else(|| "none".to_string(), |l| l.to_ascii_lowercase());
    if !LEVELS.contains(&level.as_str()) {
        return Err(format!(
            "connection [{name}] has an invalid `level` (use none, weak, linearizable or strong)"
        ));
    }
    Ok(Kind::Rqlite(Rqlite {
        host: setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?,
        port: port(name, setting("port"))?,
        user: setting("user"),
        level,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
