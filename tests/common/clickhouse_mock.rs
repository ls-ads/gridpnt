//! Loopback ClickHouse HTTP server for integration & conformance tests.
//!
//! Exercises `JSONCompact` decoding, `readonly=2` + `readonly=1` (code 164)
//! fallback, `KILL QUERY` cancellation, timeouts, `X-ClickHouse-Exception-Code`
//! prefix formatting, `system.*` catalog browsing, and multi-statement refusal.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value as Json, json};

#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub target: String,
    pub user: Option<String>,
    pub key: Option<String>,
    pub sql: String,
}

pub struct FakeClickHouse {
    pub url: String,
    stop: Arc<AtomicBool>,
    pub requests: Arc<Mutex<Vec<RecordedRequest>>>,
    pub killed_ids: Arc<Mutex<Vec<String>>>,
    /// When true, simulates a ClickHouse server user locked to `readonly=1`
    /// that rejects `readonly=2` / setting overrides with exception code 164.
    pub locked_readonly_1: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeClickHouse {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let killed_ids = Arc::new(Mutex::new(Vec::new()));
        let locked_readonly_1 = Arc::new(AtomicBool::new(false));

        let s_stop = Arc::clone(&stop);
        let s_reqs = Arc::clone(&requests);
        let s_kill = Arc::clone(&killed_ids);
        let s_ro1 = Arc::clone(&locked_readonly_1);

        let handle = thread::spawn(move || {
            while !s_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reqs = Arc::clone(&s_reqs);
                        let kills = Arc::clone(&s_kill);
                        let ro1 = Arc::clone(&s_ro1);
                        thread::spawn(move || {
                            let _ = handle_conn(stream, &reqs, &kills, &ro1);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeClickHouse {
            url: format!("http://127.0.0.1:{port}"),
            stop,
            requests,
            killed_ids,
            locked_readonly_1,
            handle: Some(handle),
        }
    }
}

impl Drop for FakeClickHouse {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_conn(
    mut stream: TcpStream,
    requests: &Mutex<Vec<RecordedRequest>>,
    killed_ids: &Mutex<Vec<String>>,
    locked_readonly_1: &AtomicBool,
) -> std::io::Result<()> {
    // Windows Winsock inherits non-blocking mode from the listening socket.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;

    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };

    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let target = first.split_whitespace().nth(1).unwrap_or("").to_string();

    let mut content_len = 0usize;
    let mut user = None;
    let mut key = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            if kl == "content-length" {
                content_len = v.parse().unwrap_or(0);
            } else if kl == "x-clickhouse-user" {
                user = Some(v);
            } else if kl == "x-clickhouse-key" {
                key = Some(v);
            }
        }
    }
    while raw.len() < header_end + content_len {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let sql = String::from_utf8_lossy(&raw[header_end..raw.len().min(header_end + content_len)]).to_string();

    requests.lock().unwrap().push(RecordedRequest {
        target: target.clone(),
        user,
        key,
        sql: sql.clone(),
    });

    // Extract query_id & readonly from query string.
    let qs = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let query_id = qs
        .split('&')
        .find_map(|kv| kv.strip_prefix("query_id="))
        .unwrap_or("")
        .to_string();
    let has_readonly_2 = qs.split('&').any(|kv| kv == "readonly=2");

    // KILL QUERY WHERE query_id = '...'
    if sql.to_ascii_uppercase().starts_with("KILL QUERY") {
        if let Some(start) = sql.find('\'')
            && let Some(end) = sql[start + 1..].find('\'')
        {
            killed_ids
                .lock()
                .unwrap()
                .push(sql[start + 1..start + 1 + end].to_string());
        }
        return write_http(&mut stream, 200, "OK", None, "");
    }

    // Simulate a ClickHouse profile locked to readonly=1 rejecting setting overrides.
    if locked_readonly_1.load(Ordering::SeqCst) && (has_readonly_2 || qs.contains("max_execution_time=")) {
        return write_http(
            &mut stream,
            403,
            "Forbidden",
            Some("164"),
            "Code: 164. DB::Exception: Cannot modify 'readonly' setting in readonly mode. (READONLY)",
        );
    }

    // Engine-level multi-statement refusal.
    if sql.contains(';') && sql.trim_end().trim_end_matches(';').contains(';') {
        return write_http(
            &mut stream,
            400,
            "Bad Request",
            Some("62"),
            "Code: 62. DB::Exception: Multi-statements are not allowed. (SYNTAX_ERROR)",
        );
    }

    // Engine-level readonly=2 refusal of writes/DDL.
    let upper = sql.trim_start().to_ascii_uppercase();
    if (has_readonly_2 || locked_readonly_1.load(Ordering::SeqCst))
        && (upper.starts_with("DELETE")
            || upper.starts_with("INSERT")
            || upper.starts_with("DROP")
            || upper.starts_with("CREATE")
            || upper.starts_with("ALTER"))
    {
        return write_http(
            &mut stream,
            403,
            "Forbidden",
            Some("164"),
            "Code: 164. DB::Exception: Cannot execute query in readonly mode. (READONLY)",
        );
    }

    // Slow query: waits until killed or client timeout.
    if sql.contains("slow_query") {
        for _ in 0..100 {
            if killed_ids.lock().unwrap().iter().any(|k| k == &query_id) {
                return write_http(
                    &mut stream,
                    500,
                    "Internal Server Error",
                    Some("394"),
                    "Code: 394. DB::Exception: Query was cancelled. (QUERY_WAS_CANCELLED)",
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
        return write_http(
            &mut stream,
            500,
            "Internal Server Error",
            Some("159"),
            "Code: 159. DB::Exception: Timeout exceeded. (TIMEOUT_EXCEEDED)",
        );
    }

    if sql.contains("system.databases") {
        return write_json(
            &mut stream,
            &json!({
                "meta": [{"name": "name", "type": "String"}, {"name": "comment", "type": "String"}],
                "data": [["analytics", "main analytical db"], ["default", ""]]
            }),
        );
    }

    if sql.contains("system.tables") {
        return write_json(
            &mut stream,
            &json!({
                "meta": [
                    {"name": "name", "type": "String"},
                    {"name": "engine", "type": "String"},
                    {"name": "comment", "type": "String"}
                ],
                "data": [
                    ["active_people", "View", "active view"],
                    ["people", "MergeTree", "customers table"],
                    ["we`ird", "MergeTree", ""]
                ]
            }),
        );
    }

    if sql.contains("system.columns") {
        return write_json(
            &mut stream,
            &json!({
                "meta": [
                    {"name": "name", "type": "String"},
                    {"name": "type", "type": "String"},
                    {"name": "is_in_primary_key", "type": "UInt8"},
                    {"name": "comment", "type": "String"}
                ],
                "data": [
                    ["id", "UInt64", 1, ""],
                    ["name", "Nullable(String)", 0, "Nickname if set"],
                    ["tags", "Array(String)", 0, ""],
                    ["attrs", "Map(String, String)", 0, ""]
                ]
            }),
        );
    }

    if sql.contains("typed_sample") {
        return write_json(
            &mut stream,
            &json!({
                "meta": [
                    {"name": "id", "type": "Int64"},
                    {"name": "name", "type": "String"},
                    {"name": "score", "type": "Float64"},
                    {"name": "photo", "type": "String"},
                    {"name": "empty", "type": "Nullable(String)"}
                ],
                "data": [["1", "Ada", 9.5, "X'DEAD'", null]]
            }),
        );
    }

    // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
    if sql.contains("wide_rows") {
        let wide = "x".repeat(1 << 20);
        return write_json(
            &mut stream,
            &json!({ "meta": [{"name": "w", "type": "String"}], "data": vec![json!([wide]); 17] }),
        );
    }

    if sql.contains("many_rows") {
        return write_json(
            &mut stream,
            &json!({
                "meta": [{"name": "n", "type": "Int64"}],
                "data": [["1"], ["2"], ["3"], ["4"], ["5"], ["6"], ["7"], ["8"]]
            }),
        );
    }

    if sql.contains("exact_five") {
        return write_json(
            &mut stream,
            &json!({
                "meta": [{"name": "n", "type": "Int64"}],
                "data": [["1"], ["2"], ["3"], ["4"], ["5"]]
            }),
        );
    }

    if sql.contains("cast_error_canary") {
        return write_http(
            &mut stream,
            400,
            "Bad Request",
            Some("6"),
            "Code: 6. DB::Exception: Cannot parse string 'CANARY_CH_SECRET_404' as Int64. (CANNOT_PARSE_TEXT)",
        );
    }

    if sql.contains("COUNT(*)") {
        let col_count = sql.split(',').count();
        let meta: Vec<Json> = (0..col_count)
            .map(|i| json!({"name": format!("c{i}"), "type": "UInt64"}))
            .collect();
        let row: Vec<Json> = (0..col_count).map(|_| json!("5")).collect();
        return write_json(&mut stream, &json!({ "meta": meta, "data": [row] }));
    }

    if upper.starts_with("INSERT") || upper.starts_with("CREATE") || upper.starts_with("DROP") {
        return write_http(&mut stream, 200, "OK", None, "");
    }

    write_json(
        &mut stream,
        &json!({
            "meta": [{"name": "1", "type": "UInt8"}],
            "data": [[1]]
        }),
    )
}

fn write_json(stream: &mut TcpStream, body: &Json) -> std::io::Result<()> {
    write_http(stream, 200, "OK", None, &body.to_string())
}

fn write_http(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    exception_code: Option<&str>,
    body: &str,
) -> std::io::Result<()> {
    let exc_hdr = exception_code
        .map(|c| format!("X-ClickHouse-Exception-Code: {c}\r\n"))
        .unwrap_or_default();
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n{exc_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}
