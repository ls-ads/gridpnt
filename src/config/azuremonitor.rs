//! Connection settings for Azure Monitor Logs: a Log Analytics workspace
//! (Microsoft Sentinel's included) or an Application Insights app, queried
//! with KQL. (DB-043)
//!
//! ```ini
//! [logs]
//! type = azuremonitor            ; also `loganalytics`, `sentinel`, `appinsights`
//! workspace = 00000000-0000-0000-0000-000000000000  ; or app = <application id>
//! ; timespan = P1D               ; optional ISO 8601 duration every query covers
//! ```
//!
//! The token comes from `AZURE_MONITOR_TOKEN` or `az`, never from here.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

/// What the queries read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorTarget {
    /// A Log Analytics workspace, by its workspace (customer) ID.
    Workspace(String),
    /// An Application Insights app, by its application ID.
    App(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureMonitor {
    pub target: MonitorTarget,
    /// The API's origin, when not the public cloud's.
    pub host: Option<String>,
    /// An ISO 8601 duration (`P1D`, `PT6H`) applied to every query.
    pub timespan: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Table names to list instead of every table.
    pub pins: Vec<String>,
}

/// A workspace or application ID: letters, digits and `-` only, since it
/// becomes part of a URL path.
fn id(name: &str, key: &str, value: &str) -> Result<String, String> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(format!(
            "connection [{name}] has an invalid `{key}` (letters, digits and `-` only)"
        ));
    }
    Ok(value.to_string())
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["token", "api_key", "apikey", "key", "password", "client_secret"]
        .iter()
        .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use AZURE_MONITOR_TOKEN or `az login`"
        ));
    }
    let target = match (setting("workspace"), setting("app")) {
        (Some(workspace), None) => MonitorTarget::Workspace(id(name, "workspace", &workspace)?),
        (None, Some(app)) => MonitorTarget::App(id(name, "app", &app)?),
        _ => {
            return Err(format!(
                "connection [{name}] needs one of `workspace = <workspace ID>` (Log Analytics, Sentinel) or `app = <application ID>` (Application Insights)"
            ));
        }
    };
    let timespan = setting("timespan");
    if let Some(span) = &timespan
        && !span
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'/' | b':' | b'.' | b'-'))
    {
        return Err(format!(
            "connection [{name}] has an invalid `timespan` (an ISO 8601 duration such as P1D)"
        ));
    }
    Ok(Kind::AzureMonitor(AzureMonitor {
        target,
        host: setting("host"),
        timespan,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
