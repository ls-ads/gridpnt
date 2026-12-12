//! Connection settings for the HiveServer2 engines: Apache Hive, Spark's
//! Thrift server and Apache Impala. (DB-029)
//!
//! ```ini
//! [warehouse]
//! type = hive               ; or spark, or impala
//! host = hive.example.com   ; TCP: port 10000 (Impala 21050)
//! user = analyst            ; password from HIVE_PASSWORD (SPARK_ / IMPALA_PASSWORD)
//! database = sales          ; optional
//!
//! [lake]
//! type = spark
//! host = https://spark.example.com:10001/cliservice   ; HTTP transport
//! ```
//!
//! Secrets never live here. Over TCP, Hive and Spark log in with SASL PLAIN
//! (`sasl = off` for a NOSASL server); Impala does so when `user` is set.
//! TLS is used unless the host is this machine or `sslmode = disable`.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HiveFlavor {
    Hive,
    Spark,
    Impala,
}

impl HiveFlavor {
    pub fn name(self) -> &'static str {
        match self {
            HiveFlavor::Hive => "Hive",
            HiveFlavor::Spark => "Spark",
            HiveFlavor::Impala => "Impala",
        }
    }

    /// The variable holding the password; `HIVE_PASSWORD` also works for all.
    pub fn password_var(self) -> &'static str {
        match self {
            HiveFlavor::Hive => "HIVE_PASSWORD",
            HiveFlavor::Spark => "SPARK_PASSWORD",
            HiveFlavor::Impala => "IMPALA_PASSWORD",
        }
    }

    pub fn default_port(self, http: bool) -> u16 {
        match (self, http) {
            (HiveFlavor::Impala, false) => 21050,
            (HiveFlavor::Impala, true) => 28000,
            (_, false) => 10000,
            (_, true) => 10001,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HiveTransport {
    /// TCP (or TLS); `sasl` logs in with SASL PLAIN and frames messages.
    Binary { sasl: bool },
    /// HTTP(S) to `http_path` (default `cliservice`) unless `host` is a URL
    /// with its own path.
    Http { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hive {
    pub flavor: HiveFlavor,
    /// A host name, or for the HTTP transport an `http(s)://` URL.
    pub host: String,
    pub port: Option<u16>,
    pub transport: HiveTransport,
    pub user: Option<String>,
    /// The database a session starts in.
    pub database: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Database names, or `database.table`, to list instead of everything.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section, flavor: HiveFlavor) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "ldap_password"]
        .iter()
        .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use {} or HIVE_PASSWORD",
            flavor.password_var()
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let url = host.starts_with("https://") || host.starts_with("http://");
    let transport = match setting("transport").as_deref() {
        Some("http") => true,
        Some("binary") if url => {
            return Err(format!("connection [{name}]: a URL host means the HTTP transport"));
        }
        Some("binary") | None => url,
        Some(other) => {
            return Err(format!(
                "connection [{name}] has invalid `transport` value `{other}` (use `binary` or `http`)"
            ));
        }
    };
    let user = setting("user");
    let transport = if transport {
        let path = setting("http_path").unwrap_or_else(|| "cliservice".into());
        if !path.chars().all(|c| c.is_ascii_alphanumeric() || "/_.-".contains(c)) {
            return Err(format!("connection [{name}] has an invalid `http_path`"));
        }
        HiveTransport::Http { path }
    } else {
        // Hive and Spark default to SASL; Impala uses it only with LDAP users.
        let default = flavor != HiveFlavor::Impala || user.is_some();
        HiveTransport::Binary {
            sasl: optional_bool(section, "sasl")?.unwrap_or(default),
        }
    };
    let database = setting("database");
    // The database name travels in the session's settings, not in SQL.
    if database
        .as_deref()
        .is_some_and(|d| !d.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    {
        return Err(format!("connection [{name}] has an invalid `database`"));
    }
    Ok(Kind::Hive(Hive {
        flavor,
        host,
        port: super::druid::port(name, setting("port"))?,
        transport,
        user,
        database,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
