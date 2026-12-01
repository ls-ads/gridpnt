//! Connection settings for Firebird 3, 4 and 5. (DB-054)
//!
//! ```ini
//! [shop]
//! type = firebird
//! host = db.example.com          ; port 3050 unless `port =` says otherwise
//! database = /data/shop.fdb      ; a path on the server, or an alias
//! user = READER                  ; or ISC_USER; the password comes from
//!                                ; ISC_PASSWORD or FIREBIRD_PASSWORD
//! role = REPORTING               ; optional SQL role
//! pin = ORDERS, CUSTOMERS        ; optional tables and views to list
//! ```
//!
//! Firebird has no TLS: its own wire encryption, keyed by the login, is
//! what protects the connection, and gridpnt requires it. `wire_crypt =
//! off` turns it off, and only for a server on this machine.

use std::net::IpAddr;

use super::{Kind, Section, optional_bool, parse_pins, parse_port};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Firebird {
    pub host: String,
    pub port: u16,
    /// A database file path on the server, or an alias from its
    /// `databases.conf`.
    pub database: String,
    pub user: Option<String>,
    pub role: Option<String>,
    /// On unless `wire_crypt = off`, which is allowed only for loopback.
    pub wire_crypt: bool,
    /// Tables and views to list instead of all of them.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use ISC_PASSWORD or FIREBIRD_PASSWORD"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let database = setting("database").ok_or_else(|| {
        format!("connection [{name}] needs `database = ...` (a database path on the server, or an alias)")
    })?;
    let wire_crypt = optional_bool(section, "wire_crypt")?.unwrap_or(true);
    let bare_host = host.trim().trim_start_matches('[').trim_end_matches(']');
    let loopback =
        bare_host.eq_ignore_ascii_case("localhost") || bare_host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    // The connection checks the address it reached as well. (DB-054)
    if !wire_crypt && !loopback {
        return Err(format!(
            "connection [{name}]: `wire_crypt = off` is allowed only for a server on this machine; Firebird's wire encryption is its only protection on a network"
        ));
    }
    Ok(Kind::Firebird(Firebird {
        host,
        port: parse_port(name, setting("port"), 3050)?,
        database,
        user: setting("user"),
        role: setting("role"),
        wire_crypt,
        pins: parse_pins(section.get("pin")),
    }))
}
