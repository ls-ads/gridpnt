//! Connection settings for TDengine, read through its REST interface
//! (taosAdapter). (DB-052)
//!
//! ```ini
//! [iot]
//! type = tdengine
//! host = https://tdengine.example.com   ; or a host name (port 6041)
//! user = reader                         ; password from TDENGINE_PASSWORD
//! database = power                      ; optional: for names without one
//! pin = power, meters                   ; optional databases to list
//! ```
//!
//! Secrets never live here: the password comes from `TDENGINE_PASSWORD`.
//! Plain HTTP goes only to this machine unless `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tdengine {
    /// A URL, or a host name (port 6041).
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// The database that names without one resolve in.
    pub database: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Databases to list instead of every database.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use TDENGINE_PASSWORD with `user`"
        ));
    }
    let database = setting("database");
    if let Some(database) = &database {
        check_database(database).map_err(|e| format!("connection [{name}]: {e}"))?;
    }
    Ok(Kind::Tdengine(Tdengine {
        host: setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?,
        port: port(name, setting("port"))?,
        user: setting("user"),
        database,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}

/// TDengine's rule for database names: a letter or `_`, then letters,
/// digits and `_`, at most 64. The name becomes part of a URL path
/// (`/rest/sql/<database>`), so nothing else may pass.
pub fn check_database(name: &str) -> Result<(), String> {
    let mut bytes = name.bytes();
    let valid = name.len() <= 64
        && bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if valid {
        Ok(())
    } else {
        Err(format!(
            "`{name}` is not a TDengine database name (a letter or `_`, then letters, digits and `_`)"
        ))
    }
}
