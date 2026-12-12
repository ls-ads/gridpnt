//! Blocking MySQL / MariaDB wire protocol v10 (4.1) client over TCP, rustls,
//! and Unix domain sockets. (DB-006, D-028)
//!
//! Safety guarantees enforced at the wire level:
//! - Omits `CLIENT_MULTI_STATEMENTS` so the server refuses multi-statement SQL
//!   (`SAFE-003`).
//! - Omits `CLIENT_LOCAL_FILES` and refuses `0xFB` local-file requests.
//! - Sets `SET SESSION transaction_read_only = 1` (with fallback to
//!   `tx_read_only = 1` on older 5.6/5.7 servers) and wraps every read query in
//!   `START TRANSACTION READ ONLY` + `SET SESSION sql_select_limit = cap + 1`
//!   + `ROLLBACK` (`SAFE-004`, `PERF-003`).
//! - Refuses any non-resultset `OK_Packet` inside `query()`.
//! - Cancels running queries server-side via out-of-band `KILL QUERY <id>`
//!   (`SAFE-005`).

use std::io::{self, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

use super::auth;
use super::types::{self, ColumnDef};
use crate::backend::{ResultSet, Value, tls};
use crate::config::{SslMode, TlsTrust};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const KILL_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_SLICE: Duration = Duration::from_millis(80);
const KILL_GRACE: Duration = Duration::from_secs(2);
const MAX_PACKET_PAYLOAD: usize = 0x00FF_FFFF;
const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
/// `utf8mb4_general_ci` — accepted across MySQL 5.7, 8.0, 8.4, and MariaDB 10/11.
const CHARSET_UTF8MB4_GENERAL_CI: u8 = 45;

// MySQL capability flags
const CLIENT_LONG_PASSWORD: u32 = 0x0000_0001;
const CLIENT_LONG_FLAG: u32 = 0x0000_0004;
const CLIENT_CONNECT_WITH_DB: u32 = 0x0000_0008;
const CLIENT_PROTOCOL_41: u32 = 0x0000_0200;
const CLIENT_SSL: u32 = 0x0000_0800;
const CLIENT_TRANSACTIONS: u32 = 0x0000_2000;
const CLIENT_SECURE_CONNECTION: u32 = 0x0000_8000;
const CLIENT_PLUGIN_AUTH: u32 = 0x0008_0000;
const CLIENT_PLUGIN_AUTH_LENENC_CLIENT_DATA: u32 = 0x0020_0000;

// Wire command bytes
const COM_QUIT: u8 = 0x01;
const COM_QUERY: u8 = 0x03;

// Error numbers handled specially
const ER_UNKNOWN_SYSTEM_VARIABLE: u16 = 1193;
const ER_NOT_SUPPORTED_YET: u16 = 1235;
const ER_QUERY_INTERRUPTED: u16 = 1317;

#[derive(Clone)]
pub struct ConnectConfig {
    pub host: String,
    pub port: u16,
    pub database: Option<String>,
    pub user: String,
    pub password: Option<String>,
    pub sslmode: SslMode,
    pub sslcert: Option<PathBuf>,
    pub sslkey: Option<PathBuf>,
    pub trust_server_certificate: bool,
    pub tls: TlsTrust,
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

    fn is_secure(&self) -> bool {
        match self {
            Transport::Plain(_) => false,
            Transport::Tls(_) => true,
            #[cfg(unix)]
            Transport::Unix(_) => true,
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
    pub connection_id: u32,
    pub server_version: String,
    kill_cfg: ConnectConfig,
    /// Uses `tx_read_only` instead of `transaction_read_only` on MySQL 5.6 / early 5.7.
    legacy_tx_read_only: bool,
    /// False on MySQL-wire dialects (e.g. TiDB, StarRocks, Doris, SingleStore)
    /// that reject `transaction_read_only` / `START TRANSACTION READ ONLY` with
    /// `ER_NOT_SUPPORTED_YET` (1235) or `ER_UNKNOWN_SYSTEM_VARIABLE` (1193).
    supports_tx_read_only: bool,
    /// False on MySQL-wire dialects that do not implement `sql_select_limit`.
    supports_sql_select_limit: bool,
    poisoned: bool,
}

impl Client {
    /// Whether the connection made runs over TLS, whatever was asked.
    pub fn encrypted(&self) -> bool {
        matches!(self.stream.get_ref(), Transport::Tls(_))
    }
}

impl Client {
    /// A client over a loopback socket that reaches no server, for tests.
    #[cfg(test)]
    pub(crate) fn unconnected() -> Self {
        let (stream, addr) = crate::backend::loopback_socket();
        Client {
            stream: BufReader::new(Transport::Plain(stream)),
            connection_id: 0,
            server_version: String::new(),
            kill_cfg: ConnectConfig {
                host: addr.ip().to_string(),
                port: addr.port(),
                database: None,
                user: String::new(),
                password: None,
                sslmode: SslMode::Disable,
                sslcert: None,
                sslkey: None,
                trust_server_certificate: false,
                tls: TlsTrust::default(),
            },
            legacy_tx_read_only: false,
            supports_tx_read_only: true,
            supports_sql_select_limit: true,
            poisoned: false,
        }
    }

    pub fn connect(cfg: &ConnectConfig) -> Result<Self, String> {
        let mut client = Self::connect_raw(cfg, CONNECT_TIMEOUT)?;
        // Enforce engine-level read-only default at rest for every session. (SAFE-004)
        client.set_session_read_only(true)?;
        Ok(client)
    }

    /// Connect and authenticate without running post-connect session statements.
    /// Used both by `connect` and by short-lived `KILL QUERY` control connections.
    fn connect_raw(cfg: &ConnectConfig, io_timeout: Duration) -> Result<Self, String> {
        let transport = if cfg.host.starts_with('/') {
            connect_unix(&cfg.host, io_timeout)?
        } else {
            let tcp = connect_tcp(&cfg.host, cfg.port, io_timeout)?;
            Transport::Plain(tcp)
        };

        let mut stream = BufReader::new(transport);
        let (handshake_seq, handshake_payload) = read_packet_simple(&mut stream)?;
        let hs = parse_handshake_v10(&handshake_payload)?;

        let mut next_seq = handshake_seq.wrapping_add(1);
        let mut client_caps = CLIENT_LONG_PASSWORD
            | CLIENT_LONG_FLAG
            | CLIENT_PROTOCOL_41
            | CLIENT_TRANSACTIONS
            | CLIENT_SECURE_CONNECTION
            | CLIENT_PLUGIN_AUTH;
        if cfg.database.is_some() {
            client_caps |= CLIENT_CONNECT_WITH_DB;
        }
        if hs.server_caps & CLIENT_PLUGIN_AUTH_LENENC_CLIENT_DATA != 0 {
            client_caps |= CLIENT_PLUGIN_AUTH_LENENC_CLIENT_DATA;
        }
        // Only advertise capability bits the server also understands.
        client_caps &= hs.server_caps | CLIENT_PROTOCOL_41 | CLIENT_SECURE_CONNECTION;

        // Negotiate TLS on TCP before transmitting credentials.
        if !cfg.host.starts_with('/') && cfg.sslmode != SslMode::Disable {
            if hs.server_caps & CLIENT_SSL != 0 {
                client_caps |= CLIENT_SSL;
                let ssl_req = build_ssl_request(client_caps);
                write_packet_to_bufreader(&mut stream, next_seq, &ssl_req)?;
                next_seq = next_seq.wrapping_add(1);
                let tcp = match stream.into_inner() {
                    Transport::Plain(tcp) => tcp,
                    other => {
                        return Err(format!(
                            "unexpected transport before TLS upgrade (secure={})",
                            other.is_secure()
                        ));
                    }
                };
                let tls_transport = upgrade_tls(tcp, cfg)?;
                stream = BufReader::new(tls_transport);
            } else if cfg.sslmode == SslMode::Require {
                return Err(format!(
                    "MySQL server at {} does not support TLS (set `sslmode = disable` or `prefer` for unencrypted local servers)",
                    cfg.host
                ));
            }
        }

        let is_secure = stream.get_ref().is_secure();
        let password = cfg.password.as_deref().unwrap_or("");
        let (initial_plugin, initial_resp) =
            compute_auth_response(&hs.auth_plugin, password, &hs.scramble, is_secure, true)?;

        let resp_pkt = build_handshake_response(
            client_caps,
            &cfg.user,
            &initial_resp,
            cfg.database.as_deref(),
            &initial_plugin,
        );
        write_packet_to_bufreader(&mut stream, next_seq, &resp_pkt)?;

        // Authentication continuation loop (`OK`, `ERR`, `AuthSwitchRequest`, `AuthMoreData`).
        let mut current_plugin = initial_plugin;
        loop {
            let (seq, payload) = read_packet_simple(&mut stream)?;
            if payload.is_empty() {
                return Err("MySQL server sent an empty authentication packet".into());
            }
            match payload[0] {
                0x00 => break, // OK_Packet -> authenticated!
                0xFF => return Err(parse_err_packet(&payload).format()),
                0xFE => {
                    // AuthSwitchRequest
                    if payload.len() == 1 {
                        return Err(
                            "MySQL server requested legacy pre-4.1 password auth (old_password), which is unsupported"
                                .into(),
                        );
                    }
                    let rest = &payload[1..];
                    let nul = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                    let plugin = String::from_utf8_lossy(&rest[..nul]).into_owned();
                    let new_scramble = if nul < rest.len() { &rest[nul + 1..] } else { &[] };
                    let (chosen, reply) = compute_auth_response(&plugin, password, new_scramble, is_secure, false)?;
                    current_plugin = chosen;
                    write_packet_to_bufreader(&mut stream, seq.wrapping_add(1), &reply)?;
                }
                0x01 => {
                    // AuthMoreData (caching_sha2_password)
                    match payload.get(1).copied() {
                        Some(0x03) => {
                            // Fast auth succeeded; OK_Packet follows immediately.
                        }
                        Some(0x04) => {
                            // Full authentication required.
                            if !is_secure {
                                return Err(format!(
                                    "MySQL `{current_plugin}` requires full authentication over TLS or Unix socket (enable `sslmode = require` or `prefer`, or connect via Unix socket)"
                                ));
                            }
                            let mut pw_pkt = Vec::with_capacity(password.len() + 1);
                            pw_pkt.extend_from_slice(password.as_bytes());
                            pw_pkt.push(0);
                            write_packet_to_bufreader(&mut stream, seq.wrapping_add(1), &pw_pkt)?;
                        }
                        other => {
                            return Err(format!(
                                "unexpected MySQL auth-more-data packet (0x{:02x}) for `{current_plugin}`",
                                other.unwrap_or(0)
                            ));
                        }
                    }
                }
                other => {
                    return Err(format!("unexpected MySQL authentication packet 0x{other:02x}"));
                }
            }
        }

        let _ = stream.get_ref().set_read_timeout(None);
        let _ = stream.get_ref().set_write_timeout(Some(Duration::from_secs(30)));

        let mut kill_cfg = cfg.clone();
        kill_cfg.database = None;

        Ok(Client {
            stream,
            connection_id: hs.connection_id,
            server_version: hs.server_version,
            kill_cfg,
            legacy_tx_read_only: false,
            supports_tx_read_only: true,
            supports_sql_select_limit: true,
            poisoned: false,
        })
    }

    pub fn query(
        &mut self,
        sql: &str,
        row_cap: usize,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<ResultSet, String> {
        self.ensure_healthy()?;
        let limit = row_cap.saturating_add(1);
        let in_tx = if self.supports_tx_read_only {
            self.exec_internal_ok("START TRANSACTION READ ONLY")?;
            true
        } else {
            // Dialects without `READ ONLY` transactions (e.g. TiDB) still get a
            // rolled-back transaction when transactions are supported; stateless
            // OLAP engines (StarRocks / Doris) execute without a transaction.
            self.exec_internal_ok_err("START TRANSACTION").is_ok()
        };
        if self.supports_sql_select_limit {
            match self.exec_internal_ok_err(&format!("SET SESSION sql_select_limit = {limit}")) {
                Ok(()) => {}
                Err(MysqlErr {
                    code: ER_UNKNOWN_SYSTEM_VARIABLE | ER_NOT_SUPPORTED_YET,
                    ..
                }) => {
                    self.supports_sql_select_limit = false;
                }
                Err(err) => {
                    if in_tx {
                        let _ = self.exec_internal_ok("ROLLBACK");
                    }
                    return Err(err.format());
                }
            }
        }

        let outcome = self.run_com_query(sql, row_cap, timeout, cancel, true);

        // Always restore normal socket timeouts, end the read-only transaction,
        // and reset the session row cap if the wire is still intact.
        if !self.poisoned {
            let _ = self.stream.get_ref().set_read_timeout(Some(Duration::from_secs(30)));
            if in_tx {
                let _ = self.exec_internal_ok("ROLLBACK");
            }
            if self.supports_sql_select_limit {
                let _ = self.exec_internal_ok("SET SESSION sql_select_limit = DEFAULT");
            }
            let _ = self.stream.get_ref().set_read_timeout(None);
        }
        outcome
    }

    pub fn execute_write(
        &mut self,
        sql: &str,
        row_cap: usize,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<ResultSet, String> {
        self.ensure_healthy()?;
        if self.supports_sql_select_limit {
            self.exec_internal_ok("SET SESSION sql_select_limit = DEFAULT")?;
        }
        self.set_session_read_only(false)?;

        let start_tx = if self.supports_tx_read_only {
            "START TRANSACTION READ WRITE"
        } else {
            "START TRANSACTION"
        };
        let run_result = (|| -> Result<ResultSet, String> {
            self.exec_internal_ok(start_tx)?;
            match self.run_com_query(sql, row_cap, timeout, cancel, false) {
                Ok(rs) => {
                    if !self.poisoned {
                        let _ = self.stream.get_ref().set_read_timeout(Some(Duration::from_secs(30)));
                        self.exec_internal_ok("COMMIT")?;
                    }
                    Ok(rs)
                }
                Err(err) => {
                    if !self.poisoned {
                        let _ = self.stream.get_ref().set_read_timeout(Some(Duration::from_secs(30)));
                        let _ = self.exec_internal_ok("ROLLBACK");
                    }
                    Err(err)
                }
            }
        })();

        if !self.poisoned {
            let _ = self.stream.get_ref().set_read_timeout(Some(Duration::from_secs(30)));
            let _ = self.set_session_read_only(true);
            let _ = self.stream.get_ref().set_read_timeout(None);
        }
        run_result
    }

    fn ensure_healthy(&self) -> Result<(), String> {
        if self.poisoned {
            Err("MySQL connection was closed after an interrupted read; reconnect to continue".into())
        } else {
            Ok(())
        }
    }

    fn set_session_read_only(&mut self, read_only: bool) -> Result<(), String> {
        if !self.supports_tx_read_only {
            return Ok(());
        }
        let val = if read_only { 1 } else { 0 };
        if self.legacy_tx_read_only {
            return self.exec_internal_ok(&format!("SET SESSION tx_read_only = {val}"));
        }
        match self.exec_internal_ok_err(&format!("SET SESSION transaction_read_only = {val}")) {
            Ok(()) => Ok(()),
            Err(MysqlErr {
                code: ER_NOT_SUPPORTED_YET,
                ..
            }) => {
                // TiDB rejects `transaction_read_only = 1` with 1235 (`noop implementation`).
                self.supports_tx_read_only = false;
                Ok(())
            }
            Err(MysqlErr {
                code: ER_UNKNOWN_SYSTEM_VARIABLE,
                ..
            }) => match self.exec_internal_ok_err(&format!("SET SESSION tx_read_only = {val}")) {
                Ok(()) => {
                    self.legacy_tx_read_only = true;
                    Ok(())
                }
                Err(MysqlErr {
                    code: ER_UNKNOWN_SYSTEM_VARIABLE | ER_NOT_SUPPORTED_YET,
                    ..
                }) => {
                    self.supports_tx_read_only = false;
                    Ok(())
                }
                Err(e) => Err(e.format()),
            },
            Err(e) => Err(e.format()),
        }
    }

    fn exec_internal_ok(&mut self, sql: &str) -> Result<(), String> {
        self.exec_internal_ok_err(sql).map_err(|e| e.format())
    }

    fn exec_internal_ok_err(&mut self, sql: &str) -> Result<(), MysqlErr> {
        let mut pkt = Vec::with_capacity(1 + sql.len());
        pkt.push(COM_QUERY);
        pkt.extend_from_slice(sql.as_bytes());
        if let Err(e) = write_packet_to_bufreader(&mut self.stream, 0, &pkt) {
            self.poisoned = true;
            return Err(MysqlErr::plain(e));
        }
        let (_seq, payload) = match read_packet_simple(&mut self.stream) {
            Ok(p) => p,
            Err(e) => {
                self.poisoned = true;
                return Err(MysqlErr::plain(e));
            }
        };
        match payload.first().copied() {
            Some(0x00) => Ok(()),
            Some(0xFF) => Err(parse_err_packet(&payload)),
            other => {
                self.poisoned = true;
                Err(MysqlErr::plain(format!(
                    "unexpected MySQL response 0x{:02x} for internal statement",
                    other.unwrap_or(0)
                )))
            }
        }
    }

    fn run_com_query(
        &mut self,
        sql: &str,
        row_cap: usize,
        timeout: Duration,
        cancel: &AtomicBool,
        read_only: bool,
    ) -> Result<ResultSet, String> {
        let mut pkt = Vec::with_capacity(1 + sql.len());
        pkt.push(COM_QUERY);
        pkt.extend_from_slice(sql.as_bytes());
        if let Err(e) = write_packet_to_bufreader(&mut self.stream, 0, &pkt) {
            self.poisoned = true;
            return Err(e);
        }

        let deadline = Instant::now() + timeout;
        let mut kill_state = KillState::Idle;

        let first = match self.read_packet_cancellable(deadline, cancel, &mut kill_state) {
            Ok(payload) => payload,
            Err(e) => return Err(format_wire_error(e, timeout)),
        };

        let Some(&tag) = first.first() else {
            self.poisoned = true;
            return Err("MySQL server sent an empty query response".into());
        };

        if tag == 0xFF {
            let err = parse_err_packet(&first);
            if err.code == ER_QUERY_INTERRUPTED {
                if cancel.load(Ordering::SeqCst) {
                    return Err("cancelled".into());
                }
                if matches!(kill_state, KillState::Sent { timed_out: true, .. }) {
                    return Err(format!("timed out after {}s", timeout.as_secs()));
                }
                return Err("cancelled".into());
            }
            return Err(err.format());
        }

        if tag == 0xFB {
            // We never advertise CLIENT_LOCAL_FILES; refuse immediately.
            self.poisoned = true;
            return Err("refused MySQL LOCAL INFILE request from server".into());
        }

        if tag == 0x00 {
            // OK_Packet (no result set)
            if read_only {
                return Err("refused (read-only): statement did not return a result set".into());
            }
            let affected = parse_ok_affected_rows(&first).min(i64::MAX as u64) as i64;
            return Ok(ResultSet {
                columns: vec!["status".into(), "rows_affected".into()],
                column_types: vec!["varchar".into(), "bigint".into()],
                rows: vec![vec![Value::Text("ok".into()), Value::Integer(affected)]],
                truncated: false,
            });
        }

        // Resultset header: length-encoded column count.
        let (col_count, _) = read_lenenc_int(&first).ok_or("malformed MySQL column count packet")?;
        let col_count = usize::try_from(col_count).map_err(|_| "MySQL column count overflow")?;

        let mut cols = Vec::with_capacity(col_count);
        for _ in 0..col_count {
            let col_pkt = match self.read_packet_cancellable(deadline, cancel, &mut kill_state) {
                Ok(p) => p,
                Err(e) => return Err(format_wire_error(e, timeout)),
            };
            if col_pkt.first() == Some(&0xFF) {
                return Err(parse_err_packet(&col_pkt).format());
            }
            cols.push(parse_column_def41(&col_pkt)?);
        }

        // Column-definition terminator EOF packet (always present since CLIENT_DEPRECATE_EOF is omitted).
        let eof_pkt = match self.read_packet_cancellable(deadline, cancel, &mut kill_state) {
            Ok(p) => p,
            Err(e) => return Err(format_wire_error(e, timeout)),
        };
        if eof_pkt.first() == Some(&0xFF) {
            return Err(parse_err_packet(&eof_pkt).format());
        }
        if !is_eof_packet(&eof_pkt) {
            self.poisoned = true;
            return Err("expected EOF packet after MySQL column definitions".into());
        }

        let mut result = ResultSet {
            columns: cols.iter().map(|c| c.name.clone()).collect(),
            column_types: cols.iter().map(ColumnDef::type_name).collect(),
            rows: Vec::new(),
            truncated: false,
        };
        let mut budget = crate::backend::ResultBudget::new(row_cap);

        loop {
            let row_pkt = match self.read_packet_cancellable(deadline, cancel, &mut kill_state) {
                Ok(p) => p,
                Err(e) => return Err(format_wire_error(e, timeout)),
            };
            if row_pkt.is_empty() {
                self.poisoned = true;
                return Err("MySQL server sent an empty row packet".into());
            }
            if row_pkt[0] == 0xFF {
                let err = parse_err_packet(&row_pkt);
                if err.code == ER_QUERY_INTERRUPTED {
                    if cancel.load(Ordering::SeqCst) {
                        return Err("cancelled".into());
                    }
                    return Err(format!("timed out after {}s", timeout.as_secs()));
                }
                return Err(err.format());
            }
            if is_eof_packet(&row_pkt) {
                break;
            }
            // Past the row cap or byte budget the rest are read and dropped,
            // so the connection stays in step. (PERF-003)
            if result.truncated {
                continue;
            }
            let row = parse_text_row(&row_pkt, &cols)?;
            budget.keep(&mut result, row);
        }

        let _ = self.stream.get_ref().set_read_timeout(None);
        // `SELECT SLEEP(...)` returns a 1-row result (`1`) when interrupted by
        // `KILL QUERY` rather than Error 1317. Still report cancel/timeout.
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        if matches!(kill_state, KillState::Sent { timed_out: true, .. }) {
            return Err(format!("timed out after {}s", timeout.as_secs()));
        }
        Ok(result)
    }

    fn read_packet_cancellable(
        &mut self,
        deadline: Instant,
        cancel: &AtomicBool,
        kill_state: &mut KillState,
    ) -> Result<Vec<u8>, WireError> {
        let mut full = Vec::new();
        loop {
            let mut hdr = [0u8; 4];
            self.read_exact_cancellable(&mut hdr, deadline, cancel, kill_state)?;
            let len = usize::from(hdr[0]) | (usize::from(hdr[1]) << 8) | (usize::from(hdr[2]) << 16);
            if full.len().saturating_add(len) > MAX_MESSAGE_BYTES {
                self.poisoned = true;
                return Err(WireError::Other(format!(
                    "MySQL packet exceeded {MAX_MESSAGE_BYTES}-byte safety limit"
                )));
            }
            let start = full.len();
            full.resize(start + len, 0);
            if len > 0 {
                self.read_exact_cancellable(&mut full[start..], deadline, cancel, kill_state)?;
            }
            if len < MAX_PACKET_PAYLOAD {
                return Ok(full);
            }
        }
    }

    fn read_exact_cancellable(
        &mut self,
        buf: &mut [u8],
        deadline: Instant,
        cancel: &AtomicBool,
        kill_state: &mut KillState,
    ) -> Result<(), WireError> {
        let _ = self.stream.get_ref().set_read_timeout(Some(POLL_SLICE));
        let mut filled = 0;
        while filled < buf.len() {
            let cancelled = cancel.load(Ordering::SeqCst);
            let now = Instant::now();
            let timed_out = !cancelled && now >= deadline;

            if cancelled || timed_out {
                match *kill_state {
                    KillState::Idle => {
                        let cfg = self.kill_cfg.clone();
                        let conn_id = self.connection_id;
                        std::thread::spawn(move || send_kill_query(&cfg, conn_id));
                        *kill_state = KillState::Sent {
                            grace_until: now + KILL_GRACE,
                            timed_out,
                        };
                    }
                    KillState::Sent {
                        grace_until,
                        timed_out: was_timeout,
                    } if now >= grace_until => {
                        self.poisoned = true;
                        return Err(if cancelled {
                            WireError::Cancelled
                        } else if was_timeout {
                            WireError::TimedOut
                        } else {
                            WireError::Cancelled
                        });
                    }
                    KillState::Sent { .. } => {}
                }
            }

            match self.stream.read(&mut buf[filled..]) {
                Ok(0) => {
                    self.poisoned = true;
                    return Err(WireError::Other(
                        "MySQL server closed the connection unexpectedly".into(),
                    ));
                }
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => continue,
                Err(e) => {
                    self.poisoned = true;
                    return Err(WireError::Other(format!("MySQL read failed: {e}")));
                }
            }
        }
        Ok(())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if !self.poisoned {
            let _ = self.stream.get_ref().set_write_timeout(Some(Duration::from_secs(2)));
            let _ = write_packet_to_bufreader(&mut self.stream, 0, &[COM_QUIT]);
        }
    }
}

/// Open a short-lived MySQL control connection and issue `KILL QUERY <id>`. (SAFE-005)
pub fn send_kill_query(cfg: &ConnectConfig, target_connection_id: u32) {
    if target_connection_id == 0 {
        return;
    }
    if let Ok(mut killer) = Client::connect_raw(cfg, KILL_TIMEOUT) {
        let _ = killer.exec_internal_ok(&format!("KILL QUERY {target_connection_id}"));
    }
}

enum KillState {
    Idle,
    Sent { grace_until: Instant, timed_out: bool },
}

enum WireError {
    Cancelled,
    TimedOut,
    Other(String),
}

fn format_wire_error(err: WireError, timeout: Duration) -> String {
    match err {
        WireError::Cancelled => "cancelled".into(),
        WireError::TimedOut => format!("timed out after {}s", timeout.as_secs()),
        WireError::Other(msg) => msg,
    }
}

// ---------------------------------------------------------------------------
// Transport setup (TCP, Unix socket, rustls + mTLS)
// ---------------------------------------------------------------------------

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, String> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve MySQL host `{host}:{port}`: {e}"))?
        .collect();
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                return Ok(stream);
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(match last_err {
        Some(e) => format!("cannot connect to MySQL at {host}:{port}: {e}"),
        None => format!("no addresses found for MySQL host `{host}:{port}`"),
    })
}

#[cfg(unix)]
fn connect_unix(path: &str, timeout: Duration) -> Result<Transport, String> {
    let socket = std::path::Path::new(path);
    let stream = UnixStream::connect(socket)
        .map_err(|e| format!("cannot connect to MySQL Unix socket `{}`: {e}", socket.display()))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    Ok(Transport::Unix(stream))
}

#[cfg(not(unix))]
fn connect_unix(path: &str, _timeout: Duration) -> Result<Transport, String> {
    Err(format!("Unix domain socket `{path}` is not supported on this platform"))
}

fn upgrade_tls(mut tcp: TcpStream, cfg: &ConnectConfig) -> Result<Transport, String> {
    let wants_client_auth = tls::verifier(cfg.trust_server_certificate, &cfg.tls)?;

    let (cert_path, key_path) = auth::resolve_client_tls(cfg.sslcert.as_deref(), cfg.sslkey.as_deref());
    let tls_config = match (cert_path, key_path) {
        (Some(cert_file), Some(key_file)) => {
            let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(&cert_file)
                .map_err(|e| format!("cannot read MySQL client cert {}: {e}", cert_file.display()))?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|e| format!("invalid PEM in MySQL client cert {}: {e}", cert_file.display()))?;
            if certs.is_empty() {
                return Err(format!("no certificates found in {}", cert_file.display()));
            }
            let key = PrivateKeyDer::from_pem_file(&key_file)
                .map_err(|e| format!("cannot read MySQL client key {}: {e}", key_file.display()))?;
            wants_client_auth
                .with_client_auth_cert(certs, key)
                .map_err(|e| format!("invalid MySQL client TLS certificate/key pair: {e}"))?
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(
                "MySQL client certificate auth requires both `sslcert` and `sslkey` (or MYSQL_SSL_CERT and MYSQL_SSL_KEY)"
                    .into(),
            );
        }
        (None, None) => wants_client_auth.with_no_client_auth(),
    };

    let server_name = tls::server_name(&cfg.host, &cfg.tls)?;
    let mut conn = rustls::ClientConnection::new(Arc::new(tls_config), server_name)
        .map_err(|e| format!("MySQL TLS setup failed: {e}"))?;
    // Complete TLS handshake immediately so certificate validation fails BEFORE credentials are sent.
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp).map_err(|e| {
            format!(
                "MySQL TLS handshake failed for `{}`: {e} (for self-signed local/dev servers, set `trust_server_certificate = on`)",
                cfg.host
            )
        })?;
    }
    Ok(Transport::Tls(Box::new(rustls::StreamOwned::new(conn, tcp))))
}

// ---------------------------------------------------------------------------
// Handshake & authentication wire helpers
// ---------------------------------------------------------------------------

struct HandshakeV10 {
    server_version: String,
    connection_id: u32,
    server_caps: u32,
    scramble: Vec<u8>,
    auth_plugin: String,
}

fn parse_handshake_v10(payload: &[u8]) -> Result<HandshakeV10, String> {
    if payload.is_empty() {
        return Err("MySQL server sent an empty handshake packet".into());
    }
    if payload[0] == 0xFF {
        return Err(parse_err_packet(payload).format());
    }
    if payload[0] != 10 {
        return Err(format!("unsupported MySQL protocol version {}", payload[0]));
    }
    let mut i = 1;
    let nul = payload[i..]
        .iter()
        .position(|&b| b == 0)
        .ok_or("unterminated MySQL server version string")?;
    let server_version = String::from_utf8_lossy(&payload[i..i + nul]).into_owned();
    i += nul + 1;

    if i + 4 + 8 + 1 + 2 > payload.len() {
        return Err("truncated MySQL handshake v10 packet".into());
    }
    let connection_id = u32::from_le_bytes(payload[i..i + 4].try_into().unwrap());
    i += 4;
    let mut scramble = payload[i..i + 8].to_vec();
    i += 8;
    i += 1; // filler 0x00
    let cap_lo = u16::from_le_bytes([payload[i], payload[i + 1]]) as u32;
    i += 2;

    let mut server_caps = cap_lo;
    let mut auth_plugin = String::new();

    if i + 1 + 2 + 2 + 1 + 10 <= payload.len() {
        i += 1; // character_set
        i += 2; // status_flags
        let cap_hi = u16::from_le_bytes([payload[i], payload[i + 1]]) as u32;
        server_caps |= cap_hi << 16;
        i += 2;
        let auth_data_len = payload[i] as usize;
        i += 1;
        i += 10; // reserved zeros

        if server_caps & CLIENT_SECURE_CONNECTION != 0 && i < payload.len() {
            let part2_total = auth_data_len.saturating_sub(8).max(13).min(payload.len() - i);
            let part2 = &payload[i..i + part2_total];
            let part2_clean = part2.strip_suffix(&[0]).unwrap_or(part2);
            scramble.extend_from_slice(&part2_clean[..part2_clean.len().min(12)]);
            i += part2_total;
        }
        if server_caps & CLIENT_PLUGIN_AUTH != 0 && i < payload.len() {
            let rest = &payload[i..];
            let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
            auth_plugin = String::from_utf8_lossy(&rest[..end]).into_owned();
        }
    }

    if auth_plugin.is_empty() {
        auth_plugin = "mysql_native_password".into();
    }

    Ok(HandshakeV10 {
        server_version,
        connection_id,
        server_caps,
        scramble,
        auth_plugin,
    })
}

fn build_ssl_request(client_caps: u32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(32);
    buf.extend_from_slice(&client_caps.to_le_bytes());
    buf.extend_from_slice(&(0x0100_0000u32).to_le_bytes()); // max_packet_size = 16 MiB
    buf.push(CHARSET_UTF8MB4_GENERAL_CI);
    buf.extend_from_slice(&[0u8; 23]);
    buf
}

fn build_handshake_response(
    client_caps: u32,
    user: &str,
    auth_resp: &[u8],
    database: Option<&str>,
    auth_plugin: &str,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(96 + user.len() + auth_resp.len());
    buf.extend_from_slice(&client_caps.to_le_bytes());
    buf.extend_from_slice(&(0x0100_0000u32).to_le_bytes()); // max_packet_size = 16 MiB
    buf.push(CHARSET_UTF8MB4_GENERAL_CI);
    buf.extend_from_slice(&[0u8; 23]);

    buf.extend_from_slice(user.as_bytes());
    buf.push(0);

    if client_caps & CLIENT_PLUGIN_AUTH_LENENC_CLIENT_DATA != 0 {
        write_lenenc_int(&mut buf, auth_resp.len() as u64);
        buf.extend_from_slice(auth_resp);
    } else {
        buf.push(auth_resp.len().min(255) as u8);
        buf.extend_from_slice(&auth_resp[..auth_resp.len().min(255)]);
    }

    if client_caps & CLIENT_CONNECT_WITH_DB != 0
        && let Some(db) = database
    {
        buf.extend_from_slice(db.as_bytes());
        buf.push(0);
    }

    if client_caps & CLIENT_PLUGIN_AUTH != 0 {
        buf.extend_from_slice(auth_plugin.as_bytes());
        buf.push(0);
    }

    buf
}

fn compute_auth_response(
    plugin: &str,
    password: &str,
    scramble: &[u8],
    is_secure: bool,
    initial: bool,
) -> Result<(String, Vec<u8>), String> {
    match plugin {
        "mysql_native_password" => Ok((
            "mysql_native_password".into(),
            auth::mysql_native_password(password, scramble),
        )),
        "caching_sha2_password" => Ok((
            "caching_sha2_password".into(),
            auth::caching_sha2_password(password, scramble),
        )),
        "mysql_clear_password" => {
            if !is_secure {
                return Err(
                    "refused to send cleartext password (`mysql_clear_password`) over unencrypted TCP; enable TLS (`sslmode = require`) or connect via Unix socket"
                        .into(),
                );
            }
            let mut out = Vec::with_capacity(password.len() + 1);
            out.extend_from_slice(password.as_bytes());
            out.push(0);
            Ok(("mysql_clear_password".into(), out))
        }
        "sha256_password" => {
            if password.is_empty() {
                return Ok(("sha256_password".into(), Vec::new()));
            }
            if !is_secure {
                return Err(
                    "MySQL `sha256_password` requires TLS or a Unix domain socket (enable `sslmode = require` or `prefer`)"
                        .into(),
                );
            }
            let mut out = Vec::with_capacity(password.len() + 1);
            out.extend_from_slice(password.as_bytes());
            out.push(0);
            Ok(("sha256_password".into(), out))
        }
        "unix_socket" | "auth_socket" => Ok((plugin.into(), Vec::new())),
        other => {
            if initial {
                // Fall back to sending empty initial data so the server can send an AuthSwitchRequest.
                Ok((other.into(), Vec::new()))
            } else {
                Err(format!("unsupported MySQL authentication plugin `{other}`"))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Low-level packet framing & resultset parsers
// ---------------------------------------------------------------------------

fn write_packet_to_bufreader(stream: &mut BufReader<Transport>, mut seq: u8, payload: &[u8]) -> Result<(), String> {
    let transport = stream.get_mut();
    let mut offset = 0;
    loop {
        let remaining = payload.len() - offset;
        let chunk_len = remaining.min(MAX_PACKET_PAYLOAD);
        let hdr = [
            (chunk_len & 0xFF) as u8,
            ((chunk_len >> 8) & 0xFF) as u8,
            ((chunk_len >> 16) & 0xFF) as u8,
            seq,
        ];
        // Write header + payload in one contiguous buffer so TLS does not split small packets.
        let mut frame = Vec::with_capacity(4 + chunk_len);
        frame.extend_from_slice(&hdr);
        frame.extend_from_slice(&payload[offset..offset + chunk_len]);
        transport
            .write_all(&frame)
            .and_then(|()| transport.flush())
            .map_err(|e| format!("MySQL write failed: {e}"))?;

        offset += chunk_len;
        seq = seq.wrapping_add(1);
        if chunk_len < MAX_PACKET_PAYLOAD {
            return Ok(());
        }
    }
}

fn read_packet_simple(stream: &mut BufReader<Transport>) -> Result<(u8, Vec<u8>), String> {
    let mut full = Vec::new();
    loop {
        let mut hdr = [0u8; 4];
        stream
            .read_exact(&mut hdr)
            .map_err(|e| format!("MySQL read failed: {e}"))?;
        let len = usize::from(hdr[0]) | (usize::from(hdr[1]) << 8) | (usize::from(hdr[2]) << 16);
        let last_seq = hdr[3];
        if full.len().saturating_add(len) > MAX_MESSAGE_BYTES {
            return Err(format!("MySQL packet exceeded {MAX_MESSAGE_BYTES}-byte safety limit"));
        }
        let start = full.len();
        full.resize(start + len, 0);
        if len > 0 {
            stream
                .read_exact(&mut full[start..])
                .map_err(|e| format!("MySQL read failed: {e}"))?;
        }
        if len < MAX_PACKET_PAYLOAD {
            return Ok((last_seq, full));
        }
    }
}

fn is_eof_packet(payload: &[u8]) -> bool {
    payload.first() == Some(&0xFE) && payload.len() < 9
}

struct MysqlErr {
    code: u16,
    message: String,
}

impl MysqlErr {
    fn plain(message: String) -> Self {
        MysqlErr { code: 0, message }
    }

    fn format(&self) -> String {
        if self.code == 0 {
            self.message.clone()
        } else if self.message.is_empty() {
            format!("[MySQL {}] database error", self.code)
        } else {
            format!("[MySQL {}] {}", self.code, self.message)
        }
    }
}

fn parse_err_packet(payload: &[u8]) -> MysqlErr {
    if payload.len() < 3 {
        return MysqlErr::plain("MySQL returned an error".into());
    }
    let code = u16::from_le_bytes([payload[1], payload[2]]);
    let mut msg_start = 3;
    // Protocol 4.1 ERR packet has `#` + 5-byte SQLSTATE before message.
    if payload.get(3) == Some(&b'#') && payload.len() >= 9 {
        msg_start = 9;
    }
    let message = String::from_utf8_lossy(&payload[msg_start..]).into_owned();
    MysqlErr { code, message }
}

fn parse_ok_affected_rows(payload: &[u8]) -> u64 {
    if payload.len() < 2 {
        return 0;
    }
    read_lenenc_int(&payload[1..]).map_or(0, |(n, _)| n)
}

fn read_lenenc_int(buf: &[u8]) -> Option<(u64, usize)> {
    let first = *buf.first()?;
    match first {
        0x00..=0xFA => Some((u64::from(first), 1)),
        0xFC => {
            if buf.len() < 3 {
                return None;
            }
            Some((u64::from(u16::from_le_bytes([buf[1], buf[2]])), 3))
        }
        0xFD => {
            if buf.len() < 4 {
                return None;
            }
            let val = u64::from(buf[1]) | (u64::from(buf[2]) << 8) | (u64::from(buf[3]) << 16);
            Some((val, 4))
        }
        0xFE => {
            if buf.len() < 9 {
                return None;
            }
            let val = u64::from_le_bytes(buf[1..9].try_into().ok()?);
            Some((val, 9))
        }
        _ => None,
    }
}

fn write_lenenc_int(out: &mut Vec<u8>, value: u64) {
    if value < 0xFB {
        out.push(value as u8);
    } else if value <= 0xFFFF {
        out.push(0xFC);
        out.extend_from_slice(&(value as u16).to_le_bytes());
    } else if value <= 0x00FF_FFFF {
        out.push(0xFD);
        out.push((value & 0xFF) as u8);
        out.push(((value >> 8) & 0xFF) as u8);
        out.push(((value >> 16) & 0xFF) as u8);
    } else {
        out.push(0xFE);
        out.extend_from_slice(&value.to_le_bytes());
    }
}

fn read_lenenc_slice<'a>(buf: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let (len, consumed) = read_lenenc_int(&buf[*pos..])?;
    let start = *pos + consumed;
    let len = usize::try_from(len).ok()?;
    let end = start.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    *pos = end;
    Some(&buf[start..end])
}

fn parse_column_def41(payload: &[u8]) -> Result<ColumnDef, String> {
    let mut pos = 0;
    // catalog, schema, table, org_table, name, org_name
    for idx in 0..4 {
        read_lenenc_slice(payload, &mut pos)
            .ok_or_else(|| format!("malformed MySQL ColumnDefinition41 (field {idx})"))?;
    }
    let name_bytes = read_lenenc_slice(payload, &mut pos).ok_or("malformed MySQL ColumnDefinition41 (name)")?;
    let name = String::from_utf8_lossy(name_bytes).into_owned();
    let _org_name = read_lenenc_slice(payload, &mut pos).ok_or("malformed MySQL ColumnDefinition41 (org_name)")?;

    // Next byte is length of fixed-length fields (0x0C = 12).
    if pos + 13 > payload.len() {
        return Err("truncated MySQL ColumnDefinition41 fixed fields".into());
    }
    pos += 1; // 0x0c
    let charset = u16::from_le_bytes([payload[pos], payload[pos + 1]]);
    pos += 2;
    pos += 4; // column_length
    let col_type = payload[pos];
    pos += 1;
    let flags = u16::from_le_bytes([payload[pos], payload[pos + 1]]);

    Ok(ColumnDef {
        name,
        charset,
        col_type,
        flags,
    })
}

fn parse_text_row(payload: &[u8], cols: &[ColumnDef]) -> Result<Vec<Value>, String> {
    let mut pos = 0;
    let mut row = Vec::with_capacity(cols.len());
    for col in cols {
        if pos >= payload.len() {
            return Err("truncated MySQL text resultset row".into());
        }
        if payload[pos] == 0xFB {
            pos += 1;
            row.push(Value::Null);
        } else {
            let bytes = read_lenenc_slice(payload, &mut pos).ok_or("malformed MySQL text row cell")?;
            row.push(types::decode_text_cell(col, Some(bytes)));
        }
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lenenc_int_round_trips_all_widths() {
        for value in [0u64, 1, 250, 251, 65_535, 65_536, 16_777_215, 16_777_216, 1_000_000_000] {
            let mut buf = Vec::new();
            write_lenenc_int(&mut buf, value);
            let (decoded, consumed) = read_lenenc_int(&buf).unwrap();
            assert_eq!(decoded, value);
            assert_eq!(consumed, buf.len());
        }
    }

    #[test]
    fn parses_err_packet_with_sqlstate() {
        let mut pkt = vec![0xFF];
        pkt.extend_from_slice(&1146u16.to_le_bytes());
        pkt.extend_from_slice(b"#42S02Table 'app.missing' doesn't exist");
        let err = parse_err_packet(&pkt);
        assert_eq!(err.code, 1146);
        assert_eq!(err.format(), "[MySQL 1146] Table 'app.missing' doesn't exist");
    }

    #[test]
    fn refuses_cleartext_auth_over_unencrypted_tcp() {
        let err = compute_auth_response("mysql_clear_password", "tok", b"", false, false).unwrap_err();
        assert!(err.contains("unencrypted TCP"), "{err}");
        let (_, ok) = compute_auth_response("mysql_clear_password", "tok", b"", true, false).unwrap();
        assert_eq!(ok, b"tok\0");
    }

    #[test]
    fn eof_packet_distinguished_from_long_row_starting_with_0xfe() {
        assert!(is_eof_packet(&[0xFE, 0, 0, 2, 0]));
        assert!(!is_eof_packet(&[0xFE, 0, 0, 0, 0, 0, 0, 0, 0, b'a']));
    }
}
