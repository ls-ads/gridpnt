//! Connection settings for Prometheus and VictoriaMetrics. (DB-033)
//!
//! ```ini
//! [monitoring]
//! type = prometheus          ; or victoriametrics
//! host = https://prometheus.example.com
//! pin = http_, node_         ; optional metric name prefixes
//! ```
//!
//! Secrets never live here: a bearer token from `PROMETHEUS_TOKEN`
//! (`VICTORIAMETRICS_TOKEN`), or `user` with `PROMETHEUS_PASSWORD`
//! (`VICTORIAMETRICS_PASSWORD`). Plain HTTP goes only to this machine unless
//! `sslmode = disable`.
//!
//! Managed services (DB-041): `auth = aws` signs requests with SigV4 for
//! Amazon Managed Service for Prometheus (`region`, `profile`); `auth =
//! google` sends a Google token to Google Cloud Managed Service for
//! Prometheus (`credentials_file`); `auth = azure` sends an Entra token from
//! `az` to Azure Monitor's managed Prometheus. These are for `type =
//! prometheus` only; VictoriaMetrics refuses them. `tenant` sets
//! `X-Scope-OrgID` for Grafana Mimir, Cortex and other multi-tenant servers.

use super::druid::port;
use std::path::PathBuf;

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

/// How requests prove who is asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromAuth {
    /// A bearer token or a password from the environment, or nothing.
    #[default]
    Standard,
    /// SigV4 for `aps`: Amazon Managed Service for Prometheus.
    Aws,
    /// A Google token: Google Cloud Managed Service for Prometheus.
    Google,
    /// An Entra token from `az`: Azure Monitor's managed Prometheus.
    Azure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromFlavor {
    Prometheus,
    VictoriaMetrics,
}

impl PromFlavor {
    pub fn name(self) -> &'static str {
        match self {
            PromFlavor::Prometheus => "Prometheus",
            PromFlavor::VictoriaMetrics => "VictoriaMetrics",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            PromFlavor::Prometheus => 9090,
            PromFlavor::VictoriaMetrics => 8428,
        }
    }

    /// The environment variables for a password and a token.
    pub fn variables(self) -> (&'static str, &'static str) {
        match self {
            PromFlavor::Prometheus => ("PROMETHEUS_PASSWORD", "PROMETHEUS_TOKEN"),
            PromFlavor::VictoriaMetrics => ("VICTORIAMETRICS_PASSWORD", "VICTORIAMETRICS_TOKEN"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prometheus {
    pub flavor: PromFlavor,
    /// A URL, or a host name (port 9090, or 8428 for VictoriaMetrics).
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub auth: PromAuth,
    pub region: Option<String>,
    pub profile: Option<String>,
    pub credentials_file: Option<PathBuf>,
    /// The tenant sent as `X-Scope-OrgID` (Mimir, Cortex, Loki and kin).
    pub tenant: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Metric name prefixes to list instead of every metric.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section, flavor: PromFlavor) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        let (password, token) = flavor.variables();
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use {token} or {password}"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let raw_auth = setting("auth").map(|a| a.to_ascii_lowercase());
    let auth = match raw_auth.as_deref() {
        None | Some("standard" | "token" | "basic") => PromAuth::Standard,
        Some("aws" | "sigv4" | "amp") => PromAuth::Aws,
        Some("google" | "gcp" | "gmp") => PromAuth::Google,
        Some("azure" | "entra") => PromAuth::Azure,
        Some(other) => {
            return Err(format!(
                "connection [{name}] has invalid `auth` value `{other}` (use `standard`, `aws`, `google`, or `azure`)"
            ));
        }
    };
    // Each managed service's sign-in goes only to that cloud's own Prometheus
    // hosts, where no VictoriaMetrics server lives, so it could never work.
    if flavor == PromFlavor::VictoriaMetrics && auth != PromAuth::Standard {
        let (password, token) = flavor.variables();
        return Err(format!(
            "connection [{name}]: `auth = {}` is for a cloud's managed Prometheus, never a VictoriaMetrics server; use `type = prometheus` for the managed service, or {token} (or `user` with {password}) for VictoriaMetrics",
            raw_auth.as_deref().unwrap_or_default()
        ));
    }
    Ok(Kind::Prometheus(Prometheus {
        flavor,
        host,
        port: port(name, setting("port"))?,
        user: setting("user"),
        auth,
        region: setting("region"),
        profile: setting("profile"),
        credentials_file: setting("credentials_file").map(PathBuf::from),
        tenant: setting("tenant"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
