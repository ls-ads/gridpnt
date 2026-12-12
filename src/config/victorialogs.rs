//! Connection settings for VictoriaLogs. (DB-044)
//!
//! ```ini
//! [logs]
//! type = victorialogs
//! host = https://logs.example.com   ; or a host name (port 9428)
//! tenant = 12:34                    ; optional AccountID[:ProjectID]
//! pin = app, namespace              ; optional stream field names to list
//! ```
//!
//! Secrets never live here: a bearer token from `VICTORIALOGS_TOKEN`, or
//! `user` with `VICTORIALOGS_PASSWORD`. Plain HTTP goes only to this machine
//! unless `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VictoriaLogs {
    /// A URL, or a host name (port 9428).
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// The tenant: `AccountID` and `ProjectID`, sent as headers of those names.
    pub tenant: Option<(u32, u32)>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Stream field names to list instead of every one.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use VICTORIALOGS_TOKEN or VICTORIALOGS_PASSWORD"
        ));
    }
    let tenant = match setting("tenant") {
        None => None,
        Some(raw) => Some(tenant(&raw).ok_or_else(|| {
            format!(
                "connection [{name}] has invalid `tenant` `{raw}` (use AccountID or AccountID:ProjectID, such as 12:34)"
            )
        })?),
    };
    Ok(Kind::VictoriaLogs(VictoriaLogs {
        host: setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?,
        port: port(name, setting("port"))?,
        user: setting("user"),
        tenant,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}

/// `account[:project]`, each a 32-bit number; the project defaults to 0.
fn tenant(raw: &str) -> Option<(u32, u32)> {
    let number = |s: &str| {
        let s = s.trim();
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    match raw.split_once(':') {
        Some((account, project)) => Some((number(account)?, number(project)?)),
        None => Some((number(raw)?, 0)),
    }
}
