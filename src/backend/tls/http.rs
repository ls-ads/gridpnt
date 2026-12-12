//! HTTPS for every HTTP client, with the trust the wire clients take: the
//! connection's own CA file and TLS server name. (DB-039, DIST-003)
//!
//! The TLS session is made here rather than by ureq, from the same rustls
//! setup the wire clients use (`super::verifier`, `super::server_name`):
//! ureq cannot be told a CA file by path, nor a name other than the URL's
//! host, and its refusals carry rustls's wording rather than gridpnt's.
//! Without either setting the server is checked against the operating
//! system's trust store, as before. The session runs through a CONNECT
//! tunnel when the agent has a proxy, as ureq's own does.
//!
//! A refused certificate fails the request as `super::Refused`, so every
//! backend's message says `certificate refused: <reason>`, read from
//! rustls's error type. A CA file that cannot be read fails the first
//! request, before anything is sent, with the same message a wire client
//! gives.

use std::fmt;
use std::io::{Read, Write};
use std::sync::Arc;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use ureq::Agent;
use ureq::config::ConfigBuilder;
use ureq::typestate::AgentScope;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, TcpConnector,
    Transport, TransportAdapter,
};

use crate::config::TlsTrust;

/// An HTTP client from `config` (its proxy, timeouts and the like already
/// set), checking the server's certificate as the connection says:
/// against `trust`'s CA file and name when it sets either, else the
/// operating system's store (the platform verifier), and not at all when
/// the person set `trust_server_certificate`.
pub fn agent(config: ConfigBuilder<AgentScope>, trust_server_certificate: bool, trust: &TlsTrust) -> Agent {
    let tls = TrustedTls {
        config: super::verifier(trust_server_certificate, trust).map(|b| Arc::new(b.with_no_client_auth())),
        server_name: trust.server_name.clone(),
    };
    // ureq's own chain, with this TLS in place of its own: a CONNECT
    // tunnel through the proxy when there is one, the TCP socket, then TLS.
    let connector = ().chain(ConnectProxyConnector::default()).chain(TcpConnector::default()).chain(tls);
    Agent::with_parts(config.build(), connector, DefaultResolver::default())
}

/// Wraps an `https` connection in TLS checked against the connection's
/// own trust.
struct TrustedTls {
    /// The rustls setup, or why it could not be made (an unreadable CA
    /// file), told on the first request.
    config: Result<Arc<ClientConfig>, String>,
    /// `tls_server_name`, when the certificate carries a name other than
    /// the URL's host.
    server_name: Option<String>,
}

impl fmt::Debug for TrustedTls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedTls")
            .field("server_name", &self.server_name)
            .finish()
    }
}

impl<In: Transport> Connector<In> for TrustedTls {
    type Out = Either<In, TrustedTlsTransport>;

    fn connect(&self, details: &ConnectionDetails, chained: Option<In>) -> Result<Option<Self::Out>, ureq::Error> {
        let Some(transport) = chained else {
            return Err(ureq::Error::ConnectionFailed);
        };
        if !details.needs_tls() || transport.is_tls() {
            return Ok(Some(Either::A(transport)));
        }
        let config = self.config.clone().map_err(io_error)?;
        let host = details.uri.host().unwrap_or_default();
        let name = server_name(host, self.server_name.as_deref())?;
        let mut conn = ClientConnection::new(config, name).map_err(|e| io_error(e.to_string()))?;
        let mut socket = TransportAdapter::new(transport.boxed(), details.current_time.clone());
        socket.set_timeout(details.timeout);
        // The handshake finishes here, so a refused certificate stops the
        // request before any of it is sent.
        if let Err(error) = conn.complete_io(&mut socket) {
            return Err(match super::refusal(&error) {
                Some(refused) => ureq::Error::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    super::Refused(refused),
                )),
                None => ureq::Error::Io(error),
            });
        }
        let buffers = LazyBuffers::new(details.config.input_buffer_size(), details.config.output_buffer_size());
        Ok(Some(Either::B(TrustedTlsTransport {
            buffers,
            stream: StreamOwned::new(conn, socket),
        })))
    }
}

/// The name the certificate must carry: `tls_server_name`, else the URL's
/// host, as the wire clients choose it.
fn server_name(host: &str, named: Option<&str>) -> Result<ServerName<'static>, ureq::Error> {
    let trust = TlsTrust {
        ca_file: None,
        server_name: named.map(str::to_string),
    };
    super::server_name(host, &trust).map_err(io_error)
}

fn io_error(message: String) -> ureq::Error {
    ureq::Error::Io(std::io::Error::other(message))
}

/// An HTTP connection inside a TLS session made by `TrustedTls`.
struct TrustedTlsTransport {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
}

impl fmt::Debug for TrustedTlsTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedTlsTransport").finish()
    }
}

impl Transport for TrustedTlsTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let output = &self.buffers.output()[..amount];
        self.stream.write_all(output)?;
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let input = self.buffers.input_append_buf();
        let amount = self.stream.read(input)?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.get_mut().get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}
