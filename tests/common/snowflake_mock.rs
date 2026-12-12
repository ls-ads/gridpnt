//! Loopback Snowflake SQL REST API v2 (`/api/v2/statements`) test server.
//!
//! Exercises real `ureq` HTTP calls, `async=true` 202 polling, genuine RFC 1952
//! `Content-Encoding: gzip` partition responses, server-side `/cancel`,
//! `MULTI_STATEMENT_COUNT = 1`, `SHOW WAREHOUSES` suspended detection, and
//! structured `[Snowflake <code>]` error payloads.
//!
//! The session's default warehouse, which `SELECT CURRENT_WAREHOUSE()`
//! names, is `COMPUTE_WH` unless `current_warehouse` says otherwise;
//! `warehouses_fail` makes `SHOW WAREHOUSES` fail and `warehouses_hidden`
//! makes it list nothing, as for a role that may not see the warehouse.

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
    pub auth_header: Option<String>,
    pub token_type: Option<String>,
    pub body: Option<Json>,
}

pub struct FakeSnowflake {
    pub url: String,
    stop: Arc<AtomicBool>,
    pub requests: Arc<Mutex<Vec<RecordedRequest>>>,
    pub cancelled: Arc<Mutex<Vec<String>>>,
    pub suspended_warehouse: Arc<AtomicBool>,
    pub warehouse: Arc<WarehouseFaults>,
    pub fail_first_auth: Arc<AtomicBool>,
    pub always_401: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

/// What the warehouse checks see.
pub struct WarehouseFaults {
    /// What `SELECT CURRENT_WAREHOUSE()` answers; `None` is SQL NULL.
    pub current_warehouse: Mutex<Option<String>>,
    pub warehouses_fail: AtomicBool,
    pub warehouses_hidden: AtomicBool,
}

impl FakeSnowflake {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let cancelled = Arc::new(Mutex::new(Vec::new()));
        let suspended_warehouse = Arc::new(AtomicBool::new(false));
        let fail_first_auth = Arc::new(AtomicBool::new(false));
        let always_401 = Arc::new(AtomicBool::new(false));
        let warehouse = Arc::new(WarehouseFaults {
            current_warehouse: Mutex::new(Some("COMPUTE_WH".into())),
            warehouses_fail: AtomicBool::new(false),
            warehouses_hidden: AtomicBool::new(false),
        });
        let s_warehouse = Arc::clone(&warehouse);

        let s_stop = Arc::clone(&stop);
        let s_reqs = Arc::clone(&requests);
        let s_canc = Arc::clone(&cancelled);
        let s_susp = Arc::clone(&suspended_warehouse);
        let s_401 = Arc::clone(&fail_first_auth);
        let s_always_401 = Arc::clone(&always_401);

        let handle = thread::spawn(move || {
            let poll_counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
            let next_id = Arc::new(AtomicUsize::new(1));
            while !s_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reqs = Arc::clone(&s_reqs);
                        let canc = Arc::clone(&s_canc);
                        let susp = Arc::clone(&s_susp);
                        let f401 = Arc::clone(&s_401);
                        let a401 = Arc::clone(&s_always_401);
                        let wh = Arc::clone(&s_warehouse);
                        let polls = Arc::clone(&poll_counts);
                        let ids = Arc::clone(&next_id);
                        thread::spawn(move || {
                            let _ = handle_conn(stream, &reqs, &canc, &susp, &wh, &f401, &a401, &polls, &ids);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeSnowflake {
            url: format!("http://127.0.0.1:{port}"),
            stop,
            requests,
            cancelled,
            suspended_warehouse,
            warehouse,
            fail_first_auth,
            always_401,
            handle: Some(handle),
        }
    }
}

impl Drop for FakeSnowflake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_conn(
    mut stream: TcpStream,
    requests: &Mutex<Vec<RecordedRequest>>,
    cancelled: &Mutex<Vec<String>>,
    suspended_warehouse: &AtomicBool,
    warehouse: &WarehouseFaults,
    fail_first_auth: &AtomicBool,
    always_401: &AtomicBool,
    poll_counts: &Mutex<HashMap<String, usize>>,
    next_id: &AtomicUsize,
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
    let first_line = lines.next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();

    let mut content_len = 0usize;
    let mut auth_header = None;
    let mut token_type = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k_low = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            if k_low == "content-length" {
                content_len = v.parse().unwrap_or(0);
            } else if k_low == "authorization" {
                auth_header = Some(v);
            } else if k_low == "x-snowflake-authorization-token-type" {
                token_type = Some(v);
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
    let body_bytes = &raw[header_end..raw.len().min(header_end + content_len)];
    let body_json: Option<Json> = if body_bytes.is_empty() {
        None
    } else {
        serde_json::from_slice(body_bytes).ok()
    };

    requests.lock().unwrap().push(RecordedRequest {
        method: method.clone(),
        path: target.clone(),
        auth_header,
        token_type,
        body: body_json.clone(),
    });

    if always_401.load(Ordering::SeqCst) || fail_first_auth.swap(false, Ordering::SeqCst) {
        return write_json(
            &mut stream,
            401,
            &json!({ "code": "390144", "sqlState": "08001", "message": "JWT token is invalid" }),
            false,
        );
    }

    // POST /api/v2/statements/{handle}/cancel
    if method == "POST" && target.ends_with("/cancel") {
        let h = target
            .trim_start_matches("/api/v2/statements/")
            .trim_end_matches("/cancel")
            .to_string();
        cancelled.lock().unwrap().push(h);
        return write_json(
            &mut stream,
            200,
            &json!({ "code": "090001", "message": "cancelled" }),
            false,
        );
    }

    // GET /api/v2/statements/{handle}?partition=N
    if method == "GET" && target.starts_with("/api/v2/statements/") {
        let rest = target.trim_start_matches("/api/v2/statements/");
        let (handle, query) = rest.split_once('?').unwrap_or((rest, ""));
        let part: usize = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("partition="))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);

        if handle.starts_with("slow-") {
            if cancelled.lock().unwrap().iter().any(|c| c == handle) {
                return write_json(
                    &mut stream,
                    422,
                    &json!({ "code": "000604", "sqlState": "57014", "message": "SQL execution canceled" }),
                    false,
                );
            }
            return write_json(
                &mut stream,
                202,
                &json!({ "code": "333334", "statementHandle": handle, "message": "Asynchronous execution in progress." }),
                false,
            );
        }

        if handle.starts_with("async-multi-") {
            if part == 0 {
                let mut counts = poll_counts.lock().unwrap();
                let c = counts.entry(handle.to_string()).or_insert(0);
                *c += 1;
                if *c == 1 {
                    return write_json(
                        &mut stream,
                        202,
                        &json!({ "code": "333334", "statementHandle": handle }),
                        false,
                    );
                }
                return write_json(
                    &mut stream,
                    200,
                    &json!({
                        "code": "090001",
                        "statementHandle": handle,
                        "resultSetMetaData": {
                            "numRows": 6,
                            "format": "jsonv2",
                            "rowType": [
                                { "name": "N", "type": "fixed", "precision": 38, "scale": 0 }
                            ],
                            "partitionInfo": [
                                { "rowCount": 3 },
                                { "rowCount": 3 }
                            ]
                        },
                        "data": [["1"], ["2"], ["3"]]
                    }),
                    false,
                );
            }
            // Partition >= 1 is sent gzip-compressed, just like real Snowflake!
            return write_json(
                &mut stream,
                200,
                &json!({
                    "data": [["4"], ["5"], ["6"]]
                }),
                true,
            );
        }

        if handle.starts_with("corrupt-gzip-") && part >= 1 {
            return write_raw(
                &mut stream,
                200,
                "OK",
                "application/json",
                "Content-Encoding: gzip\r\n",
                b"not-valid-gzip-bytes\x00\xff",
            );
        }

        if handle.starts_with("exact-parts-") {
            if part == 1 {
                return write_json(&mut stream, 200, &json!({ "data": [["4"], ["5"]] }), true);
            }
            return write_json(&mut stream, 200, &json!({ "data": [] }), true);
        }

        if handle.starts_with("many-") {
            if part == 0 {
                return write_json(
                    &mut stream,
                    200,
                    &json!({
                        "code": "090001",
                        "statementHandle": handle,
                        "resultSetMetaData": {
                            "numRows": 8,
                            "format": "jsonv2",
                            "rowType": [{ "name": "N", "type": "fixed", "precision": 38, "scale": 0 }],
                            "partitionInfo": [{ "rowCount": 4 }, { "rowCount": 4 }]
                        },
                        "data": [["1"], ["2"], ["3"], ["4"]]
                    }),
                    false,
                );
            }
            return write_json(&mut stream, 200, &json!({ "data": [["5"], ["6"], ["7"], ["8"]] }), true);
        }

        return write_json(
            &mut stream,
            200,
            &json!({
                "code": "090001",
                "statementHandle": handle,
                "resultSetMetaData": { "rowType": [{ "name": "OK", "type": "fixed", "scale": 0 }] },
                "data": [["1"]]
            }),
            false,
        );
    }

    // POST /api/v2/statements
    if method == "POST" && target.starts_with("/api/v2/statements") {
        let sql = body_json
            .as_ref()
            .and_then(|b| b.get("statement"))
            .and_then(Json::as_str)
            .unwrap_or("");
        let id = next_id.fetch_add(1, Ordering::SeqCst);

        // Enforce MULTI_STATEMENT_COUNT = 1 just like real Snowflake!
        if sql.contains(';') && sql.trim_end().trim_end_matches(';').contains(';') {
            return write_json(
                &mut stream,
                422,
                &json!({
                    "code": "000008",
                    "sqlState": "42601",
                    "message": "Actual statement count 2 did not match the desired statement count 1."
                }),
                false,
            );
        }

        if sql == "SELECT CURRENT_WAREHOUSE()" {
            let current = warehouse.current_warehouse.lock().unwrap().clone();
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("cw-{id}"),
                    "resultSetMetaData": {
                        "rowType": [{ "name": "CURRENT_WAREHOUSE()", "type": "text" }]
                    },
                    "data": [[current]]
                }),
                false,
            );
        }

        if sql.starts_with("SHOW WAREHOUSES") && warehouse.warehouses_fail.load(Ordering::SeqCst) {
            return write_json(
                &mut stream,
                422,
                &json!({ "code": "002003", "sqlState": "02000", "message": "SHOW WAREHOUSES failed" }),
                false,
            );
        }

        if sql.starts_with("SHOW WAREHOUSES") {
            let hidden = warehouse.warehouses_hidden.load(Ordering::SeqCst);
            let state = if suspended_warehouse.load(Ordering::SeqCst) {
                "SUSPENDED"
            } else {
                "STARTED"
            };
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("wh-{id}"),
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "name", "type": "text" },
                            { "name": "state", "type": "text" }
                        ]
                    },
                    "data": if hidden { json!([]) } else { json!([["COMPUTE_WH", state]]) }
                }),
                false,
            );
        }

        // A statement sent with the warehouse resumes it, as Snowflake's
        // auto-resume does, and so does one sent without, on the session's
        // default warehouse; only metadata leaves it suspended.
        let metadata = sql.starts_with("SHOW") || sql.starts_with("DESCRIBE");
        if body_json.as_ref().is_some_and(|b| b.get("warehouse").is_some()) || !metadata {
            suspended_warehouse.store(false, Ordering::SeqCst);
        }

        if sql == "SHOW DATABASES" {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("db-{id}"),
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "created_on", "type": "timestamp_ltz" },
                            { "name": "name", "type": "text" },
                            { "name": "comment", "type": "text" }
                        ]
                    },
                    "data": [
                        ["1700000000.000", "ANALYTICS", "main warehouse db"],
                        ["1700000000.000", "SNOWFLAKE_SAMPLE_DATA", "sample data"]
                    ]
                }),
                false,
            );
        }

        if sql.starts_with("SHOW SCHEMAS IN DATABASE") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("sch-{id}"),
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "name", "type": "text" },
                            { "name": "comment", "type": "text" }
                        ]
                    },
                    "data": [
                        ["INFORMATION_SCHEMA", ""],
                        ["PUBLIC", "default schema"],
                        ["SALES", "sales schema"]
                    ]
                }),
                false,
            );
        }

        if sql.starts_with("SHOW TABLES IN SCHEMA") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("tbl-{id}"),
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "name", "type": "text" },
                            { "name": "comment", "type": "text" }
                        ]
                    },
                    "data": [["people", "customers table"], ["we\"ird", ""]]
                }),
                false,
            );
        }

        if sql.starts_with("SHOW VIEWS IN SCHEMA") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("vw-{id}"),
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "name", "type": "text" },
                            { "name": "comment", "type": "text" }
                        ]
                    },
                    "data": [["active_people", "active view"]]
                }),
                false,
            );
        }

        if sql.starts_with("DESCRIBE TABLE") {
            let rows = if sql.contains("cross_fk") {
                json!([
                    ["ID", "NUMBER(38,0)", "COLUMN", "N", "Y", null],
                    ["org_id", "NUMBER(38,0)", "COLUMN", "N", "N", null],
                    ["tenant_id", "NUMBER(38,0)", "COLUMN", "Y", "N", null]
                ])
            } else {
                json!([
                    ["id", "NUMBER(38,0)", "COLUMN", "N", "Y", null],
                    ["org_id", "NUMBER(38,0)", "COLUMN", "N", "N", null],
                    ["name", "VARCHAR(16777216)", "COLUMN", "Y", "N", "Legal name"],
                    ["payload", "VARIANT", "COLUMN", "Y", "N", null],
                    ["embedding", "VECTOR(FLOAT, 3)", "COLUMN", "Y", "N", null]
                ])
            };
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("desc-{id}"),
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "name", "type": "text" },
                            { "name": "type", "type": "text" },
                            { "name": "kind", "type": "text" },
                            { "name": "null?", "type": "text" },
                            { "name": "primary key", "type": "text" },
                            { "name": "comment", "type": "text" }
                        ]
                    },
                    "data": rows
                }),
                false,
            );
        }

        if sql.starts_with("SHOW PRIMARY KEYS IN TABLE") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("pk-{id}"),
                    "resultSetMetaData": {
                        "rowType": [{ "name": "column_name", "type": "text" }]
                    },
                    "data": [["id"]]
                }),
                false,
            );
        }

        if sql.starts_with("SHOW IMPORTED KEYS IN TABLE") {
            let rows = if sql.contains("cross_fk") {
                json!([
                    ["OTHER_DB", "SALES", "orgs", "id", "org_id"],
                    ["ANALYTICS", "public", "tenants", "id", "tenant_id"]
                ])
            } else {
                json!([["ANALYTICS", "PUBLIC", "orgs", "id", "org_id"]])
            };
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("fk-{id}"),
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "pk_database_name", "type": "text" },
                            { "name": "pk_schema_name", "type": "text" },
                            { "name": "pk_table_name", "type": "text" },
                            { "name": "pk_column_name", "type": "text" },
                            { "name": "fk_column_name", "type": "text" }
                        ]
                    },
                    "data": rows
                }),
                false,
            );
        }

        if sql.contains("slow_query") {
            return write_json(
                &mut stream,
                202,
                &json!({
                    "code": "333334",
                    "statementHandle": format!("slow-{id}"),
                    "message": "Asynchronous execution in progress."
                }),
                false,
            );
        }

        if sql.contains("async_multi_partition") {
            return write_json(
                &mut stream,
                202,
                &json!({
                    "code": "333334",
                    "statementHandle": format!("async-multi-{id}"),
                    "message": "Asynchronous execution in progress."
                }),
                false,
            );
        }

        if sql.contains("many_rows") {
            return write_json(
                &mut stream,
                202,
                &json!({
                    "code": "333334",
                    "statementHandle": format!("many-{id}")
                }),
                false,
            );
        }

        if sql.contains("exact_five") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("five-{id}"),
                    "resultSetMetaData": {
                        "rowType": [{ "name": "N", "type": "fixed", "precision": 38, "scale": 0 }],
                        "partitionInfo": [{ "rowCount": 5 }]
                    },
                    "data": [["1"], ["2"], ["3"], ["4"], ["5"]]
                }),
                false,
            );
        }

        if sql.contains("typed_sample") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("typed-{id}"),
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "id", "type": "fixed", "precision": 38, "scale": 0 },
                            { "name": "name", "type": "text" },
                            { "name": "score", "type": "real" },
                            { "name": "photo", "type": "binary" },
                            { "name": "empty", "type": "text" }
                        ],
                        "partitionInfo": [{ "rowCount": 1 }]
                    },
                    "data": [["1", "Ada", "9.5", "DEAD", null]]
                }),
                false,
            );
        }

        if sql.contains("fault_429") {
            return write_json(&mut stream, 429, &json!({ "message": "Rate limit exceeded" }), false);
        }

        if sql.contains("fault_500_empty") {
            return write_raw(&mut stream, 500, "Internal Server Error", "text/plain", "", b"");
        }

        if sql.contains("fault_502_html") {
            return write_raw(
                &mut stream,
                502,
                "Bad Gateway",
                "text/html",
                "",
                b"<html><body>502 Bad Gateway CANARY_HTML_SECRET</body></html>",
            );
        }

        if sql.contains("fault_503_text") {
            return write_raw(
                &mut stream,
                503,
                "Service Unavailable",
                "text/plain",
                "",
                b"upstream unavailable",
            );
        }

        if sql.contains("fault_202_no_handle") {
            return write_json(
                &mut stream,
                202,
                &json!({ "code": "333334", "message": "Asynchronous execution in progress." }),
                false,
            );
        }

        if sql.contains("fault_corrupt_gzip") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "code": "090001",
                    "statementHandle": format!("corrupt-gzip-{id}"),
                    "resultSetMetaData": {
                        "rowType": [{ "name": "N", "type": "fixed", "precision": 38, "scale": 0 }],
                        "partitionInfo": [{ "rowCount": 1 }, { "rowCount": 1 }]
                    },
                    "data": [["1"]]
                }),
                false,
            );
        }

        if sql.contains("fault_ragged_rows") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "code": "090001",
                    "statementHandle": format!("ragged-{id}"),
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "A", "type": "fixed", "precision": 38, "scale": 0 },
                            { "name": "B", "type": "text" },
                            { "name": "C", "type": "text" }
                        ],
                        "partitionInfo": [{ "rowCount": 2 }]
                    },
                    "data": [
                        ["1"],
                        ["2", "ok", "third", "extra"]
                    ]
                }),
                false,
            );
        }

        if sql.contains("exact_two_parts_trailing_empty") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "code": "090001",
                    "statementHandle": format!("exact-parts-{id}"),
                    "resultSetMetaData": {
                        "rowType": [{ "name": "N", "type": "fixed", "precision": 38, "scale": 0 }],
                        "partitionInfo": [{ "rowCount": 3 }, { "rowCount": 2 }, { "rowCount": 0 }]
                    },
                    "data": [["1"], ["2"], ["3"]]
                }),
                false,
            );
        }

        if sql.contains("exact_two_parts_trailing_nonempty") {
            return write_json(
                &mut stream,
                200,
                &json!({
                    "code": "090001",
                    "statementHandle": format!("exact-parts-{id}"),
                    "resultSetMetaData": {
                        "rowType": [{ "name": "N", "type": "fixed", "precision": 38, "scale": 0 }],
                        "partitionInfo": [{ "rowCount": 3 }, { "rowCount": 2 }, { "rowCount": 1 }]
                    },
                    "data": [["1"], ["2"], ["3"]]
                }),
                false,
            );
        }

        if sql.contains("cast_error_canary") {
            return write_json(
                &mut stream,
                422,
                &json!({
                    "code": "100038",
                    "sqlState": "22018",
                    "message": "Numeric value 'CANARY_SF_SECRET_991' is not recognized"
                }),
                false,
            );
        }

        if sql.contains("COUNT(*)") {
            // Profiling aggregate response.
            let col_count = sql.split(',').count();
            let row_type: Vec<Json> = (0..col_count)
                .map(|i| json!({ "name": format!("C{i}"), "type": "fixed", "precision": 38, "scale": 0 }))
                .collect();
            let row: Vec<Json> = (0..col_count).map(|_| json!("5")).collect();
            return write_json(
                &mut stream,
                200,
                &json!({
                    "statementHandle": format!("prof-{id}"),
                    "resultSetMetaData": { "rowType": row_type, "partitionInfo": [{ "rowCount": 1 }] },
                    "data": [row]
                }),
                false,
            );
        }

        return write_json(
            &mut stream,
            200,
            &json!({
                "statementHandle": format!("ok-{id}"),
                "resultSetMetaData": {
                    "rowType": [{ "name": "RESULT", "type": "fixed", "precision": 38, "scale": 0 }],
                    "partitionInfo": [{ "rowCount": 1 }]
                },
                "data": [["1"]]
            }),
            false,
        );
    }

    write_json(&mut stream, 404, &json!({ "message": "not found" }), false)
}

fn write_json(stream: &mut TcpStream, status: u16, body: &Json, gzip: bool) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        401 => "Unauthorized",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        _ => "Not Found",
    };
    let raw = body.to_string();
    let payload = if gzip {
        gzip_stored(raw.as_bytes())
    } else {
        raw.into_bytes()
    };
    let enc_hdr = if gzip { "Content-Encoding: gzip\r\n" } else { "" };
    write_raw(stream, status, reason, "application/json", enc_hdr, &payload)
}

fn write_raw(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    extra_headers: &str,
    payload: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(payload)?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}

/// Produce a valid RFC 1952 gzip stream using uncompressed DEFLATE stored blocks,
/// so tests verify `ureq`'s gzip decompression with zero extra dev-dependencies.
fn gzip_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 24);
    // RFC 1952 header: ID1, ID2, CM=deflate, FLG=0, MTIME=0, XFL=0, OS=255.
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff]);
    let chunks: Vec<&[u8]> = if data.is_empty() {
        vec![&[][..]]
    } else {
        data.chunks(65_535).collect()
    };
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = idx + 1 == chunks.len();
        out.push(if is_last { 0x01 } else { 0x00 });
        let len = chunk.len() as u16;
        let nlen = !len;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(chunk);
    }
    let crc = crc32_ieee(data);
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}
