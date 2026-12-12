//! Loopback Trino / Presto `/v1/statement` REST server for integration & conformance tests.
//!
//! `START TRANSACTION READ ONLY` hands out a transaction id in the
//! `{prefix}-Started-Transaction-Id` header; `refuse_transactions` makes it
//! fail with `NOT_SUPPORTED` instead, and `fail_starts` answers the next
//! few with HTTP 503 as an overloaded coordinator or proxy would. Statements
//! naming `not_supported_canary` or `transaction_canary` fail with errors
//! that look like a transaction refusal but are the statement's own. (SAFE-004)

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value as Json, json};

#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub user_header: Option<String>,
    pub presto_user_header: Option<String>,
    /// `X-Trino-Transaction-Id` or `X-Presto-Transaction-Id`, whichever was sent.
    pub transaction_header: Option<String>,
    /// The SQL of a POST; empty for other methods.
    pub sql: String,
}

pub struct FakeTrino {
    pub url: String,
    stop: Arc<AtomicBool>,
    pub requests: Arc<Mutex<Vec<RecordedRequest>>>,
    pub cancelled: Arc<Mutex<Vec<String>>>,
    refuse_transactions: Arc<AtomicBool>,
    start_failures: Arc<Mutex<StartFailure>>,
    /// The URL `nextUri` points at: the mock's own, or a front's.
    public_url: Arc<Mutex<String>>,
    handle: Option<JoinHandle<()>>,
}

impl FakeTrino {
    /// Point every `nextUri` at `url`, such as a TLS front relaying here.
    pub fn set_public_url(&self, url: &str) {
        *self.public_url.lock().unwrap() = url.to_string();
    }

    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let cancelled = Arc::new(Mutex::new(Vec::new()));
        let refuse_transactions = Arc::new(AtomicBool::new(false));
        let start_failures = Arc::new(Mutex::new(StartFailure::default()));

        let s_refuse = Arc::clone(&refuse_transactions);
        let s_failures = Arc::clone(&start_failures);
        let s_stop = Arc::clone(&stop);
        let s_reqs = Arc::clone(&requests);
        let s_canc = Arc::clone(&cancelled);
        let public_url = Arc::new(Mutex::new(base_url.clone()));
        let s_url = Arc::clone(&public_url);

        let handle = thread::spawn(move || {
            let queries: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
            let next_id = Arc::new(AtomicUsize::new(1));
            while !s_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reqs = Arc::clone(&s_reqs);
                        let canc = Arc::clone(&s_canc);
                        let qmap = Arc::clone(&queries);
                        let ids = Arc::clone(&next_id);
                        let bu = s_url.lock().unwrap().clone();
                        let faults = Faults {
                            refuse_transactions: Arc::clone(&s_refuse),
                            start_failures: Arc::clone(&s_failures),
                        };
                        thread::spawn(move || {
                            let _ = handle_conn(stream, &bu, &reqs, &canc, &qmap, &ids, &faults);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeTrino {
            url: base_url,
            stop,
            requests,
            cancelled,
            refuse_transactions,
            start_failures,
            public_url,
            handle: Some(handle),
        }
    }

    /// From now on, refuse `START TRANSACTION` like a server without transactions.
    pub fn refuse_transactions(&self) {
        self.refuse_transactions.store(true, Ordering::SeqCst);
    }

    /// Answer the next `count` `START TRANSACTION` posts with HTTP 503.
    pub fn fail_starts(&self, count: usize) {
        self.answer_starts(count, 503, json!({}));
    }

    /// Answer the next `count` `START TRANSACTION` posts with `status` and
    /// `body`, such as a 429 or a 200 carrying a queue-full error.
    pub fn answer_starts(&self, count: usize, status: u16, body: Json) {
        *self.start_failures.lock().unwrap() = StartFailure {
            left: count,
            status,
            body,
        };
    }
}

/// Failures a test asked for, shared with every connection.
struct Faults {
    refuse_transactions: Arc<AtomicBool>,
    start_failures: Arc<Mutex<StartFailure>>,
}

/// How many `START TRANSACTION` posts still fail, and with what.
#[derive(Default)]
struct StartFailure {
    left: usize,
    status: u16,
    body: Json,
}

impl Drop for FakeTrino {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_conn(
    mut stream: TcpStream,
    base_url: &str,
    requests: &Mutex<Vec<RecordedRequest>>,
    cancelled: &Mutex<Vec<String>>,
    queries: &Mutex<HashMap<String, String>>,
    next_id: &AtomicUsize,
    faults: &Faults,
) -> std::io::Result<()> {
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
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();

    let mut content_len = 0usize;
    let mut user_header = None;
    let mut presto_user_header = None;
    let mut transaction_header = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            if kl == "content-length" {
                content_len = v.parse().unwrap_or(0);
            } else if kl == "x-trino-user" {
                user_header = Some(v);
            } else if kl == "x-presto-user" {
                presto_user_header = Some(v);
            } else if kl == "x-trino-transaction-id" || kl == "x-presto-transaction-id" {
                transaction_header = Some(v);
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

    // Answer in the dialect the client spoke.
    let prefix = if presto_user_header.is_some() {
        "X-Presto"
    } else {
        "X-Trino"
    };
    requests.lock().unwrap().push(RecordedRequest {
        method: method.clone(),
        path: target.clone(),
        user_header,
        presto_user_header,
        transaction_header,
        sql: if method == "POST" { sql.clone() } else { String::new() },
    });

    if method == "DELETE" && target.starts_with("/v1/statement/") {
        cancelled.lock().unwrap().push(target);
        return write_json(&mut stream, 204, &json!({}));
    }

    if method == "POST" && target == "/v1/statement" {
        let id = format!("q{}", next_id.fetch_add(1, Ordering::SeqCst));
        queries.lock().unwrap().insert(id.clone(), sql.clone());

        if sql.starts_with("START TRANSACTION")
            && let Some((status, mut body)) = take_start_failure(&faults.start_failures)
        {
            if status == 200 {
                body["id"] = json!(id);
            }
            return write_json(&mut stream, status, &body);
        }

        if sql.starts_with("START TRANSACTION") && faults.refuse_transactions.load(Ordering::SeqCst) {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "id": id,
                    "error": {
                        "errorName": "NOT_SUPPORTED",
                        "message": "Catalog only supports writes using autocommit"
                    }
                }),
            );
        }

        if sql.contains("cross_origin_redirect") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "id": id,
                    "nextUri": "http://evil.example.com:8080/v1/statement/steal"
                }),
            );
        }

        if sql.contains("not_supported_canary") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "id": id,
                    "error": {
                        "errorName": "NOT_SUPPORTED",
                        "message": "Unsupported function in this read"
                    }
                }),
            );
        }

        if sql.contains("transaction_canary") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "id": id,
                    "error": {
                        "errorName": "GENERIC_INTERNAL_ERROR",
                        "message": "This read cannot run inside a transaction"
                    }
                }),
            );
        }

        if sql.contains("error_canary") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "id": id,
                    "error": {
                        "errorName": "INVALID_CAST_ARGUMENT",
                        "message": "Cannot cast 'TRINO_CANARY_555' to BIGINT"
                    }
                }),
            );
        }

        return write_json(
            &mut stream,
            200,
            &json!({
                "id": id,
                "nextUri": format!("{base_url}/v1/statement/executing/{id}/1")
            }),
        );
    }

    if method == "GET" && target.starts_with("/v1/statement/executing/") {
        let rest = target.trim_start_matches("/v1/statement/executing/");
        let mut segs = rest.split('/');
        let id = segs.next().unwrap_or("");
        let step: usize = segs.next().and_then(|s| s.parse().ok()).unwrap_or(1);
        let sql = queries.lock().unwrap().get(id).cloned().unwrap_or_default();

        if sql.starts_with("START TRANSACTION") {
            let header = (format!("{prefix}-Started-Transaction-Id"), format!("tx-{id}"));
            return write_json_with(
                &mut stream,
                200,
                &json!({ "id": id, "updateType": "START TRANSACTION" }),
                &[header],
            );
        }

        if sql == "ROLLBACK" || sql == "COMMIT" {
            return write_json(&mut stream, 200, &json!({ "id": id, "updateType": sql }));
        }

        if sql.contains("slow_query") {
            if cancelled.lock().unwrap().iter().any(|c| c.contains(id)) {
                return write_json(
                    &mut stream,
                    200,
                    &json!({ "id": id, "error": { "errorName": "USER_CANCELED", "message": "Query was canceled" } }),
                );
            }
            return write_json(
                &mut stream,
                200,
                &json!({ "id": id, "nextUri": format!("{base_url}/v1/statement/executing/{id}/{}", step + 1) }),
            );
        }

        if sql == "SHOW CATALOGS" {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "columns": [{"name": "Catalog", "type": "varchar"}],
                    "data": [["iceberg"], ["tpch"]]
                }),
            );
        }

        if sql.starts_with("SHOW SCHEMAS FROM") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "columns": [{"name": "Schema", "type": "varchar"}],
                    "data": [["information_schema"], ["public"], ["sales"]]
                }),
            );
        }

        if sql.contains("information_schema.tables") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "columns": [{"name": "table_name", "type": "varchar"}, {"name": "table_type", "type": "varchar"}],
                    "data": [
                        ["active_people", "VIEW"],
                        ["people", "BASE TABLE"],
                        ["we\"ird", "BASE TABLE"]
                    ]
                }),
            );
        }

        if sql.starts_with("DESCRIBE ") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "columns": [{"name": "Column", "type": "varchar"}, {"name": "Type", "type": "varchar"}],
                    "data": [
                        ["id", "bigint"],
                        ["name", "varchar"],
                        ["tags", "array(varchar)"],
                        ["attrs", "map(varchar, bigint)"]
                    ]
                }),
            );
        }

        if sql.contains("typed_sample") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "columns": [
                        {"name": "id", "type": "bigint"},
                        {"name": "name", "type": "varchar"},
                        {"name": "score", "type": "double"},
                        {"name": "photo", "type": "varbinary"},
                        {"name": "empty", "type": "varchar"}
                    ],
                    "data": [[1, "Ada", 9.5, "3q0=", null]]
                }),
            );
        }

        if sql.contains("many_rows") {
            if step == 1 {
                return write_json(
                    &mut stream,
                    200,
                    &json!({
                        "columns": [{"name": "n", "type": "bigint"}],
                        "data": [[1], [2], [3], [4]],
                        "nextUri": format!("{base_url}/v1/statement/executing/{id}/2")
                    }),
                );
            }
            return write_json(
                &mut stream,
                200,
                &json!({
                    "columns": [{"name": "n", "type": "bigint"}],
                    "data": [[5], [6], [7], [8]]
                }),
            );
        }

        if sql.contains("exact_five") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "columns": [{"name": "n", "type": "bigint"}],
                    "data": [[1], [2], [3], [4], [5]]
                }),
            );
        }

        if sql.contains("COUNT(*)") {
            let col_count = sql.split(',').count();
            let cols: Vec<Json> = (0..col_count)
                .map(|i| json!({"name": format!("c{i}"), "type": "bigint"}))
                .collect();
            let row: Vec<Json> = (0..col_count).map(|_| json!(5)).collect();
            return write_json(&mut stream, 200, &json!({ "columns": cols, "data": [row] }));
        }

        return write_json(
            &mut stream,
            200,
            &json!({ "columns": [{"name": "ok", "type": "bigint"}], "data": [[1]] }),
        );
    }

    write_json(
        &mut stream,
        404,
        &json!({ "error": { "errorName": "NOT_FOUND", "message": "not found" } }),
    )
}

/// Use up one of the `START` failures a test asked for, if any are left.
fn take_start_failure(failures: &Mutex<StartFailure>) -> Option<(u16, Json)> {
    let mut failure = failures.lock().unwrap();
    if failure.left == 0 {
        return None;
    }
    failure.left -= 1;
    Some((failure.status, failure.body.clone()))
}

fn write_json(stream: &mut TcpStream, status: u16, body: &Json) -> std::io::Result<()> {
    write_json_with(stream, status, body, &[])
}

fn write_json_with(
    stream: &mut TcpStream,
    status: u16,
    body: &Json,
    extra_headers: &[(String, String)],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        503 => "Service Unavailable",
        _ => "Not Found",
    };
    // A 503 comes from a proxy or an overloaded coordinator: no JSON.
    let raw = match status {
        204 | 503 => String::new(),
        _ => body.to_string(),
    };
    let extra: String = extra_headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
        raw.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(raw.as_bytes())?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}
