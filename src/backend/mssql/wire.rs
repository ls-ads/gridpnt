//! Blocking MS-TDS 7.4 wire protocol client over TCP / rustls. (DB-003, D-026)
//!
//! Speaks TDS 7.4 directly over `std::net::TcpStream` plus the `rustls` and
//! `rustls-platform-verifier` crates already in the dependency tree — zero
//! async runtime (`D-011`) and zero new crates (`ENG-002`).
//!
//! Safety layers:
//! - Sets `fReadOnlyIntent` (`ApplicationIntent=ReadOnly`) in `LOGIN7`.
//! - Uses OS trust-store TLS (`DIST-003`) via `PRELOGIN`-encapsulated handshake.
//! - Wraps every user query in `BEGIN TRANSACTION` + `SET ROWCOUNT (cap + 1)`
//!   and always executes `IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION; SET ROWCOUNT 0`
//!   afterwards, rejecting any non-SELECT `DONE.CurCmd` (`SAFE-004`, `PERF-003`).
//! - Sends genuine TDS `ATTENTION` (`0x06`) packets for server-side cancel and
//!   timeout over both plain TCP and TLS (`SAFE-005`).

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt;

use super::types::{self, ColumnMeta, Cursor};
use crate::backend::{ResultSet, Value};
use crate::config::SslMode;

const TDS_VERSION_7_4: u32 = 0x7400_0004;
const DEFAULT_PACKET_SIZE: usize = 4096;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_SLICE: Duration = Duration::from_millis(80);
const CANCEL_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ROUTING_HOPS: usize = 2;

// TDS packet types
const PKT_SQL_BATCH: u8 = 0x01;
const PKT_ATTENTION: u8 = 0x06;
const PKT_LOGIN7: u8 = 0x10;
const PKT_PRELOGIN: u8 = 0x12;

// TDS packet status flags
const STATUS_NORMAL: u8 = 0x00;
const STATUS_EOM: u8 = 0x01;

// PRELOGIN encryption negotiation values
const ENC_OFF: u8 = 0x00; // Encrypt login packet only (unless server requires full)
const ENC_ON: u8 = 0x01; // Encrypt entire session
const ENC_NOT_SUP: u8 = 0x02; // No TLS
const ENC_REQ: u8 = 0x03; // Server mandates full-session encryption

// TDS server token IDs
const TOK_COLMETADATA: u8 = 0x81;
const TOK_ORDER: u8 = 0xA9;
const TOK_ERROR: u8 = 0xAA;
const TOK_INFO: u8 = 0xAB;
const TOK_LOGINACK: u8 = 0xAD;
const TOK_ROW: u8 = 0xD1;
const TOK_NBCROW: u8 = 0xD2;
const TOK_ENVCHANGE: u8 = 0xE3;
const TOK_DONE: u8 = 0xFD;
const TOK_DONEPROC: u8 = 0xFE;
const TOK_DONEINPROC: u8 = 0xFF;
const TOK_RETURNSTATUS: u8 = 0x79;
const TOK_TABNAME: u8 = 0xA4;
const TOK_COLINFO: u8 = 0xA5;
const TOK_OFFSET: u8 = 0x78;
const TOK_SESSIONSTATE: u8 = 0xE4;
const TOK_FEATUREEXTACK: u8 = 0xAE;

// DONE token status flags & CurCmd values
const DONE_COUNT: u16 = 0x0010;
const DONE_ATTN: u16 = 0x0020;
const CMD_SELECT: u16 = 0x00C1;

pub struct ConnectConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: String,
    pub sslmode: SslMode,
    pub read_only_intent: bool,
}

enum Transport {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Transport {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Transport::Plain(s) => s.set_read_timeout(timeout),
            Transport::Tls(s) => s.sock.set_read_timeout(timeout),
        }
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Transport::Plain(s) => s.set_write_timeout(timeout),
            Transport::Tls(s) => s.sock.set_write_timeout(timeout),
        }
    }
}

impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(s) => s.read(buf),
            Transport::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Transport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(s) => s.write(buf),
            Transport::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Transport::Plain(s) => s.flush(),
            Transport::Tls(s) => s.flush(),
        }
    }
}

pub struct Client {
    transport: Transport,
    packet_size: usize,
    tx_desc: u64,
}

impl Client {
    pub fn connect(cfg: &ConnectConfig) -> Result<Self, String> {
        let mut host = cfg.host.clone();
        let mut port = cfg.port;

        for hop in 0..=MAX_ROUTING_HOPS {
            match Self::connect_once(&host, port, cfg)? {
                ConnectOutcome::Ready(mut client) => {
                    // Guarantee ANSI identifier quoting (`"schema"."table"`) and bounded lock waits.
                    let init_sql = "SET QUOTED_IDENTIFIER ON; SET ANSI_NULLS ON; SET ANSI_PADDING ON; \
                                    SET ANSI_WARNINGS ON; SET CONCAT_NULL_YIELDS_NULL ON; SET LOCK_TIMEOUT 30000;";
                    let never = AtomicBool::new(false);
                    client.exec_batch(init_sql, 0, CONNECT_TIMEOUT, &never, false)?;
                    return Ok(client);
                }
                ConnectOutcome::Route {
                    host: next_host,
                    port: next_port,
                } => {
                    if hop == MAX_ROUTING_HOPS {
                        return Err("SQL Server redirected login too many times".into());
                    }
                    host = next_host;
                    port = next_port;
                }
            }
        }
        Err("SQL Server login failed".into())
    }

    fn connect_once(host: &str, port: u16, cfg: &ConnectConfig) -> Result<ConnectOutcome, String> {
        let mut tcp = connect_tcp(host, port)?;
        let _ = tcp.set_read_timeout(Some(CONNECT_TIMEOUT));
        let _ = tcp.set_write_timeout(Some(CONNECT_TIMEOUT));

        let client_enc = match cfg.sslmode {
            SslMode::Require => ENC_ON,
            SslMode::Prefer => ENC_OFF,
            SslMode::Disable => ENC_NOT_SUP,
        };
        let server_enc = prelogin(&mut tcp, client_enc)?;

        match cfg.sslmode {
            SslMode::Require if server_enc == ENC_NOT_SUP => {
                return Err("SQL Server does not support TLS (sslmode = require)".into());
            }
            SslMode::Disable if matches!(server_enc, ENC_ON | ENC_REQ) => {
                return Err("SQL Server requires TLS, but sslmode = disable is set".into());
            }
            _ => {}
        }

        let login_payload = build_login7(host, &cfg.database, &cfg.user, &cfg.password, cfg.read_only_intent);

        let transport = if server_enc == ENC_NOT_SUP {
            write_tds_message(&mut tcp, PKT_LOGIN7, &login_payload, DEFAULT_PACKET_SIZE)
                .map_err(|e| format!("failed to send SQL Server login: {e}"))?;
            Transport::Plain(tcp)
        } else {
            let mut tls_conn = handshake_tls_over_prelogin(&mut tcp, host)?;
            let encrypt_session = client_enc == ENC_ON || matches!(server_enc, ENC_ON | ENC_REQ);
            if encrypt_session {
                let mut stream = rustls::StreamOwned::new(tls_conn, tcp);
                write_tds_message(&mut stream, PKT_LOGIN7, &login_payload, DEFAULT_PACKET_SIZE)
                    .map_err(|e| format!("failed to send encrypted SQL Server login: {e}"))?;
                Transport::Tls(Box::new(stream))
            } else {
                // Login-only encryption (`ENC_OFF`): send LOGIN7 inside TLS, then revert to plain TCP.
                {
                    let mut tls_stream = rustls::Stream::new(&mut tls_conn, &mut tcp);
                    write_tds_message(&mut tls_stream, PKT_LOGIN7, &login_payload, DEFAULT_PACKET_SIZE)
                        .map_err(|e| format!("failed to send encrypted SQL Server login: {e}"))?;
                }
                Transport::Plain(tcp)
            }
        };

        let mut client = Client {
            transport,
            packet_size: DEFAULT_PACKET_SIZE,
            tx_desc: 0,
        };

        let raw_reply = client.read_message_blocking()?;
        if let Some((route_host, route_port)) = client.parse_login_tokens(&raw_reply)? {
            return Ok(ConnectOutcome::Route {
                host: route_host,
                port: route_port,
            });
        }
        let _ = client.transport.set_read_timeout(None);
        let _ = client.transport.set_write_timeout(Some(Duration::from_secs(30)));
        Ok(ConnectOutcome::Ready(client))
    }

    /// Execute an internal read-only metadata query (catalog browsing).
    pub fn query_metadata(
        &mut self,
        sql: &str,
        row_cap: usize,
        timeout: Duration,
        cancel_requested: &AtomicBool,
    ) -> Result<ResultSet, String> {
        self.exec_batch(sql, row_cap, timeout, cancel_requested, false)
    }

    /// Execute a user query wrapped in an explicit rolled-back transaction with
    /// server-side `SET ROWCOUNT (row_cap + 1)` and `DONE.CurCmd` read-only
    /// verification. (SAFE-004, SAFE-005, PERF-003)
    pub fn query(
        &mut self,
        sql: &str,
        row_cap: usize,
        timeout: Duration,
        cancel_requested: &AtomicBool,
    ) -> Result<ResultSet, String> {
        let server_cap = row_cap.saturating_add(1).min(i32::MAX as usize);
        let setup = format!("BEGIN TRANSACTION; SET ROWCOUNT {server_cap};");
        let never = AtomicBool::new(false);
        self.exec_batch(&setup, 0, CONNECT_TIMEOUT, &never, false)?;

        let outcome = self.exec_batch(sql, row_cap, timeout, cancel_requested, true);

        // Always roll back and reset ROWCOUNT so any accidental write is undone
        // and the session stays clean after errors, cancels, or timeouts.
        let _ = self.exec_batch(
            "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION; SET ROWCOUNT 0;",
            0,
            CONNECT_TIMEOUT,
            &never,
            false,
        );
        self.tx_desc = 0;

        outcome
    }

    /// Execute one human-confirmed write or DDL statement inside an explicit
    /// transaction, committing on success and rolling back on error or cancel.
    /// (SAFE-006)
    pub fn execute_write(
        &mut self,
        sql: &str,
        row_cap: usize,
        timeout: Duration,
        cancel_requested: &AtomicBool,
    ) -> Result<ResultSet, String> {
        let never = AtomicBool::new(false);
        self.exec_batch("BEGIN TRANSACTION;", 0, CONNECT_TIMEOUT, &never, false)?;
        let outcome = self.exec_batch_with_counts(sql, row_cap, timeout, cancel_requested, false, true);
        match outcome {
            Ok(rs) => {
                if let Err(err) = self.exec_batch(
                    "IF @@TRANCOUNT > 0 COMMIT TRANSACTION;",
                    0,
                    CONNECT_TIMEOUT,
                    &never,
                    false,
                ) {
                    let _ = self.exec_batch(
                        "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION;",
                        0,
                        CONNECT_TIMEOUT,
                        &never,
                        false,
                    );
                    self.tx_desc = 0;
                    return Err(err);
                }
                self.tx_desc = 0;
                Ok(rs)
            }
            Err(err) => {
                let _ = self.exec_batch(
                    "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION;",
                    0,
                    CONNECT_TIMEOUT,
                    &never,
                    false,
                );
                self.tx_desc = 0;
                Err(err)
            }
        }
    }

    fn exec_batch(
        &mut self,
        sql: &str,
        row_cap: usize,
        timeout: Duration,
        cancel_requested: &AtomicBool,
        enforce_select_only: bool,
    ) -> Result<ResultSet, String> {
        self.exec_batch_with_counts(sql, row_cap, timeout, cancel_requested, enforce_select_only, false)
    }

    fn exec_batch_with_counts(
        &mut self,
        sql: &str,
        row_cap: usize,
        timeout: Duration,
        cancel_requested: &AtomicBool,
        enforce_select_only: bool,
        report_write_counts: bool,
    ) -> Result<ResultSet, String> {
        let payload = build_sql_batch(sql, self.tx_desc);
        write_tds_message(&mut self.transport, PKT_SQL_BATCH, &payload, self.packet_size)
            .map_err(|e| format!("failed to send SQL Server query: {e}"))?;

        let deadline = Instant::now() + timeout;
        let (buf, interrupted) = self.read_message_cancellable(deadline, timeout, cancel_requested)?;

        if let Some(reason) = interrupted {
            let _ = self.drain_until_attn_ack(&buf);
            return Err(reason);
        }

        self.parse_query_reply(&buf, row_cap, enforce_select_only, report_write_counts)
    }

    fn parse_query_reply(
        &mut self,
        buf: &[u8],
        row_cap: usize,
        enforce_select_only: bool,
        report_write_counts: bool,
    ) -> Result<ResultSet, String> {
        let mut cur = Cursor::new(buf);
        let mut col_meta: Vec<ColumnMeta> = Vec::new();
        let mut result = ResultSet::default();
        let mut first_error: Option<String> = None;
        let mut saw_non_select = false;
        let mut rows_affected: i64 = 0;

        while cur.remaining() > 0 {
            let token = cur.read_u8()?;
            match token {
                TOK_COLMETADATA => {
                    let count = cur.read_u16()?;
                    if count == 0xFFFF {
                        col_meta.clear();
                    } else {
                        col_meta = Vec::with_capacity(count as usize);
                        for _ in 0..count {
                            col_meta.push(types::parse_column_meta(&mut cur)?);
                        }
                        if result.columns.is_empty() {
                            result.columns = col_meta.iter().map(|c| c.name.clone()).collect();
                            result.column_types = col_meta.iter().map(ColumnMeta::type_name).collect();
                        }
                    }
                }
                TOK_ROW => {
                    let mut row = Vec::with_capacity(col_meta.len());
                    for col in &col_meta {
                        row.push(types::decode_cell(&mut cur, col)?);
                    }
                    push_capped_row(&mut result, row, row_cap);
                }
                TOK_NBCROW => {
                    let bitmap_len = col_meta.len().div_ceil(8);
                    let bitmap = cur.read_bytes(bitmap_len)?.to_vec();
                    let mut row = Vec::with_capacity(col_meta.len());
                    for (idx, col) in col_meta.iter().enumerate() {
                        let is_null = (bitmap[idx / 8] & (1 << (idx % 8))) != 0;
                        if is_null {
                            row.push(Value::Null);
                        } else {
                            row.push(types::decode_cell(&mut cur, col)?);
                        }
                    }
                    push_capped_row(&mut result, row, row_cap);
                }
                TOK_ENVCHANGE => {
                    let _ = self.parse_envchange(&mut cur)?;
                }
                TOK_ERROR => {
                    let msg = parse_error_or_info(&mut cur)?;
                    if first_error.is_none() {
                        first_error = Some(msg);
                    }
                }
                TOK_INFO => {
                    let _ = parse_error_or_info(&mut cur)?;
                }
                TOK_DONE | TOK_DONEPROC | TOK_DONEINPROC => {
                    let status = cur.read_u16()?;
                    let cur_cmd = cur.read_u16()?;
                    let row_count = cur.read_u64()?;
                    if status & DONE_COUNT != 0 {
                        rows_affected = rows_affected.saturating_add(row_count.min(i64::MAX as u64) as i64);
                    }
                    if enforce_select_only && cur_cmd != 0 && cur_cmd != CMD_SELECT {
                        saw_non_select = true;
                    }
                }
                TOK_ORDER | TOK_TABNAME | TOK_COLINFO => {
                    let len = cur.read_u16()? as usize;
                    cur.skip(len)?;
                }
                TOK_RETURNSTATUS | TOK_OFFSET => {
                    cur.skip(4)?;
                }
                TOK_SESSIONSTATE => {
                    let len = cur.read_u32()? as usize;
                    cur.skip(len)?;
                }
                TOK_FEATUREEXTACK => {
                    skip_feature_ext_ack(&mut cur)?;
                }
                other => {
                    return Err(format!("unexpected SQL Server token 0x{other:02X}"));
                }
            }
        }

        if let Some(err) = first_error {
            return Err(err);
        }
        if saw_non_select {
            return Err("refused (read-only): SQL Server reported a non-SELECT statement (rolled back)".into());
        }
        if report_write_counts && result.columns.is_empty() {
            result.columns = vec!["status".into(), "rows_affected".into()];
            result.column_types = vec!["nvarchar".into(), "bigint".into()];
            result.rows = vec![vec![Value::Text("ok".into()), Value::Integer(rows_affected)]];
        }
        Ok(result)
    }

    fn parse_envchange(&mut self, cur: &mut Cursor<'_>) -> Result<Option<(String, u16)>, String> {
        let len = cur.read_u16()? as usize;
        let payload = cur.read_bytes(len)?;
        if payload.is_empty() {
            return Ok(None);
        }
        let mut inner = Cursor::new(payload);
        let env_type = inner.read_u8()?;
        match env_type {
            // PacketSize
            4 => {
                if let Ok(new_val) = inner.read_b_varchar()
                    && let Ok(parsed) = new_val.parse::<usize>()
                    && (512..=32_767).contains(&parsed)
                {
                    self.packet_size = parsed;
                }
            }
            // BeginTransaction
            8 => {
                let new_len = inner.read_u8()? as usize;
                if new_len == 8 {
                    self.tx_desc = inner.read_u64()?;
                }
            }
            // CommitTransaction / RollbackTransaction / DefectTransaction
            9 | 10 | 12 | 17 => {
                self.tx_desc = 0;
            }
            // Routing (Azure SQL DB / AG read-only routing)
            20 => {
                let value_len = inner.read_u16()? as usize;
                if value_len >= 5 {
                    let _protocol = inner.read_u8()?;
                    let port = inner.read_u16()?;
                    let server = inner.read_us_varchar()?;
                    if !server.is_empty() && port > 0 {
                        return Ok(Some((server, port)));
                    }
                }
            }
            _ => {}
        }
        Ok(None)
    }

    fn read_message_blocking(&mut self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        loop {
            let mut hdr = [0u8; 8];
            self.transport
                .read_exact(&mut hdr)
                .map_err(|e| format!("lost connection to SQL Server: {e}"))?;
            let status = hdr[1];
            let total_len = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
            if total_len < 8 {
                return Err("malformed SQL Server packet header".into());
            }
            let payload_len = total_len - 8;
            if out.len().saturating_add(payload_len) > MAX_MESSAGE_BYTES {
                return Err("SQL Server response exceeded maximum message size".into());
            }
            let start = out.len();
            out.resize(start + payload_len, 0);
            self.transport
                .read_exact(&mut out[start..])
                .map_err(|e| format!("lost connection to SQL Server: {e}"))?;
            if status & STATUS_EOM != 0 {
                return Ok(out);
            }
        }
    }

    /// Read one complete TDS response message while polling `cancel_requested`
    /// and `deadline`. On cancel or timeout, sends a TDS `ATTENTION` (`0x06`)
    /// packet directly over the active transport (works on both plain TCP and TLS).
    fn read_message_cancellable(
        &mut self,
        deadline: Instant,
        timeout: Duration,
        cancel_requested: &AtomicBool,
    ) -> Result<(Vec<u8>, Option<String>), String> {
        let _ = self.transport.set_read_timeout(Some(POLL_SLICE));
        let mut out = Vec::new();
        let mut interrupted: Option<String> = None;

        let res = loop {
            let mut hdr = [0u8; 8];
            match read_exact_poll(
                &mut self.transport,
                &mut hdr,
                deadline,
                timeout,
                cancel_requested,
                &mut interrupted,
                true,
            ) {
                Ok(true) => {}
                Ok(false) => {
                    // Interrupted at a clean packet boundary; send ATTENTION now.
                    let _ = self.send_attention();
                    break Ok((out, interrupted));
                }
                Err(e) => break Err(format!("lost connection to SQL Server: {e}")),
            }

            let status = hdr[1];
            let total_len = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
            if total_len < 8 {
                break Err("malformed SQL Server packet header".into());
            }
            let payload_len = total_len - 8;
            if out.len().saturating_add(payload_len) > MAX_MESSAGE_BYTES {
                break Err("SQL Server response exceeded maximum message size".into());
            }
            let start = out.len();
            out.resize(start + payload_len, 0);
            if let Err(e) = read_exact_poll(
                &mut self.transport,
                &mut out[start..],
                deadline,
                timeout,
                cancel_requested,
                &mut interrupted,
                false,
            ) {
                break Err(format!("lost connection to SQL Server: {e}"));
            }

            if status & STATUS_EOM != 0 {
                break Ok((out, interrupted));
            }
            if interrupted.is_none() {
                if cancel_requested.load(Ordering::SeqCst) {
                    interrupted = Some("cancelled".into());
                    let _ = self.send_attention();
                    break Ok((out, interrupted));
                }
                if Instant::now() >= deadline {
                    interrupted = Some(format!("timed out after {} s", timeout.as_secs()));
                    let _ = self.send_attention();
                    break Ok((out, interrupted));
                }
            }
        };

        let _ = self.transport.set_read_timeout(None);
        res
    }

    fn send_attention(&mut self) -> io::Result<()> {
        write_tds_message(&mut self.transport, PKT_ATTENTION, &[], self.packet_size)
    }

    /// After sending `ATTENTION`, read packets until SQL Server acknowledges
    /// with a `DONE` token carrying `DONE_ATTN` (`0x0020`), so the wire stays
    /// synchronized for the next query.
    fn drain_until_attn_ack(&mut self, already_read: &[u8]) -> Result<(), String> {
        if buffer_contains_done_attn(already_read) {
            return Ok(());
        }
        let _ = self.transport.set_read_timeout(Some(CANCEL_DRAIN_TIMEOUT));
        let stop_at = Instant::now() + CANCEL_DRAIN_TIMEOUT;
        while Instant::now() < stop_at {
            let msg = match self.read_message_blocking() {
                Ok(m) => m,
                Err(_) => break,
            };
            if buffer_contains_done_attn(&msg) {
                break;
            }
        }
        let _ = self.transport.set_read_timeout(None);
        Ok(())
    }
}

enum ConnectOutcome {
    Ready(Client),
    Route { host: String, port: u16 },
}

impl Client {
    fn parse_login_tokens(&mut self, buf: &[u8]) -> Result<Option<(String, u16)>, String> {
        let mut cur = Cursor::new(buf);
        let mut login_ack = false;
        let mut first_error: Option<String> = None;
        let mut route: Option<(String, u16)> = None;

        while cur.remaining() > 0 {
            let token = cur.read_u8()?;
            match token {
                TOK_ENVCHANGE => {
                    if let Some(target) = self.parse_envchange(&mut cur)? {
                        route = Some(target);
                    }
                }
                TOK_LOGINACK => {
                    let len = cur.read_u16()? as usize;
                    cur.skip(len)?;
                    login_ack = true;
                }
                TOK_ERROR => {
                    let msg = parse_error_or_info(&mut cur)?;
                    if first_error.is_none() {
                        first_error = Some(msg);
                    }
                }
                TOK_INFO => {
                    let _ = parse_error_or_info(&mut cur)?;
                }
                TOK_DONE | TOK_DONEPROC | TOK_DONEINPROC => {
                    cur.skip(12)?;
                }
                TOK_FEATUREEXTACK => {
                    skip_feature_ext_ack(&mut cur)?;
                }
                TOK_SESSIONSTATE => {
                    let len = cur.read_u32()? as usize;
                    cur.skip(len)?;
                }
                other => {
                    return Err(format!("unexpected TDS login token 0x{other:02X}"));
                }
            }
        }

        if let Some(err) = first_error {
            return Err(err);
        }
        if let Some(target) = route {
            return Ok(Some(target));
        }
        if !login_ack {
            return Err("SQL Server closed login without acknowledgement".into());
        }
        Ok(None)
    }
}

fn push_capped_row(result: &mut ResultSet, row: Vec<Value>, row_cap: usize) {
    if row_cap == 0 {
        return;
    }
    if result.rows.len() < row_cap {
        result.rows.push(row);
    } else {
        result.truncated = true;
    }
}

/// Read `buf.len()` bytes while checking `cancel_requested` and `deadline` on
/// every socket read timeout. Returns `Ok(true)` when filled, `Ok(false)` when
/// cancelled or timed out (recording the reason in `interrupted`).
fn read_exact_poll(
    transport: &mut Transport,
    buf: &mut [u8],
    deadline: Instant,
    timeout: Duration,
    cancel_requested: &AtomicBool,
    interrupted: &mut Option<String>,
    allow_bail: bool,
) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match transport.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "SQL Server closed the connection",
                ));
            }
            Ok(n) => filled += n,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                // Only bail out cleanly on a packet boundary (`allow_bail && filled == 0`) so
                // the TDS packet stream never loses framing mid-packet.
                if allow_bail && filled == 0 && interrupted.is_none() {
                    if cancel_requested.load(Ordering::SeqCst) {
                        *interrupted = Some("cancelled".into());
                        return Ok(false);
                    }
                    if Instant::now() >= deadline {
                        *interrupted = Some(format!("timed out after {} s", timeout.as_secs()));
                        return Ok(false);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Lightweight check for a trailing `DONE` (`0xFD`) token carrying `DONE_ATTN`
/// (`0x0020`). In MS-TDS, `DONE_ATTN` is always the final 13-byte token of the
/// attention acknowledgement message.
fn buffer_contains_done_attn(buf: &[u8]) -> bool {
    if buf.len() >= 13 {
        let tail = &buf[buf.len() - 13..];
        if matches!(tail[0], TOK_DONE | TOK_DONEPROC | TOK_DONEINPROC) {
            let status = u16::from_le_bytes([tail[1], tail[2]]);
            if status & DONE_ATTN != 0 {
                return true;
            }
        }
    }
    false
}

fn connect_tcp(host: &str, port: u16) -> Result<TcpStream, String> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve SQL Server host `{host}`: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("SQL Server host `{host}` resolved to no addresses"));
    }
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(format!(
        "cannot connect to SQL Server {host}:{port}: {}",
        last_err.unwrap()
    ))
}

/// Write a TDS message split across one or more packets of at most `packet_size` bytes.
pub fn write_tds_message<W: Write>(w: &mut W, pkt_type: u8, payload: &[u8], packet_size: usize) -> io::Result<()> {
    let max_body = packet_size.saturating_sub(8).max(512);
    if payload.is_empty() {
        let hdr = [pkt_type, STATUS_EOM, 0, 8, 0, 0, 1, 0];
        w.write_all(&hdr)?;
        return w.flush();
    }
    let total_chunks = payload.len().div_ceil(max_body);
    let mut packet_id: u8 = 1;
    for (idx, chunk) in payload.chunks(max_body).enumerate() {
        let status = if idx + 1 == total_chunks {
            STATUS_EOM
        } else {
            STATUS_NORMAL
        };
        let total_len = (8 + chunk.len()) as u16;
        let len_be = total_len.to_be_bytes();
        let hdr = [pkt_type, status, len_be[0], len_be[1], 0, 0, packet_id, 0];
        w.write_all(&hdr)?;
        w.write_all(chunk)?;
        packet_id = packet_id.wrapping_add(1);
    }
    w.flush()
}

/// Exchange TDS 7.4 `PRELOGIN` packets and return the server's `ENCRYPTION` byte.
fn prelogin(tcp: &mut TcpStream, client_enc: u8) -> Result<u8, String> {
    // 5 options (5 bytes each) + 1 terminator byte = 26-byte option header.
    let mut payload = Vec::with_capacity(64);
    let version = [0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    let encryption = [client_enc];
    let instopt = [0x00];
    let thread_id = std::process::id().to_le_bytes();
    let mars = [0x00];

    let options: &[(u8, &[u8])] = &[
        (0x00, &version),
        (0x01, &encryption),
        (0x02, &instopt),
        (0x03, &thread_id),
        (0x04, &mars),
    ];
    let mut offset = (options.len() * 5 + 1) as u16;
    for &(token, data) in options {
        payload.push(token);
        payload.extend_from_slice(&offset.to_be_bytes());
        payload.extend_from_slice(&(data.len() as u16).to_be_bytes());
        offset += data.len() as u16;
    }
    payload.push(0xFF); // TERMINATOR
    for &(_, data) in options {
        payload.extend_from_slice(data);
    }

    write_tds_message(tcp, PKT_PRELOGIN, &payload, DEFAULT_PACKET_SIZE)
        .map_err(|e| format!("SQL Server PRELOGIN send failed: {e}"))?;

    let reply = read_raw_tds_message(tcp).map_err(|e| format!("SQL Server PRELOGIN reply failed: {e}"))?;

    // Scan option directory for token 0x01 (ENCRYPTION).
    let mut i = 0;
    while i < reply.len() {
        let tok = reply[i];
        if tok == 0xFF {
            break;
        }
        if i + 5 > reply.len() {
            break;
        }
        let off = u16::from_be_bytes([reply[i + 1], reply[i + 2]]) as usize;
        let len = u16::from_be_bytes([reply[i + 3], reply[i + 4]]) as usize;
        if tok == 0x01 && len >= 1 && off < reply.len() {
            return Ok(reply[off]);
        }
        i += 5;
    }
    Ok(ENC_NOT_SUP)
}

fn read_raw_tds_message<R: Read>(r: &mut R) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut hdr = [0u8; 8];
        r.read_exact(&mut hdr)?;
        let status = hdr[1];
        let total_len = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
        if total_len < 8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "malformed TDS packet header",
            ));
        }
        let body_len = total_len - 8;
        let start = out.len();
        out.resize(start + body_len, 0);
        r.read_exact(&mut out[start..])?;
        if status & STATUS_EOM != 0 {
            return Ok(out);
        }
    }
}

/// Bridges `rustls` handshake records into TDS `PRELOGIN` (`0x12`) packets as
/// required by `[MS-TDS]` 2.2.6.5.
struct PreloginTlsBridge<'a> {
    tcp: &'a mut TcpStream,
    rx: Vec<u8>,
    rx_pos: usize,
}

impl Read for PreloginTlsBridge<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.rx_pos >= self.rx.len() {
            self.rx = read_raw_tds_message(self.tcp)?;
            self.rx_pos = 0;
        }
        let avail = self.rx.len() - self.rx_pos;
        let n = avail.min(buf.len());
        buf[..n].copy_from_slice(&self.rx[self.rx_pos..self.rx_pos + n]);
        self.rx_pos += n;
        Ok(n)
    }
}

impl Write for PreloginTlsBridge<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write_tds_message(self.tcp, PKT_PRELOGIN, buf, DEFAULT_PACKET_SIZE)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

fn handshake_tls_over_prelogin(tcp: &mut TcpStream, host: &str) -> Result<rustls::ClientConnection, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let tls_cfg = rustls::ClientConfig::builder()
        .with_platform_verifier()
        .map_err(|e| format!("cannot initialize OS TLS trust store: {e}"))?
        .with_no_client_auth();

    let server_name =
        ServerName::try_from(host.to_string()).map_err(|_| format!("invalid TLS server name `{host}`"))?;
    let mut conn = rustls::ClientConnection::new(Arc::new(tls_cfg), server_name)
        .map_err(|e| format!("cannot start SQL Server TLS session: {e}"))?;

    let mut bridge = PreloginTlsBridge {
        tcp,
        rx: Vec::new(),
        rx_pos: 0,
    };
    while conn.is_handshaking() {
        conn.complete_io(&mut bridge)
            .map_err(|e| format!("SQL Server TLS handshake failed: {e}"))?;
    }
    Ok(conn)
}

/// Build a TDS 7.4 `LOGIN7` packet payload (94-byte fixed header + UTF-16LE fields).
pub fn build_login7(host: &str, database: &str, user: &str, password: &str, read_only_intent: bool) -> Vec<u8> {
    let client_host = "gridpnt";
    let app_name = "gridpnt";
    let clt_int = "gridpnt";

    let host_bytes = types::encode_utf16le(client_host);
    let user_bytes = types::encode_utf16le(user);
    let pass_bytes = obfuscate_password(password);
    let app_bytes = types::encode_utf16le(app_name);
    let server_bytes = types::encode_utf16le(host);
    let clt_bytes = types::encode_utf16le(clt_int);
    let lang_bytes: Vec<u8> = Vec::new();
    let db_bytes = types::encode_utf16le(database);

    let mut offset: u16 = 94;
    let mut place = |bytes: &[u8]| -> (u16, u16) {
        let start = offset;
        let chars = (bytes.len() / 2) as u16;
        offset = offset.saturating_add(bytes.len() as u16);
        (start, chars)
    };

    let (ib_host, cch_host) = place(&host_bytes);
    let (ib_user, cch_user) = place(&user_bytes);
    let (ib_pass, cch_pass) = place(&pass_bytes);
    let (ib_app, cch_app) = place(&app_bytes);
    let (ib_server, cch_server) = place(&server_bytes);
    let (ib_clt, cch_clt) = place(&clt_bytes);
    let (ib_lang, cch_lang) = place(&lang_bytes);
    let (ib_db, cch_db) = place(&db_bytes);
    let end_offset = offset;

    let total_len = end_offset as u32;
    let mut out = Vec::with_capacity(total_len as usize);

    // Fixed 36-byte header
    out.extend_from_slice(&total_len.to_le_bytes()); // Length
    out.extend_from_slice(&TDS_VERSION_7_4.to_le_bytes()); // TDSVersion (7.4)
    out.extend_from_slice(&(DEFAULT_PACKET_SIZE as u32).to_le_bytes()); // PacketSize
    out.extend_from_slice(&0x0700_0000u32.to_le_bytes()); // ClientProgVer
    out.extend_from_slice(&std::process::id().to_le_bytes()); // ClientPID
    out.extend_from_slice(&0u32.to_le_bytes()); // ConnectionID
    out.push(0xE0); // OptionFlags1: fUseDB | fInitDBFatal | fSetLang
    out.push(0x03); // OptionFlags2: fInitLangFatal | fODBC (ANSI defaults)
    out.push(if read_only_intent { 0x20 } else { 0x00 }); // TypeFlags: fReadOnlyIntent
    out.push(0x00); // OptionFlags3
    out.extend_from_slice(&0i32.to_le_bytes()); // ClientTimeZone
    out.extend_from_slice(&0x0000_0409u32.to_le_bytes()); // ClientLCID (en-US)

    // OffsetLength table (58 bytes -> byte 94)
    for (ib, cch) in [
        (ib_host, cch_host),
        (ib_user, cch_user),
        (ib_pass, cch_pass),
        (ib_app, cch_app),
        (ib_server, cch_server),
        (0, 0), // ibUnused / cbUnused
        (ib_clt, cch_clt),
        (ib_lang, cch_lang),
        (ib_db, cch_db),
    ] {
        out.extend_from_slice(&ib.to_le_bytes());
        out.extend_from_slice(&cch.to_le_bytes());
    }
    out.extend_from_slice(&[0u8; 6]); // ClientID
    for (ib, cb) in [(end_offset, 0u16), (end_offset, 0u16), (end_offset, 0u16)] {
        out.extend_from_slice(&ib.to_le_bytes()); // SSPI, AtchDBFile, ChangePassword
        out.extend_from_slice(&cb.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // cbSSPILong
    debug_assert_eq!(out.len(), 94);

    out.extend_from_slice(&host_bytes);
    out.extend_from_slice(&user_bytes);
    out.extend_from_slice(&pass_bytes);
    out.extend_from_slice(&app_bytes);
    out.extend_from_slice(&server_bytes);
    out.extend_from_slice(&clt_bytes);
    out.extend_from_slice(&lang_bytes);
    out.extend_from_slice(&db_bytes);
    out
}

/// MS-TDS `LOGIN7` password obfuscation: UTF-16LE, swap nibbles, XOR `0xA5`.
pub fn obfuscate_password(password: &str) -> Vec<u8> {
    types::encode_utf16le(password)
        .into_iter()
        .map(|b| b.rotate_left(4) ^ 0xA5)
        .collect()
}

/// Build a TDS 7.4 `SQLBatch` payload: 22-byte `ALL_HEADERS` + UTF-16LE SQL text.
fn build_sql_batch(sql: &str, tx_desc: u64) -> Vec<u8> {
    let sql_bytes = types::encode_utf16le(sql);
    let mut out = Vec::with_capacity(22 + sql_bytes.len());
    // ALL_HEADERS: TotalLength (4 + 18 = 22)
    out.extend_from_slice(&22u32.to_le_bytes());
    // Transaction Descriptor header: HeaderLength (18), HeaderType (0x0002), TxDesc (8), OutstandingReqCount (1)
    out.extend_from_slice(&18u32.to_le_bytes());
    out.extend_from_slice(&0x0002u16.to_le_bytes());
    out.extend_from_slice(&tx_desc.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&sql_bytes);
    out
}

/// Parse an `ERROR` (`0xAA`) or `INFO` (`0xAB`) token, formatting errors as
/// `[MSSQL {number}] {message}` so `privacy.rs` can scrub by error number.
fn parse_error_or_info(cur: &mut Cursor<'_>) -> Result<String, String> {
    let len = cur.read_u16()? as usize;
    let payload = cur.read_bytes(len)?;
    let mut inner = Cursor::new(payload);
    let number = inner.read_i32()?;
    let _state = inner.read_u8()?;
    let _class = inner.read_u8()?;
    let message = inner.read_us_varchar()?;
    Ok(format!("[MSSQL {number}] {message}"))
}

fn skip_feature_ext_ack(cur: &mut Cursor<'_>) -> Result<(), String> {
    loop {
        let feature_id = cur.read_u8()?;
        if feature_id == 0xFF {
            return Ok(());
        }
        let len = cur.read_u32()? as usize;
        cur.skip(len)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login7_obfuscation_and_header_layout_match_tds74() {
        let obf = obfuscate_password("ab");
        // 'a' = 0x61, 0x00 -> swap: 0x16, 0x00 -> ^0xA5: 0xB3, 0xA5
        // 'b' = 0x62, 0x00 -> swap: 0x26, 0x00 -> ^0xA5: 0x83, 0xA5
        assert_eq!(obf, [0xB3, 0xA5, 0x83, 0xA5]);

        let pkt = build_login7("sql.local", "app", "sa", "pw", true);
        let total = u32::from_le_bytes(pkt[0..4].try_into().unwrap()) as usize;
        assert_eq!(total, pkt.len());
        assert_eq!(u32::from_le_bytes(pkt[4..8].try_into().unwrap()), TDS_VERSION_7_4);
        // TypeFlags at byte 26 must have fReadOnlyIntent (0x20) set.
        assert_eq!(pkt[26] & 0x20, 0x20);
        let rw = build_login7("sql.local", "app", "sa", "pw", false);
        assert_eq!(rw[26] & 0x20, 0x00);
    }
}
