//! Connection settings for Azure Data Explorer (Kusto) and Microsoft Fabric
//! Eventhouse. (DB-024)
//!
//! ```ini
//! [logs]
//! type = kusto              ; or adx, or eventhouse
//! host = https://mycluster.westeurope.kusto.windows.net
//! database = Logs
//! pin = Logs, Telemetry.Events
//! ```
//!
//! Credentials never live here: `KUSTO_TOKEN` (a bearer token) comes from the
//! environment, or else a Microsoft Entra ID token from the Azure CLI
//! (`az login`). The local emulator on this machine needs none. Plain HTTP
//! goes only to this machine unless `sslmode = disable`.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kusto {
    /// The cluster's query URI, such as `https://<cluster>.<region>.kusto.windows.net`
    /// or a Fabric Eventhouse query URI; a host name or `http://localhost:8080`
    /// for the local emulator.
    pub host: String,
    pub port: Option<u16>,
    /// The database queries run in. Kusto always needs one.
    pub database: String,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// The Entra ID resource to ask the Azure CLI for, when the default
    /// (the cluster URI, or the Kusto service for Fabric) is not right.
    pub resource: Option<String>,
    /// Database names, or `database.table`, to list instead of everything.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if [
        "password",
        "token",
        "bearer",
        "kusto_token",
        "client_secret",
        "app_key",
        "key",
    ]
    .iter()
    .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use KUSTO_TOKEN or `az login`"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let database = setting("database").ok_or_else(|| {
        format!("connection [{name}] needs `database = ...` (Kusto queries always run in a database)")
    })?;
    let port = match setting("port") {
        Some(raw) => Some(
            raw.parse::<u16>()
                .map_err(|_| format!("connection [{name}] has invalid `port` value `{raw}`"))?,
        ),
        None => None,
    };
    Ok(Kind::Kusto(Kusto {
        host,
        port,
        database,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        resource: setting("oauth_resource").or_else(|| setting("resource")),
        pins: parse_pins(section.get("pin")),
    }))
}
