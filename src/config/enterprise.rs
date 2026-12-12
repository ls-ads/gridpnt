//! Connection targets for the enterprise SQL clients. Keep credentials out of
//! these types: the same parser validates config before the wizard writes it.

use std::net::IpAddr;
use std::path::PathBuf;

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};
use ureq::http::Uri;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enterprise<T> {
    pub transport: T,
    pub user: Option<String>,
    pub pins: Vec<String>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Oracle {
    Ords { url: String },
    Sqlcl { program: PathBuf, connect: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Db2 {
    Rest {
        url: String,
        db_host: String,
        port: u16,
        database: String,
        ssl: bool,
    },
    Clp {
        program: PathBuf,
        database: String,
    },
    ClpPlus {
        program: PathBuf,
        target: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hana {
    Rest {
        url: String,
    },
    Hdbsql {
        program: PathBuf,
        key: Option<String>,
        node: Option<String>,
        database: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Teradata {
    /// Teradata's Query Service: requests go to `<url>/systems/<system>/queries`.
    QueryService {
        url: String,
        system: String,
        /// The logon mechanism for the database session, such as LDAP.
        log_mech: Option<String>,
    },
}

impl Section {
    fn setting(&self, key: &str) -> Option<&str> {
        self.get(key).filter(|s| !s.is_empty())
    }

    fn enterprise<T>(&self, transport: T) -> Result<Enterprise<T>, String> {
        Ok(Enterprise {
            transport,
            user: self.setting("user").map(String::from),
            pins: parse_pins(self.get("pin")),
            trust_server_certificate: optional_bool(self, "trust_server_certificate")?.unwrap_or(false),
            tls: super::tls_trust(self)?,
        })
    }
}

fn port(value: Option<&str>, default: u16) -> Result<u16, String> {
    value.map_or(Ok(default), |s| {
        s.parse()
            .ok()
            .filter(|p| *p != 0)
            .ok_or_else(|| "invalid database port".into())
    })
}

fn http_url(host: &str) -> bool {
    host.starts_with("https://") || host.starts_with("http://")
}

// Use the HTTP client's authority parser for the transport decision too.
fn endpoint(host: &str, ssl: Option<SslMode>) -> Result<Uri, String> {
    if host.contains(['@', '?', '#', '\\']) {
        return Err("REST endpoint must not contain credentials, a query string, or a fragment".into());
    }
    let url = if http_url(host) {
        host.to_owned()
    } else if !host.contains("://") {
        format!(
            "{}://{host}",
            if ssl == Some(SslMode::Disable) { "http" } else { "https" }
        )
    } else {
        return Err("REST endpoint requires HTTP or HTTPS".into());
    };
    let uri: Uri = url.parse().map_err(|_| "invalid REST endpoint")?;
    let host = uri
        .host()
        .ok_or("REST endpoint needs a hostname")?
        .trim_matches(['[', ']']);
    let local = host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if uri.scheme_str() == Some("http") && (ssl == Some(SslMode::Require) || !local && ssl != Some(SslMode::Disable)) {
        return Err("plain HTTP requires a loopback host or explicit sslmode = disable".into());
    }
    Ok(uri)
}

fn target(value: &str) -> Result<&str, String> {
    if value.is_empty()
        || value.starts_with('-')
        || !value.chars().all(|c| c.is_alphanumeric() || "._-:/[]$".contains(c))
    {
        return Err("invalid CLI connection target (supply credentials separately)".into());
    }
    Ok(value)
}

fn node(host: &str, configured_port: Option<&str>, default: u16) -> Result<String, String> {
    let host = target(host)?;
    let authority: ureq::http::uri::Authority = host.parse().map_err(|_| "invalid database host")?;
    if let Some(n) = authority.port_u16() {
        if configured_port.is_some() && port(configured_port, default)? != n {
            return Err("conflicting ports in host and port".into());
        }
        Ok(authority.to_string())
    } else {
        Ok(format!("{host}:{}", port(configured_port, default)?))
    }
}

pub(super) fn connection(s: &Section, kind: &str) -> Result<Kind, String> {
    let mode = s.setting("mode");
    let host = s.setting("host");
    let ssl = parse_sslmode(&s.name, s.setting("sslmode").map(String::from))?;
    let host_url = || endpoint(host.ok_or("REST mode needs host")?, ssl);
    let program = |key, default: &str| PathBuf::from(s.setting(key).unwrap_or(default));
    // Reject embedded secrets even on targets shadowed by an explicit mode.
    for k in ["host", "connect", "db_host", "userstore_key"] {
        if s.setting(k)
            .is_some_and(|v| v.contains(['@', '?', '#', '\n', '\r', '\0']))
        {
            return Err(format!("invalid {k}: supply credentials separately"));
        }
    }
    if s.setting("user")
        .is_some_and(|u| u.contains(['/', ':', '\n', '\r', '\0']))
    {
        return Err("supply the username and environment credential separately".into());
    }
    match kind {
        "oracle" => {
            let cli = match mode {
                Some("sqlcl") => true,
                Some("ords") => false,
                None => {
                    s.setting("sqlcl_path").is_some()
                        || s.setting("connect").is_some()
                        || host.is_some_and(|h| !http_url(h))
                }
                _ => return Err("Oracle mode must be ords or sqlcl".into()),
            };
            let transport = if cli {
                let connect = target(s.setting("connect").or(host).ok_or("SQLcl needs a connect target")?)?.to_owned();
                Oracle::Sqlcl {
                    program: program("sqlcl_path", "sql"),
                    connect,
                }
            } else {
                let base = host_url()?.to_string();
                let base = base.trim_end_matches('/');
                let url = if base.ends_with("/_/sql") {
                    base.to_owned()
                } else {
                    let schema = s
                        .setting("schema")
                        .or(s.setting("user"))
                        .ok_or("ORDS needs schema or a full /_/sql URL")?;
                    if !schema.chars().all(|c| c.is_ascii_alphanumeric() || "_-$".contains(c)) {
                        return Err("use the full ORDS /_/sql URL for a custom schema alias".into());
                    }
                    let root = base.strip_suffix("/ords").unwrap_or(base);
                    format!("{root}/ords/{schema}/_/sql")
                };
                Oracle::Ords { url }
            };
            Ok(Kind::Oracle(s.enterprise(transport)?))
        }
        "db2" => {
            let cli = match mode {
                Some("rest") => false,
                Some("cli") => true,
                None => s.setting("cli").is_some() || s.setting("cli_path").is_some() || !host.is_some_and(http_url),
                _ => return Err("Db2 mode must be rest or cli".into()),
            };
            let database = s.setting("database");
            let transport = if cli {
                let db = target(database.ok_or("Db2 CLI needs database")?)?;
                // Classic CLP addresses cataloged aliases. CLPPlus also accepts a host and port.
                match s
                    .setting("cli")
                    .unwrap_or(if host.is_some() { "clpplus" } else { "db2" })
                {
                    "db2" if host.is_none() => Db2::Clp {
                        program: program("cli_path", "db2"),
                        database: db.into(),
                    },
                    "db2" => {
                        return Err(
                            "use cli = clpplus for host/port, or omit host and use a cataloged db2 database alias"
                                .into(),
                        );
                    }
                    "clpplus" => Db2::ClpPlus {
                        program: program("cli_path", "clpplus"),
                        target: match host {
                            Some(h) => format!("{}/{db}", node(h, s.setting("port"), 50000)?),
                            None => db.into(),
                        },
                    },
                    _ => return Err("Db2 cli must be db2 or clpplus".into()),
                }
            } else {
                let uri = host_url()?;
                Db2::Rest {
                    db_host: s.setting("db_host").or(uri.host()).unwrap().to_owned(),
                    url: uri.to_string().trim_end_matches('/').into(),
                    port: port(s.setting("db_port").or(s.setting("port")), 50000)?,
                    database: database.unwrap_or_default().into(),
                    ssl: optional_bool(s, "is_ssl_connection")?.unwrap_or(ssl != Some(SslMode::Disable)),
                }
            };
            Ok(Kind::Db2(s.enterprise(transport)?))
        }
        "teradata" | "vantage" => {
            if mode.is_some_and(|m| m != "rest") {
                return Err("Teradata mode must be rest (the Query Service)".into());
            }
            let host = host.ok_or("Teradata needs host (the Query Service URL)")?;
            // A bare host name gets the Query Service's usual port.
            let host = if !http_url(host) && !host.contains(':') {
                format!("{host}:1443")
            } else {
                host.to_owned()
            };
            let url = endpoint(&host, ssl)?.to_string().trim_end_matches('/').to_owned();
            let system = s
                .setting("system")
                .ok_or("Teradata needs system (the Query Service's name for the database)")?;
            // The system name becomes a URL path segment.
            if !system.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)) {
                return Err("invalid Teradata system name".into());
            }
            // The message lists the same names the check accepts.
            const LOG_MECHS: [&str; 6] = ["DEFAULT", "TD1", "TD2", "LDAP", "KRB5", "JWT"];
            let log_mech = s.setting("log_mech").map(str::to_ascii_uppercase);
            if log_mech.as_deref().is_some_and(|m| !LOG_MECHS.contains(&m)) {
                let [first @ .., last] = LOG_MECHS;
                return Err(format!("Teradata log_mech must be {} or {last}", first.join(", ")));
            }
            let transport = Teradata::QueryService {
                url,
                system: system.to_owned(),
                log_mech,
            };
            Ok(Kind::Teradata(s.enterprise(transport)?))
        }
        _ => {
            let key = s.setting("userstore_key").map(target).transpose()?.map(String::from);
            let cli = match mode {
                Some("rest") => false,
                Some("hdbsql") => true,
                None => key.is_some() || s.setting("hdbsql_path").is_some() || host.is_some_and(|h| !http_url(h)),
                _ => return Err("HANA mode must be rest or hdbsql".into()),
            };
            let transport = if cli {
                let node = host.map(|h| node(h, s.setting("port"), 30015)).transpose()?;
                if node.is_none() && key.is_none() {
                    return Err("hdbsql needs host or userstore_key".into());
                }
                Hana::Hdbsql {
                    program: program("hdbsql_path", "hdbsql"),
                    node,
                    key,
                    database: s.setting("database").map(target).transpose()?.map(String::from),
                }
            } else {
                let uri = host_url()?;
                let url = if uri.path() == "/" {
                    format!("{}/v1/statement", uri.to_string().trim_end_matches('/'))
                } else {
                    uri.to_string()
                };
                Hana::Rest { url }
            };
            Ok(Kind::Hana(s.enterprise(transport)?))
        }
    }
}
