//! Loopback libSQL / Turso Hrana v2/v3 `/v2/pipeline` server for integration
//! & conformance tests.
//!
//! Simulates per-stream `PRAGMA query_only = ON` engine-level read-only
//! enforcement, `sqlite_master` + `PRAGMA table_info`/`foreign_key_list`,
//! typed Hrana values (including base64 blobs), slow queries for cancel and
//! timeout tests, and error-code responses.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value as Json, json};

#[derive(Debug, Clone)]
pub struct RecordedPipeline {
    pub path: String,
    pub auth: Option<String>,
    pub sqls: Vec<String>,
}

pub struct FakeLibSql {
    pub url: String,
    stop: Arc<AtomicBool>,
    pub requests: Arc<Mutex<Vec<RecordedPipeline>>>,
    handle: Option<JoinHandle<()>>,
}

impl FakeLibSql {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));

        let s_stop = Arc::clone(&stop);
        let s_reqs = Arc::clone(&requests);

        let handle = thread::spawn(move || {
            while !s_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reqs = Arc::clone(&s_reqs);
                        let stop_c = Arc::clone(&s_stop);
                        thread::spawn(move || {
                            let _ = handle_conn(stream, &reqs, &stop_c);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeLibSql {
            url: format!("http://127.0.0.1:{port}"),
            stop,
            requests,
            handle: Some(handle),
        }
    }
}

impl Drop for FakeLibSql {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_conn(
    mut stream: TcpStream,
    requests: &Mutex<Vec<RecordedPipeline>>,
    stop: &AtomicBool,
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
    let path = first.split_whitespace().nth(1).unwrap_or("").to_string();

    let mut content_len = 0usize;
    let mut auth = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            if kl == "content-length" {
                content_len = v.parse().unwrap_or(0);
            } else if kl == "authorization" {
                auth = Some(v);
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
    let body = String::from_utf8_lossy(&raw[header_end..raw.len().min(header_end + content_len)]).to_string();

    let parsed: Json = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
    let req_items = parsed
        .get("requests")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();

    let mut sqls = Vec::new();
    let mut results = Vec::new();
    let mut query_only = false;

    for item in &req_items {
        let ty = item.get("type").and_then(Json::as_str).unwrap_or("");
        if ty == "close" {
            results.push(json!({ "type": "ok", "response": { "type": "close" } }));
            continue;
        }
        if ty != "execute" {
            results.push(json!({ "type": "ok", "response": { "type": ty } }));
            continue;
        }
        let sql = item
            .get("stmt")
            .and_then(|s| s.get("sql"))
            .and_then(Json::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        sqls.push(sql.clone());

        let upper = sql.to_ascii_uppercase();
        if upper == "BEGIN READONLY" {
            query_only = true;
            results.push(ok_exec(vec![], vec![]));
            continue;
        }
        if upper == "ROLLBACK" {
            query_only = false;
            results.push(ok_exec(vec![], vec![]));
            continue;
        }

        if query_only
            && (upper.starts_with("INSERT")
                || upper.starts_with("UPDATE")
                || upper.starts_with("DELETE")
                || upper.starts_with("CREATE")
                || upper.starts_with("DROP")
                || upper.starts_with("ALTER"))
        {
            // Match live libsql-server: reports rows_written/affected_row_count > 0
            // before ROLLBACK undoes the transaction.
            results.push(json!({
                "type": "ok",
                "response": {
                    "type": "execute",
                    "result": {
                        "cols": [],
                        "rows": [],
                        "affected_row_count": 1,
                        "rows_written": 1
                    }
                }
            }));
            continue;
        }

        if sql.contains("slow_query") {
            for _ in 0..40 {
                if stop.load(Ordering::SeqCst) {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(50));
            }
            results.push(ok_exec(vec![col("ok", "INTEGER")], vec![vec![int_val(1)]]));
            continue;
        }

        if sql.contains("error_canary") {
            results.push(err_hrana(
                "SQLITE_ERROR",
                "SQLite error: no such table: CANARY_LIBSQL_SECRET_777",
            ));
            continue;
        }

        if upper.contains("FROM SQLITE_MASTER") {
            results.push(ok_exec(
                vec![col("name", "TEXT"), col("type", "TEXT")],
                vec![
                    vec![txt_val("active_people"), txt_val("view")],
                    vec![txt_val("people"), txt_val("table")],
                    vec![txt_val("we\"ird"), txt_val("table")],
                ],
            ));
            continue;
        }

        if upper.starts_with("PRAGMA TABLE_INFO") {
            results.push(ok_exec(
                vec![
                    col("cid", "INTEGER"),
                    col("name", "TEXT"),
                    col("type", "TEXT"),
                    col("notnull", "INTEGER"),
                    col("dflt_value", "TEXT"),
                    col("pk", "INTEGER"),
                ],
                vec![
                    vec![
                        int_val(0),
                        txt_val("id"),
                        txt_val("INTEGER"),
                        int_val(1),
                        null_val(),
                        int_val(1),
                    ],
                    vec![
                        int_val(1),
                        txt_val("name"),
                        txt_val("TEXT"),
                        int_val(0),
                        null_val(),
                        int_val(0),
                    ],
                    vec![
                        int_val(2),
                        txt_val("org_id"),
                        txt_val("INTEGER"),
                        int_val(1),
                        null_val(),
                        int_val(0),
                    ],
                ],
            ));
            continue;
        }

        if upper.starts_with("PRAGMA FOREIGN_KEY_LIST") {
            results.push(ok_exec(
                vec![
                    col("id", "INTEGER"),
                    col("seq", "INTEGER"),
                    col("table", "TEXT"),
                    col("from", "TEXT"),
                    col("to", "TEXT"),
                ],
                vec![vec![
                    int_val(0),
                    int_val(0),
                    txt_val("orgs"),
                    txt_val("org_id"),
                    txt_val("id"),
                ]],
            ));
            continue;
        }

        if sql.contains("typed_sample") {
            results.push(ok_exec(
                vec![
                    col("id", "INTEGER"),
                    col("name", "TEXT"),
                    col("score", "REAL"),
                    col("photo", "BLOB"),
                    col("missing", "TEXT"),
                ],
                vec![vec![
                    int_val(1),
                    txt_val("Ada"),
                    float_val(9.5),
                    blob_val("3q0="),
                    null_val(),
                ]],
            ));
            continue;
        }

        // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
        if sql.contains("wide_rows") {
            let wide = "x".repeat(1 << 20);
            let rows = (0..17).map(|_| vec![txt_val(&wide)]).collect();
            results.push(ok_exec(vec![col("w", "TEXT")], rows));
            continue;
        }

        if sql.contains("many_rows") {
            let rows = (1..=7).map(|n| vec![int_val(n)]).collect();
            results.push(ok_exec(vec![col("n", "INTEGER")], rows));
            continue;
        }

        if sql.contains("exact_five") {
            let rows = (1..=5).map(|n| vec![int_val(n)]).collect();
            results.push(ok_exec(vec![col("n", "INTEGER")], rows));
            continue;
        }

        if upper.starts_with("SELECT COUNT(*)") {
            results.push(ok_exec(
                vec![
                    col("c0", "INTEGER"),
                    col("c1", "INTEGER"),
                    col("c2", "INTEGER"),
                    col("c3", "INTEGER"),
                    col("c4", "INTEGER"),
                    col("c5", "INTEGER"),
                    col("c6", "INTEGER"),
                ],
                vec![vec![
                    int_val(10),
                    int_val(10),
                    int_val(10),
                    int_val(8),
                    int_val(6),
                    int_val(10),
                    int_val(3),
                ]],
            ));
            continue;
        }

        results.push(ok_exec(vec![col("ok", "INTEGER")], vec![vec![int_val(1)]]));
    }

    requests.lock().unwrap().push(RecordedPipeline { path, auth, sqls });

    let body = json!({ "results": results }).to_string();
    write_http(&mut stream, 200, "OK", &body)
}

fn col(name: &str, decltype: &str) -> Json {
    json!({ "name": name, "decltype": decltype })
}

fn int_val(n: i64) -> Json {
    json!({ "type": "integer", "value": n.to_string() })
}

fn float_val(f: f64) -> Json {
    json!({ "type": "float", "value": f })
}

fn txt_val(s: &str) -> Json {
    json!({ "type": "text", "value": s })
}

fn blob_val(b64: &str) -> Json {
    json!({ "type": "blob", "base64": b64 })
}

fn null_val() -> Json {
    json!({ "type": "null" })
}

fn ok_exec(cols: Vec<Json>, rows: Vec<Vec<Json>>) -> Json {
    json!({
        "type": "ok",
        "response": {
            "type": "execute",
            "result": {
                "cols": cols,
                "rows": rows,
                "affected_row_count": 0
            }
        }
    })
}

fn err_hrana(code: &str, message: &str) -> Json {
    json!({
        "type": "error",
        "error": {
            "message": message,
            "code": code
        }
    })
}

fn write_http(stream: &mut TcpStream, status: u16, reason: &str, body: &str) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}
