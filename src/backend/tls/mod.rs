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
//!
//! The HTTP clients take the same settings through `http::agent`.

pub mod http;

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

/// Why a server's certificate was refused, read from rustls's own error
/// type (`rustls::Error::InvalidCertificate`), never from its wording.
/// (DB-020, DB-039, DIST-003)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Signed by no CA the connection trusts (`UnknownIssuer`).
    UnknownIssuer,
    /// Valid, but not for the name asked for (`NotValidForName`).
    NameMismatch,
    /// Past its end date (`Expired`).
    Expired,
    /// Before its start date (`NotValidYet`).
    NotYetValid,
    /// Revoked by its issuer (`Revoked`).
    Revoked,
    /// Any other certificate error rustls reports.
    Untrusted,
}

/// How every refusal starts, then `: ` and the reason's words: the one
/// wording `certificate_refusal` reads back.
pub const CERTIFICATE_REFUSED: &str = "certificate refused";

impl Refusal {
    const ALL: [Refusal; 6] = [
        Refusal::UnknownIssuer,
        Refusal::NameMismatch,
        Refusal::Expired,
        Refusal::NotYetValid,
        Refusal::Revoked,
        Refusal::Untrusted,
    ];

    pub fn words(self) -> &'static str {
        match self {
            Refusal::UnknownIssuer => "unknown issuer",
            Refusal::NameMismatch => "name mismatch",
            Refusal::Expired => "expired",
            Refusal::NotYetValid => "not yet valid",
            Refusal::Revoked => "revoked",
            Refusal::Untrusted => "not trusted",
        }
    }

    fn of(error: &rustls::CertificateError) -> Self {
        use rustls::CertificateError as E;
        match error {
            E::UnknownIssuer => Refusal::UnknownIssuer,
            E::NotValidForName | E::NotValidForNameContext { .. } => Refusal::NameMismatch,
            E::Expired | E::ExpiredContext { .. } => Refusal::Expired,
            E::NotValidYet | E::NotValidYetContext { .. } => Refusal::NotYetValid,
            E::Revoked => Refusal::Revoked,
            _ => Refusal::Untrusted,
        }
    }

    /// `certificate refused: <reason>`, the start of a refusal's message.
    pub fn message(self) -> String {
        format!("{CERTIFICATE_REFUSED}: {}", self.words())
    }
}

/// The refusal in `error` or anywhere in its chain of sources, including
/// inside an I/O error that carries rustls's error without naming it as
/// its source (as `complete_io` and ureq give it), or `None` when the
/// failure was not the certificate.
pub fn refusal(error: &(dyn std::error::Error + 'static)) -> Option<Refusal> {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(rustls::Error::InvalidCertificate(cert)) = error.downcast_ref::<rustls::Error>() {
            return Some(Refusal::of(cert));
        }
        if let Some(refused) = error.downcast_ref::<Refused>() {
            return Some(refused.0);
        }
        if let Some(inner) = error.downcast_ref::<std::io::Error>().and_then(|io| io.get_ref())
            && let Some(found) = refusal(inner)
        {
            return Some(found);
        }
        next = error.source();
    }
    None
}

/// A refused certificate as an error of its own, so a message built from
/// it says `certificate refused: <reason>` whatever wraps it.
#[derive(Debug)]
pub struct Refused(pub Refusal);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.message())
    }
}

impl std::error::Error for Refused {}

/// The message for a TLS handshake that failed: `certificate refused:
/// <reason> (<engine> ...)` when the certificate was refused, which
/// `certificate_refusal` reads back, else `<engine> TLS handshake failed`.
pub fn handshake_failed(engine: &str, error: &std::io::Error) -> String {
    match refusal(error) {
        Some(refused) => format!(
            "{} ({engine} server certificate; set `ssl_ca` to the CA file that signed it, `tls_server_name` to the name \
             it carries, or for a self-signed test server `trust_server_certificate = on`)",
            refused.message()
        ),
        None => format!("{engine} TLS handshake failed: {error}"),
    }
}

/// The refusal a backend's error message reports, read back from the
/// words `Refusal::message` puts in it. Messages are all that reach the
/// interfaces, so this is a text match, but only of gridpnt's own
/// wording, which is made from rustls's error type; rustls's own wording
/// (`invalid peer certificate`) is read as `Untrusted` only for a path
/// that passed it on unconverted.
pub fn certificate_refusal(message: &str) -> Option<Refusal> {
    let lower = message.to_ascii_lowercase();
    if let Some(at) = lower.find(&format!("{CERTIFICATE_REFUSED}: ")) {
        let rest = &lower[at + CERTIFICATE_REFUSED.len() + 2..];
        return Some(
            Refusal::ALL
                .into_iter()
                .find(|r| rest.starts_with(r.words()))
                .unwrap_or(Refusal::Untrusted),
        );
    }
    lower.contains("invalid peer certificate").then_some(Refusal::Untrusted)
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

    /// A refusal is read from rustls's error type, wherever it sits in the
    /// chain, and the words it is written with read back as the same
    /// reason; nothing else is called a refusal.
    #[test]
    fn a_refusal_is_read_from_the_error_type_and_back_from_its_words() {
        use rustls::CertificateError as E;
        for (error, expected) in [
            (E::UnknownIssuer, Refusal::UnknownIssuer),
            (E::NotValidForName, Refusal::NameMismatch),
            (E::Expired, Refusal::Expired),
            (E::NotValidYet, Refusal::NotYetValid),
            (E::Revoked, Refusal::Revoked),
            (E::BadSignature, Refusal::Untrusted),
        ] {
            let io = std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                rustls::Error::InvalidCertificate(error),
            );
            assert_eq!(refusal(&io), Some(expected));
            assert_eq!(certificate_refusal(&handshake_failed("X", &io)), Some(expected));
        }
        for reason in Refusal::ALL {
            assert_eq!(
                certificate_refusal(&format!("cannot reach X: io: {}", reason.message())),
                Some(reason)
            );
        }
        let other = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "reset");
        assert_eq!(refusal(&other), None);
        assert_eq!(certificate_refusal(&handshake_failed("X", &other)), None);
    }
}
