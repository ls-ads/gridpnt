//! Connection settings for Splunk Enterprise and Splunk Cloud. (DB-046)
//!
//! ```ini
//! [siem]
//! type = splunk
//! host = splunk.example.com          ; or https://<stack>.splunkcloud.com:8089
//! user = analyst                     ; optional, with SPLUNK_PASSWORD
//! trust_server_certificate = on      ; for splunkd's default self-signed certificate
//! pin = main, web                    ; optional index names to list
//! ```
//!
//! gridpnt talks to the management port (8089), which speaks HTTPS even on
//! this machine. Secrets never live here: an authentication token from
//! `SPLUNK_TOKEN`, or `user` with `SPLUNK_PASSWORD`. Plain HTTP goes only
//! to this machine unless `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Splunk {
    /// A URL, or a host name (port 8089).
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Index names to list instead of every index.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use SPLUNK_TOKEN or SPLUNK_PASSWORD"
        ));
    }
    Ok(Kind::Splunk(Splunk {
        host: setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?,
        port: port(name, setting("port"))?,
        user: setting("user"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
