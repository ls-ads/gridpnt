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
    base_url_by_scheme(engine, host, port, sslmode, |_| default_port)
}

/// As `base_url`, for a service whose TLS port differs from its plain one
/// (such as Couchbase's query service: 8093, or 18093 over TLS).
pub fn base_url_by_scheme(
    engine: &str,
    host: &str,
    port: Option<u16>,
    sslmode: Option<SslMode>,
    default_port: impl Fn(bool) -> u16,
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
    let port = port.or((!explicit).then(|| default_port(scheme == "https")));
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

/// Whether `err` is the server's certificate being refused: unknown
/// issuer, expired, wrong name and the like. ureq hands the platform
/// verifier's refusal over as an I/O error wrapping rustls's, not as its
/// own TLS error, and gives that I/O error as no `source`, so it is
/// opened by hand. A refusal is no network
/// failure: retrying cannot change it, and the person needs to hear that
/// it was the certificate. (DIST-003)
pub fn certificate_refused(err: &ureq::Error) -> bool {
    fn is_refusal(err: &(dyn std::error::Error + 'static)) -> bool {
        matches!(
            err.downcast_ref::<rustls::Error>(),
            Some(rustls::Error::InvalidCertificate(_))
        ) || err
            .downcast_ref::<std::io::Error>()
            .and_then(|io| io.get_ref())
            .is_some_and(|inner| is_refusal(inner))
    }
    if let ureq::Error::Io(io) = err
        && is_refusal(io)
    {
        return true;
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(err) = source {
        if is_refusal(err) {
            return true;
        }
        source = err.source();
    }
    false
}

/// What every backend says when a server's certificate is refused; the
/// agent-facing categoriser knows it by this start.
pub const CERTIFICATE_REFUSED: &str = "certificate refused";

/// An HTTP client that checks certificates against the operating system's
/// trust store (unless `trust_server_certificate` says not to) and never
/// follows a redirect, which could carry credentials to another host.
pub fn agent(trust_server_certificate: bool) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig};
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .disable_verification(trust_server_certificate)
        .build();
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            // The proxy the definition names, never one an allowed
            // connection's environment would choose (IFACE-023).
            .proxy(crate::backend::proxy::for_agent())
            .tls_config(tls)
            .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION")))
            .max_redirects(0)
            .http_status_as_error(false)
            .build(),
    )
}

/// The `Authorization` header for an HTTP database: a bearer token from the
/// `token_var` environment variable, else HTTP Basic for `user` with the
/// password from `password_var`, else none (a server without
/// authentication). (SAFE-009)
pub fn authorization(engine: &str, user: Option<&str>, password_var: &str, token_var: &str) -> Result<Option<String>> {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    if let Some(token) = env(token_var) {
        return Ok(Some(format!("Bearer {}", token.trim())));
    }
    let Some(user) = user else { return Ok(None) };
    let password =
        env(password_var).ok_or_else(|| format!("{engine} needs {password_var} for `user`, or {token_var}"))?;
    if user.contains(':') {
        return Err(format!("{engine} user name cannot contain `:`"));
    }
    let pair = format!("{user}:{password}");
    Ok(Some(format!(
        "Basic {}",
        super::cloud_auth::base64_encode(pair.as_bytes())
    )))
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

/// A random tag that names one request, so cancel can find it among the
/// server's running queries.
pub fn tag() -> String {
    let mut bytes = [0u8; 12];
    if getrandom::getrandom(&mut bytes).is_err() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        bytes[..8].copy_from_slice(&now.to_le_bytes()[..8]);
        bytes[8..].copy_from_slice(&std::process::id().to_le_bytes());
    }
    super::cloud_auth::hex_lower(&bytes)
}

/// Percent-encode a query-string value, for any HTTP backend.
pub(in crate::backend) fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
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
