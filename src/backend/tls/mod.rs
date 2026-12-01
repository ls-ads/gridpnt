//! The TLS setup the wire clients share: which server certificates to trust,
//! and the name they must carry. (DB-039, DIST-003)
//!
//! - By default the OS trust store verifies the server, for the host
//!   connected to.
//! - `ssl_ca` (or PostgreSQL's `sslrootcert`) names a PEM file of CA
//!   certificates to trust instead: Amazon RDS's bundle, Cloud SQL's
//!   instance CA, a provider's per-project CA. Only those roots are trusted
//!   then, as with libpq's `verify-full`.
//! - `tls_server_name` is the name the certificate must carry when it
//!   differs from the host (an address mapped to a node's name, a tunnel).
//! - `trust_server_certificate` skips verification altogether, for
//!   self-signed test servers only.

use std::path::Path;
use std::sync::Arc;

use rustls::client::WantsClientCert;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ConfigBuilder, RootCertStore};
use rustls_platform_verifier::BuilderVerifierExt;

use super::auth_ext::TrustAnyServerCert;
use crate::config::TlsTrust;

/// A client configuration up to its certificate verifier; callers add their
/// client certificate, or none.
pub fn verifier(
    trust_server_certificate: bool,
    trust: &TlsTrust,
) -> Result<ConfigBuilder<ClientConfig, WantsClientCert>, String> {
    let base = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS setup failed: {e}"))?;
    if trust_server_certificate {
        return Ok(base
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(TrustAnyServerCert)));
    }
    match &trust.ca_file {
        Some(path) => Ok(base.with_root_certificates(roots(path)?)),
        None => base
            .with_platform_verifier()
            .map_err(|e| format!("OS trust store setup failed: {e}")),
    }
}

/// The CA certificates in a PEM file.
fn roots(path: &Path) -> Result<RootCertStore, String> {
    let shown = path.display();
    let mut store = RootCertStore::empty();
    for cert in CertificateDer::pem_file_iter(path).map_err(|e| format!("cannot read CA file {shown}: {e}"))? {
        let cert = cert.map_err(|e| format!("invalid PEM in CA file {shown}: {e}"))?;
        store
            .add(cert)
            .map_err(|e| format!("unusable CA certificate in {shown}: {e}"))?;
    }
    if store.is_empty() {
        return Err(format!("no CA certificates in {shown}"));
    }
    Ok(store)
}

/// The name the server's certificate must carry: `tls_server_name` when set,
/// else the host (an IPv6 address may come in brackets).
pub fn server_name(host: &str, trust: &TlsTrust) -> Result<ServerName<'static>, String> {
    let name = trust.server_name.as_deref().unwrap_or(host);
    let name = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).unwrap_or(name);
    ServerName::try_from(name.to_string()).map_err(|_| format!("invalid TLS server name `{name}`"))
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;

    use rustls::pki_types::PrivatePkcs8KeyDer;

    use super::*;

    /// A test CA, and a server certificate it signed for `db.internal.test`
    /// only (valid until 2125).
    const CA_PEM: &str = include_str!("testdata/ca.pem");
    const LEAF: &[u8] = include_bytes!("testdata/leaf.der");
    const LEAF_KEY: &[u8] = include_bytes!("testdata/leaf-key.der");

    /// Run one handshake against a loopback server presenting the test
    /// certificate; `Err` carries the client's error.
    fn handshake(trust_server_certificate: bool, trust: &TlsTrust, host: &str) -> Result<(), String> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_nonblocking(false).unwrap();
            let config =
                rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                    .with_safe_default_protocol_versions()
                    .unwrap()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![CertificateDer::from(LEAF.to_vec())],
                        PrivatePkcs8KeyDer::from(LEAF_KEY.to_vec()).into(),
                    )
                    .unwrap();
            let mut conn = rustls::ServerConnection::new(Arc::new(config)).unwrap();
            while conn.is_handshaking() {
                if conn.complete_io(&mut socket).is_err() {
                    break;
                }
            }
        });
        let config = verifier(trust_server_certificate, trust)?.with_no_client_auth();
        let mut socket = TcpStream::connect(addr).unwrap();
        let mut conn =
            rustls::ClientConnection::new(Arc::new(config), server_name(host, trust)?).map_err(|e| e.to_string())?;
        let result = loop {
            if !conn.is_handshaking() {
                break Ok(());
            }
            if let Err(e) = conn.complete_io(&mut socket) {
                break Err(e.to_string());
            }
        };
        let _ = socket.flush();
        drop(socket);
        server.join().unwrap();
        result
    }

    fn ca_file(dir: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gridpnt-tls-{dir}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ca.pem");
        std::fs::write(&path, CA_PEM).unwrap();
        path
    }

    #[test]
    fn a_ca_file_and_a_server_name_decide_what_is_trusted() {
        let with_ca = |server_name: Option<&str>| TlsTrust {
            ca_file: Some(ca_file("ok")),
            server_name: server_name.map(str::to_string),
        };
        // The CA file verifies the certificate for the name it carries.
        handshake(false, &with_ca(None), "db.internal.test").unwrap();
        // Connecting by address needs the name named.
        assert!(handshake(false, &with_ca(None), "127.0.0.1").is_err());
        handshake(false, &with_ca(Some("db.internal.test")), "127.0.0.1").unwrap();
        assert!(handshake(false, &with_ca(Some("other.test")), "127.0.0.1").is_err());
        // The OS store does not know the test CA; trust_server_certificate
        // accepts anything.
        assert!(handshake(false, &TlsTrust::default(), "db.internal.test").is_err());
        handshake(true, &TlsTrust::default(), "127.0.0.1").unwrap();
    }

    #[test]
    fn a_missing_or_empty_ca_file_is_an_error() {
        let missing = TlsTrust {
            ca_file: Some(PathBuf::from("/nonexistent/ca.pem")),
            server_name: None,
        };
        let error = |trust: &TlsTrust| verifier(false, trust).err().unwrap();
        assert!(error(&missing).contains("cannot read CA file"));
        let empty = ca_file("empty").with_file_name("empty.pem");
        std::fs::write(&empty, "not a certificate\n").unwrap();
        let empty = TlsTrust {
            ca_file: Some(empty),
            server_name: None,
        };
        assert!(error(&empty).contains("no CA certificates"));
        assert_eq!(
            server_name("[::1]", &TlsTrust::default()).unwrap(),
            ServerName::try_from("::1").unwrap()
        );
    }
}
