//! A blocking client for the CQL native protocol, version 4, over TCP or
//! TLS. (DB-020, D-032)
//!
//! Version 4 is spoken by every Cassandra since 2.2 and by every ScyllaDB.
//! Version 5 adds checksummed framing, which a client sending one request at
//! a time does not need.
//!
//! The protocol has no cancel message. Cancel shuts the socket down instead,
//! which ends the read in progress at once; the next request reconnects. A
//! deadline is a read timeout on the socket.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::frame::{self, Reader};
use super::sigv4;
use super::types::CqlType;
use crate::backend::cloud_auth::AwsCredentials;
use crate::backend::tls;
use crate::config::TlsTrust;

const REQUEST_VERSION: u8 = 0x04;
const RESPONSE_VERSION: u8 = 0x84;
/// Larger replies are refused; with paging a reply is one page.
const MAX_BODY: usize = 256 * 1024 * 1024;

const ERROR: u8 = 0x00;
const STARTUP: u8 = 0x01;
const READY: u8 = 0x02;
const AUTHENTICATE: u8 = 0x03;
const QUERY: u8 = 0x07;
const RESULT: u8 = 0x08;
const AUTH_CHALLENGE: u8 = 0x0E;
const AUTH_RESPONSE: u8 = 0x0F;
const AUTH_SUCCESS: u8 = 0x10;

/// One replica in the local data centre answers each read.
const LOCAL_ONE: u16 = 0x000A;

/// Where and how to connect. Holds the password only in memory.
pub(super) struct Target {
    /// `Cassandra` or `ScyllaDB`, for messages.
    pub name: &'static str,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub trust_server_certificate: bool,
    /// A CA file and server name beyond the OS trust store. (DB-039)
    pub trust: TlsTrust,
    pub user: String,
    pub password: Option<String>,
    /// The environment variable that holds the password, for messages.
    pub password_var: String,
    pub keyspace: Option<String>,
    /// Amazon Keyspaces' SigV4 login, in place of a password. (DB-041)
    pub aws: Option<AwsLogin>,
}

/// The AWS credentials and region a Keyspaces login signs with.
pub(super) struct AwsLogin {
    pub creds: AwsCredentials,
    pub region: String,
}

/// Why a request failed.
#[derive(Debug)]
pub(super) enum Failure {
    /// The server answered with an error; the connection still works.
    Server(String),
    /// The connection cannot be used again (I/O error, timeout, cancel).
    Broken(String),
}

impl Failure {
    pub fn message(self) -> String {
        match self {
            Failure::Server(m) | Failure::Broken(m) => m,
        }
    }
}

type Outcome<T> = std::result::Result<T, Failure>;

enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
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

/// One page of rows, with the state that asks for the next page.
pub(super) struct Page {
    pub columns: Vec<(String, CqlType)>,
    pub rows: Vec<Vec<Option<Vec<u8>>>>,
    pub paging_state: Option<Vec<u8>>,
}

pub(super) struct Connection {
    stream: Stream,
    /// The same socket, for timeouts and for cancel to shut down.
    socket: TcpStream,
    name: &'static str,
}

impl Connection {
    /// Connect, start the protocol, log in if the server asks, and select
    /// the configured keyspace.
    pub fn open(target: &Target, deadline: Instant) -> Outcome<Self> {
        let broken = |e: io::Error| Failure::Broken(format!("cannot connect to {}: {e}", target.name));
        let addrs = (target.host.as_str(), target.port).to_socket_addrs().map_err(broken)?;
        let mut last = None;
        let mut socket = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, remaining(deadline)?) {
                Ok(s) => {
                    socket = Some(s);
                    break;
                }
                Err(e) => last = Some(e),
            }
        }
        let socket = socket.ok_or_else(|| {
            broken(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address for host")))
        })?;
        socket.set_nodelay(true).map_err(broken)?;
        let stream = if target.tls {
            Stream::Tls(Box::new(tls(target, socket.try_clone().map_err(broken)?, deadline)?))
        } else {
            Stream::Plain(socket.try_clone().map_err(broken)?)
        };
        let mut connection = Connection {
            stream,
            socket,
            name: target.name,
        };
        connection.start(target, deadline).map_err(|failure| match failure {
            // A server that wants TLS just drops a plain-text greeting.
            Failure::Broken(message) if !target.tls && message.starts_with("connection lost") => Failure::Broken(
                format!("{message} (if {} requires TLS, set `sslmode = require`)", target.name),
            ),
            other => other,
        })?;
        Ok(connection)
    }

    /// A handle on the socket, which cancel shuts down from another thread.
    pub fn socket(&self) -> io::Result<TcpStream> {
        self.socket.try_clone()
    }

    fn start(&mut self, target: &Target, deadline: Instant) -> Outcome<()> {
        let mut body = Vec::new();
        frame::put_string_map(&mut body, &[("CQL_VERSION", "3.0.0")]).map_err(Failure::Broken)?;
        let (opcode, reply) = self.request(STARTUP, &body, deadline)?;
        match opcode {
            READY => {}
            AUTHENTICATE if target.aws.is_some() => {
                self.sigv4_login(target.aws.as_ref().expect("checked above"), deadline)?;
            }
            AUTHENTICATE => {
                let password = target.password.as_deref().ok_or_else(|| {
                    Failure::Broken(format!(
                        "{} asks for a password: set {}",
                        target.name, target.password_var
                    ))
                })?;
                // SASL PLAIN: an empty authorization id, the user and the password.
                let mut token = vec![0];
                token.extend_from_slice(target.user.as_bytes());
                token.push(0);
                token.extend_from_slice(password.as_bytes());
                let mut body = Vec::new();
                frame::put_bytes(&mut body, &token).map_err(Failure::Broken)?;
                let (opcode, _) = self.request(AUTH_RESPONSE, &body, deadline)?;
                if opcode != AUTH_SUCCESS {
                    return Err(Failure::Broken(format!(
                        "{} asked for more than a password, which gridpnt does not support",
                        target.name
                    )));
                }
            }
            other => return Err(self.unexpected(other, &reply)),
        }
        if let Some(keyspace) = &target.keyspace {
            self.query(&format!("USE {}", quote(keyspace)), 1, None, deadline)?;
        }
        Ok(())
    }

    /// Keyspaces' SigV4 exchange: ask for a nonce, then answer it signed.
    fn sigv4_login(&mut self, aws: &AwsLogin, deadline: Instant) -> Outcome<()> {
        let mut body = Vec::new();
        frame::put_bytes(&mut body, sigv4::INITIAL_RESPONSE).map_err(Failure::Broken)?;
        let (opcode, reply) = self.request(AUTH_RESPONSE, &body, deadline)?;
        if opcode != AUTH_CHALLENGE {
            return Err(Failure::Broken(format!(
                "{} did not answer a SigV4 login with a nonce",
                self.name
            )));
        }
        let challenge = Reader::new(&reply)
            .bytes()
            .map_err(Failure::Broken)?
            .unwrap_or_default();
        let nonce = sigv4::nonce(challenge).map_err(Failure::Broken)?;
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Failure::Broken("the system clock is before 1970".into()))?
            .as_millis() as u64;
        let answer = sigv4::response(&aws.creds, &aws.region, nonce, millis);
        let mut body = Vec::new();
        frame::put_bytes(&mut body, answer.as_bytes()).map_err(Failure::Broken)?;
        let (opcode, _) = self.request(AUTH_RESPONSE, &body, deadline)?;
        if opcode != AUTH_SUCCESS {
            return Err(Failure::Broken(format!("{} did not accept the SigV4 login", self.name)));
        }
        Ok(())
    }

    /// Run `cql` and return one page of at most `page_size` rows.
    pub fn query(
        &mut self,
        cql: &str,
        page_size: i32,
        paging_state: Option<&[u8]>,
        deadline: Instant,
    ) -> Outcome<Page> {
        let mut body = Vec::new();
        frame::put_long_string(&mut body, cql).map_err(Failure::Server)?;
        frame::put_short(&mut body, LOCAL_ONE);
        let mut flags = 0x04; // page size follows
        if paging_state.is_some() {
            flags |= 0x08;
        }
        body.push(flags);
        frame::put_int(&mut body, page_size);
        if let Some(state) = paging_state {
            frame::put_bytes(&mut body, state).map_err(Failure::Server)?;
        }
        let (opcode, reply) = self.request(QUERY, &body, deadline)?;
        if opcode != RESULT {
            return Err(self.unexpected(opcode, &reply));
        }
        result(&reply).map_err(Failure::Broken)
    }

    /// Send one request and read its reply. A server error is `Server`;
    /// anything that leaves the stream in doubt is `Broken`.
    fn request(&mut self, opcode: u8, body: &[u8], deadline: Instant) -> Outcome<(u8, Vec<u8>)> {
        let mut frame = vec![REQUEST_VERSION, 0, 0, 0, opcode];
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(body);
        let wait = remaining(deadline)?;
        self.socket.set_write_timeout(Some(wait)).map_err(io_failure)?;
        self.socket.set_read_timeout(Some(wait)).map_err(io_failure)?;
        self.stream.write_all(&frame).map_err(io_failure)?;
        self.stream.flush().map_err(io_failure)?;

        let mut header = [0u8; 9];
        self.stream.read_exact(&mut header).map_err(io_failure)?;
        if header[0] != RESPONSE_VERSION {
            return Err(Failure::Broken(format!(
                "{} answered with protocol version {} (gridpnt speaks version 4: Cassandra 2.2 or newer, any ScyllaDB)",
                self.name,
                header[0] & 0x7f
            )));
        }
        let (flags, opcode) = (header[1], header[4]);
        let length = u32::from_be_bytes(header[5..9].try_into().unwrap()) as usize;
        if length > MAX_BODY {
            return Err(Failure::Broken(format!("{} sent a reply too large to read", self.name)));
        }
        let mut reply = vec![0u8; length];
        self.stream.read_exact(&mut reply).map_err(io_failure)?;
        if flags & 0x01 != 0 {
            return Err(Failure::Broken(
                "the server compressed a reply gridpnt did not ask to compress".into(),
            ));
        }
        let start = skip_preamble(&reply, flags).map_err(Failure::Broken)?;
        let reply = reply.split_off(start);
        if opcode == ERROR {
            return Err(Failure::Server(error(&reply)));
        }
        Ok((opcode, reply))
    }

    fn unexpected(&self, opcode: u8, _reply: &[u8]) -> Failure {
        Failure::Broken(format!("{} sent unexpected message 0x{opcode:02x}", self.name))
    }
}

fn remaining(deadline: Instant) -> Outcome<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| Failure::Broken("timed out".into()))
}

fn io_failure(e: io::Error) -> Failure {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Failure::Broken("timed out".into()),
        _ => Failure::Broken(format!("connection lost: {e}")),
    }
}

/// Where the real body starts: after a tracing id, warnings and a custom
/// payload, when the flags say they are there.
fn skip_preamble(body: &[u8], flags: u8) -> crate::backend::Result<usize> {
    let mut r = Reader::new(body);
    if flags & 0x02 != 0 {
        r.take(16)?;
    }
    if flags & 0x08 != 0 {
        r.string_list()?;
    }
    if flags & 0x04 != 0 {
        r.skip_bytes_map()?;
    }
    Ok(r.position())
}

/// `[Cassandra 2200] message` with the error code in hex, as the protocol
/// documents them, for ScyllaDB too. Privacy mode reads only the code.
fn error(body: &[u8]) -> String {
    let mut r = Reader::new(body);
    let code = r.int().unwrap_or(0);
    let message = r.string().unwrap_or_else(|_| "no details given".into());
    format!("[Cassandra {code:04X}] {message}")
}

/// Parse a RESULT body. Only rows matter; other kinds are an empty result.
fn result(body: &[u8]) -> crate::backend::Result<Page> {
    let mut r = Reader::new(body);
    let kind = r.int()?;
    if kind != 2 {
        return Ok(Page {
            columns: Vec::new(),
            rows: Vec::new(),
            paging_state: None,
        });
    }
    let flags = r.int()?;
    let count = usize::try_from(r.int()?).map_err(|_| "negative CQL column count")?;
    let paging_state = if flags & 0x0002 != 0 {
        r.bytes()?.map(<[u8]>::to_vec)
    } else {
        None
    };
    let mut columns = Vec::with_capacity(count.min(4096));
    if flags & 0x0004 == 0 {
        let global = flags & 0x0001 != 0;
        if global {
            r.string()?;
            r.string()?;
        }
        for _ in 0..count {
            if !global {
                r.string()?;
                r.string()?;
            }
            let name = r.string()?;
            columns.push((name, CqlType::read(&mut r)?));
        }
    }
    let row_count = usize::try_from(r.int()?).map_err(|_| "negative CQL row count")?;
    let mut rows = Vec::with_capacity(row_count.min(65_536));
    for _ in 0..row_count {
        let mut row = Vec::with_capacity(count.min(4096));
        for _ in 0..count {
            row.push(r.bytes()?.map(<[u8]>::to_vec));
        }
        rows.push(row);
    }
    Ok(Page {
        columns,
        rows,
        paging_state,
    })
}

/// `"name"`, the only way to spell any CQL identifier exactly.
pub(super) fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn tls(
    target: &Target,
    mut socket: TcpStream,
    deadline: Instant,
) -> Outcome<rustls::StreamOwned<rustls::ClientConnection, TcpStream>> {
    let setup = |e: &dyn std::fmt::Display| Failure::Broken(format!("{} TLS setup failed: {e}", target.name));
    let config = tls::verifier(target.trust_server_certificate, &target.trust)
        .map_err(|e| setup(&e))?
        .with_no_client_auth();
    let server_name = tls::server_name(&target.host, &target.trust).map_err(|e| setup(&e))?;
    let mut conn = rustls::ClientConnection::new(Arc::new(config), server_name).map_err(|e| setup(&e))?;
    let wait = remaining(deadline)?;
    socket.set_read_timeout(Some(wait)).map_err(io_failure)?;
    socket.set_write_timeout(Some(wait)).map_err(io_failure)?;
    // Finish the handshake now, so a bad certificate fails before any password is sent.
    while conn.is_handshaking() {
        conn.complete_io(&mut socket).map_err(|e| {
            Failure::Broken(format!(
                "{} TLS handshake failed: {e} (for a self-signed test server set `trust_server_certificate = on`)",
                target.name
            ))
        })?;
    }
    Ok(rustls::StreamOwned::new(conn, socket))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_parse_with_and_without_paging_state() {
        let mut body = Vec::new();
        body.extend_from_slice(&2i32.to_be_bytes()); // rows
        body.extend_from_slice(&(0x0001 | 0x0002i32).to_be_bytes()); // global spec + more pages
        body.extend_from_slice(&1i32.to_be_bytes()); // one column
        body.extend_from_slice(&[0, 0, 0, 2, 0xab, 0xcd]); // paging state
        for name in ["ks", "t", "id"] {
            frame::put_string(&mut body, name).unwrap();
        }
        body.extend_from_slice(&0x0009u16.to_be_bytes()); // int
        body.extend_from_slice(&2i32.to_be_bytes());
        body.extend_from_slice(&[0, 0, 0, 4, 0, 0, 0, 7]);
        body.extend_from_slice(&(-1i32).to_be_bytes()); // null
        let page = result(&body).unwrap();
        assert_eq!(page.columns, [("id".to_string(), CqlType::Int)]);
        assert_eq!(page.rows, [vec![Some(vec![0, 0, 0, 7])], vec![None]]);
        assert_eq!(page.paging_state, Some(vec![0xab, 0xcd]));
        assert!(result(&body[..body.len() - 2]).is_err());
    }

    #[test]
    fn errors_and_preambles() {
        let mut body = 0x2200i32.to_be_bytes().to_vec();
        frame::put_string(&mut body, "Undefined column name x").unwrap();
        assert_eq!(error(&body), "[Cassandra 2200] Undefined column name x");
        let mut warned = Vec::new();
        frame::put_short(&mut warned, 1);
        frame::put_string(&mut warned, "Read 1000 live rows and 5000 tombstones").unwrap();
        warned.extend_from_slice(&[1, 2, 3]);
        assert_eq!(skip_preamble(&warned, 0x08).unwrap(), warned.len() - 3);
        assert_eq!(quote("we\"ird"), "\"we\"\"ird\"");
    }
}
