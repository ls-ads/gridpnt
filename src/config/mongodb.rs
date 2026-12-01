//! MongoDB connection settings and seed addresses. (DB-008)
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode, secret_key};
use std::net::{IpAddr, Ipv6Addr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MongoDb {
    pub seeds: Vec<(String, u16)>,
    pub user: Option<String>,
    pub auth_source: String,
    pub database: String,
    pub replica_set: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    pub tls: TlsTrust,
    pub pins: Vec<String>,
}

fn port(s: &str) -> Result<u16, String> {
    s.parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| "invalid MongoDB port".into())
}
fn seed(s: &str, default: u16) -> Result<(String, u16), String> {
    let s = s.trim();
    if s.to_ascii_lowercase().starts_with("mongodb+srv://") {
        return Err("MongoDB SRV discovery is unavailable. Supply a comma-separated host:port seed list.".into());
    }
    if s.contains('@') {
        return Err("MongoDB host must not contain credentials. Set user and MONGODB_PASSWORD.".into());
    }
    if let Some(s) = s.strip_prefix('[') {
        let (v6, tail) = s.split_once(']').ok_or("invalid MongoDB IPv6 address")?;
        let ip = v6.parse::<Ipv6Addr>().map_err(|_| "invalid MongoDB IPv6 address")?;
        let p = if tail.is_empty() {
            default
        } else {
            port(tail.strip_prefix(':').ok_or("invalid MongoDB seed")?)?
        };
        return Ok((ip.to_string(), p));
    }
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Ok((ip.to_string(), default));
    }
    let (host, p) = match s.split_once(':') {
        Some((h, p)) => (h, port(p)?),
        None => (s, default),
    };
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err("MongoDB host must be a hostname, IP address or comma-separated host:port seed list".into());
    }
    Ok((host.into(), p))
}

/// Amazon DocumentDB: a MongoDB connection that uses TLS unless told
/// otherwise, since DocumentDB clusters require it by default. Its
/// certificates come from the Amazon RDS certificate authority, which the
/// operating system must trust. (DB-036)
pub(super) fn documentdb(section: &Section) -> Result<Kind, String> {
    let Kind::MongoDb(mut settings) = connection(section)? else {
        unreachable!("connection makes a MongoDB connection")
    };
    settings.sslmode.get_or_insert(SslMode::Require);
    Ok(Kind::MongoDb(settings))
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    if section.entries.iter().any(|(k, _)| secret_key(k)) {
        return Err("MongoDB secrets belong in MONGODB_PASSWORD".into());
    }
    let setting = |k| section.get(k).filter(|s| !s.is_empty()).map(str::to_owned);
    let default = setting("port").as_deref().map(port).transpose()?.unwrap_or(27017);
    let hosts = setting("host").ok_or("MongoDB needs a host or host:port seed list")?;
    let seeds = hosts.split(',').map(|s| seed(s, default)).collect::<Result<_, _>>()?;
    Ok(Kind::MongoDb(MongoDb {
        seeds,
        user: setting("user"),
        auth_source: setting("auth_source").unwrap_or_else(|| "admin".into()),
        database: setting("database").unwrap_or_else(|| "test".into()),
        replica_set: setting("replica_set"),
        sslmode: parse_sslmode(&section.name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
