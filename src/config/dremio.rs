//! Connection settings for Dremio (Software, or Dremio Cloud). (DB-028)
//!
//! ```ini
//! [lake]
//! type = dremio
//! host = https://dremio.example.com:9047
//! user = analyst                  ; logs in with DREMIO_PASSWORD
//! pin = Samples, marketing        ; optional sources or spaces
//!
//! [cloud]
//! type = dremio
//! host = https://api.dremio.cloud
//! project_id = 0f1e2d3c-...       ; Dremio Cloud; token from DREMIO_TOKEN
//! ```
//!
//! Secrets never live here: `DREMIO_TOKEN` (a personal access token) or
//! `DREMIO_PASSWORD` (for `user`) come from the environment. Plain HTTP goes
//! only to this machine unless `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dremio {
    /// A URL such as `https://dremio.example.com:9047`, or a host name (port
    /// 9047 unless set).
    pub host: String,
    pub port: Option<u16>,
    /// The user to log in as with `DREMIO_PASSWORD` (Dremio Software).
    pub user: Option<String>,
    /// A Dremio Cloud project: requests go to `/v0/projects/<id>`.
    pub project_id: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Top-level sources or spaces to list instead of all of them.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "pat", "bearer"]
        .iter()
        .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use DREMIO_TOKEN or DREMIO_PASSWORD"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let project_id = setting("project_id");
    // The project id becomes a URL path segment.
    if let Some(id) = &project_id
        && !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(format!("connection [{name}] has an invalid `project_id`"));
    }
    Ok(Kind::Dremio(Dremio {
        host,
        port: port(name, setting("port"))?,
        user: setting("user"),
        project_id,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
