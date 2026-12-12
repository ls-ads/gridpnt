//! Redis and Valkey share connection settings and the RESP wire protocol. (DB-021)

use std::net::Ipv6Addr;

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode, secret_key};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedisFlavor {
    Redis,
    Valkey,
}

impl RedisFlavor {
    pub fn name(self) -> &'static str {
        match self {
            Self::Redis => "Redis",
            Self::Valkey => "Valkey",
        }
    }

    pub fn password_var(self) -> &'static str {
        match self {
            Self::Redis => "REDIS_PASSWORD",
            Self::Valkey => "VALKEY_PASSWORD",
        }
    }
}

/// How a connection logs in. (DB-042)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RedisAuth {
    /// A password from the environment, or none.
    #[default]
    Password,
    /// An IAM token for Amazon ElastiCache (SigV4 presigned, service
    /// `elasticache`).
    ElastiCache,
    /// An IAM token for Amazon MemoryDB (service `memorydb`).
    MemoryDb,
    /// A Google access token for Memorystore.
    Google,
    /// An Entra token for Azure Managed Redis and Azure Cache for Redis.
    Azure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redis {
    pub flavor: RedisFlavor,
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub database: u32,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    pub tls: TlsTrust,
    pub pins: Vec<String>,
    pub auth: RedisAuth,
    /// The ElastiCache replication group or cache, or MemoryDB cluster, that
    /// an IAM token names.
    pub cache_name: Option<String>,
    /// An ElastiCache Serverless cache.
    pub serverless: bool,
    pub region: Option<String>,
    pub profile: Option<String>,
    /// The cluster's other nodes, as `nodes` lists them: a redirect to one of
    /// these is followed with the connection's credentials. A missing port
    /// matches any port. (DB-042)
    pub nodes: Vec<(String, Option<u16>)>,
}

pub(super) fn connection(section: &Section, flavor: RedisFlavor, default_port: u16) -> Result<Kind, String> {
    let name = &section.name;
    let secret_hint = || {
        format!(
            "connection [{name}] must keep credentials in {} or REDISCLI_AUTH",
            flavor.password_var()
        )
    };
    if section
        .entries
        .iter()
        .any(|(k, _)| secret_key(k) || k.eq_ignore_ascii_case("rediscli_auth"))
    {
        return Err(secret_hint());
    }
    let input = section
        .get("host")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    if input.contains('@') {
        return Err(secret_hint());
    }
    let invalid_host =
        || format!("connection [{name}] needs a hostname, IP address or rediss://host[:port][/database]");
    let uri = input.strip_prefix("rediss://");
    if (uri.is_none() && input.contains("://"))
        || input.contains(['?', '#'])
        || input.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid_host());
    }
    let (authority, db) = match uri {
        Some(s) => s.split_once('/').map_or((s, None), |(host, db)| (host, Some(db))),
        None => (input, None),
    };
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (ip, suffix) = v6.split_once(']').ok_or_else(invalid_host)?;
        ip.parse::<Ipv6Addr>().map_err(|_| invalid_host())?;
        (
            ip,
            if suffix.is_empty() {
                None
            } else {
                Some(suffix.strip_prefix(':').ok_or_else(invalid_host)?)
            },
        )
    } else if authority.parse::<Ipv6Addr>().is_ok() {
        (authority, None)
    } else {
        authority
            .split_once(':')
            .map_or((authority, None), |(host, port)| (host, Some(port)))
    };
    if host.is_empty() || host.contains(['/', '?', '#', '[', ']']) {
        return Err(invalid_host());
    }
    let parse_port = |s: &str| {
        s.parse::<u16>()
            .ok()
            .filter(|n| *n != 0)
            .ok_or_else(|| format!("connection [{name}] has an invalid `port`"))
    };
    let parse_db = |s: &str| {
        s.parse::<u32>()
            .map_err(|_| format!("connection [{name}] needs a nonnegative Redis database number"))
    };
    let uri_port = port.map(parse_port).transpose()?;
    let uri_db = db.filter(|s| !s.is_empty()).map(parse_db).transpose()?;
    let port = section
        .get("port")
        .map(parse_port)
        .transpose()?
        .or(uri_port)
        .unwrap_or(default_port);
    let database = section
        .get("database")
        .map(parse_db)
        .transpose()?
        .or(uri_db)
        .unwrap_or(0);
    let mut sslmode = parse_sslmode(name, section.get("sslmode").map(String::from))?;
    if uri.is_some() {
        if sslmode == Some(SslMode::Disable) {
            return Err(format!("connection [{name}] uses rediss:// and cannot disable TLS"));
        }
        sslmode = Some(SslMode::Require);
    }
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    let auth = match setting("auth").map(|a| a.to_ascii_lowercase()).as_deref() {
        None | Some("password" | "standard") => RedisAuth::Password,
        Some("elasticache" | "aws") => RedisAuth::ElastiCache,
        Some("memorydb") => RedisAuth::MemoryDb,
        Some("google" | "gcp" | "memorystore") => RedisAuth::Google,
        Some("azure" | "entra") => RedisAuth::Azure,
        Some(other) => {
            return Err(format!(
                "connection [{name}] has invalid `auth` value `{other}` (use `password`, `elasticache`, `memorydb`, `google`, or `azure`)"
            ));
        }
    };
    let cache_name = setting("cache_name");
    if matches!(auth, RedisAuth::ElastiCache | RedisAuth::MemoryDb) && cache_name.is_none() {
        return Err(format!(
            "connection [{name}] needs `cache_name = ...`: the cache or cluster name its IAM token is for"
        ));
    }
    if matches!(auth, RedisAuth::ElastiCache | RedisAuth::MemoryDb | RedisAuth::Azure) && setting("user").is_none() {
        return Err(format!(
            "connection [{name}] needs `user = ...`: the IAM-enabled user (or, on Azure, the identity's object ID)"
        ));
    }
    let nodes = parse_nodes(section.get("nodes").unwrap_or_default()).map_err(|entry| {
        format!("connection [{name}] has an invalid `nodes` entry `{entry}` (use host or host:port)")
    })?;
    Ok(Kind::Redis(Redis {
        nodes,
        auth,
        cache_name,
        serverless: optional_bool(section, "serverless")?.unwrap_or(false),
        region: setting("region"),
        profile: setting("profile"),
        flavor,
        host: host.into(),
        port,
        user: section.get("user").filter(|s| !s.is_empty()).map(String::from),
        database,
        sslmode,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}

/// `nodes = a.example.com:7001, b.example.com [::1]:7003`: commas or spaces
/// between `host[:port]` entries. The entry is the error.
fn parse_nodes(list: &str) -> Result<Vec<(String, Option<u16>)>, String> {
    list.split([',', ' ', '\t'])
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let bad = || entry.to_string();
            let (host, port) = if let Some(v6) = entry.strip_prefix('[') {
                let (ip, rest) = v6.split_once(']').ok_or_else(bad)?;
                ip.parse::<Ipv6Addr>().map_err(|_| bad())?;
                let port = if rest.is_empty() {
                    None
                } else {
                    Some(rest.strip_prefix(':').ok_or_else(bad)?)
                };
                (ip, port)
            } else if entry.parse::<Ipv6Addr>().is_ok() {
                (entry, None)
            } else {
                entry.split_once(':').map_or((entry, None), |(h, p)| (h, Some(p)))
            };
            if host.is_empty() || host.contains(['/', '?', '#', '@', '[', ']']) {
                return Err(bad());
            }
            let port = port
                .map(|p| p.parse::<u16>().ok().filter(|n| *n != 0).ok_or_else(bad))
                .transpose()?;
            Ok((host.to_ascii_lowercase(), port))
        })
        .collect()
}
