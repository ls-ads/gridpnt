//! Connection settings for InfluxDB 1.x, 2.x and 3. (DB-031)
//!
//! ```ini
//! [metrics]
//! type = influxdb
//! host = https://influx.example.com     ; or a host name (port 8086; 8181 for version 3)
//! version = 1                           ; 1 (default), 2 or 3
//! database = telegraf                   ; the default database (required for version 3)
//! user = analyst                        ; version 1: password from INFLUX_PASSWORD
//! ; language = influxql                 ; version 3 speaks SQL unless this says InfluxQL
//! ```
//!
//! Versions 1 and 2 are queried with InfluxQL; version 3 with SQL, or with
//! InfluxQL through its version 1 API. Secrets never live here: a token from
//! `INFLUX_TOKEN` (versions 2 and 3), or `INFLUX_PASSWORD` for `user`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfluxVersion {
    V1,
    V2,
    V3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfluxDb {
    pub host: String,
    pub port: Option<u16>,
    pub version: InfluxVersion,
    /// The database queries run in when they do not name one.
    pub database: Option<String>,
    /// Version 3 only: query with SQL (the default) or InfluxQL.
    pub sql: bool,
    pub user: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Databases, or `database.measurement`, to list instead of everything.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use INFLUX_TOKEN or INFLUX_PASSWORD"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let version = match setting("version").as_deref() {
        None | Some("1") => InfluxVersion::V1,
        Some("2") => InfluxVersion::V2,
        Some("3") => InfluxVersion::V3,
        Some(other) => {
            return Err(format!(
                "connection [{name}] has invalid `version` value `{other}` (use 1, 2 or 3)"
            ));
        }
    };
    let sql = match setting("language").map(|l| l.to_ascii_lowercase()).as_deref() {
        // InfluxDB 3 speaks SQL unless told otherwise.
        None => version == InfluxVersion::V3,
        Some("sql") => true,
        Some("influxql") => false,
        Some(other) => {
            return Err(format!(
                "connection [{name}] has invalid `language` value `{other}` (use sql or influxql)"
            ));
        }
    };
    if sql && version != InfluxVersion::V3 {
        return Err(format!(
            "connection [{name}]: only InfluxDB 3 speaks SQL; use `language = influxql`"
        ));
    }
    let database = setting("database");
    if version == InfluxVersion::V3 && database.is_none() {
        return Err(format!("connection [{name}] needs `database = ...` for InfluxDB 3"));
    }
    Ok(Kind::InfluxDb(InfluxDb {
        host,
        port: port(name, setting("port"))?,
        version,
        database,
        sql,
        user: setting("user"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
