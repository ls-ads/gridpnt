//! In-process loopback MySQL wire protocol v10 (4.1) server for integration
//! and conformance tests. Supports `mysql_native_password`,
//! `caching_sha2_password` (fast auth), `AuthSwitchRequest`,
//! `mysql_clear_password`, `unix_socket`, legacy `tx_read_only` fallback,
//! `information_schema` catalog queries, and real out-of-band `KILL QUERY`.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::TcpListener;
#[cfg(unix)]
use std::os::unix::net::UnixListener;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use gridpnt::backend::mysql::auth;
use gridpnt::backend::mysql::types;

const CAP_LONG_PASSWORD: u32 = 0x0000_0001;
const CAP_LONG_FLAG: u32 = 0x0000_0004;
const CAP_CONNECT_WITH_DB: u32 = 0x0000_0008;
const CAP_PROTOCOL_41: u32 = 0x0000_0200;
const CAP_TRANSACTIONS: u32 = 0x0000_2000;
const CAP_SECURE_CONNECTION: u32 = 0x0000_8000;
const CAP_MULTI_STATEMENTS: u32 = 0x0001_0000;
const CAP_LOCAL_FILES: u32 = 0x0000_0080;
const CAP_PLUGIN_AUTH: u32 = 0x0008_0000;
const CAP_PLUGIN_AUTH_LENENC: u32 = 0x0020_0000;

const SCRAMBLE: &[u8; 20] = b"1234567890abcdefghij";
const SWITCH_SCRAMBLE: &[u8; 20] = b"jihgfedcba0987654321";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MysqlAuthMode {
    NativePassword,
    CachingSha2Fast,
    AuthSwitchToNative,
    ClearPassword,
    UnixSocket,
}

#[derive(Clone)]
pub struct MockOptions {
    pub auth_mode: MysqlAuthMode,
    pub password: String,
    pub legacy_tx_read_only: bool,
    /// Report a Vitess version and answer `SHOW DATABASES` with keyspaces.
    pub vitess: bool,
}

impl Default for MockOptions {
    fn default() -> Self {
        MockOptions {
            auth_mode: MysqlAuthMode::NativePassword,
            password: "pw".into(),
            legacy_tx_read_only: false,
            vitess: false,
        }
    }
}

struct SharedState {
    stop: AtomicBool,
    next_conn_id: AtomicU32,
    killed_conn_id: AtomicU32,
    saw_multi_statements: AtomicBool,
    saw_local_files: AtomicBool,
    saw_tx_read_only_fallback: AtomicBool,
    saw_kill_query: AtomicBool,
    opts: MockOptions,
    /// Which server the mock answers like.
    flavor: Flavor,
}

/// A MySQL-protocol server the mock can answer like.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    Mysql,
    /// Dolt: a MySQL 8 version string, and a `<db>/<branch>` database per
    /// branch beside the database itself in `SCHEMATA`.
    Dolt,
    /// OceanBase in MySQL mode: its own version suffix, and its `oceanbase`,
    /// `LBACSYS`, `ORAAUDITOR` and `__recyclebin` databases in `SCHEMATA`.
    OceanBase,
    /// See `FakeMysql::start_mariadb`.
    MariaDb,
    /// TiDB: `transaction_read_only` and READ ONLY transactions are
    /// refused as no-op features (error 1235); plain transactions work.
    TiDb,
    /// StarRocks: no read-only variable at all and no transactions for
    /// reads; queries run on their own.
    StarRocks,
    /// Apache Doris: as StarRocks, with its own version string.
    Doris,
}

pub struct FakeMysql {
    pub port: u16,
    #[cfg(unix)]
    pub socket_path: Option<PathBuf>,
    state: Arc<SharedState>,
}

impl FakeMysql {
    pub fn start(password: &str) -> Self {
        Self::start_with(MockOptions {
            password: password.into(),
            ..MockOptions::default()
        })
    }

    pub fn start_with(opts: MockOptions) -> Self {
        Self::start_tcp(opts, Flavor::Mysql)
    }

    /// A server shaped like `flavor`, logging in with `password`.
    pub fn start_as(flavor: Flavor, password: &str) -> Self {
        Self::start_tcp(
            MockOptions {
                password: password.into(),
                ..MockOptions::default()
            },
            flavor,
        )
    }

    /// A server shaped like MariaDB 10.x: the `5.5.5-` version prefix
    /// MariaDB sends so old clients take it for MySQL 5.5, the CLIENT_MYSQL
    /// capability bit cleared with MariaDB's extended capabilities in the
    /// reserved bytes, `mysql_native_password`, and no
    /// `transaction_read_only` variable (only `tx_read_only`, before 11.1).
    pub fn start_mariadb(password: &str) -> Self {
        Self::start_tcp(
            MockOptions {
                password: password.into(),
                legacy_tx_read_only: true,
                ..MockOptions::default()
            },
            Flavor::MariaDb,
        )
    }

    fn start_tcp(opts: MockOptions, flavor: Flavor) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();

        let state = Arc::new(SharedState {
            stop: AtomicBool::new(false),
            next_conn_id: AtomicU32::new(100),
            killed_conn_id: AtomicU32::new(0),
            saw_multi_statements: AtomicBool::new(false),
            saw_local_files: AtomicBool::new(false),
            saw_tx_read_only_fallback: AtomicBool::new(false),
            saw_kill_query: AtomicBool::new(false),
            opts,
            flavor,
        });

        let srv = Arc::clone(&state);
        thread::spawn(move || {
            while !srv.stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let st = Arc::clone(&srv);
                        thread::spawn(move || -> std::io::Result<()> {
                            stream.set_nonblocking(false)?;
                            handle_client(stream, st)
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeMysql {
            port,
            #[cfg(unix)]
            socket_path: None,
            state,
        }
    }

    #[cfg(unix)]
    pub fn start_unix(opts: MockOptions) -> Self {
        let sock_path = std::env::temp_dir().join(format!(
            "gridpnt-mysql-mock-{}-{}.sock",
            std::process::id(),
            NEXT_SOCK_ID.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).unwrap();
        listener.set_nonblocking(true).unwrap();

        let state = Arc::new(SharedState {
            stop: AtomicBool::new(false),
            next_conn_id: AtomicU32::new(200),
            killed_conn_id: AtomicU32::new(0),
            saw_multi_statements: AtomicBool::new(false),
            saw_local_files: AtomicBool::new(false),
            saw_tx_read_only_fallback: AtomicBool::new(false),
            saw_kill_query: AtomicBool::new(false),
            opts,
            flavor: Flavor::Mysql,
        });

        let srv = Arc::clone(&state);
        thread::spawn(move || {
            while !srv.stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let st = Arc::clone(&srv);
                        thread::spawn(move || -> std::io::Result<()> {
                            stream.set_nonblocking(false)?;
                            handle_client(stream, st)
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeMysql {
            port: 0,
            socket_path: Some(sock_path),
            state,
        }
    }

    pub fn saw_multi_statements(&self) -> bool {
        self.state.saw_multi_statements.load(Ordering::SeqCst)
    }

    pub fn saw_local_files(&self) -> bool {
        self.state.saw_local_files.load(Ordering::SeqCst)
    }

    pub fn saw_tx_read_only_fallback(&self) -> bool {
        self.state.saw_tx_read_only_fallback.load(Ordering::SeqCst)
    }

    pub fn saw_kill_query(&self) -> bool {
        self.state.saw_kill_query.load(Ordering::SeqCst)
    }
}

#[cfg(unix)]
static NEXT_SOCK_ID: AtomicU32 = AtomicU32::new(1);

impl Drop for FakeMysql {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        if let Some(ref p) = self.socket_path {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn handle_client<S: Read + Write>(mut stream: S, state: Arc<SharedState>) -> std::io::Result<()> {
    let conn_id = state.next_conn_id.fetch_add(1, Ordering::SeqCst);

    // 1. Initial Handshake v10 (seq 0)
    let initial_plugin = match state.opts.auth_mode {
        MysqlAuthMode::NativePassword => "mysql_native_password",
        MysqlAuthMode::CachingSha2Fast | MysqlAuthMode::AuthSwitchToNative => "caching_sha2_password",
        MysqlAuthMode::ClearPassword => "mysql_clear_password",
        MysqlAuthMode::UnixSocket => "unix_socket",
    };
    let hs = build_handshake_v10(conn_id, initial_plugin, state.opts.vitess, state.flavor);
    write_packet(&mut stream, 0, &hs)?;

    // 2. Read HandshakeResponse41 (seq 1)
    let (seq, resp) = read_packet(&mut stream)?;
    if resp.len() < 32 {
        return Ok(());
    }
    let client_caps = u32::from_le_bytes(resp[0..4].try_into().unwrap());
    if client_caps & CAP_MULTI_STATEMENTS != 0 {
        state.saw_multi_statements.store(true, Ordering::SeqCst);
    }
    if client_caps & CAP_LOCAL_FILES != 0 {
        state.saw_local_files.store(true, Ordering::SeqCst);
    }

    // Parse username & auth response bytes
    let mut pos = 32;
    let user_nul = resp[pos..].iter().position(|&b| b == 0).unwrap_or(0);
    pos += user_nul + 1;
    let auth_len = resp.get(pos).copied().unwrap_or(0) as usize;
    pos += 1;
    let auth_bytes = resp.get(pos..pos + auth_len).unwrap_or(&[]).to_vec();

    // 3. Authenticate according to mode
    match state.opts.auth_mode {
        MysqlAuthMode::NativePassword => {
            let expected = auth::mysql_native_password(&state.opts.password, SCRAMBLE);
            if auth_bytes != expected {
                write_err(
                    &mut stream,
                    seq.wrapping_add(1),
                    1045,
                    "28000",
                    "Access denied for user 'readonly'@'localhost' (using password: YES)",
                )?;
                return Ok(());
            }
            write_ok(&mut stream, seq.wrapping_add(1), 0)?;
        }
        MysqlAuthMode::CachingSha2Fast => {
            let expected = auth::caching_sha2_password(&state.opts.password, SCRAMBLE);
            if auth_bytes != expected {
                write_err(
                    &mut stream,
                    seq.wrapping_add(1),
                    1045,
                    "28000",
                    "Access denied for user 'readonly'@'localhost'",
                )?;
                return Ok(());
            }
            // Fast auth success (0x01, 0x03) followed by OK_Packet
            write_packet(&mut stream, seq.wrapping_add(1), &[0x01, 0x03])?;
            write_ok(&mut stream, seq.wrapping_add(2), 0)?;
        }
        MysqlAuthMode::AuthSwitchToNative => {
            let mut sw = vec![0xFE];
            sw.extend_from_slice(b"mysql_native_password\0");
            sw.extend_from_slice(SWITCH_SCRAMBLE);
            sw.push(0);
            write_packet(&mut stream, seq.wrapping_add(1), &sw)?;
            let (seq2, reply) = read_packet(&mut stream)?;
            let expected = auth::mysql_native_password(&state.opts.password, SWITCH_SCRAMBLE);
            if reply != expected {
                write_err(&mut stream, seq2.wrapping_add(1), 1045, "28000", "Access denied")?;
                return Ok(());
            }
            write_ok(&mut stream, seq2.wrapping_add(1), 0)?;
        }
        MysqlAuthMode::ClearPassword => {
            let mut expected = state.opts.password.as_bytes().to_vec();
            expected.push(0);
            if auth_bytes != expected {
                write_err(&mut stream, seq.wrapping_add(1), 1045, "28000", "Access denied")?;
                return Ok(());
            }
            write_ok(&mut stream, seq.wrapping_add(1), 0)?;
        }
        MysqlAuthMode::UnixSocket => {
            write_ok(&mut stream, seq.wrapping_add(1), 0)?;
        }
    }

    // 4. Command loop
    let mut in_ro_tx = false;
    let mut session_ro = false;
    let mut select_limit: Option<usize> = None;

    while !state.stop.load(Ordering::SeqCst) {
        let Ok((cmd_seq, pkt)) = read_packet(&mut stream) else {
            break;
        };
        let Some(&cmd) = pkt.first() else {
            break;
        };
        if cmd == 0x01 {
            // COM_QUIT
            break;
        }
        if cmd != 0x03 {
            write_err(&mut stream, cmd_seq + 1, 1047, "08S01", "Unsupported command")?;
            continue;
        }

        let sql = String::from_utf8_lossy(&pkt[1..]).trim().to_string();
        let upper = sql.to_ascii_uppercase();

        if upper.starts_with("KILL QUERY ") {
            if let Ok(target) = upper.trim_start_matches("KILL QUERY ").trim().parse::<u32>() {
                state.killed_conn_id.store(target, Ordering::SeqCst);
                state.saw_kill_query.store(true, Ordering::SeqCst);
            }
            write_ok(&mut stream, cmd_seq + 1, 0)?;
            continue;
        }
        if let Some(code) = flavor_refusal(state.flavor, &upper) {
            let message = match code {
                1235 => {
                    "function READ ONLY has only noop implementation in tidb now, use tidb_enable_noop_functions to enable these functions"
                }
                1193 => "Unknown system variable",
                _ => "You have an error in your SQL syntax",
            };
            write_err(&mut stream, cmd_seq + 1, code, "HY000", message)?;
            continue;
        }
        if upper == "START TRANSACTION" {
            write_ok(&mut stream, cmd_seq + 1, 0)?;
            continue;
        }
        if upper == "SET SESSION TRANSACTION_READ_ONLY = 1" {
            if state.opts.legacy_tx_read_only {
                write_err(
                    &mut stream,
                    cmd_seq + 1,
                    1193,
                    "HY000",
                    "Unknown system variable 'transaction_read_only'",
                )?;
            } else {
                session_ro = true;
                write_ok(&mut stream, cmd_seq + 1, 0)?;
            }
            continue;
        }
        if upper == "SET SESSION TRANSACTION_READ_ONLY = 0" {
            session_ro = false;
            write_ok(&mut stream, cmd_seq + 1, 0)?;
            continue;
        }
        if upper == "SET SESSION TX_READ_ONLY = 1" {
            state.saw_tx_read_only_fallback.store(true, Ordering::SeqCst);
            session_ro = true;
            write_ok(&mut stream, cmd_seq + 1, 0)?;
            continue;
        }
        if upper == "SET SESSION TX_READ_ONLY = 0" {
            session_ro = false;
            write_ok(&mut stream, cmd_seq + 1, 0)?;
            continue;
        }
        if upper == "START TRANSACTION READ ONLY" {
            in_ro_tx = true;
            write_ok(&mut stream, cmd_seq + 1, 0)?;
            continue;
        }
        if upper == "START TRANSACTION READ WRITE" {
            in_ro_tx = false;
            write_ok(&mut stream, cmd_seq + 1, 0)?;
            continue;
        }
        if upper == "ROLLBACK" || upper == "COMMIT" {
            in_ro_tx = false;
            write_ok(&mut stream, cmd_seq + 1, 0)?;
            continue;
        }
        if let Some(rest) = upper.strip_prefix("SET SESSION SQL_SELECT_LIMIT = ") {
            let rest = rest.trim();
            select_limit = if rest == "DEFAULT" {
                None
            } else {
                rest.parse::<usize>().ok()
            };
            write_ok(&mut stream, cmd_seq + 1, 0)?;
            continue;
        }

        // Handle user/catalog queries
        if upper.contains("SLOW_QUERY") || upper.contains("SLEEP(") {
            // Clear stale kill for this conn_id and wait until KILL QUERY arrives.
            if state.killed_conn_id.load(Ordering::SeqCst) == conn_id {
                state.killed_conn_id.store(0, Ordering::SeqCst);
            }
            for _ in 0..300 {
                if state.killed_conn_id.load(Ordering::SeqCst) == conn_id || state.stop.load(Ordering::SeqCst) {
                    state.killed_conn_id.store(0, Ordering::SeqCst);
                    write_err(
                        &mut stream,
                        cmd_seq + 1,
                        1317,
                        "70100",
                        "Query execution was interrupted",
                    )?;
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            continue;
        }

        if upper.starts_with("DELETE ") || upper.starts_with("UPDATE ") || upper.starts_with("INSERT ") {
            if in_ro_tx || session_ro {
                write_err(
                    &mut stream,
                    cmd_seq + 1,
                    1792,
                    "25006",
                    "Cannot execute statement in a READ ONLY transaction.",
                )?;
            } else {
                write_ok(&mut stream, cmd_seq + 1, 2)?;
            }
            continue;
        }

        if upper.contains("OK_PACKET_PROBE") {
            write_ok(&mut stream, cmd_seq + 1, 0)?;
            continue;
        }

        if upper.contains("LEAK_ERROR") {
            write_err(
                &mut stream,
                cmd_seq + 1,
                1292,
                "22007",
                "Truncated incorrect INTEGER value: 'SECRET-SSN-999-88-7777'",
            )?;
            continue;
        }

        if upper.trim() == "SHOW DATABASES" && state.opts.vitess {
            write_resultset(
                &mut stream,
                cmd_seq + 1,
                &[col_def("Database", types::TYPE_VAR_STRING, 45, 0)],
                &[
                    vec![Some(b"app".as_slice())],
                    vec![Some(b"_vt".as_slice())],
                    vec![Some(b"information_schema".as_slice())],
                ],
            )?;
            continue;
        }

        if upper.contains("FROM INFORMATION_SCHEMA.SCHEMATA") {
            let names: &[&[u8]] = match state.flavor {
                Flavor::Dolt => &[b"app", b"app/feature-x", b"billing"],
                Flavor::OceanBase => &[
                    b"LBACSYS",
                    b"ORAAUDITOR",
                    b"__recyclebin",
                    b"app",
                    b"billing",
                    b"oceanbase",
                ],
                _ => &[b"app", b"billing"],
            };
            let rows: Vec<Vec<Option<&[u8]>>> = names.iter().map(|n| vec![Some(*n)]).collect();
            write_resultset(
                &mut stream,
                cmd_seq + 1,
                &[col_def("SCHEMA_NAME", types::TYPE_VAR_STRING, 45, 0)],
                &rows,
            )?;
            continue;
        }

        if upper.contains("FROM INFORMATION_SCHEMA.TABLES") {
            let cols = [
                col_def("TABLE_NAME", types::TYPE_VAR_STRING, 45, 0),
                col_def("TABLE_TYPE", types::TYPE_VAR_STRING, 45, 0),
                col_def("TABLE_COMMENT", types::TYPE_VAR_STRING, 45, 0),
            ];
            let rows: Vec<Vec<Option<&[u8]>>> = if sql.contains("'app'") {
                vec![
                    vec![Some(b"adults"), Some(b"VIEW"), Some(b"VIEW")],
                    vec![Some(b"numbers"), Some(b"BASE TABLE"), Some(b"")],
                    vec![Some(b"orders"), Some(b"BASE TABLE"), Some(b"Customer orders")],
                    vec![Some(b"people"), Some(b"BASE TABLE"), Some(b"People table")],
                ]
            } else {
                vec![vec![Some(b"accounts"), Some(b"BASE TABLE"), Some(b"")]]
            };
            write_resultset(&mut stream, cmd_seq + 1, &cols, &rows)?;
            continue;
        }

        if upper.contains("FROM INFORMATION_SCHEMA.KEY_COLUMN_USAGE") {
            let cols = [
                col_def("COLUMN_NAME", types::TYPE_VAR_STRING, 45, 0),
                col_def("REFERENCED_TABLE_SCHEMA", types::TYPE_VAR_STRING, 45, 0),
                col_def("REFERENCED_TABLE_NAME", types::TYPE_VAR_STRING, 45, 0),
                col_def("REFERENCED_COLUMN_NAME", types::TYPE_VAR_STRING, 45, 0),
            ];
            let rows: Vec<Vec<Option<&[u8]>>> = if sql.contains("'orders'") {
                vec![
                    vec![Some(b"person_id"), Some(b"app"), Some(b"people"), Some(b"id")],
                    vec![Some(b"account_id"), Some(b"billing"), Some(b"accounts"), Some(b"id")],
                ]
            } else {
                vec![]
            };
            write_resultset(&mut stream, cmd_seq + 1, &cols, &rows)?;
            continue;
        }

        if upper.contains("FROM INFORMATION_SCHEMA.COLUMNS") {
            let cols = [
                col_def("COLUMN_NAME", types::TYPE_VAR_STRING, 45, 0),
                col_def("COLUMN_TYPE", types::TYPE_VAR_STRING, 45, 0),
                col_def("IS_NULLABLE", types::TYPE_VAR_STRING, 45, 0),
                col_def("COLUMN_KEY", types::TYPE_VAR_STRING, 45, 0),
                col_def("COLUMN_COMMENT", types::TYPE_VAR_STRING, 45, 0),
            ];
            let rows: Vec<Vec<Option<&[u8]>>> = if sql.contains("'orders'") {
                vec![
                    vec![
                        Some(b"id"),
                        Some(b"bigint unsigned"),
                        Some(b"NO"),
                        Some(b"PRI"),
                        Some(b""),
                    ],
                    vec![Some(b"person_id"), Some(b"int"), Some(b"NO"), Some(b"MUL"), Some(b"")],
                    vec![Some(b"account_id"), Some(b"int"), Some(b"YES"), Some(b"MUL"), Some(b"")],
                    vec![Some(b"meta"), Some(b"json"), Some(b"YES"), Some(b""), Some(b"")],
                    vec![Some(b"loc"), Some(b"point"), Some(b"YES"), Some(b""), Some(b"")],
                ]
            } else {
                vec![
                    vec![Some(b"id"), Some(b"int"), Some(b"NO"), Some(b"PRI"), Some(b"")],
                    vec![
                        Some(b"name"),
                        Some(b"varchar(100)"),
                        Some(b"NO"),
                        Some(b""),
                        Some(b"Display name"),
                    ],
                    vec![Some(b"score"), Some(b"double"), Some(b"YES"), Some(b""), Some(b"")],
                    vec![Some(b"photo"), Some(b"blob"), Some(b"YES"), Some(b""), Some(b"")],
                ]
            };
            write_resultset(&mut stream, cmd_seq + 1, &cols, &rows)?;
            continue;
        }

        if upper.contains("COUNT(*)") && upper.contains("SUM(CASE") {
            // Profiling aggregate response for `app.orders` (5 cols: 3 comparable + 2 non-comparable json/point)
            let cols = [
                col_def("c0", types::TYPE_LONGLONG, 63, 0),
                col_def("c1", types::TYPE_LONGLONG, 63, 0),
                col_def("c2", types::TYPE_LONGLONG, 63, 0),
                col_def("c3", types::TYPE_LONGLONG, 63, 0),
                col_def("c4", types::TYPE_LONGLONG, 63, 0),
                col_def("c5", types::TYPE_LONGLONG, 63, 0),
                col_def("c6", types::TYPE_LONGLONG, 63, 0),
                col_def("c7", types::TYPE_NEWDECIMAL, 63, 0),
                col_def("c8", types::TYPE_NEWDECIMAL, 63, 0),
            ];
            let rows = vec![vec![
                Some(b"10".as_slice()),
                Some(b"10"),
                Some(b"10"),
                Some(b"10"),
                Some(b"4"),
                Some(b"8"),
                Some(b"3"),
                Some(b"7"),
                Some(b"5"),
            ]];
            write_resultset(&mut stream, cmd_seq + 1, &cols, &rows)?;
            continue;
        }

        if upper.contains("TYPED_SAMPLE") {
            let cols = [
                col_def("id", types::TYPE_LONG, 63, 0),
                col_def("name", types::TYPE_VAR_STRING, 45, 0),
                col_def("score", types::TYPE_DOUBLE, 63, 0),
                col_def("photo", types::TYPE_BLOB, types::BINARY_COLLATION, 0),
                col_def("missing", types::TYPE_VAR_STRING, 45, 0),
            ];
            let rows = vec![vec![
                Some(b"1".as_slice()),
                Some(b"Ada".as_slice()),
                Some(b"9.5".as_slice()),
                Some(&[0xDE, 0xAD][..]),
                None,
            ]];
            write_resultset(&mut stream, cmd_seq + 1, &cols, &rows)?;
            continue;
        }

        // 400 rows of 60,000 bytes: past the shared byte budget (PERF-003).
        if upper.contains("WIDE_ROWS") {
            let cols = [col_def("w", types::TYPE_VAR_STRING, 45, 0)];
            let wide = "x".repeat(60_000);
            let count = select_limit.map_or(400, |lim| lim.min(400));
            let rows: Vec<Vec<Option<&[u8]>>> = (0..count).map(|_| vec![Some(wide.as_bytes())]).collect();
            write_resultset(&mut stream, cmd_seq + 1, &cols, &rows)?;
            continue;
        }

        if upper.contains("MANY_ROWS") {
            let cols = [col_def("n", types::TYPE_LONG, 63, 0)];
            let all: Vec<String> = (1..=10).map(|i| i.to_string()).collect();
            let count = select_limit.map_or(all.len(), |lim| lim.min(all.len()));
            let rows: Vec<Vec<Option<&[u8]>>> = all[..count].iter().map(|s| vec![Some(s.as_bytes())]).collect();
            write_resultset(&mut stream, cmd_seq + 1, &cols, &rows)?;
            continue;
        }

        if upper.contains("EXACT_FIVE") {
            let cols = [col_def("n", types::TYPE_LONG, 63, 0)];
            let all = ["1", "2", "3", "4", "5"];
            let count = select_limit.map_or(all.len(), |lim| lim.min(all.len()));
            let rows: Vec<Vec<Option<&[u8]>>> = all[..count].iter().map(|s| vec![Some(s.as_bytes())]).collect();
            write_resultset(&mut stream, cmd_seq + 1, &cols, &rows)?;
            continue;
        }

        // Default: SELECT 1
        write_resultset(
            &mut stream,
            cmd_seq + 1,
            &[col_def("1", types::TYPE_LONGLONG, 63, 0)],
            &[vec![Some(b"1".as_slice())]],
        )?;
    }

    Ok(())
}

/// The error code a flavor answers a session or transaction statement
/// with, where it differs from MySQL.
fn flavor_refusal(flavor: Flavor, upper: &str) -> Option<u16> {
    let read_only_variable =
        upper.starts_with("SET SESSION TRANSACTION_READ_ONLY") || upper.starts_with("SET SESSION TX_READ_ONLY");
    match flavor {
        Flavor::TiDb
            if upper.starts_with("SET SESSION TRANSACTION_READ_ONLY") || upper == "START TRANSACTION READ ONLY" =>
        {
            Some(1235)
        }
        Flavor::StarRocks | Flavor::Doris if read_only_variable => Some(1193),
        Flavor::StarRocks | Flavor::Doris if upper.starts_with("START TRANSACTION") => Some(1064),
        _ => None,
    }
}

fn build_handshake_v10(conn_id: u32, plugin: &str, vitess: bool, flavor: Flavor) -> Vec<u8> {
    let mariadb = flavor == Flavor::MariaDb;
    // MariaDB clears CLIENT_MYSQL (bit 0) to say it is not MySQL.
    let long_password = if mariadb { 0 } else { CAP_LONG_PASSWORD };
    let caps = long_password
        | CAP_LONG_FLAG
        | CAP_CONNECT_WITH_DB
        | CAP_PROTOCOL_41
        | CAP_TRANSACTIONS
        | CAP_SECURE_CONNECTION
        | CAP_PLUGIN_AUTH
        | CAP_PLUGIN_AUTH_LENENC;
    let mut buf = Vec::new();
    buf.push(10); // protocol v10
    let version: &[u8] = match flavor {
        _ if vitess => b"8.0.40-Vitess\0",
        Flavor::MariaDb => b"5.5.5-10.11.6-MariaDB-log\0",
        Flavor::TiDb => b"8.0.11-TiDB-v7.5.0\0",
        Flavor::StarRocks => b"5.1.0\0",
        Flavor::Doris => b"5.7.99\0",
        Flavor::Mysql => b"8.4.0-mock\0",
        Flavor::Dolt => b"8.0.33\0",
        Flavor::OceanBase => b"5.7.25-OceanBase_CE-v4.2.1.0\0",
    };
    buf.extend_from_slice(version);
    buf.extend_from_slice(&conn_id.to_le_bytes());
    buf.extend_from_slice(&SCRAMBLE[..8]);
    buf.push(0); // filler
    buf.extend_from_slice(&((caps & 0xFFFF) as u16).to_le_bytes());
    buf.push(45); // utf8mb4_general_ci
    buf.extend_from_slice(&0x0002u16.to_le_bytes()); // SERVER_STATUS_AUTOCOMMIT
    buf.extend_from_slice(&((caps >> 16) as u16).to_le_bytes());
    buf.push(21); // auth_plugin_data_len
    if mariadb {
        // Six zero bytes, then MariaDB's extended capabilities
        // (progress reporting, COM_MULTI, bulk operations).
        buf.extend_from_slice(&[0u8; 6]);
        buf.extend_from_slice(&0x0000_0007u32.to_le_bytes());
    } else {
        buf.extend_from_slice(&[0u8; 10]); // reserved
    }
    buf.extend_from_slice(&SCRAMBLE[8..20]);
    buf.push(0); // trailing NUL of part 2
    buf.extend_from_slice(plugin.as_bytes());
    buf.push(0);
    buf
}

struct MockCol<'a> {
    name: &'a str,
    col_type: u8,
    charset: u16,
    flags: u16,
}

fn col_def(name: &str, col_type: u8, charset: u16, flags: u16) -> MockCol<'_> {
    MockCol {
        name,
        col_type,
        charset,
        flags,
    }
}

fn write_resultset<W: Write>(
    stream: &mut W,
    mut seq: u8,
    cols: &[MockCol<'_>],
    rows: &[Vec<Option<&[u8]>>],
) -> std::io::Result<()> {
    write_packet(stream, seq, &[cols.len() as u8])?;
    seq = seq.wrapping_add(1);

    for c in cols {
        let mut pkt = Vec::new();
        push_lenenc_bytes(&mut pkt, b"def");
        push_lenenc_bytes(&mut pkt, b"app");
        push_lenenc_bytes(&mut pkt, b"t");
        push_lenenc_bytes(&mut pkt, b"t");
        push_lenenc_bytes(&mut pkt, c.name.as_bytes());
        push_lenenc_bytes(&mut pkt, c.name.as_bytes());
        pkt.push(0x0C);
        pkt.extend_from_slice(&c.charset.to_le_bytes());
        pkt.extend_from_slice(&255u32.to_le_bytes());
        pkt.push(c.col_type);
        pkt.extend_from_slice(&c.flags.to_le_bytes());
        pkt.push(0); // decimals
        pkt.extend_from_slice(&[0, 0]); // filler
        write_packet(stream, seq, &pkt)?;
        seq = seq.wrapping_add(1);
    }

    // EOF after column definitions
    write_packet(stream, seq, &[0xFE, 0, 0, 2, 0])?;
    seq = seq.wrapping_add(1);

    for row in rows {
        let mut pkt = Vec::new();
        for cell in row {
            match cell {
                None => pkt.push(0xFB),
                Some(bytes) => push_lenenc_bytes(&mut pkt, bytes),
            }
        }
        write_packet(stream, seq, &pkt)?;
        seq = seq.wrapping_add(1);
    }

    // EOF after rows
    write_packet(stream, seq, &[0xFE, 0, 0, 2, 0])
}

fn push_lenenc_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = bytes.len();
    if len < 0xFB {
        out.push(len as u8);
    } else {
        out.push(0xFC);
        out.extend_from_slice(&(len as u16).to_le_bytes());
    }
    out.extend_from_slice(bytes);
}

fn write_ok<W: Write>(stream: &mut W, seq: u8, affected: u8) -> std::io::Result<()> {
    write_packet(stream, seq, &[0x00, affected, 0x00, 0x02, 0x00, 0x00, 0x00])
}

fn write_err<W: Write>(stream: &mut W, seq: u8, code: u16, sqlstate: &str, msg: &str) -> std::io::Result<()> {
    let mut pkt = Vec::new();
    pkt.push(0xFF);
    pkt.extend_from_slice(&code.to_le_bytes());
    pkt.push(b'#');
    pkt.extend_from_slice(sqlstate.as_bytes());
    pkt.extend_from_slice(msg.as_bytes());
    write_packet(stream, seq, &pkt)
}

fn write_packet<W: Write>(stream: &mut W, seq: u8, payload: &[u8]) -> std::io::Result<()> {
    let len = payload.len();
    let hdr = [
        (len & 0xFF) as u8,
        ((len >> 8) & 0xFF) as u8,
        ((len >> 16) & 0xFF) as u8,
        seq,
    ];
    stream.write_all(&hdr)?;
    stream.write_all(payload)?;
    stream.flush()
}

fn read_packet<R: Read>(stream: &mut R) -> std::io::Result<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr)?;
    let len = usize::from(hdr[0]) | (usize::from(hdr[1]) << 8) | (usize::from(hdr[2]) << 16);
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    Ok((hdr[3], payload))
}
