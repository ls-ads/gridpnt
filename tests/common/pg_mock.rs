//! In-process PostgreSQL wire protocol v3.0 loopback test server, used by both
//! `tests/postgres.rs` and the shared conformance suite (`tests/conformance.rs`).

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use gridpnt::backend::postgres::auth;

#[derive(Clone, Copy)]
pub enum AuthMode {
    Trust,
    Cleartext,
    Md5,
    ScramSha256,
}

pub struct FakePg {
    pub port: u16,
    pub received_options: Arc<Mutex<Vec<String>>>,
    pub canceled: Arc<AtomicBool>,
    pub queries: Arc<Mutex<Vec<String>>>,
    shutdown: Arc<AtomicBool>,
}

impl FakePg {
    pub fn start(auth_mode: AuthMode, password: &'static str) -> Self {
        Self::start_as(auth_mode, password, Shape::Postgres)
    }

    /// A server shaped like YugabyteDB's YSQL: it reports a `-YB-` server
    /// version at startup and answers `version()` with YugabyteDB's banner.
    pub fn start_yugabyte(auth_mode: AuthMode, password: &'static str) -> Self {
        Self::start_as(auth_mode, password, Shape::Yugabyte)
    }

    /// A server shaped like QuestDB's PostgreSQL wire (port 8812): it
    /// reports server version 11.3 and emulates `pg_catalog` without
    /// `format_type`, so column types come from `pg_type` names.
    pub fn start_questdb(auth_mode: AuthMode, password: &'static str) -> Self {
        Self::start_as(auth_mode, password, Shape::QuestDb)
    }

    /// A server shaped like CockroachDB: server version 13.0.0 with its own
    /// `crdb_version`, and its `crdb_internal` and `pg_extension` schemas
    /// listed beside `public`.
    pub fn start_cockroach(auth_mode: AuthMode, password: &'static str) -> Self {
        Self::start_as(auth_mode, password, Shape::Cockroach)
    }

    /// A server shaped like Amazon Redshift's PostgreSQL 8.0 wire: it
    /// refuses `SET LOCAL statement_timeout` and `= ANY(int2vector)`.
    pub fn start_redshift(auth_mode: AuthMode, password: &'static str) -> Self {
        Self::start_as(auth_mode, password, Shape::Redshift)
    }

    /// A server shaped like another PostgreSQL-protocol engine.
    pub fn start_shaped(auth_mode: AuthMode, password: &'static str, shape: Shape) -> Self {
        Self::start_as(auth_mode, password, shape)
    }

    fn start_as(auth_mode: AuthMode, password: &'static str, shape: Shape) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();

        let received_options = Arc::new(Mutex::new(Vec::new()));
        let canceled = Arc::new(AtomicBool::new(false));
        let queries = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));

        let opts = Arc::clone(&received_options);
        let canc = Arc::clone(&canceled);
        let qlog = Arc::clone(&queries);
        let stop = Arc::clone(&shutdown);

        thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let opts = Arc::clone(&opts);
                        let canc = Arc::clone(&canc);
                        let qlog = Arc::clone(&qlog);
                        thread::spawn(move || {
                            let _ = handle_conn(stream, auth_mode, password, shape, &opts, &canc, &qlog);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakePg {
            port,
            received_options,
            canceled,
            queries,
            shutdown,
        }
    }
}

impl Drop for FakePg {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }
}

/// YugabyteDB 2.20's YSQL `server_version`.
pub const YUGABYTE_VERSION: &str = "11.2-YB-2.20.1.0-b0";

/// Which server the mock answers like.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    Postgres,
    Yugabyte,
    QuestDb,
    Cockroach,
    Redshift,
    /// Materialize: its `mz_` catalog schemas beside `public`.
    Materialize,
    /// RisingWave: its `rw_catalog` schema beside `public`.
    RisingWave,
    /// CrateDB: tables live in `doc`, with its `sys` and `blob` schemas.
    CrateDb,
    /// ParadeDB: PostgreSQL with pg_search's `paradedb` schema and the
    /// `@@@` search operator.
    ParadeDb,
    /// Apache AGE: its `ag_catalog` schema, and a schema per graph whose
    /// tables are the graph's labels.
    Age,
}

impl Shape {
    /// The `server_version` reported at startup, if this shape reports one.
    fn version(self) -> Option<&'static str> {
        match self {
            Shape::Postgres => None,
            Shape::Yugabyte => Some(YUGABYTE_VERSION),
            Shape::QuestDb => Some("11.3"),
            Shape::Cockroach => Some("13.0.0"),
            Shape::Redshift => Some("8.0.2"),
            Shape::Materialize => Some("9.5.0"),
            Shape::RisingWave => Some("13.14.0"),
            Shape::CrateDb => Some("14.0"),
            Shape::ParadeDb | Shape::Age => Some("16.4"),
        }
    }

    /// What `version()` answers.
    fn banner(self, version: &str) -> String {
        match self {
            Shape::Materialize => {
                "PostgreSQL 9.5 on x86_64-unknown-linux-gnu, compiled by: rustc 1.82.0 (Materialize v0.120.0)".into()
            }
            Shape::RisingWave => {
                "PostgreSQL 13.14.0-RisingWave-2.0.1 (6ba4b1e6c5d0fd6d4b7c2c9b2f0d0f0e0c6e8a10)".into()
            }
            Shape::CrateDb => "CrateDB 5.8.1".into(),
            _ => format!("PostgreSQL {version} on x86_64-pc-linux-gnu, compiled by clang version 16.0.6, 64-bit"),
        }
    }

    /// The schemas `pg_namespace` lists (after the usual exclusions), when
    /// they differ from plain PostgreSQL's.
    fn namespaces(self) -> Option<&'static [&'static str]> {
        Some(match self {
            Shape::Cockroach => &["crdb_internal", "pg_extension", "public"],
            Shape::Materialize => &["mz_catalog", "mz_internal", "mz_introspection", "mz_unsafe", "public"],
            Shape::RisingWave => &["public", "rw_catalog"],
            Shape::CrateDb => &["blob", "doc", "sys"],
            Shape::ParadeDb => &["paradedb", "public"],
            Shape::Age => &["ag_catalog", "public", "social"],
            _ => return None,
        })
    }
}

const FAKE_PID: i32 = 4242;
const FAKE_SECRET: i32 = 998877;

fn handle_conn(
    mut s: TcpStream,
    auth_mode: AuthMode,
    password: &str,
    shape: Shape,
    options_log: &Mutex<Vec<String>>,
    canceled: &AtomicBool,
    queries: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    s.set_nonblocking(false)?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;

    // Read initial length-prefixed startup / SSLRequest / CancelRequest.
    let mut len_buf = [0u8; 4];
    s.read_exact(&mut len_buf)?;
    let mut len = i32::from_be_bytes(len_buf) as usize;
    let mut payload = vec![0u8; len.saturating_sub(4)];
    s.read_exact(&mut payload)?;

    let mut code = i32::from_be_bytes(payload[0..4].try_into().unwrap());

    // CancelRequest (80877102)
    if code == 80_877_102 && payload.len() >= 12 {
        let pid = i32::from_be_bytes(payload[4..8].try_into().unwrap());
        let secret = i32::from_be_bytes(payload[8..12].try_into().unwrap());
        if pid == FAKE_PID && secret == FAKE_SECRET {
            canceled.store(true, Ordering::SeqCst);
        }
        return Ok(());
    }

    // SSLRequest (80877103): reply 'N' (no TLS on loopback mock), then read StartupMessage.
    if code == 80_877_103 {
        s.write_all(b"N")?;
        s.flush()?;
        s.read_exact(&mut len_buf)?;
        len = i32::from_be_bytes(len_buf) as usize;
        payload = vec![0u8; len.saturating_sub(4)];
        s.read_exact(&mut payload)?;
        code = i32::from_be_bytes(payload[0..4].try_into().unwrap());
    }

    assert_eq!(code, 196_608, "expected PG protocol 3.0");
    let parts: Vec<&str> = payload[4..]
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| std::str::from_utf8(p).unwrap_or(""))
        .collect();
    let mut user = "postgres".to_string();
    for pair in parts.chunks(2) {
        if pair.len() == 2 {
            if pair[0] == "user" {
                user = pair[1].to_string();
            }
            if pair[0] == "options" {
                options_log.lock().unwrap().push(pair[1].to_string());
            }
        }
    }

    // Auth exchange
    match auth_mode {
        AuthMode::Trust => send_msg(&mut s, b'R', &0i32.to_be_bytes())?,
        AuthMode::Cleartext => {
            send_msg(&mut s, b'R', &3i32.to_be_bytes())?;
            let (tag, body) = read_msg(&mut s)?;
            assert_eq!(tag, b'p');
            let got = std::str::from_utf8(body.split(|&b| b == 0).next().unwrap()).unwrap();
            if got != password {
                send_error(&mut s, "28P01", "password authentication failed")?;
                return Ok(());
            }
            send_msg(&mut s, b'R', &0i32.to_be_bytes())?;
        }
        AuthMode::Md5 => {
            let salt = [0x11, 0x22, 0x33, 0x44];
            let mut body = 5i32.to_be_bytes().to_vec();
            body.extend_from_slice(&salt);
            send_msg(&mut s, b'R', &body)?;
            let (tag, resp) = read_msg(&mut s)?;
            assert_eq!(tag, b'p');
            let got = std::str::from_utf8(resp.split(|&b| b == 0).next().unwrap()).unwrap();
            let expected = auth::md5_password(&user, password, salt);
            if got != expected {
                send_error(&mut s, "28P01", "md5 authentication failed")?;
                return Ok(());
            }
            send_msg(&mut s, b'R', &0i32.to_be_bytes())?;
        }
        AuthMode::ScramSha256 => {
            let mut mechs = 10i32.to_be_bytes().to_vec();
            mechs.extend_from_slice(b"SCRAM-SHA-256\0\0");
            send_msg(&mut s, b'R', &mechs)?;

            let (tag, init) = read_msg(&mut s)?;
            assert_eq!(tag, b'p');
            let nul = init.iter().position(|&b| b == 0).unwrap();
            assert_eq!(&init[..nul], b"SCRAM-SHA-256");
            let cfirst = std::str::from_utf8(&init[nul + 5..]).unwrap();
            let cfirst_bare = cfirst.strip_prefix("n,,").unwrap();
            let cnonce = cfirst_bare.split(',').find_map(|p| p.strip_prefix("r=")).unwrap();

            let salt = b"0123456789abcdef";
            let salt_b64 = b64(salt);
            let snonce = format!("{cnonce}SERVERNONCE");
            let sfirst = format!("r={snonce},s={salt_b64},i=4096");
            let mut cont = 11i32.to_be_bytes().to_vec();
            cont.extend_from_slice(sfirst.as_bytes());
            send_msg(&mut s, b'R', &cont)?;

            let (tag, cfinal_raw) = read_msg(&mut s)?;
            assert_eq!(tag, b'p');
            let cfinal = std::str::from_utf8(&cfinal_raw).unwrap();
            let proof_b64 = cfinal.split(',').find_map(|p| p.strip_prefix("p=")).unwrap();
            let cfinal_no_proof = format!("c=biws,r={snonce}");
            let auth_msg = format!("{cfirst_bare},{sfirst},{cfinal_no_proof}");

            let salted = pbkdf2(password.as_bytes(), salt, 4096);
            let client_key = hmac(&salted, b"Client Key");
            let stored_key = Sha256::digest(client_key);
            let client_sig = hmac(&stored_key, auth_msg.as_bytes());
            let mut expected_proof = [0u8; 32];
            for i in 0..32 {
                expected_proof[i] = client_key[i] ^ client_sig[i];
            }
            if proof_b64 != b64(&expected_proof) {
                send_error(&mut s, "28P01", "SCRAM authentication failed")?;
                return Ok(());
            }
            let server_key = hmac(&salted, b"Server Key");
            let server_sig = hmac(&server_key, auth_msg.as_bytes());
            let sfinal = format!("v={}", b64(&server_sig));
            let mut fin = 12i32.to_be_bytes().to_vec();
            fin.extend_from_slice(sfinal.as_bytes());
            send_msg(&mut s, b'R', &fin)?;
            send_msg(&mut s, b'R', &0i32.to_be_bytes())?;
        }
    }

    // ParameterStatus, as a server reports it after login.
    if let Some(version) = shape.version() {
        for (name, value) in [
            ("server_version", version),
            ("server_encoding", "UTF8"),
            ("client_encoding", "UTF8"),
        ] {
            send_msg(&mut s, b'S', format!("{name}\0{value}\0").as_bytes())?;
        }
        if shape == Shape::Cockroach {
            send_msg(
                &mut s,
                b'S',
                b"crdb_version\0CockroachDB CCL v23.2.0 (x86_64-pc-linux-gnu, built 2024/01/16, go1.21.5)\0",
            )?;
        }
    }

    // BackendKeyData + ReadyForQuery
    let mut bkd = Vec::with_capacity(8);
    bkd.extend_from_slice(&FAKE_PID.to_be_bytes());
    bkd.extend_from_slice(&FAKE_SECRET.to_be_bytes());
    send_msg(&mut s, b'K', &bkd)?;
    send_msg(&mut s, b'Z', b"I")?;

    let mut tx_status = b'I';
    let mut stmt_timeout_ms: u64 = 600_000;
    let mut parsed_sql = String::new();
    let mut bound_params: Vec<String> = Vec::new();

    loop {
        let (tag, body) = match read_msg(&mut s) {
            Ok(m) => m,
            Err(_) => return Ok(()),
        };
        match tag {
            b'X' => return Ok(()),
            b'Q' => {
                let sql = std::str::from_utf8(body.split(|&b| b == 0).next().unwrap())
                    .unwrap_or("")
                    .trim();
                if sql.eq_ignore_ascii_case("BEGIN TRANSACTION READ ONLY") {
                    tx_status = b'T';
                    send_msg(&mut s, b'C', b"BEGIN\0")?;
                } else if shape == Shape::Redshift && sql.starts_with("SET LOCAL") {
                    tx_status = b'E';
                    send_error(&mut s, "42601", "syntax error at or near \"statement_timeout\"")?;
                } else if let Some(ms) = sql.strip_prefix("SET LOCAL statement_timeout = ") {
                    stmt_timeout_ms = ms.trim().parse().unwrap_or(600_000);
                    send_msg(&mut s, b'C', b"SET\0")?;
                } else if sql.eq_ignore_ascii_case("ROLLBACK") {
                    tx_status = b'I';
                    send_msg(&mut s, b'C', b"ROLLBACK\0")?;
                } else {
                    send_msg(&mut s, b'C', b"OK\0")?;
                }
                send_msg(&mut s, b'Z', &[tx_status])?;
            }
            b'P' => {
                // Skip statement name NUL, extract SQL string up to next NUL.
                let after_name = body.iter().position(|&b| b == 0).map_or(0, |i| i + 1);
                let end_sql = body[after_name..]
                    .iter()
                    .position(|&b| b == 0)
                    .map_or(body.len(), |i| after_name + i);
                parsed_sql = String::from_utf8_lossy(&body[after_name..end_sql]).into_owned();
                queries.lock().unwrap().push(parsed_sql.clone());
                send_msg(&mut s, b'1', &[])?;
            }
            b'B' => {
                bound_params = parse_bind_params(&body);
                send_msg(&mut s, b'2', &[])?;
            }
            b'D' => {
                // Defer RowDescription to Execute so error cases don't send bogus rows.
            }
            b'E' => {
                let after_portal = body.iter().position(|&b| b == 0).map_or(0, |i| i + 1);
                let max_rows = if after_portal + 4 <= body.len() {
                    i32::from_be_bytes(body[after_portal..after_portal + 4].try_into().unwrap()) as usize
                } else {
                    0
                };
                if answer_shape(shape, &mut s, &parsed_sql, &bound_params, max_rows, &mut tx_status)? {
                    continue;
                }
                if let Some(version) = shape.version()
                    && parsed_sql.to_ascii_lowercase().contains("version()")
                {
                    let banner = shape.banner(version);
                    send_result(&mut s, &[("version", 25)], &[vec![Some(banner.as_str())]], max_rows)?;
                    continue;
                }
                execute_fake(
                    &mut s,
                    &parsed_sql,
                    &bound_params,
                    max_rows,
                    stmt_timeout_ms,
                    canceled,
                    &mut tx_status,
                )?;
            }
            b'C' => send_msg(&mut s, b'3', &[])?,
            b'S' => send_msg(&mut s, b'Z', &[tx_status])?,
            _ => {}
        }
    }
}

/// A shape's own replies where they differ from PostgreSQL's; false when
/// the statement gets the ordinary answer.
fn answer_shape(
    shape: Shape,
    s: &mut TcpStream,
    sql: &str,
    params: &[String],
    max_rows: usize,
    tx_status: &mut u8,
) -> std::io::Result<bool> {
    match shape {
        Shape::QuestDb => answer_questdb(s, sql, params, max_rows, tx_status),
        _ if sql.contains("pg_catalog.pg_namespace") && !sql.contains("pg_class") && shape.namespaces().is_some() => {
            let rows: Vec<Vec<Option<&str>>> = shape
                .namespaces()
                .unwrap_or_default()
                .iter()
                .map(|name| vec![Some(*name), Some("")])
                .collect();
            send_result(s, &[("nspname", 25), ("comment", 25)], &rows, max_rows)?;
            Ok(true)
        }
        // CrateDB's tables are in `doc`; an AGE graph's labels are tables in
        // the graph's own schema.
        Shape::CrateDb | Shape::Age
            if sql.contains("pg_catalog.pg_class")
                && !sql.contains("pg_attribute")
                && matches!(params.first().map(String::as_str), Some("doc" | "social")) =>
        {
            let rows: &[Vec<Option<&str>>] = if shape == Shape::CrateDb {
                &[vec![Some("people"), Some("r"), Some("")]]
            } else {
                &[
                    vec![Some("_ag_label_edge"), Some("r"), Some("")],
                    vec![Some("_ag_label_vertex"), Some("r"), Some("")],
                    vec![Some("Person"), Some("r"), Some("")],
                ]
            };
            send_result(s, &[("relname", 25), ("relkind", 25), ("comment", 25)], rows, max_rows)?;
            Ok(true)
        }
        Shape::ParadeDb if sql.contains("@@@") => {
            send_result(
                s,
                &[("id", 23), ("name", 25)],
                &[vec![Some("1"), Some("Ada")]],
                max_rows,
            )?;
            Ok(true)
        }
        Shape::Redshift if sql.contains("ANY(i.indkey)") => {
            *tx_status = b'E';
            send_error(s, "42809", "op ANY/ALL (array) requires array on right side")?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// QuestDB's replies where they differ from PostgreSQL's.
fn answer_questdb(
    s: &mut TcpStream,
    sql: &str,
    params: &[String],
    max_rows: usize,
    tx_status: &mut u8,
) -> std::io::Result<bool> {
    if sql.contains("format_type") {
        *tx_status = b'E';
        send_error(s, "42883", "unknown function name: format_type(INT,INT)")?;
        return Ok(true);
    }
    if sql.contains("t.typname") && params.get(1).map(String::as_str) == Some("trades") {
        send_result(
            s,
            &[("attname", 25), ("typname", 25), ("attnotnull", 16), ("is_pk", 16)],
            &[
                vec![Some("symbol"), Some("varchar"), Some("f"), Some("f")],
                vec![Some("price"), Some("float8"), Some("f"), Some("f")],
                vec![Some("ts"), Some("timestamp"), Some("f"), Some("f")],
            ],
            max_rows,
        )?;
        return Ok(true);
    }
    if sql.contains("FROM trades") {
        send_result(
            s,
            &[("symbol", 25), ("price", 701)],
            &[
                vec![Some("BTC-USD"), Some("101.5")],
                vec![Some("ETH-USD"), Some("7.25")],
            ],
            max_rows,
        )?;
        return Ok(true);
    }
    Ok(false)
}

fn execute_fake(
    s: &mut TcpStream,
    sql: &str,
    params: &[String],
    max_rows: usize,
    timeout_ms: u64,
    canceled: &AtomicBool,
    tx_status: &mut u8,
) -> std::io::Result<()> {
    let upper = sql.trim().to_ascii_uppercase();

    // Refuse writes at the engine level (`default_transaction_read_only = on`).
    if upper.starts_with("DELETE")
        || upper.starts_with("INSERT")
        || upper.starts_with("UPDATE")
        || upper.starts_with("DROP")
        || upper.starts_with("CREATE")
    {
        *tx_status = b'E';
        return send_error(s, "25006", "cannot execute statement in a read-only transaction");
    }

    // Slow query for cancel / timeout tests.
    if upper.contains("PG_SLEEP") {
        let started = Instant::now();
        let limit = Duration::from_millis(timeout_ms);
        while started.elapsed() < Duration::from_secs(10) {
            if canceled.swap(false, Ordering::SeqCst) {
                *tx_status = b'E';
                return send_error(s, "57014", "canceling statement due to user request");
            }
            if started.elapsed() >= limit {
                *tx_status = b'E';
                return send_error(s, "57014", "canceling statement due to statement timeout");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    // Error scrubbing tests.
    if upper.contains("NO_SUCH_TABLE") {
        *tx_status = b'E';
        return send_error(s, "42P01", "relation \"no_such_table\" does not exist");
    }
    if upper.contains("TRIGGER_CAST_ERR") {
        *tx_status = b'E';
        return send_error(
            s,
            "22P02",
            "invalid input syntax for type integer: \"SECRET_PG_CANARY_99\"",
        );
    }
    if upper.contains("TRIGGER_PERM_ERR") {
        *tx_status = b'E';
        return send_error(s, "42501", "permission denied for table SECRET_PG_CANARY_99");
    }

    // Catalog queries
    if sql.contains("pg_catalog.pg_constraint") {
        let table = params.get(1).map(String::as_str).unwrap_or("");
        if table == "orders" {
            return send_result(
                s,
                &[("attname", 25), ("nspname", 25), ("relname", 25), ("ref_attname", 25)],
                &[
                    vec![Some("person_id"), Some("public"), Some("people"), Some("id")],
                    vec![Some("account_id"), Some("billing"), Some("accounts"), Some("id")],
                ],
                max_rows,
            );
        }
        return send_result(
            s,
            &[("attname", 25), ("nspname", 25), ("relname", 25), ("ref_attname", 25)],
            &[],
            max_rows,
        );
    }
    if sql.contains("pg_catalog.pg_namespace") && !sql.contains("pg_class") {
        return send_result(
            s,
            &[("nspname", 25), ("comment", 25)],
            &[vec![Some("public"), Some("Default schema")]],
            max_rows,
        );
    }
    if sql.contains("pg_catalog.pg_class") && !sql.contains("pg_attribute") {
        let schema = params.first().map(String::as_str).unwrap_or("");
        if schema == "public" {
            return send_result(
                s,
                &[("relname", 25), ("relkind", 25), ("comment", 25)],
                &[
                    vec![Some("adults"), Some("v"), Some("Adult people view")],
                    vec![Some("numbers"), Some("r"), Some("")],
                    vec![Some("people"), Some("r"), Some("People table")],
                ],
                max_rows,
            );
        }
        return send_result(s, &[("relname", 25), ("relkind", 25), ("comment", 25)], &[], max_rows);
    }
    if sql.contains("pg_catalog.pg_attribute") {
        let table = params.get(1).map(String::as_str).unwrap_or("");
        if table == "people" {
            // With comments when asked for them (CAT-001).
            let comments = sql.contains("col_description");
            let comment = |text: &'static str| comments.then_some(text);
            let mut columns = vec![("attname", 25), ("type", 25), ("attnotnull", 16), ("is_pk", 16)];
            if comments {
                columns.push(("col_description", 25));
            }
            let mut rows = vec![
                vec![Some("id"), Some("integer"), Some("t"), Some("t"), None],
                vec![
                    Some("name"),
                    Some("text"),
                    Some("t"),
                    Some("f"),
                    comment("Full name,\n as given"),
                ],
                vec![Some("score"), Some("double precision"), Some("f"), Some("f"), None],
                vec![Some("photo"), Some("bytea"), Some("f"), Some("f"), None],
                vec![Some("raw_json"), Some("json"), Some("f"), Some("f"), None],
                vec![Some("meta"), Some("jsonb"), Some("f"), Some("f"), None],
            ];
            if !comments {
                rows.iter_mut().for_each(|row| {
                    row.pop();
                });
            }
            return send_result(s, &columns, &rows, max_rows);
        }
        if table == "orders" {
            return send_result(
                s,
                &[("attname", 25), ("type", 25), ("attnotnull", 16), ("is_pk", 16)],
                &[
                    vec![Some("id"), Some("bigint"), Some("t"), Some("t")],
                    vec![Some("person_id"), Some("integer"), Some("t"), Some("f")],
                    vec![Some("account_id"), Some("integer"), Some("f"), Some("f")],
                ],
                max_rows,
            );
        }
        return send_result(
            s,
            &[("attname", 25), ("type", 25), ("attnotnull", 16), ("is_pk", 16)],
            &[vec![Some("n"), Some("integer"), Some("t"), Some("t")]],
            max_rows,
        );
    }

    // Profiling query from `profile.rs`
    if upper.starts_with("SELECT COUNT(*)") {
        // Count how many columns were requested: 1 (total) + 2 per comparable col + 1 per non-comparable.
        let mut cols = vec![("c0", 20u32)];
        let mut row = vec![Some("3".to_string())];
        // Match comma count in SELECT list
        let select_part = sql.split(" FROM ").next().unwrap_or(sql);
        let n_exprs = select_part.split(',').count();
        for i in 1..n_exprs {
            cols.push(("c", 20));
            row.push(Some(if i % 2 == 1 { "3" } else { "2" }.to_string()));
        }
        let row_refs: Vec<Option<&str>> = row.iter().map(|v| v.as_deref()).collect();
        return send_result(s, &cols, &[row_refs], max_rows);
    }

    // Typed conformance query
    if upper.contains("TYPED_SAMPLE") {
        return send_result(
            s,
            &[
                ("id", 23),
                ("name", 25),
                ("score", 701),
                ("photo", 17),
                ("missing", 25),
                ("amount", 1700),
            ],
            &[vec![
                Some("1"),
                Some("Ada"),
                Some("9.5"),
                Some("\\xdead"),
                None,
                Some("42.50"),
            ]],
            max_rows,
        );
    }

    // 400 rows of 60,000 bytes: past the shared byte budget (PERF-003).
    if upper.contains("WIDE_ROWS") {
        let wide = "x".repeat(60_000);
        let rows: Vec<Vec<Option<&str>>> = (0..400).map(|_| vec![Some(wide.as_str())]).collect();
        return send_result(s, &[("w", 25)], &rows, max_rows);
    }

    // Many-rows / exact-rows conformance queries
    if upper.contains("MANY_ROWS") {
        let owned: Vec<String> = (1..=10).map(|n| n.to_string()).collect();
        let rows: Vec<Vec<Option<&str>>> = owned.iter().map(|v| vec![Some(v.as_str())]).collect();
        return send_result(s, &[("n", 23)], &rows, max_rows);
    }
    if upper.contains("EXACT_FIVE") {
        let owned: Vec<String> = (1..=5).map(|n| n.to_string()).collect();
        let rows: Vec<Vec<Option<&str>>> = owned.iter().map(|v| vec![Some(v.as_str())]).collect();
        return send_result(s, &[("n", 23)], &rows, max_rows);
    }

    // Fallback: `SELECT 1`
    send_result(s, &[("ok", 23)], &[vec![Some("1")]], max_rows)
}

fn send_result(
    s: &mut TcpStream,
    cols: &[(&str, u32)],
    rows: &[Vec<Option<&str>>],
    max_rows: usize,
) -> std::io::Result<()> {
    // RowDescription
    let mut rd = (cols.len() as i16).to_be_bytes().to_vec();
    for &(name, oid) in cols {
        rd.extend_from_slice(name.as_bytes());
        rd.push(0);
        rd.extend_from_slice(&0i32.to_be_bytes()); // table oid
        rd.extend_from_slice(&0i16.to_be_bytes()); // attr num
        rd.extend_from_slice(&oid.to_be_bytes());
        rd.extend_from_slice(&(-1i16).to_be_bytes());
        rd.extend_from_slice(&(-1i32).to_be_bytes());
        rd.extend_from_slice(&0i16.to_be_bytes()); // text format
    }
    send_msg(s, b'T', &rd)?;

    let limit = if max_rows == 0 {
        rows.len()
    } else {
        max_rows.min(rows.len())
    };
    for row in &rows[..limit] {
        let mut dr = (row.len() as i16).to_be_bytes().to_vec();
        for cell in row {
            match cell {
                None => dr.extend_from_slice(&(-1i32).to_be_bytes()),
                Some(text) => {
                    dr.extend_from_slice(&(text.len() as i32).to_be_bytes());
                    dr.extend_from_slice(text.as_bytes());
                }
            }
        }
        send_msg(s, b'D', &dr)?;
    }

    if max_rows > 0 && rows.len() > max_rows {
        send_msg(s, b's', &[])?; // PortalSuspended
    } else {
        send_msg(s, b'C', format!("SELECT {limit}\0").as_bytes())?;
    }
    Ok(())
}

fn send_error(s: &mut TcpStream, code: &str, msg: &str) -> std::io::Result<()> {
    let mut body = Vec::new();
    body.push(b'S');
    body.extend_from_slice(b"ERROR\0");
    body.push(b'C');
    body.extend_from_slice(code.as_bytes());
    body.push(0);
    body.push(b'M');
    body.extend_from_slice(msg.as_bytes());
    body.push(0);
    body.push(0);
    send_msg(s, b'E', &body)
}

fn send_msg(s: &mut TcpStream, tag: u8, body: &[u8]) -> std::io::Result<()> {
    let mut frame = Vec::with_capacity(5 + body.len());
    frame.push(tag);
    frame.extend_from_slice(&((4 + body.len()) as i32).to_be_bytes());
    frame.extend_from_slice(body);
    s.write_all(&frame)?;
    s.flush()
}

fn read_msg(s: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 5];
    s.read_exact(&mut hdr)?;
    let len = i32::from_be_bytes(hdr[1..5].try_into().unwrap()) as usize;
    let mut body = vec![0u8; len.saturating_sub(4)];
    s.read_exact(&mut body)?;
    Ok((hdr[0], body))
}

fn parse_bind_params(body: &[u8]) -> Vec<String> {
    // portal\0 stmt\0 fmt_count(2) [fmts...] param_count(2) [len(4) bytes...]
    let mut i = 0;
    for _ in 0..2 {
        i = body[i..].iter().position(|&b| b == 0).map_or(body.len(), |p| i + p + 1);
    }
    if i + 2 > body.len() {
        return Vec::new();
    }
    let fmt_n = i16::from_be_bytes(body[i..i + 2].try_into().unwrap()).max(0) as usize;
    i += 2 + fmt_n * 2;
    if i + 2 > body.len() {
        return Vec::new();
    }
    let param_n = i16::from_be_bytes(body[i..i + 2].try_into().unwrap()).max(0) as usize;
    i += 2;
    let mut out = Vec::with_capacity(param_n);
    for _ in 0..param_n {
        if i + 4 > body.len() {
            break;
        }
        let len = i32::from_be_bytes(body[i..i + 4].try_into().unwrap());
        i += 4;
        if len < 0 {
            out.push(String::new());
        } else {
            let len = len as usize;
            if i + len > body.len() {
                break;
            }
            out.push(String::from_utf8_lossy(&body[i..i + len]).into_owned());
            i += len;
        }
    }
    out
}

fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner.finalize());
    outer.finalize().into()
}

fn pbkdf2(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut sb = salt.to_vec();
    sb.extend_from_slice(&1u32.to_be_bytes());
    let mut u = hmac(password, &sb);
    let mut out = u;
    for _ in 1..iterations {
        u = hmac(password, &u);
        for i in 0..32 {
            out[i] ^= u[i];
        }
    }
    out
}

fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let a = c[0] as usize;
        let b = c.get(1).copied().unwrap_or(0) as usize;
        let d = c.get(2).copied().unwrap_or(0) as usize;
        out.push(T[a >> 2] as char);
        out.push(T[((a & 3) << 4) | (b >> 4)] as char);
        out.push(if c.len() > 1 {
            T[((b & 15) << 2) | (d >> 6)] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 { T[d & 63] as char } else { '=' });
    }
    out
}
