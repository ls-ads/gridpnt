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

use super::druid::port;
use super::{Kind, Section, SslMode, optional_bool, parse_pins, parse_sslmode};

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
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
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
    Ok(Kind::Prometheus(Prometheus {
        flavor,
        host,
        port: port(name, setting("port"))?,
        user: setting("user"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        pins: parse_pins(section.get("pin")),
    }))
}
