//! Which nodes a cluster may send the connection to, credentials and all.
//! (DB-042)
//!
//! A `MOVED` or `ASK` reply, or `CLUSTER NODES`, names a host:port, and
//! following it means logging in there with the password or a minted cloud
//! token. A wrong or compromised server could name a host of its choosing to
//! collect them, so a node is followed only when it is:
//!
//! - the configured host, on any port;
//! - listed in the connection's own `nodes` setting;
//! - under TLS, an address whose certificate verifies for the configured
//!   server name, or a host whose certificate verifies for its own name
//!   when that sits in the configured name's own domain
//!   (`cache.prod.example.com` → `node-3.prod.example.com`). The handshake
//!   proves this, before any command is sent.
//!
//! Without a public-suffix list, "own domain" is cautious: the configured
//! name's parent must have three labels or more (so `redis.co.uk` vouches
//! for nothing under `co.uk`), and neither name may sit in a provider's
//! shared domain, where another customer's certificate, or the provider's
//! wildcard, would verify too.
//!
//! On top of that, a cloud token goes only to its own cloud's hosts, and a
//! public server can never send the connection to a private address.

use std::net::{IpAddr, SocketAddr};

use crate::backend::cloud_auth;
use crate::config::{Redis, RedisAuth, SslMode};

/// Why a node may have the credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Route {
    /// The configured host, on another port.
    Configured,
    /// Listed in `nodes`.
    Listed,
    /// Only if its certificate verifies for this name, which the TLS
    /// handshake decides.
    Certificate(String),
}

/// A node that may be followed: its settings, the addresses checked (the
/// connection dials only these, so a second DNS answer cannot differ), and
/// why it was admitted.
pub(super) struct Node {
    pub cfg: Redis,
    pub addrs: Vec<SocketAddr>,
    pub route: Route,
}

/// Looks up a host's addresses; injected so tests can stand in for DNS.
pub(super) type Resolve<'a> = dyn FnMut(&str, u16) -> Result<Vec<SocketAddr>, String> + 'a;

/// `host:port` as a person would write it.
pub(super) fn shown(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The node `host:port` with `cfg`'s credentials, or the one-sentence reason
/// it is refused.
pub(super) fn admit(cfg: &Redis, host: &str, port: u16, resolve: &mut Resolve) -> Result<Node, String> {
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    let shown = shown(&host, port);
    let configured = resolve(&cfg.host, cfg.port)?;
    // TLS as the configured connection decided it.
    let tls = configured
        .first()
        .is_none_or(|a| super::wire::requires_tls(&cfg.host, a.ip(), cfg.sslmode));
    let route = if host.eq_ignore_ascii_case(&cfg.host) {
        Route::Configured
    } else if cfg.nodes.iter().any(|(h, p)| *h == host && p.is_none_or(|p| p == port)) {
        Route::Listed
    } else if tls
        && !cfg.trust_server_certificate
        && let Some(name) = certificate_name(cfg, &host)
    {
        Route::Certificate(name)
    } else {
        return Err(format!(
            "refusing to follow the Redis redirect to `{shown}`: it is neither the configured host nor listed in the connection's `nodes` setting"
        ));
    };
    token_may_go(cfg, &host, &route, &shown)?;
    let target = resolve(&host, port)?;
    if !configured.iter().any(|a| is_private(a.ip()))
        && let Some(private) = target.iter().find(|a| is_private(a.ip()))
    {
        return Err(format!(
            "refusing to follow the Redis redirect to `{shown}`: it reaches the private address {} from the public `{}`, which not even `nodes` can allow",
            private.ip(),
            cfg.host
        ));
    }
    let mut node = cfg.clone();
    node.host = host.clone();
    node.port = port;
    if tls {
        // Never a plain connection where the configured one was TLS.
        node.sslmode = Some(SslMode::Require);
    }
    if let Route::Certificate(name) = &route {
        node.tls.server_name = Some(name.clone());
    }
    Ok(Node {
        cfg: node,
        addrs: target,
        route,
    })
}

/// A minted cloud token goes only to its own cloud, whatever `nodes` lists.
fn token_may_go(cfg: &Redis, host: &str, route: &Route, shown: &str) -> Result<(), String> {
    let refuse = |cloud: &str, rule: &str| {
        Err(format!(
            "refusing to send the {cloud} login token to `{shown}` after a redirect: {rule}, whatever the `nodes` setting lists"
        ))
    };
    match cfg.auth {
        RedisAuth::Password => Ok(()),
        RedisAuth::ElastiCache | RedisAuth::MemoryDb if !cloud_auth::is_aws_host(host) => {
            refuse("AWS", "it goes only to hosts under amazonaws.com")
        }
        RedisAuth::Azure
            if ![".redis.azure.net", ".redis.cache.windows.net"]
                .iter()
                .any(|s| host.ends_with(s)) =>
        {
            refuse(
                "Entra",
                "it goes only to hosts under redis.azure.net or redis.cache.windows.net",
            )
        }
        // Memorystore has no domain of its own: its nodes are private
        // addresses, proved only by the instance's own CA in `ssl_ca`.
        RedisAuth::Google if matches!(route, Route::Certificate(_)) && cfg.tls.ca_file.is_none() => refuse(
            "Google",
            "without `ssl_ca` naming the instance's CA it goes only to the configured host",
        ),
        _ => Ok(()),
    }
}

/// The name a node the configuration does not name must prove by
/// certificate, or `None` when no certificate may vouch for it: an address
/// proves the configured server name; a host name proves its own, when it
/// is in the configured name's own domain.
fn certificate_name(cfg: &Redis, host: &str) -> Option<String> {
    let configured = cfg.tls.server_name.as_deref().unwrap_or(&cfg.host).to_ascii_lowercase();
    if shared(&configured) {
        return None;
    }
    if host.parse::<IpAddr>().is_ok() {
        Some(configured)
    } else if in_domain_of(&configured, host) {
        Some(host.to_string())
    } else {
        None
    }
}

/// Whether `host` sits below the parent of the configured name, a parent of
/// three labels or more that is no provider's shared domain.
/// `cache.prod.example.com` admits `node-3.prod.example.com`;
/// `cache.example.com` admits nothing.
fn in_domain_of(configured: &str, host: &str) -> bool {
    if configured.parse::<IpAddr>().is_ok() || host.parse::<IpAddr>().is_ok() {
        return false;
    }
    let Some((_, parent)) = configured.split_once('.') else {
        return false;
    };
    let parent = parent.to_ascii_lowercase();
    parent.split('.').filter(|l| !l.is_empty()).count() >= 3
        && !shared(&parent)
        && host.to_ascii_lowercase().ends_with(&format!(".{parent}"))
}

/// Domains whose names belong to many customers: the cloud and hosting
/// domains gridpnt already names elsewhere (its cloud-host checks and the
/// billing table), and the managed Redis hosts. A name on or under one
/// vouches for no other.
const SHARED_DOMAINS: &[&str] = &[
    "amazonaws.com",
    "amazonaws.com.cn",
    "api.aws",
    "on.aws",
    "azure.com",
    "azure.net",
    "azure.cn",
    "windows.net",
    "chinacloudapi.cn",
    "azuresynapse.net",
    "azuredatabricks.net",
    "googleapis.com",
    "snowflakecomputing.com",
    "snowflakecomputing.cn",
    "datastax.com",
    "clickhouse.cloud",
    "turso.io",
    "upstash.io",
    "redis-cloud.com",
    "redislabs.com",
    "aivencloud.com",
    "ondigitalocean.com",
];

/// Whether `name` is a shared domain or under one.
fn shared(name: &str) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    SHARED_DOMAINS
        .iter()
        .any(|d| name == *d || name.ends_with(&format!(".{d}")))
}

/// Loopback, RFC 1918, link-local, unique local, carrier-grade NAT, or
/// unspecified: an address not reachable from the public internet.
fn is_private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || (a == 100 && (b & 0xc0) == 64)
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || v6.is_unspecified() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::config::RedisFlavor;

    fn cfg(host: &str) -> Redis {
        Redis {
            flavor: RedisFlavor::Redis,
            host: host.into(),
            port: 6379,
            user: Some("app".into()),
            database: 0,
            sslmode: None,
            trust_server_certificate: false,
            tls: Default::default(),
            pins: Vec::new(),
            auth: RedisAuth::Password,
            cache_name: Some("my-cache".into()),
            serverless: false,
            region: Some("us-east-1".into()),
            profile: None,
            nodes: Vec::new(),
        }
    }

    /// A DNS stand-in: each name answers with the addresses given.
    fn dns(table: &[(&str, &str)]) -> impl FnMut(&str, u16) -> Result<Vec<SocketAddr>, String> {
        let table: HashMap<String, IpAddr> = table
            .iter()
            .map(|(h, ip)| (h.to_string(), ip.parse().unwrap()))
            .collect();
        move |host, port| {
            let ip = host
                .parse()
                .ok()
                .or_else(|| table.get(host).copied())
                .ok_or_else(|| format!("no such host {host}"))?;
            Ok(vec![SocketAddr::new(ip, port)])
        }
    }

    fn admit_with(cfg: &Redis, target: &str, port: u16, table: &[(&str, &str)]) -> Result<Node, String> {
        admit(cfg, target, port, &mut dns(table))
    }

    const PUBLIC: &[(&str, &str)] = &[
        ("cache.example.com", "203.0.113.10"),
        ("node-3.example.com", "203.0.113.13"),
        ("elsewhere.example.org", "198.51.100.7"),
    ];

    #[test]
    fn the_configured_host_and_listed_nodes_are_followed_and_others_refused() {
        let mut c = cfg("cache.example.com");
        c.sslmode = Some(SslMode::Disable);
        let node = admit_with(&c, "CACHE.example.com", 7001, PUBLIC).unwrap();
        assert_eq!((node.route, node.cfg.port), (Route::Configured, 7001));
        let refused = admit_with(&c, "elsewhere.example.org", 6379, PUBLIC).err().unwrap();
        assert_eq!(
            refused,
            "refusing to follow the Redis redirect to `elsewhere.example.org:6379`: it is neither the configured host nor listed in the connection's `nodes` setting"
        );
        c.nodes = vec![("elsewhere.example.org".into(), Some(7000))];
        assert!(
            admit_with(&c, "elsewhere.example.org", 6379, PUBLIC).is_err(),
            "port must match"
        );
        assert_eq!(
            admit_with(&c, "elsewhere.example.org", 7000, PUBLIC).unwrap().route,
            Route::Listed
        );
        c.nodes = vec![("elsewhere.example.org".into(), None)];
        assert_eq!(
            admit_with(&c, "elsewhere.example.org", 6379, PUBLIC).unwrap().route,
            Route::Listed
        );
    }

    #[test]
    fn under_tls_other_hosts_must_prove_themselves_by_certificate() {
        let c = cfg("cache.example.com");
        // An address: the configured name must verify.
        let node = admit_with(&c, "203.0.113.99", 6379, PUBLIC).unwrap();
        assert_eq!(node.route, Route::Certificate("cache.example.com".into()));
        assert_eq!(node.cfg.tls.server_name.as_deref(), Some("cache.example.com"));
        assert_eq!(node.cfg.sslmode, Some(SslMode::Require));
        // Another name outside the configured name's own domain: refused.
        assert!(admit_with(&c, "elsewhere.example.org", 6379, PUBLIC).is_err());
        // A certificate nobody checks proves nothing.
        let mut unchecked = cfg("cache.example.com");
        unchecked.trust_server_certificate = true;
        assert!(admit_with(&unchecked, "203.0.113.99", 6379, PUBLIC).is_err());
        assert!(in_domain_of("cache.prod.example.com", "Node-3.Prod.Example.com"));
        assert!(!in_domain_of("cache.prod.example.com", "prod.example.com.evil.test"));
        assert!(!in_domain_of("cache.prod.example.com", "badprod.example.com"));
        assert!(
            !in_domain_of("cache.example.com", "node-3.example.com"),
            "a parent of two labels is no domain of one's own"
        );
        assert!(!in_domain_of("10.0.0.1", "10.0.0.2"));
    }

    /// The domain a certificate may vouch for is the configured name's
    /// parent, only when it has three labels or more and is no provider's
    /// shared domain: else any customer's valid certificate would do.
    #[test]
    fn only_a_private_domain_of_three_labels_admits_its_hosts_by_certificate() {
        let table = [
            ("redis.co.uk", "203.0.113.20"),
            ("evil.co.uk", "203.0.113.21"),
            ("mycache.redis.cache.windows.net", "20.1.2.3"),
            ("other.redis.cache.windows.net", "20.1.2.4"),
            ("master.grp.abc.euw1.cache.amazonaws.com", "52.1.2.3"),
            ("theirs.grp.abc.euw1.cache.amazonaws.com", "52.1.2.4"),
            ("cache.prod.example.com", "203.0.113.30"),
            ("node-3.prod.example.com", "203.0.113.33"),
            ("cache.example.com", "203.0.113.10"),
            ("node-3.example.com", "203.0.113.13"),
        ];
        let refused = |configured: &str, target: &str| {
            let reason = admit_with(&cfg(configured), target, 6379, &table).err();
            assert_eq!(
                reason,
                Some(format!(
                    "refusing to follow the Redis redirect to `{target}:6379`: it is neither the configured host nor listed in the connection's `nodes` setting"
                )),
                "{configured} -> {target}"
            );
        };
        refused("redis.co.uk", "evil.co.uk");
        refused("mycache.redis.cache.windows.net", "other.redis.cache.windows.net");
        refused(
            "master.grp.abc.euw1.cache.amazonaws.com",
            "theirs.grp.abc.euw1.cache.amazonaws.com",
        );
        refused("cache.example.com", "node-3.example.com");
        // A provider's wildcard certificate would verify for any address.
        refused("mycache.redis.cache.windows.net", "20.1.2.9");
        let node = admit_with(&cfg("cache.prod.example.com"), "node-3.prod.example.com", 6379, &table).unwrap();
        assert_eq!(node.route, Route::Certificate("node-3.prod.example.com".into()));
        assert_eq!(node.cfg.tls.server_name.as_deref(), Some("node-3.prod.example.com"));
    }

    #[test]
    fn a_public_server_never_sends_the_connection_to_a_private_address() {
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fd00::5",
            "fe80::1",
            "::ffff:10.0.0.1",
        ] {
            let mut c = cfg("cache.example.com");
            c.nodes = vec![("inside.example.com".into(), None)];
            let table = [("cache.example.com", "203.0.113.10"), ("inside.example.com", private)];
            let refused = admit_with(&c, "inside.example.com", 6379, &table).err().unwrap();
            assert!(
                refused.starts_with("refusing to follow the Redis redirect to `inside.example.com:6379`")
                    && refused.contains("private address")
                    && refused.contains("`nodes`"),
                "{private}: {refused}"
            );
        }
        // Private to private is the usual cluster, and is followed.
        let mut c = cfg("10.0.0.3");
        c.nodes = vec![("10.0.0.4".into(), None)];
        assert!(admit_with(&c, "10.0.0.4", 6379, &[]).is_ok());
        // Public to public is not this rule's business.
        assert!(is_private("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_private("100.128.0.1".parse().unwrap()));
        assert!(!is_private("203.0.113.10".parse().unwrap()));
    }

    #[test]
    fn a_cloud_token_never_leaves_its_cloud_even_for_a_listed_node() {
        let table = [
            ("mycache.eastus.redis.azure.net", "20.1.2.3"),
            ("node-2.eastus.redis.azure.net", "20.1.2.4"),
            ("collector.example.org", "198.51.100.7"),
            ("master.grp.abc.euw1.cache.amazonaws.com", "52.1.2.3"),
            ("grp-0002.abc.euw1.cache.amazonaws.com", "52.1.2.4"),
        ];
        let mut azure = cfg("mycache.eastus.redis.azure.net");
        azure.auth = RedisAuth::Azure;
        azure.nodes = vec![
            ("collector.example.org".into(), None),
            ("node-2.eastus.redis.azure.net".into(), None),
        ];
        let refused = admit_with(&azure, "collector.example.org", 6379, &table).err().unwrap();
        assert!(
            refused.starts_with("refusing to send the Entra login token to `collector.example.org:6379`")
                && refused.contains("`nodes`"),
            "{refused}"
        );
        assert!(admit_with(&azure, "node-2.eastus.redis.azure.net", 6379, &table).is_ok());

        let mut aws = cfg("master.grp.abc.euw1.cache.amazonaws.com");
        aws.auth = RedisAuth::ElastiCache;
        aws.nodes = vec![
            ("collector.example.org".into(), None),
            ("52.1.2.9".into(), None),
            ("grp-0002.abc.euw1.cache.amazonaws.com".into(), None),
        ];
        for target in ["collector.example.org", "52.1.2.9"] {
            let refused = admit_with(&aws, target, 6379, &table).err().unwrap();
            assert!(refused.starts_with("refusing to send the AWS login token"), "{refused}");
        }
        assert!(admit_with(&aws, "grp-0002.abc.euw1.cache.amazonaws.com", 6379, &table).is_ok());

        // Memorystore: private addresses, so only the instance's CA proves a
        // node the configuration does not name.
        let mut google = cfg("10.0.0.3");
        google.auth = RedisAuth::Google;
        google.sslmode = Some(SslMode::Require);
        let refused = admit_with(&google, "10.0.0.4", 6379, &[]).err().unwrap();
        assert!(
            refused.starts_with("refusing to send the Google login token"),
            "{refused}"
        );
        google.tls.ca_file = Some("ca.pem".into());
        assert!(admit_with(&google, "10.0.0.4", 6379, &[]).is_ok());
    }
}
