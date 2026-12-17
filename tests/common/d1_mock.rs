//! Loopback Cloudflare D1 API for integration and conformance tests.
//!
//! Serves `POST /client/v4/accounts/<a>/d1/database/<d>/raw` with the reply
//! shape Cloudflare documents: `{"result": [{"results": {"columns", "rows"},
//! "success", "meta"}], "errors": [], "messages": [], "success": true}`.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

/// A value only the server knows: in every error reply and in one table.
pub const SERVER_SECRET: &str = "CANARY_D1_SERVER_SIDE_42";
pub const TOKEN: &str = "test-token";
pub const ACCOUNT: &str = "acct0123";
pub const DATABASE: &str = "0000-db";

#[derive(Debug, Clone)]
pub struct Recorded {
    pub path: String,
    pub authorization: Option<String>,
    pub sql: String,
}

#[derive(Default)]
struct State {
    requests: Mutex<Vec<Recorded>>,
}

pub struct FakeD1 {
    pub url: String,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeD1 {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (s_state, s_stop) = (Arc::clone(&state), Arc::clone(&stop));
        let handle = thread::spawn(move || {
            while !s_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = Arc::clone(&s_state);
                        thread::spawn(move || {
                            let _ = handle(stream, &state);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        FakeD1 {
            url: format!("http://127.0.0.1:{port}"),
            state,
            stop,
            handle: Some(handle),
        }
    }

    /// The database URL a client should use.
    pub fn database_url(&self) -> String {
        format!("{}/client/v4/accounts/{ACCOUNT}/d1/database/{DATABASE}", self.url)
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }
}

impl Drop for FakeD1 {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle(mut stream: TcpStream, state: &State) -> std::io::Result<()> {
    // Windows Winsock inherits non-blocking mode from the listening socket.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(()); // A cancelled or timed-out client went away.
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let path = head
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .to_string();
    let (mut length, mut authorization) = (0usize, None);
    for line in head.lines().skip(1) {
        if let Some((key, value)) = line.split_once(':') {
            match key.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "authorization" => authorization = Some(value.trim().to_string()),
                _ => {}
            }
        }
    }
    while raw.len() < header_end + length {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let body: Json = serde_json::from_slice(&raw[header_end..header_end + length]).unwrap_or(Json::Null);
    let sql = body["sql"].as_str().unwrap_or("").to_string();
    state.requests.lock().unwrap().push(Recorded {
        path: path.clone(),
        authorization: authorization.clone(),
        sql: sql.clone(),
    });
    let expected_path = format!("/client/v4/accounts/{ACCOUNT}/d1/database/{DATABASE}/raw");
    let (status, reply) = if authorization.as_deref() != Some(&format!("Bearer {TOKEN}")) {
        failure(403, 10000, "Authentication error")
    } else if path != expected_path {
        failure(404, 7404, "database not found")
    } else {
        answer(&sql)
    };
    let text = reply.to_string();
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    stream.write_all(response.as_bytes())
}

fn failure(status: u16, code: i64, message: &str) -> (u16, Json) {
    (
        status,
        json!({"result": null, "success": false, "messages": [],
               "errors": [{"code": code, "message": format!("{message} ({SERVER_SECRET})")}]}),
    )
}

fn table(columns: &[&str], rows: Vec<Json>) -> (u16, Json) {
    (
        200,
        json!({"result": [{"results": {"columns": columns, "rows": rows}, "success": true,
                           "meta": {"rows_read": 1, "rows_written": 0}}],
               "errors": [], "messages": [], "success": true}),
    )
}

fn answer(sql: &str) -> (u16, Json) {
    let numbers = |n: i64| (1..=n).map(|i| json!([i])).collect();
    match sql {
        s if s.starts_with("SELECT name, type FROM sqlite_master") => table(
            &["name", "type"],
            vec![
                json!(["adults", "view"]),
                json!(["people", "table"]),
                json!(["we\"ird", "table"]),
            ],
        ),
        "PRAGMA table_info(\"people\")" => table(
            &["cid", "name", "type", "notnull", "dflt_value", "pk"],
            vec![
                json!([0, "id", "INTEGER", 0, null, 1]),
                json!([1, "name", "TEXT", 1, null, 0]),
                json!([2, "team_id", "INTEGER", 0, null, 0]),
            ],
        ),
        "PRAGMA foreign_key_list(\"people\")" => table(
            &["id", "seq", "table", "from", "to", "on_update", "on_delete", "match"],
            vec![json!([
                0,
                0,
                "teams",
                "team_id",
                "id",
                "NO ACTION",
                "NO ACTION",
                "NONE"
            ])],
        ),
        s if s.starts_with("PRAGMA table_info(") => table(
            &["cid", "name", "type", "notnull", "dflt_value", "pk"],
            vec![json!([0, "x", "", 0, null, 0])],
        ),
        s if s.starts_with("PRAGMA foreign_key_list(") => table(&["id"], Vec::new()),
        "SELECT 1" => table(&["1"], vec![json!([1])]),
        "SELECT typed_sample" => table(
            &["id", "name", "score", "photo", "nothing"],
            vec![json!([1, "Ada", 9.5, [222, 173], null])],
        ),
        // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
        "SELECT wide_rows" => table(&["w"], vec![json!(["x".repeat(1 << 20)]); 17]),
        "SELECT many_rows" => table(&["n"], numbers(20)),
        "SELECT exact_five" => table(&["n"], numbers(5)),
        "SELECT secret FROM vault" => table(&["secret"], vec![json!([SERVER_SECRET])]),
        "SELECT slow_query" => {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                thread::sleep(Duration::from_millis(10));
            }
            table(&["done"], vec![json!([1])])
        }
        _ => failure(400, 7500, "no such table: SQLITE_ERROR"),
    }
}
