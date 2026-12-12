//! Blocking PostgreSQL wire protocol v3.0 client over TCP / rustls. (D-025)
//!
//! Uses Extended Query (`Parse` / `Bind` / `Describe` / `Execute` / `Sync`) so
//! PostgreSQL enforces single-statement execution (`SAFE-003`) and row caps
//! (`PERF-003`) on the server, wrapped in `BEGIN TRANSACTION READ ONLY`
//! (`SAFE-004`) with `CancelRequest` for server-side cancellation (`SAFE-005`).

use std::io::{self, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

use super::auth::{self, ScramClient};
use super::types;
use crate::backend::ResultSet;
use crate::backend::auth_ext::SecurityExchange;
use crate::backend::tls;
use crate::config::{SslMode, TlsTrust};

const PROTOCOL_VERSION_3: i32 = 196_608; // 3 << 16
const SSL_REQUEST_CODE: i32 = 80_877_103;
const CANCEL_REQUEST_CODE: i32 = 80_877_102;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

pub struct ConnectConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: Option<String>,
    pub sslmode: SslMode,
    pub sslcert: Option<PathBuf>,
    pub sslkey: Option<PathBuf>,
    pub trust_server_certificate: bool,
    pub tls: TlsTrust,
    pub spn: Option<String>,
}

#[derive(Clone)]
pub enum CancelAddr {
    Tcp(SocketAddr),
    #[cfg(unix)]
    Unix(PathBuf),
}

enum Transport {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
    #[cfg(unix)]
    Unix(UnixStream),
}

impl Transport {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Transport::Plain(s) => s.set_read_timeout(timeout),
            Transport::Tls(s) => s.sock.set_read_timeout(timeout),
            #[cfg(unix)]
            Transport::Unix(s) => s.set_read_timeout(timeout),
        }
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Transport::Plain(s) => s.set_write_timeout(timeout),
            Transport::Tls(s) => s.sock.set_write_timeout(timeout),
            #[cfg(unix)]
            Transport::Unix(s) => s.set_write_timeout(timeout),
        }
    }

    fn peer_leaf_cert_der(&self) -> Option<&[u8]> {
        match self {
            Transport::Tls(s) => s
                .conn
                .peer_certificates()
                .and_then(|certs| certs.first())
                .map(|c| c.as_ref()),
            _ => None,
        }
    }
}

impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(s) => s.read(buf),
            Transport::Tls(s) => s.read(buf),
            #[cfg(unix)]
            Transport::Unix(s) => s.read(buf),
        }
    }
}

impl Write for Transport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(s) => s.write(buf),
            Transport::Tls(s) => s.write(buf),
            #[cfg(unix)]
            Transport::Unix(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Transport::Plain(s) => s.flush(),
            Transport::Tls(s) => s.flush(),
            #[cfg(unix)]
            Transport::Unix(s) => s.flush(),
        }
    }
}

pub struct Client {
    stream: BufReader<Transport>,
    pub cancel_addr: CancelAddr,
    pub backend_pid: i32,
    pub backend_secret: i32,
    tx_status: u8,
}

impl Client {
    /// Whether the connection made runs over TLS, whatever was asked.
    pub fn encrypted(&self) -> bool {
        matches!(self.stream.get_ref(), Transport::Tls(_))
    }

    /// A client over a loopback socket that reaches no server, for tests.
    #[cfg(test)]
    pub(crate) fn unconnected() -> Self {
        let (stream, addr) = crate::backend::loopback_socket();
        Client {
            stream: BufReader::new(Transport::Plain(stream)),
            cancel_addr: CancelAddr::Tcp(addr),
            backend_pid: 0,
            backend_secret: 0,
            tx_status: b'I',
        }
    }

    pub fn connect(cfg: &ConnectConfig) -> Result<Self, String> {
        match Self::connect_once(cfg, true) {
            Ok(client) => Ok(client),
            Err(err) if is_rejected_startup_options(&err) => {
                // PgBouncer / Supavisor / managed poolers sometimes reject the
                // `options` startup parameter; reconnect without it while still
                // enforcing `BEGIN TRANSACTION READ ONLY` on every read query.
                Self::connect_once(cfg, false)
            }
            Err(err) => Err(err),
        }
    }

    fn connect_once(cfg: &ConnectConfig, send_readonly_option: bool) -> Result<Self, String> {
        let (transport, cancel_addr) = if cfg.host.starts_with('/') {
            connect_unix(&cfg.host, cfg.port)?
        } else {
            let tcp = connect_tcp(&cfg.host, cfg.port)?;
            let peer_addr = tcp
                .peer_addr()
                .map_err(|e| format!("cannot determine PostgreSQL peer address: {e}"))?;
            let _ = tcp.set_read_timeout(Some(CONNECT_TIMEOUT));
            let _ = tcp.set_write_timeout(Some(CONNECT_TIMEOUT));
            let transport = negotiate_tls(tcp, cfg)?;
            (transport, CancelAddr::Tcp(peer_addr))
        };

        let mut client = Client {
            stream: BufReader::new(transport),
            cancel_addr,
            backend_pid: 0,
            backend_secret: 0,
            tx_status: b'I',
        };

        client.startup(cfg, send_readonly_option)?;
        let _ = client.stream.get_ref().set_read_timeout(None);
        let _ = client.stream.get_ref().set_write_timeout(Some(Duration::from_secs(30)));
        Ok(client)
    }

    fn startup(&mut self, cfg: &ConnectConfig, send_readonly_option: bool) -> Result<(), String> {
        let mut body = Vec::new();
        body.extend_from_slice(&PROTOCOL_VERSION_3.to_be_bytes());
        write_cstr(&mut body, "user");
        write_cstr(&mut body, &cfg.user);
        write_cstr(&mut body, "database");
        write_cstr(&mut body, &cfg.database);
        write_cstr(&mut body, "application_name");
        write_cstr(&mut body, "gridpnt");
        // Engine-level read-only default for the entire session. (SAFE-004)
        if send_readonly_option {
            write_cstr(&mut body, "options");
            write_cstr(&mut body, "-c default_transaction_read_only=on");
        }
        body.push(0);

        let mut frame = Vec::with_capacity(4 + body.len());
        frame.extend_from_slice(&((4 + body.len()) as i32).to_be_bytes());
        frame.extend_from_slice(&body);
        self.write_all_flush(&frame)?;

        let mut scram: Option<ScramClient> = None;
        let mut sspi: Option<SecurityExchange> = None;

        loop {
            let (tag, payload) = self.read_message()?;
            match tag {
                b'R' => self.handle_auth(cfg, &payload, &mut scram, &mut sspi)?,
                b'K' if payload.len() >= 8 => {
                    self.backend_pid = i32::from_be_bytes(payload[0..4].try_into().unwrap());
                    self.backend_secret = i32::from_be_bytes(payload[4..8].try_into().unwrap());
                }
                b'S' | b'N' => {} // ParameterStatus / NoticeResponse
                b'Z' => {
                    self.tx_status = payload.first().copied().unwrap_or(b'I');
                    return Ok(());
                }
                b'E' => return Err(format_error_response(&payload)),
                _ => {}
            }
        }
    }

    fn handle_auth(
        &mut self,
        cfg: &ConnectConfig,
        payload: &[u8],
        scram: &mut Option<ScramClient>,
        sspi: &mut Option<SecurityExchange>,
    ) -> Result<(), String> {
        if payload.len() < 4 {
            return Err("malformed PostgreSQL authentication message".into());
        }
        let code = i32::from_be_bytes(payload[0..4].try_into().unwrap());
        let rest = &payload[4..];
        match code {
            0 => Ok(()), // AuthenticationOk
            3 => {
                // AuthenticationCleartextPassword
                let plain = matches!(self.stream.get_ref(), Transport::Plain(_));
                if !cleartext_allowed(plain, &cfg.host) {
                    return Err(format!(
                        "refused to send a password in clear text to {} over unencrypted TCP; use TLS (`sslmode = require`)",
                        cfg.host
                    ));
                }
                let pw = require_password(cfg)?;
                let mut body = Vec::with_capacity(pw.len() + 1);
                write_cstr(&mut body, pw);
                self.send_tagged(b'p', &body)
            }
            5 => {
                // AuthenticationMD5Password
                if rest.len() < 4 {
                    return Err("malformed MD5 salt from PostgreSQL".into());
                }
                let salt: [u8; 4] = rest[0..4].try_into().unwrap();
                let pw = require_password(cfg)?;
                let hashed = auth::md5_password(&cfg.user, pw, salt);
                let mut body = Vec::with_capacity(hashed.len() + 1);
                write_cstr(&mut body, &hashed);
                self.send_tagged(b'p', &body)
            }
            7 | 9 => {
                // AuthenticationGSS (7) / AuthenticationSSPI (9)
                let spn = cfg.spn.clone().unwrap_or_else(|| format!("postgres/{}", cfg.host));
                let (exchange, initial) = SecurityExchange::windows_integrated(&spn, None)?;
                *sspi = Some(exchange);
                self.send_tagged(b'p', &initial)
            }
            8 => {
                // AuthenticationGSSContinue
                let exchange = sspi.as_mut().ok_or("unexpected PostgreSQL GSS/SSPI continue")?;
                if let Some(reply) = exchange.step(rest)?
                    && !reply.is_empty()
                {
                    self.send_tagged(b'p', &reply)?;
                }
                Ok(())
            }
            10 => {
                // AuthenticationSASL
                let mechanisms: Vec<&str> = rest
                    .split(|&b| b == 0)
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| std::str::from_utf8(s).ok())
                    .collect();
                let _ = require_password(cfg)?;
                let leaf_cert = self.stream.get_ref().peer_leaf_cert_der().map(<[u8]>::to_vec);
                let (mechanism, channel_binding) = if mechanisms.contains(&"SCRAM-SHA-256-PLUS")
                    && let Some(cert_der) = leaf_cert
                {
                    ("SCRAM-SHA-256-PLUS", Some(auth::tls_server_endpoint_binding(&cert_der)))
                } else if mechanisms.contains(&"SCRAM-SHA-256") {
                    ("SCRAM-SHA-256", None)
                } else {
                    return Err(format!(
                        "unsupported PostgreSQL SASL mechanism(s): {}",
                        mechanisms.join(", ")
                    ));
                };
                let client = ScramClient::new(channel_binding)?;
                let first = client.client_first_message();
                let mut body = Vec::new();
                write_cstr(&mut body, mechanism);
                body.extend_from_slice(&(first.len() as i32).to_be_bytes());
                body.extend_from_slice(first.as_bytes());
                *scram = Some(client);
                self.send_tagged(b'p', &body)
            }
            11 => {
                // AuthenticationSASLContinue
                let pw = require_password(cfg)?;
                let server_first = std::str::from_utf8(rest).map_err(|_| "invalid UTF-8 in SCRAM server-first")?;
                let client = scram.as_mut().ok_or("unexpected SCRAM continue")?;
                let final_msg = client.client_final_message(pw, server_first)?;
                self.send_tagged(b'p', final_msg.as_bytes())
            }
            12 => {
                // AuthenticationSASLFinal
                let server_final = std::str::from_utf8(rest).map_err(|_| "invalid UTF-8 in SCRAM server-final")?;
                let client = scram.as_ref().ok_or("unexpected SCRAM final")?;
                client.verify_server_final(server_final)
            }
            other => Err(format!("unsupported PostgreSQL authentication method ({other})")),
        }
    }

    /// Execute one read-only SQL statement inside `BEGIN TRANSACTION READ ONLY`
    /// with a server-side `statement_timeout`, using Extended Query so
    /// PostgreSQL enforces single-statement execution and server-side row caps.
    pub fn query(
        &mut self,
        sql: &str,
        params: &[&str],
        row_cap: usize,
        timeout: Duration,
        cancel_requested: &AtomicBool,
    ) -> Result<ResultSet, String> {
        self.run_in_tx(sql, params, row_cap, timeout, cancel_requested, false)
    }

    /// Execute one human-confirmed write/DDL statement inside `BEGIN TRANSACTION
    /// READ WRITE` (overriding session-level `default_transaction_read_only = on`)
    /// using Extended Query for single-statement enforcement, committing on
    /// success and rolling back on error or cancel. (SAFE-003, SAFE-006)
    pub fn execute_write(
        &mut self,
        sql: &str,
        row_cap: usize,
        timeout: Duration,
        cancel_requested: &AtomicBool,
    ) -> Result<ResultSet, String> {
        self.run_in_tx(sql, &[], row_cap, timeout, cancel_requested, true)
    }

    fn run_in_tx(
        &mut self,
        sql: &str,
        params: &[&str],
        row_cap: usize,
        timeout: Duration,
        cancel_requested: &AtomicBool,
        writable: bool,
    ) -> Result<ResultSet, String> {
        // Ensure any previously aborted transaction is cleaned up.
        if self.tx_status != b'I' {
            let _ = self.simple_control("ROLLBACK");
        }

        let begin = if writable {
            "BEGIN TRANSACTION READ WRITE"
        } else {
            "BEGIN TRANSACTION READ ONLY"
        };
        let timeout_ms = timeout.as_millis().clamp(1, i32::MAX as u128);
        self.simple_control(begin)?;
        if let Err(err) = self.simple_control(&format!("SET LOCAL statement_timeout = {timeout_ms}")) {
            let _ = self.simple_control("ROLLBACK");
            // Some PG-wire dialects (e.g. Amazon Redshift PG 8.0 wire) reject
            // `SET LOCAL statement_timeout`; fall back to session-level timeout
            // inside a fresh read-only/read-write transaction.
            let low = err.to_ascii_lowercase();
            if low.contains("statement_timeout") || low.contains("local") || low.contains("syntax error") {
                self.simple_control(begin)?;
                let _ = self.simple_control(&format!("SET statement_timeout = {timeout_ms}"));
            } else {
                return Err(err);
            }
        }

        // Socket read timeout gives a safety net slightly beyond server
        // `statement_timeout` if the TCP peer goes completely silent.
        let socket_timeout = timeout.saturating_add(Duration::from_secs(5));
        let _ = self.stream.get_ref().set_read_timeout(Some(socket_timeout));
        let started = Instant::now();

        let outcome = self.run_extended(sql, params, row_cap, writable);

        let _ = self.stream.get_ref().set_read_timeout(None);
        match outcome {
            Ok(rs) => {
                if writable {
                    if let Err(err) = self.simple_control("COMMIT") {
                        let _ = self.simple_control("ROLLBACK");
                        return Err(err);
                    }
                } else if self.tx_status != b'I' {
                    let _ = self.simple_control("ROLLBACK");
                }
                Ok(rs)
            }
            Err(err) => {
                if self.tx_status != b'I' {
                    let _ = self.simple_control("ROLLBACK");
                }
                match err {
                    PgError::QueryCanceled(msg) => {
                        if cancel_requested.load(Ordering::SeqCst) {
                            Err("cancelled".into())
                        } else if msg.contains("statement timeout") || started.elapsed() >= timeout {
                            Err(format!("timed out after {} s", timeout.as_secs()))
                        } else {
                            Err("cancelled".into())
                        }
                    }
                    PgError::TimedOut => Err(format!("timed out after {} s", timeout.as_secs())),
                    PgError::Other(msg) => Err(msg),
                }
            }
        }
    }

    fn simple_control(&mut self, sql: &str) -> Result<(), String> {
        let mut body = Vec::with_capacity(sql.len() + 1);
        write_cstr(&mut body, sql);
        self.send_tagged(b'Q', &body)?;

        let mut error = None;
        loop {
            let (tag, payload) = self.read_message()?;
            match tag {
                b'E' => error = Some(format_error_response(&payload)),
                b'Z' => {
                    self.tx_status = payload.first().copied().unwrap_or(b'I');
                    return match error {
                        Some(err) => Err(err),
                        None => Ok(()),
                    };
                }
                _ => {}
            }
        }
    }

    fn run_extended(
        &mut self,
        sql: &str,
        params: &[&str],
        row_cap: usize,
        writable: bool,
    ) -> Result<ResultSet, PgError> {
        let mut wire = Vec::with_capacity(sql.len() + 128);

        // 1. Parse (unnamed statement `""`)
        let mut parse = Vec::with_capacity(sql.len() + 8);
        parse.push(0); // statement name ""
        write_cstr(&mut parse, sql);
        parse.extend_from_slice(&0i16.to_be_bytes()); // let server infer param types
        push_tagged(&mut wire, b'P', &parse);

        // 2. Bind (unnamed portal `""` -> unnamed statement `""`, all text format)
        let mut bind = Vec::new();
        bind.push(0); // portal ""
        bind.push(0); // statement ""
        bind.extend_from_slice(&0i16.to_be_bytes()); // param format codes: default text
        bind.extend_from_slice(&(params.len() as i16).to_be_bytes());
        for p in params {
            bind.extend_from_slice(&(p.len() as i32).to_be_bytes());
            bind.extend_from_slice(p.as_bytes());
        }
        bind.extend_from_slice(&0i16.to_be_bytes()); // result format codes: default text
        push_tagged(&mut wire, b'B', &bind);

        // 3. Describe portal `""`
        push_tagged(&mut wire, b'D', &[b'P', 0]);

        // 4. Execute portal `""` requesting `row_cap + 1` rows so we can detect
        // truncation with certainty (exact `row_cap` rows is not truncated).
        let fetch_limit = (row_cap.saturating_add(1)).min(i32::MAX as usize) as i32;
        let mut exec = Vec::with_capacity(5);
        exec.push(0); // portal ""
        exec.extend_from_slice(&fetch_limit.to_be_bytes());
        push_tagged(&mut wire, b'E', &exec);

        // 5. Close portal & statement, then Sync.
        push_tagged(&mut wire, b'C', &[b'P', 0]);
        push_tagged(&mut wire, b'C', &[b'S', 0]);
        push_tagged(&mut wire, b'S', &[]);

        self.write_all_flush(&wire).map_err(PgError::Other)?;

        let mut oids: Vec<u32> = Vec::new();
        let mut result = ResultSet::default();
        let mut budget = crate::backend::ResultBudget::new(row_cap);
        let mut command_tag = String::new();
        let mut error: Option<PgError> = None;

        loop {
            let (tag, payload) = self.read_message_io()?;
            match tag {
                b'T' => {
                    // RowDescription
                    let desc = parse_row_description(&payload).map_err(PgError::Other)?;
                    result.columns = desc.names;
                    result.column_types = desc.types;
                    oids = desc.oids;
                }
                b'D' => {
                    // DataRow
                    // Past the row cap or byte budget the rest are read and
                    // dropped, so the connection stays in step. (PERF-003)
                    if result.truncated {
                        continue;
                    }
                    let row = parse_data_row(&payload, &oids).map_err(PgError::Other)?;
                    budget.keep(&mut result, row);
                }
                b's' => {
                    // PortalSuspended: more rows existed beyond `fetch_limit`.
                    result.truncated = true;
                }
                b'C' => {
                    let end = payload.iter().position(|&b| b == 0).unwrap_or(payload.len());
                    command_tag = String::from_utf8_lossy(&payload[..end]).into_owned();
                }
                b'E' => {
                    error = Some(parse_pg_error(&payload));
                }
                b'Z' => {
                    self.tx_status = payload.first().copied().unwrap_or(b'I');
                    return match error {
                        Some(err) => Err(err),
                        None => {
                            if writable && result.columns.is_empty() && !command_tag.is_empty() {
                                result.columns = vec!["command".into()];
                                result.column_types = vec!["text".into()];
                                result.rows = vec![vec![crate::backend::Value::Text(command_tag)]];
                            }
                            Ok(result)
                        }
                    };
                }
                // ParseComplete, BindComplete, CloseComplete, NoData,
                // EmptyQueryResponse, NoticeResponse, ParameterStatus
                b'1' | b'2' | b'3' | b'n' | b'I' | b'N' | b'S' => {}
                _ => {}
            }
        }
    }

    fn send_tagged(&mut self, tag: u8, body: &[u8]) -> Result<(), String> {
        let mut frame = Vec::with_capacity(5 + body.len());
        push_tagged(&mut frame, tag, body);
        self.write_all_flush(&frame)
    }

    fn write_all_flush(&mut self, bytes: &[u8]) -> Result<(), String> {
        let transport = self.stream.get_mut();
        transport
            .write_all(bytes)
            .and_then(|()| transport.flush())
            .map_err(|e| format!("PostgreSQL write failed: {e}"))
    }

    fn read_message(&mut self) -> Result<(u8, Vec<u8>), String> {
        self.read_message_io().map_err(|e| match e {
            PgError::TimedOut => "timed out waiting for PostgreSQL".into(),
            PgError::QueryCanceled(m) | PgError::Other(m) => m,
        })
    }

    fn read_message_io(&mut self) -> Result<(u8, Vec<u8>), PgError> {
        let mut header = [0u8; 5];
        self.stream.read_exact(&mut header).map_err(map_io_err)?;
        let tag = header[0];
        let len = i32::from_be_bytes(header[1..5].try_into().unwrap());
        if len < 4 || (len as usize) > MAX_FRAME_BYTES {
            return Err(PgError::Other(format!("invalid PostgreSQL message length: {len}")));
        }
        let mut payload = vec![0u8; (len as usize) - 4];
        self.stream.read_exact(&mut payload).map_err(map_io_err)?;
        Ok((tag, payload))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // Politely send Terminate (`X`) so the server cleans up immediately.
        let _ = self.send_tagged(b'X', &[]);
    }
}

/// Send an out-of-band PostgreSQL `CancelRequest` on a fresh TCP or Unix connection.
pub fn send_cancel(addr: &CancelAddr, pid: i32, secret: i32) {
    let mut msg = [0u8; 16];
    msg[0..4].copy_from_slice(&16i32.to_be_bytes());
    msg[4..8].copy_from_slice(&CANCEL_REQUEST_CODE.to_be_bytes());
    msg[8..12].copy_from_slice(&pid.to_be_bytes());
    msg[12..16].copy_from_slice(&secret.to_be_bytes());
    match addr {
        CancelAddr::Tcp(sock_addr) => {
            if let Ok(mut stream) = TcpStream::connect_timeout(sock_addr, Duration::from_secs(2)) {
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let _ = stream.write_all(&msg);
                let _ = stream.flush();
            }
        }
        #[cfg(unix)]
        CancelAddr::Unix(path) => {
            if let Ok(mut stream) = UnixStream::connect(path) {
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let _ = stream.write_all(&msg);
                let _ = stream.flush();
            }
        }
    }
}

enum PgError {
    QueryCanceled(String),
    TimedOut,
    Other(String),
}

fn is_rejected_startup_options(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    low.contains("unsupported startup parameter")
        || (low.contains("options") && (low.contains("unrecognized") || low.contains("unsupported")))
        || low.contains("default_transaction_read_only")
}

fn map_io_err(err: io::Error) -> PgError {
    if matches!(err.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) {
        PgError::TimedOut
    } else {
        PgError::Other(format!("PostgreSQL connection error: {err}"))
    }
}

#[cfg(unix)]
fn connect_unix(host: &str, port: u16) -> Result<(Transport, CancelAddr), String> {
    let base = Path::new(host);
    let sock_path = if base.is_dir() || !host.contains(".s.PGSQL.") {
        base.join(format!(".s.PGSQL.{port}"))
    } else {
        base.to_path_buf()
    };
    let stream = UnixStream::connect(&sock_path)
        .map_err(|e| format!("cannot connect to PostgreSQL socket {}: {e}", sock_path.display()))?;
    let _ = stream.set_read_timeout(Some(CONNECT_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONNECT_TIMEOUT));
    Ok((Transport::Unix(stream), CancelAddr::Unix(sock_path)))
}

#[cfg(not(unix))]
fn connect_unix(host: &str, _port: u16) -> Result<(Transport, CancelAddr), String> {
    Err(format!(
        "PostgreSQL Unix domain socket `{host}` is only supported on Unix systems"
    ))
}

fn connect_tcp(host: &str, port: u16) -> Result<TcpStream, String> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {host}:{port}: {e}"))?
        .collect();
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(err) => last_err = Some(err),
        }
    }
    Err(format!(
        "cannot connect to PostgreSQL at {host}:{port}: {}",
        last_err.map_or_else(|| "no addresses resolved".into(), |e| e.to_string())
    ))
}

fn negotiate_tls(mut tcp: TcpStream, cfg: &ConnectConfig) -> Result<Transport, String> {
    let (host, sslmode) = (cfg.host.as_str(), cfg.sslmode);
    let (sslcert, sslkey) = (cfg.sslcert.as_deref(), cfg.sslkey.as_deref());
    if sslmode == SslMode::Disable {
        return Ok(Transport::Plain(tcp));
    }

    let mut req = [0u8; 8];
    req[0..4].copy_from_slice(&8i32.to_be_bytes());
    req[4..8].copy_from_slice(&SSL_REQUEST_CODE.to_be_bytes());
    tcp.write_all(&req)
        .and_then(|()| tcp.flush())
        .map_err(|e| format!("PostgreSQL SSLRequest failed: {e}"))?;

    let mut reply = [0u8; 1];
    tcp.read_exact(&mut reply)
        .map_err(|e| format!("PostgreSQL SSLRequest reply failed: {e}"))?;

    match reply[0] {
        b'S' => {
            let builder = tls::verifier(cfg.trust_server_certificate, &cfg.tls)?;

            let cert_path = sslcert.map(Path::to_path_buf).or_else(|| {
                std::env::var_os("PGSSLCERT")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            });
            let key_path = sslkey.map(Path::to_path_buf).or_else(|| {
                std::env::var_os("PGSSLKEY")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            });

            let tls_config = match (cert_path, key_path) {
                (Some(cert_file), Some(key_file)) => {
                    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(&cert_file)
                        .map_err(|e| format!("cannot read PostgreSQL client cert {}: {e}", cert_file.display()))?
                        .collect::<std::result::Result<Vec<_>, _>>()
                        .map_err(|e| format!("invalid PEM in PostgreSQL client cert {}: {e}", cert_file.display()))?;
                    if certs.is_empty() {
                        return Err(format!("no certificates found in {}", cert_file.display()));
                    }
                    let key = PrivateKeyDer::from_pem_file(&key_file)
                        .map_err(|e| format!("cannot read PostgreSQL client key {}: {e}", key_file.display()))?;
                    builder
                        .with_client_auth_cert(certs, key)
                        .map_err(|e| format!("invalid PostgreSQL client TLS certificate/key pair: {e}"))?
                }
                (Some(_), None) | (None, Some(_)) => {
                    return Err(
                        "PostgreSQL client certificate auth requires both `sslcert` and `sslkey` (or PGSSLCERT and PGSSLKEY)".into(),
                    );
                }
                (None, None) => builder.with_no_client_auth(),
            };

            let server_name = tls::server_name(host, &cfg.tls)?;
            let mut conn = rustls::ClientConnection::new(Arc::new(tls_config), server_name)
                .map_err(|e| format!("TLS handshake setup failed: {e}"))?;
            // Finish the handshake now, so a refused certificate stops the
            // connection before the startup message, and says why.
            while conn.is_handshaking() {
                conn.complete_io(&mut tcp)
                    .map_err(|e| tls::handshake_failed("PostgreSQL", &e))?;
            }
            Ok(Transport::Tls(Box::new(rustls::StreamOwned::new(conn, tcp))))
        }
        b'N' => {
            if sslmode == SslMode::Require {
                Err(format!(
                    "PostgreSQL server at {host} does not support TLS (set `sslmode = disable` or `prefer` for unencrypted local servers)"
                ))
            } else {
                Ok(Transport::Plain(tcp))
            }
        }
        other => Err(format!("unexpected PostgreSQL SSLRequest reply byte: 0x{other:02x}")),
    }
}

fn require_password(cfg: &ConnectConfig) -> Result<&str, String> {
    cfg.password.as_deref().ok_or_else(|| {
        format!(
            "PostgreSQL server requires a password for user `{}` (set PGPASSWORD or add an entry to ~/.pgpass)",
            cfg.user
        )
    })
}

fn push_tagged(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&((4 + body.len()) as i32).to_be_bytes());
    out.extend_from_slice(body);
}

fn write_cstr(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(text.as_bytes());
    out.push(0);
}

/// A password (or a cloud token used as one) goes in clear text only over
/// TLS, a Unix socket or this machine's loopback, never across a network
/// unencrypted, where a server or anyone in between could ask for it.
/// (DIST-003)
fn cleartext_allowed(plain_tcp: bool, host: &str) -> bool {
    !plain_tcp || crate::backend::endpoint::is_loopback(host.trim_start_matches('[').trim_end_matches(']'))
}

struct RowDesc {
    names: Vec<String>,
    types: Vec<String>,
    oids: Vec<u32>,
}

fn parse_row_description(payload: &[u8]) -> Result<RowDesc, String> {
    if payload.len() < 2 {
        return Err("malformed RowDescription".into());
    }
    let count = i16::from_be_bytes(payload[0..2].try_into().unwrap()).max(0) as usize;
    let mut names = Vec::with_capacity(count);
    let mut types = Vec::with_capacity(count);
    let mut oids = Vec::with_capacity(count);
    let mut i = 2;

    for _ in 0..count {
        let Some(nul) = payload[i..].iter().position(|&b| b == 0) else {
            return Err("unterminated column name in RowDescription".into());
        };
        let name = String::from_utf8_lossy(&payload[i..i + nul]).into_owned();
        i += nul + 1;
        if i + 18 > payload.len() {
            return Err("truncated column metadata in RowDescription".into());
        }
        // table_oid (4) + attr_num (2) + type_oid (4) + type_size (2) + type_mod (4) + format (2)
        let type_oid = u32::from_be_bytes(payload[i + 6..i + 10].try_into().unwrap());
        i += 18;
        names.push(name);
        types.push(types::type_name(type_oid).to_string());
        oids.push(type_oid);
    }
    Ok(RowDesc { names, types, oids })
}

fn parse_data_row(payload: &[u8], oids: &[u32]) -> Result<Vec<crate::backend::Value>, String> {
    if payload.len() < 2 {
        return Err("malformed DataRow".into());
    }
    let count = i16::from_be_bytes(payload[0..2].try_into().unwrap()).max(0) as usize;
    let mut cells = Vec::with_capacity(count);
    let mut i = 2;
    for col in 0..count {
        if i + 4 > payload.len() {
            return Err("truncated DataRow length".into());
        }
        let len = i32::from_be_bytes(payload[i..i + 4].try_into().unwrap());
        i += 4;
        let oid = oids.get(col).copied().unwrap_or(types::OID_TEXT);
        if len < 0 {
            cells.push(types::decode_text(oid, None));
        } else {
            let len = len as usize;
            if i + len > payload.len() {
                return Err("truncated DataRow value".into());
            }
            cells.push(types::decode_text(oid, Some(&payload[i..i + len])));
            i += len;
        }
    }
    Ok(cells)
}

fn parse_error_fields(payload: &[u8]) -> (String, String, String) {
    let mut code = String::new();
    let mut message = String::new();
    let mut detail = String::new();
    let mut i = 0;
    while i < payload.len() {
        let kind = payload[i];
        i += 1;
        if kind == 0 {
            break;
        }
        let Some(nul) = payload[i..].iter().position(|&b| b == 0) else {
            break;
        };
        let value = String::from_utf8_lossy(&payload[i..i + nul]).into_owned();
        i += nul + 1;
        match kind {
            b'C' => code = value,
            b'M' => message = value,
            b'D' => detail = value,
            _ => {}
        }
    }
    (code, message, detail)
}

fn format_error_response(payload: &[u8]) -> String {
    let (code, message, detail) = parse_error_fields(payload);
    let mut out = if code.is_empty() {
        message
    } else {
        format!("[{code}] {message}")
    };
    if !detail.is_empty() {
        out.push_str(": ");
        out.push_str(&detail);
    }
    if out.is_empty() {
        "PostgreSQL returned an error".into()
    } else {
        out
    }
}

fn parse_pg_error(payload: &[u8]) -> PgError {
    let (code, message, _) = parse_error_fields(payload);
    if code == "57014" {
        PgError::QueryCanceled(message)
    } else {
        PgError::Other(format_error_response(payload))
    }
}

#[cfg(test)]
mod tests {
    use super::cleartext_allowed;

    #[test]
    fn a_clear_text_password_never_crosses_a_network_unencrypted() {
        assert!(cleartext_allowed(false, "db.example.com"));
        assert!(cleartext_allowed(true, "localhost"));
        assert!(cleartext_allowed(true, "127.0.0.1"));
        assert!(cleartext_allowed(true, "::1"));
        assert!(!cleartext_allowed(true, "db.example.com"));
        assert!(!cleartext_allowed(true, "10.0.0.5"));
    }
}
