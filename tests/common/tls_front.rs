//! A TLS front for the plain loopback mocks: it takes a client's TLS
//! session, speaking the protocol's own way into TLS first, and relays the
//! decrypted bytes to a plain mock behind it. (DB-039)
//!
//! Its certificate is the test CA's leaf for `db.internal.test` only
//! (`src/backend/tls/testdata`), so a client gets through only when it
//! trusts that CA file and asks for that name while connecting to
//! 127.0.0.1: exactly what `ssl_ca` and `tls_server_name` are for.

#![allow(dead_code)]

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

/// The only name the front's certificate carries.
pub const SERVER_NAME: &str = "db.internal.test";

/// The PEM file of the CA that signed the front's certificate.
pub fn ca_file() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/backend/tls/testdata/ca.pem")
}

/// How a protocol gets from plain TCP into TLS.
#[derive(Clone, Copy)]
pub enum Preamble {
    /// TLS from the first byte: Redis, MongoDB, CQL.
    None,
    /// An 8-byte SSLRequest answered with `S`.
    Postgres,
    /// The server's handshake (with CLIENT_SSL added), then the client's
    /// SSLRequest packet.
    Mysql,
    /// PRELOGIN answered with encryption on, then the TLS handshake carried
    /// inside PRELOGIN packets, then raw TLS.
    Mssql,
}

pub struct TlsFront {
    pub port: u16,
    /// The TCP connections clients opened to the front.
    accepted: Arc<AtomicUsize>,
    /// The bytes clients sent once their TLS session was up, all of which
    /// went on to the mock.
    relayed: Arc<AtomicUsize>,
}

impl TlsFront {
    /// Listen on a loopback port, relaying each client to `backend_port`.
    pub fn start(backend_port: u16, preamble: Preamble) -> Self {
        let config = Arc::new(server_config());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let relayed = Arc::new(AtomicUsize::new(0));
        let (counted, sent) = (Arc::clone(&accepted), Arc::clone(&relayed));
        thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { break };
                counted.fetch_add(1, Ordering::SeqCst);
                let config = Arc::clone(&config);
                let sent = Arc::clone(&sent);
                thread::spawn(move || {
                    let _ = serve(client, backend_port, preamble, config, &sent);
                });
            }
        });
        TlsFront {
            port,
            accepted,
            relayed,
        }
    }

    /// How many connections clients opened.
    pub fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    /// How many bytes reached the mock after a TLS handshake.
    pub fn relayed(&self) -> usize {
        self.relayed.load(Ordering::SeqCst)
    }
}

fn server_config() -> ServerConfig {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/backend/tls/testdata");
    let cert = CertificateDer::from(std::fs::read(dir.join("leaf.der")).unwrap());
    let key = PrivatePkcs8KeyDer::from(std::fs::read(dir.join("leaf-key.der")).unwrap());
    let mut config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key.into())
        .unwrap();
    // No session tickets after the handshake: inside SQL Server's PRELOGIN
    // wrapping they would arrive as stray records.
    config.send_tls13_tickets = 0;
    config
}

fn serve(
    mut client: TcpStream,
    backend_port: u16,
    preamble: Preamble,
    config: Arc<ServerConfig>,
    relayed: &AtomicUsize,
) -> io::Result<()> {
    client.set_nonblocking(false)?;
    client.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut backend = TcpStream::connect(("127.0.0.1", backend_port))?;
    let mut conn = ServerConnection::new(config).map_err(io::Error::other)?;
    match preamble {
        Preamble::None => {}
        Preamble::Postgres => {
            let mut request = [0u8; 8];
            client.read_exact(&mut request)?;
            if request[4..8] != 80_877_103u32.to_be_bytes() {
                return Ok(());
            }
            client.write_all(b"S")?;
        }
        Preamble::Mysql => {
            let (seq, mut handshake) = read_mysql_packet(&mut backend)?;
            // CLIENT_SSL sits in the lower capability bytes, after the
            // version string, connection id, scramble part 1 and filler.
            let nul = handshake[1..].iter().position(|&b| b == 0).unwrap() + 1;
            let caps = nul + 1 + 4 + 8 + 1;
            handshake[caps + 1] |= 0x08; // 0x0800 CLIENT_SSL
            write_mysql_packet(&mut client, seq, &handshake)?;
            read_mysql_packet(&mut client)?; // SSLRequest
        }
        Preamble::Mssql => {
            let (kind, request) = read_tds(&mut client)?;
            write_tds(&mut backend, kind, &request)?;
            let (kind, mut reply) = read_tds(&mut backend)?;
            set_prelogin_encryption(&mut reply, 0x01); // ENCRYPT_ON
            write_tds(&mut client, kind, &reply)?;
            let mut bridge = PreloginBridge {
                tcp: &mut client,
                rx: Vec::new(),
                rx_pos: 0,
                tx: Vec::new(),
            };
            while conn.is_handshaking() {
                conn.complete_io(&mut bridge)?;
            }
            bridge.flush()?;
        }
    }
    while conn.is_handshaking() {
        conn.complete_io(&mut client)?;
    }
    relay(StreamOwned::new(conn, client), backend, relayed);
    Ok(())
}

/// Copy bytes both ways until either side closes. Short read timeouts let
/// one thread serve both directions, so the TLS session needs no lock.
fn relay(mut tls: StreamOwned<ServerConnection, TcpStream>, mut plain: TcpStream, relayed: &AtomicUsize) {
    let tick = Some(Duration::from_millis(5));
    if tls.sock.set_read_timeout(tick).is_err() || plain.set_read_timeout(tick).is_err() {
        return;
    }
    let quiet = |e: &io::Error| matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match tls.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                relayed.fetch_add(n, Ordering::SeqCst);
                if plain.write_all(&buf[..n]).is_err() {
                    return;
                }
            }
            Err(e) if quiet(&e) => {}
            Err(_) => return,
        }
        match plain.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                if tls.write_all(&buf[..n]).and_then(|()| tls.flush()).is_err() {
                    return;
                }
            }
            Err(e) if quiet(&e) => {}
            Err(_) => return,
        }
    }
}

fn read_mysql_packet(s: &mut TcpStream) -> io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; 4];
    s.read_exact(&mut header)?;
    let len = u32::from_le_bytes([header[0], header[1], header[2], 0]) as usize;
    let mut payload = vec![0u8; len];
    s.read_exact(&mut payload)?;
    Ok((header[3], payload))
}

fn write_mysql_packet(s: &mut TcpStream, seq: u8, payload: &[u8]) -> io::Result<()> {
    let len = (payload.len() as u32).to_le_bytes();
    s.write_all(&[len[0], len[1], len[2], seq])?;
    s.write_all(payload)
}

/// One whole TDS message: its packet type and joined payload.
fn read_tds(s: &mut TcpStream) -> io::Result<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    loop {
        let mut header = [0u8; 8];
        s.read_exact(&mut header)?;
        let total = u16::from_be_bytes([header[2], header[3]]) as usize;
        let start = out.len();
        out.resize(start + total.saturating_sub(8), 0);
        s.read_exact(&mut out[start..])?;
        if header[1] & 0x01 != 0 {
            return Ok((header[0], out));
        }
    }
}

fn write_tds(s: &mut TcpStream, kind: u8, payload: &[u8]) -> io::Result<()> {
    let total = (payload.len() + 8) as u16;
    let mut packet = vec![kind, 0x01];
    packet.extend_from_slice(&total.to_be_bytes());
    packet.extend_from_slice(&[0, 0, 1, 0]);
    packet.extend_from_slice(payload);
    s.write_all(&packet)
}

/// Rewrite the ENCRYPTION option (token 0x01) of a PRELOGIN reply.
fn set_prelogin_encryption(reply: &mut [u8], value: u8) {
    let mut i = 0;
    while i + 5 <= reply.len() && reply[i] != 0xFF {
        if reply[i] == 0x01 {
            let offset = u16::from_be_bytes([reply[i + 1], reply[i + 2]]) as usize;
            reply[offset] = value;
            return;
        }
        i += 5;
    }
}

/// Carries TLS handshake records inside PRELOGIN (0x12) packets, as SQL
/// Server does before the session switches to raw TLS.
struct PreloginBridge<'a> {
    tcp: &'a mut TcpStream,
    rx: Vec<u8>,
    rx_pos: usize,
    tx: Vec<u8>,
}

impl Read for PreloginBridge<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.flush()?;
        if self.rx_pos >= self.rx.len() {
            self.rx = read_tds(self.tcp)?.1;
            self.rx_pos = 0;
        }
        let n = (self.rx.len() - self.rx_pos).min(buf.len());
        buf[..n].copy_from_slice(&self.rx[self.rx_pos..self.rx_pos + n]);
        self.rx_pos += n;
        Ok(n)
    }
}

impl Write for PreloginBridge<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.tx.is_empty() {
            write_tds(self.tcp, 0x12, &self.tx)?;
            self.tx.clear();
        }
        Ok(())
    }
}
