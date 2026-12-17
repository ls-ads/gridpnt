//! Loopback Google BigQuery REST API v2 server for integration & conformance tests.
//!
//! Exercises REST metadata browsing (datasets, tables, schema, PK/FK constraints),
//! zero-cost `dryRun` bytes-scanned cost warnings, async job polling, pagination,
//! server-side `/jobs/{id}/cancel`, OAuth2 token refresh on 401, and `[BigQuery <reason>]`
//! error scrubbing.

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
    pub body: Option<Json>,
}

pub struct FakeBigQuery {
    pub url: String,
    stop: Arc<AtomicBool>,
    pub requests: Arc<Mutex<Vec<RecordedRequest>>>,
    pub cancelled: Arc<Mutex<Vec<String>>>,
    pub expensive_dry_run: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeBigQuery {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let cancelled = Arc::new(Mutex::new(Vec::new()));
        let expensive_dry_run = Arc::new(AtomicBool::new(false));

        let s_stop = Arc::clone(&stop);
        let s_reqs = Arc::clone(&requests);
        let s_canc = Arc::clone(&cancelled);
        let s_exp = Arc::clone(&expensive_dry_run);

        let handle = thread::spawn(move || {
            let jobs: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
            let next_id = Arc::new(AtomicUsize::new(1));
            while !s_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reqs = Arc::clone(&s_reqs);
                        let canc = Arc::clone(&s_canc);
                        let exp = Arc::clone(&s_exp);
                        let jobs = Arc::clone(&jobs);
                        let ids = Arc::clone(&next_id);
                        thread::spawn(move || {
                            let _ = handle_conn(stream, &reqs, &canc, &exp, &jobs, &ids);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeBigQuery {
            url: format!("http://127.0.0.1:{port}"),
            stop,
            requests,
            cancelled,
            expensive_dry_run,
            handle: Some(handle),
        }
    }
}

impl Drop for FakeBigQuery {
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
    cancelled: &Mutex<Vec<String>>,
    expensive_dry_run: &AtomicBool,
    jobs: &Mutex<HashMap<String, String>>,
    next_id: &AtomicUsize,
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
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_len = v.trim().parse().unwrap_or(0);
        }
    }
    while raw.len() < header_end + content_len {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let body_bytes = &raw[header_end..raw.len().min(header_end + content_len)];
    let body_json: Option<Json> = if body_bytes.is_empty() {
        None
    } else {
        serde_json::from_slice(body_bytes).ok()
    };

    requests.lock().unwrap().push(RecordedRequest {
        method: method.clone(),
        path: target.clone(),
        body: body_json.clone(),
    });

    let (path, query) = target.split_once('?').unwrap_or((&target, ""));

    // POST /bigquery/v2/projects/{p}/jobs/{id}/cancel
    if method == "POST" && path.ends_with("/cancel") {
        let id = path
            .trim_end_matches("/cancel")
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_string();
        cancelled.lock().unwrap().push(id);
        return write_json(&mut stream, 200, &json!({ "kind": "bigquery#jobCancelResponse" }));
    }

    // POST /bigquery/v2/projects/{p}/jobs
    if method == "POST" && path.ends_with("/jobs") {
        let cfg = body_json.as_ref().and_then(|b| b.get("configuration"));
        let dry_run = cfg
            .and_then(|c| c.get("dryRun"))
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let sql = cfg
            .and_then(|c| c.get("query"))
            .and_then(|q| q.get("query"))
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();

        if dry_run {
            let bytes = if expensive_dry_run.load(Ordering::SeqCst) && sql.contains("big_scan") {
                "5368709120" // 5 GiB
            } else {
                "1048576" // 1 MiB
            };
            return write_json(
                &mut stream,
                200,
                &json!({
                    "jobReference": { "jobId": "dry-run-0" },
                    "statistics": { "totalBytesProcessed": bytes }
                }),
            );
        }

        if sql.contains("error_canary") {
            return write_json(
                &mut stream,
                400,
                &json!({
                    "error": {
                        "code": 400,
                        "message": "Invalid cast from 'BQ_CANARY_SECRET_77' to INT64",
                        "errors": [{"reason": "invalidQuery", "message": "Invalid cast from 'BQ_CANARY_SECRET_77'"}]
                    }
                }),
            );
        }

        let id = format!("job-{}", next_id.fetch_add(1, Ordering::SeqCst));
        jobs.lock().unwrap().insert(id.clone(), sql);
        return write_json(
            &mut stream,
            200,
            &json!({
                "jobReference": { "jobId": id, "location": "US" },
                "status": { "state": "RUNNING" }
            }),
        );
    }

    // GET /bigquery/v2/projects/{p}/queries/{id}
    if method == "GET" && path.contains("/queries/") {
        let id = path.rsplit('/').next().unwrap_or("");
        let sql = jobs.lock().unwrap().get(id).cloned().unwrap_or_default();
        let page_token = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("pageToken="))
            .unwrap_or("");

        if sql.contains("slow_query") {
            if cancelled.lock().unwrap().iter().any(|c| c == id) {
                return write_json(
                    &mut stream,
                    400,
                    &json!({
                        "error": {
                            "code": 400,
                            "message": "Job was cancelled",
                            "errors": [{"reason": "stopped", "message": "Job was cancelled"}]
                        }
                    }),
                );
            }
            return write_json(&mut stream, 200, &json!({ "jobComplete": false }));
        }

        if sql.contains("typed_sample") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "jobComplete": true,
                    "totalRows": "1",
                    "schema": {
                        "fields": [
                            {"name": "id", "type": "INTEGER"},
                            {"name": "name", "type": "STRING"},
                            {"name": "score", "type": "FLOAT"},
                            {"name": "photo", "type": "BYTES"},
                            {"name": "empty", "type": "STRING"}
                        ]
                    },
                    "rows": [
                        {"f": [{"v": "1"}, {"v": "Ada"}, {"v": "9.5"}, {"v": "3q0="}, {"v": null}]}
                    ]
                }),
            );
        }

        // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
        if sql.contains("wide_rows") {
            let wide = "x".repeat(1 << 20);
            return write_json(
                &mut stream,
                200,
                &json!({
                    "jobComplete": true,
                    "totalRows": "17",
                    "schema": {"fields": [{"name": "w", "type": "STRING"}]},
                    "rows": vec![json!({"f": [{"v": wide}]}); 17]
                }),
            );
        }

        if sql.contains("many_rows") {
            if page_token.is_empty() {
                return write_json(
                    &mut stream,
                    200,
                    &json!({
                        "jobComplete": true,
                        "totalRows": "8",
                        "pageToken": "p2",
                        "schema": {"fields": [{"name": "n", "type": "INT64"}]},
                        "rows": [{"f":[{"v":"1"}]},{"f":[{"v":"2"}]},{"f":[{"v":"3"}]},{"f":[{"v":"4"}]}]
                    }),
                );
            }
            return write_json(
                &mut stream,
                200,
                &json!({
                    "jobComplete": true,
                    "totalRows": "8",
                    "schema": {"fields": [{"name": "n", "type": "INT64"}]},
                    "rows": [{"f":[{"v":"5"}]},{"f":[{"v":"6"}]},{"f":[{"v":"7"}]},{"f":[{"v":"8"}]}]
                }),
            );
        }

        if sql.contains("exact_five") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "jobComplete": true,
                    "totalRows": "5",
                    "schema": {"fields": [{"name": "n", "type": "INT64"}]},
                    "rows": [{"f":[{"v":"1"}]},{"f":[{"v":"2"}]},{"f":[{"v":"3"}]},{"f":[{"v":"4"}]},{"f":[{"v":"5"}]}]
                }),
            );
        }

        if sql.contains("COUNT(*)") {
            let col_count = sql.split(',').count();
            let fields: Vec<Json> = (0..col_count)
                .map(|i| json!({"name": format!("c{i}"), "type": "INT64"}))
                .collect();
            let cells: Vec<Json> = (0..col_count).map(|_| json!({"v": "5"})).collect();
            return write_json(
                &mut stream,
                200,
                &json!({
                    "jobComplete": true,
                    "totalRows": "1",
                    "schema": {"fields": fields},
                    "rows": [{"f": cells}]
                }),
            );
        }

        return write_json(
            &mut stream,
            200,
            &json!({
                "jobComplete": true,
                "totalRows": "1",
                "schema": {"fields": [{"name": "ok", "type": "INT64"}]},
                "rows": [{"f": [{"v": "1"}]}]
            }),
        );
    }

    // GET /bigquery/v2/projects/{p}/datasets
    if method == "GET" && path.ends_with("/datasets") {
        return write_json(
            &mut stream,
            200,
            &json!({
                "datasets": [
                    {"datasetReference": {"datasetId": "analytics"}, "friendlyName": "Analytics DS"},
                    {"datasetReference": {"datasetId": "raw"}, "friendlyName": ""}
                ]
            }),
        );
    }

    // GET /bigquery/v2/projects/{p}/datasets/{ds}/tables
    if method == "GET" && path.ends_with("/tables") {
        return write_json(
            &mut stream,
            200,
            &json!({
                "tables": [
                    {"tableReference": {"tableId": "active_people", "datasetId": "analytics"}, "type": "VIEW"},
                    {"tableReference": {"tableId": "people", "datasetId": "analytics"}, "type": "TABLE", "friendlyName": "People"},
                    {"tableReference": {"tableId": "we`ird", "datasetId": "analytics"}, "type": "TABLE"}
                ]
            }),
        );
    }

    // GET /bigquery/v2/projects/{p}/datasets/{ds}/tables/{tbl}
    if method == "GET" && path.contains("/tables/") {
        return write_json(
            &mut stream,
            200,
            &json!({
                "schema": {
                    "fields": [
                        {"name": "id", "type": "INT64", "mode": "REQUIRED"},
                        {"name": "org_id", "type": "INT64", "mode": "REQUIRED"},
                        {"name": "name", "type": "STRING", "mode": "NULLABLE", "description": "Shown on badges"},
                        {"name": "tags", "type": "STRING", "mode": "REPEATED"},
                        {"name": "meta", "type": "RECORD", "fields": [{"name": "k", "type": "STRING"}]}
                    ]
                },
                "tableConstraints": {
                    "primaryKey": {"columns": ["id"]},
                    "foreignKeys": [{
                        "referencedTable": {"datasetId": "analytics", "tableId": "orgs"},
                        "columnReferences": [{"referencingColumn": "org_id", "referencedColumn": "id"}]
                    }]
                }
            }),
        );
    }

    write_json(
        &mut stream,
        404,
        &json!({"error": {"code": 404, "message": "not found", "errors": [{"reason": "notFound"}]}}),
    )
}

fn write_json(stream: &mut TcpStream, status: u16, body: &Json) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        _ => "Not Found",
    };
    let raw = body.to_string();
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        raw.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(raw.as_bytes())?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}
