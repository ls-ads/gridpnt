//! Where an HTTP database server is. Plain HTTP goes only to this machine
//! unless the connection says `sslmode = disable`, and a URL may never carry
//! credentials, since `connections.ini` must not hold any. (DIST-003, SAFE-009)

use std::net::IpAddr;

use crate::backend::Result;
use crate::config::SslMode;

/// The server's base URL with no trailing slash, such as
/// `https://search.example.com` or `http://127.0.0.1:9200`.
///
/// An explicit `https://` or `http://` URL keeps its own port (none means the
/// scheme's default, as on hosted services) unless `port` is set. A bare host
/// name gets `port`, or `default_port` when that is not set either.
pub fn base_url(
    engine: &str,
    host: &str,
    port: Option<u16>,
    sslmode: Option<SslMode>,
    default_port: u16,
) -> Result<String> {
    let trimmed = host.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(format!("{engine} host cannot be empty"));
    }
    let (scheme, rest, explicit) = if let Some(rest) = trimmed.strip_prefix("https://") {
        ("https", rest, true)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        ("http", rest, true)
    } else if trimmed.contains("://") {
        return Err(format!("{engine} host must be a name or an http(s):// URL"));
    } else {
        let plain = match sslmode {
            Some(SslMode::Disable) => true,
            Some(SslMode::Require) => false,
            Some(SslMode::Prefer) | None => is_loopback(host_part(trimmed)),
        };
        (if plain { "http" } else { "https" }, trimmed, false)
    };
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    if authority.contains('@') {
        return Err(format!(
            "{engine} URL must not contain credentials; use environment variables instead"
        ));
    }
    if authority.is_empty() || authority.contains(['?', '#']) || path.contains(['?', '#']) {
        return Err(format!("{engine} host `{trimmed}` is not a valid address"));
    }
    if scheme == "http" && !is_loopback(host_part(authority)) && !matches!(sslmode, Some(SslMode::Disable)) {
        return Err(format!(
            "refusing plain HTTP to non-local {engine} host `{}` (use https:// or set `sslmode = disable`)",
            host_part(authority)
        ));
    }
    let port = port.or((!explicit).then_some(default_port));
    let authority = match port {
        Some(port) if !has_port(authority) => format!("{authority}:{port}"),
        _ => authority.to_string(),
    };
    let path = if path.is_empty() {
        String::new()
    } else {
        format!("/{path}")
    };
    Ok(format!("{scheme}://{authority}{path}"))
}

/// The host in `host`, `host:port` or `[v6]:port`.
fn host_part(authority: &str) -> &str {
    let authority = authority.split('/').next().unwrap_or(authority);
    if let Some(inside) = authority.strip_prefix('[') {
        inside.split(']').next().unwrap_or(inside)
    } else {
        authority.split(':').next().unwrap_or(authority)
    }
}

fn has_port(authority: &str) -> bool {
    match authority.strip_prefix('[') {
        Some(inside) => inside.split_once(']').is_some_and(|(_, after)| after.starts_with(':')),
        None => authority.contains(':'),
    }
}

/// Whether `host` names this machine.
pub fn is_loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_get_a_scheme_and_port_and_remote_http_is_refused() {
        let url = |host, port, mode| base_url("Test", host, port, mode, 9200);
        assert_eq!(url("localhost", None, None).unwrap(), "http://localhost:9200");
        assert_eq!(url("127.0.0.2", None, None).unwrap(), "http://127.0.0.2:9200");
        assert_eq!(url("[::1]", None, None).unwrap(), "http://[::1]:9200");
        assert_eq!(
            url("search.example.com", None, None).unwrap(),
            "https://search.example.com:9200"
        );
        assert_eq!(
            url("search.example.com", Some(443), None).unwrap(),
            "https://search.example.com:443"
        );
        // Hosted services answer on the scheme's own port.
        assert_eq!(url("https://abc.es.io/", None, None).unwrap(), "https://abc.es.io");
        assert_eq!(
            url("https://abc.es.io:9243/proxy", None, None).unwrap(),
            "https://abc.es.io:9243/proxy"
        );
        assert_eq!(
            url("https://abc.es.io", Some(9243), None).unwrap(),
            "https://abc.es.io:9243"
        );
        assert!(url("http://search.example.com:9200", None, None).is_err());
        assert!(
            url("search.example.com", None, Some(SslMode::Require))
                .unwrap()
                .starts_with("https://")
        );
        assert_eq!(
            url("http://search.example.com", None, Some(SslMode::Disable)).unwrap(),
            "http://search.example.com"
        );
        assert_eq!(
            url("localhost", None, Some(SslMode::Require)).unwrap(),
            "https://localhost:9200"
        );
        for bad in [
            "",
            "https://user:pw@host",
            "ftp://host",
            "https://host?x=1",
            "https:///path",
        ] {
            assert!(url(bad, None, None).is_err(), "{bad}");
        }
    }
}
