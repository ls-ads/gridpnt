//! A loopback listener whose certificate no trust store knows: a
//! self-signed one used only by tests. It completes no request; it only
//! counts the TLS handshakes a client starts, so a test can tell a client
//! that retried from one that gave up at once.

use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

pub struct UntrustedTls {
    pub url: String,
    handshakes: Arc<AtomicUsize>,
}

impl UntrustedTls {
    pub fn start() -> Self {
        use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
        let cert = CertificateDer::from(include_bytes!("redis_tls/cert.der").to_vec());
        let key = PrivatePkcs8KeyDer::from(include_bytes!("redis_tls/test-key.der").to_vec());
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert], key.into())
                .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handshakes = Arc::new(AtomicUsize::new(0));
        let count = handshakes.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                count.fetch_add(1, Ordering::SeqCst);
                let config = config.clone();
                thread::spawn(move || {
                    let mut conn = rustls::ServerConnection::new(config).unwrap();
                    // The client refuses the certificate; the handshake ends there.
                    let _ = conn.complete_io(&mut stream);
                });
            }
        });
        UntrustedTls {
            url: format!("https://127.0.0.1:{port}"),
            handshakes,
        }
    }

    pub fn handshakes(&self) -> usize {
        self.handshakes.load(Ordering::SeqCst)
    }
}
