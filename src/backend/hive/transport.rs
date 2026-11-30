//! How TCLIService messages reach HiveServer2 (and Spark's Thrift server, and
//! Impala): over HTTP(S), one message per `POST` to `/cliservice`; or over a
//! TCP (or TLS) socket, either inside SASL PLAIN frames (HiveServer2's
//! default) or as bare messages (NOSASL). Every read and write keeps the
//! call's deadline, however slowly the server sends.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt;
use ureq::Agent;

use super::thrift::{self, Message};
use crate::backend::auth_ext::TrustAnyServerCert;
use crate::backend::{Result, cloud_auth, endpoint};

/// The largest reply read, in bytes.
const MAX_REPLY: u64 = 256 * 1024 * 1024;

// SASL negotiation statuses (Thrift's TSaslTransport).
const START: u8 = 1;
const OK: u8 = 2;
const BAD: u8 = 3;
const ERROR: u8 = 4;
const COMPLETE: u8 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A TCP socket; `sasl` frames every message after a SASL PLAIN login.
    Binary { sasl: bool },
    /// HTTP(S) to this URL, such as `https://host:10001/cliservice`.
    Http { url: String },
}

/// Where the server is and how to log in. Never printed.
#[derive(Clone)]
pub struct Endpoint {
    /// Hive, Spark or Impala, for messages.
    pub engine: &'static str,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub trust_server_certificate: bool,
    pub kind: Kind,
    pub user: String,
    pub password: String,
}

impl Endpoint {
    fn basic(&self) -> Result<String> {
        if self.user.contains(':') {
            return Err(format!("{} user name cannot contain `:`", self.engine));
        }
        let pair = format!("{}:{}", self.user, self.password);
        Ok(format!("Basic {}", cloud_auth::base64_encode(pair.as_bytes())))
    }
}

pub enum Transport {
    Http {
        agent: Agent,
        url: String,
        authorization: String,
        engine: &'static str,
    },
    Binary {
        stream: Stream,
        /// The same socket, which `shutdown` closes from another thread.
        socket: TcpStream,
        framed: bool,
        engine: &'static str,
    },
}

impl Transport {
    pub fn open(endpoint: &Endpoint, timeout: Duration) -> Result<Self> {
        match &endpoint.kind {
            Kind::Http { url } => Ok(Transport::Http {
                agent: endpoint::agent(endpoint.trust_server_certificate),
                url: url.clone(),
                authorization: endpoint.basic()?,
                engine: endpoint.engine,
            }),
            Kind::Binary { sasl } => open_socket(endpoint, *sasl, Instant::now() + timeout),
        }
    }

    /// Send one call and read its reply, both within `timeout`.
    pub fn call(&mut self, request: &[u8], timeout: Duration) -> Result<Message> {
        match self {
            Transport::Http {
                agent,
                url,
                authorization,
                engine,
            } => {
                let response = agent
                    .post(url.as_str())
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Content-Type", "application/x-thrift")
                    .header("Accept", "application/x-thrift")
                    .header("Authorization", authorization.as_str())
                    .send(request);
                let mut response = response.map_err(|e| match e {
                    ureq::Error::Timeout(_) => "request timed out".to_string(),
                    other => format!("cannot reach {engine}: {other}"),
                })?;
                let status = response.status().as_u16();
                if !(200..300).contains(&status) {
                    let text = response.body_mut().read_to_string().unwrap_or_default();
                    let text: String = text.trim().chars().take(300).collect();
                    let hint = if status == 401 {
                        " (check `user` and the password variable)"
                    } else {
                        ""
                    };
                    return Err(format!("[{engine} http_{status}] HTTP {status} {text}{hint}")
                        .trim_end()
                        .to_string());
                }
                let mut body = response.body_mut().with_config().limit(MAX_REPLY).reader();
                thrift::decode(&mut body, MAX_REPLY)
            }
            Transport::Binary {
                stream, framed, engine, ..
            } => {
                stream.socket().deadline = Instant::now() + timeout;
                let broken = |e: io::Error| match e.kind() {
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "request timed out".to_string(),
                    _ => format!("connection to {engine} lost: {e}"),
                };
                if *framed {
                    let mut frame = (request.len() as u32).to_be_bytes().to_vec();
                    frame.extend_from_slice(request);
                    stream.write_all(&frame).map_err(broken)?;
                    stream.flush().map_err(broken)?;
                    let mut length = [0u8; 4];
                    stream.read_exact(&mut length).map_err(broken)?;
                    let length = u32::from_be_bytes(length) as u64;
                    if length > MAX_REPLY {
                        return Err(format!("{engine} sent a reply larger than gridpnt reads"));
                    }
                    let mut frame = stream.take(length);
                    thrift::decode(&mut frame, length)
                } else {
                    stream.write_all(request).map_err(broken)?;
                    stream.flush().map_err(broken)?;
                    thrift::decode(stream, MAX_REPLY)
                }
            }
        }
    }

    /// Close the socket so a call blocked on it returns at once.
    pub fn shutdown(&self) {
        if let Transport::Binary { socket, .. } = self {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

fn open_socket(endpoint: &Endpoint, sasl: bool, deadline: Instant) -> Result<Transport> {
    let engine = endpoint.engine;
    let broken = |e: io::Error| format!("cannot connect to {engine} at {}:{}: {e}", endpoint.host, endpoint.port);
    let addrs = (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()
        .map_err(broken)?;
    let mut last = None;
    let mut socket = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, time_left(deadline).map_err(broken)?) {
            Ok(s) => {
                socket = Some(s);
                break;
            }
            Err(e) => last = Some(e),
        }
    }
    let socket =
        socket.ok_or_else(|| broken(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address"))))?;
    socket.set_nodelay(true).map_err(broken)?;
    let timed = TimedSocket {
        socket: socket.try_clone().map_err(broken)?,
        deadline,
    };
    let stream = if endpoint.tls {
        Stream::Tls(Box::new(tls(endpoint, timed)?))
    } else {
        Stream::Plain(timed)
    };
    let mut transport = Transport::Binary {
        stream,
        socket,
        framed: sasl,
        engine,
    };
    if sasl && let Transport::Binary { stream, .. } = &mut transport {
        login(stream, endpoint).map_err(|e| {
            if !endpoint.tls && e.contains("lost") {
                format!("{e} (if the server needs TLS, set `sslmode = require`; if it needs no SASL, `sasl = off`)")
            } else {
                e
            }
        })?;
    }
    Ok(transport)
}

/// SASL PLAIN, as Thrift's TSaslClientTransport does it: the mechanism, then
/// the user and password, then the server's verdict.
fn login(stream: &mut Stream, endpoint: &Endpoint) -> Result<()> {
    let engine = endpoint.engine;
    let broken = |e: io::Error| format!("connection to {engine} lost during login: {e}");
    let message = |status: u8, payload: &[u8]| {
        let mut out = vec![status];
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(payload);
        out
    };
    let mut credentials = vec![0];
    credentials.extend_from_slice(endpoint.user.as_bytes());
    credentials.push(0);
    credentials.extend_from_slice(endpoint.password.as_bytes());
    let mut hello = message(START, b"PLAIN");
    hello.extend(message(COMPLETE, &credentials));
    stream.write_all(&hello).map_err(broken)?;
    stream.flush().map_err(broken)?;
    loop {
        let mut head = [0u8; 5];
        stream.read_exact(&mut head).map_err(broken)?;
        let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as u64;
        if length > 64 * 1024 {
            return Err(format!("{engine} sent an oversized login reply"));
        }
        let mut payload = Vec::new();
        (&mut *stream).take(length).read_to_end(&mut payload).map_err(broken)?;
        match head[0] {
            COMPLETE => return Ok(()),
            OK => continue,
            BAD | ERROR => {
                let reason: String = String::from_utf8_lossy(&payload).chars().take(300).collect();
                return Err(format!(
                    "[{engine} auth] login failed: {reason} (check `user` and the password variable)"
                ));
            }
            other => return Err(format!("{engine} sent an unknown login status {other}")),
        }
    }
}

fn time_left(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

/// A socket whose every read and write ends by `deadline`.
pub struct TimedSocket {
    socket: TcpStream,
    deadline: Instant,
}

impl Read for TimedSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(time_left(self.deadline)?))?;
        self.socket.read(buf)
    }
}

impl Write for TimedSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(time_left(self.deadline)?))?;
        self.socket.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

pub enum Stream {
    Plain(TimedSocket),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TimedSocket>>),
}

impl Stream {
    fn socket(&mut self) -> &mut TimedSocket {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => &mut s.sock,
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

fn tls(
    endpoint: &Endpoint,
    mut socket: TimedSocket,
) -> Result<rustls::StreamOwned<rustls::ClientConnection, TimedSocket>> {
    let engine = endpoint.engine;
    let setup = |e: &dyn std::fmt::Display| format!("{engine} TLS setup failed: {e}");
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let base = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| setup(&e))?;
    let config = if endpoint.trust_server_certificate {
        base.dangerous()
            .with_custom_certificate_verifier(Arc::new(TrustAnyServerCert))
            .with_no_client_auth()
    } else {
        base.with_platform_verifier()
            .map_err(|e| setup(&e))?
            .with_no_client_auth()
    };
    let server_name = ServerName::try_from(endpoint.host.clone()).map_err(|e| setup(&e))?;
    let mut conn = rustls::ClientConnection::new(Arc::new(config), server_name).map_err(|e| setup(&e))?;
    // Finish the handshake now, so a bad certificate fails before any password is sent.
    while conn.is_handshaking() {
        conn.complete_io(&mut socket).map_err(|e| {
            format!(
                "{engine} TLS handshake failed: {e} (for a self-signed test server set `trust_server_certificate = on`)"
            )
        })?;
    }
    Ok(rustls::StreamOwned::new(conn, socket))
}
