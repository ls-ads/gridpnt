//! Loopback Amazon Redshift Data API (`RedshiftData.*`) server for
//! integration & conformance tests.
//!
//! Verifies AWS SigV4 headers (`redshift-data`), paginated `ListSchemas` /
//! `ListTables` / `DescribeTable`, `ExecuteStatement` -> `DescribeStatement`
//! -> paginated `GetStatementResult`, typed Redshift `Field` decoding, and
//! `CancelStatement` cancellation. `BatchExecuteStatement` runs reads inside
//! `BEGIN READ ONLY`; `refuse_read_only` makes that BEGIN fail. (SAFE-004)

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value as Json, json};

#[derive(Debug, Clone)]
pub struct RecordedRpc {
    pub target: String,
    pub authorization: Option<String>,
    pub amz_date: Option<String>,
    pub body: Json,
}

#[derive(Default)]
struct State {
    next_id: AtomicU64,
    statements: Mutex<HashMap<String, String>>,
    cancelled: Mutex<HashSet<String>>,
    polls: Mutex<HashMap<String, usize>>,
    /// Statements of each batch, by batch Id.
    batches: Mutex<HashMap<String, Vec<String>>>,
    /// Fail `BEGIN READ ONLY`, like a server that will not run it.
    refuse_read_only: AtomicBool,
}

pub struct FakeRedshift {
    pub url: String,
    stop: Arc<AtomicBool>,
    pub requests: Arc<Mutex<Vec<RecordedRpc>>>,
    pub cancelled_ids: Arc<Mutex<Vec<String>>>,
    state: Arc<State>,
    handle: Option<JoinHandle<()>>,
}

impl FakeRedshift {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let cancelled_ids = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new(State::default());

        let s_stop = Arc::clone(&stop);
        let s_reqs = Arc::clone(&requests);
        let s_canc = Arc::clone(&cancelled_ids);
        let s_state = Arc::clone(&state);

        let handle = thread::spawn(move || {
            while !s_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reqs = Arc::clone(&s_reqs);
                        let canc = Arc::clone(&s_canc);
                        let st = Arc::clone(&s_state);
                        thread::spawn(move || {
                            let _ = handle_conn(stream, &reqs, &canc, &st);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeRedshift {
            url: format!("http://127.0.0.1:{port}"),
            stop,
            requests,
            cancelled_ids,
            state,
            handle: Some(handle),
        }
    }
}

impl FakeRedshift {
    /// From now on, fail the `BEGIN READ ONLY` statement of every batch.
    pub fn refuse_read_only(&self) {
        self.state.refuse_read_only.store(true, Ordering::SeqCst);
    }
}

impl Drop for FakeRedshift {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Where one statement stands when described: status, error and whether it has rows.
fn statement_outcome(state: &State, poll_key: &str, sql: &str) -> (&'static str, Option<String>, bool) {
    if sql.contains("slow_query") {
        return ("STARTED", None, false);
    }
    if sql.contains("error_canary") {
        let error = "ERROR: invalid input syntax for integer: \"CANARY_REDSHIFT_SECRET_882\"";
        return ("FAILED", Some(error.to_string()), false);
    }
    let mut polls = state.polls.lock().unwrap();
    let count = polls.entry(poll_key.to_string()).or_insert(0);
    *count += 1;
    if *count == 1 && sql.contains("typed_sample") {
        // Exercise at least one SUBMITTED -> FINISHED poll transition.
        return ("SUBMITTED", None, false);
    }
    let upper = sql.to_ascii_uppercase();
    let has_rs = !upper.starts_with("INSERT") && !upper.starts_with("BEGIN") && upper != "END";
    ("FINISHED", None, has_rs)
}

/// Describe a batch: it runs its statements in order and stops at the first
/// that fails, which fails the batch.
fn describe_batch(state: &State, id: &str, sqls: &[String]) -> Json {
    let mut subs = Vec::new();
    let mut batch_status = "FINISHED";
    let mut batch_error: Option<String> = None;
    for (i, sql) in sqls.iter().enumerate() {
        let sub_id = format!("{id}:{}", i + 1);
        let (status, error, has_rs) = if batch_status != "FINISHED" {
            // Statements after one that failed or is still going have not run.
            ("SUBMITTED", None, false)
        } else if sql == "BEGIN READ ONLY" && state.refuse_read_only.load(Ordering::SeqCst) {
            let error = "ERROR: READ ONLY transactions are not supported here".to_string();
            ("FAILED", Some(error), false)
        } else {
            statement_outcome(state, &sub_id, sql)
        };
        if status != "FINISHED" && batch_status == "FINISHED" {
            batch_status = status;
            batch_error = error.clone();
        }
        let mut sub = json!({ "Id": sub_id, "Status": status, "HasResultSet": has_rs });
        if let Some(error) = error {
            sub["Error"] = json!(error);
        }
        subs.push(sub);
    }
    let mut reply = json!({ "Id": id, "Status": batch_status, "HasResultSet": false, "SubStatements": subs });
    if let Some(error) = batch_error {
        reply["Error"] = json!(error);
    }
    reply
}

fn handle_conn(
    mut stream: TcpStream,
    requests: &Mutex<Vec<RecordedRpc>>,
    cancelled_ids: &Mutex<Vec<String>>,
    state: &State,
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
    let mut content_len = 0usize;
    let mut target = String::new();
    let mut authorization = None;
    let mut amz_date = None;
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            match kl.as_str() {
                "content-length" => content_len = v.parse().unwrap_or(0),
                "x-amz-target" => target = v,
                "authorization" => authorization = Some(v),
                "x-amz-date" => amz_date = Some(v),
                _ => {}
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
    let body_text = String::from_utf8_lossy(&raw[header_end..raw.len().min(header_end + content_len)]).to_string();
    let body: Json = serde_json::from_str(&body_text).unwrap_or_else(|_| json!({}));

    requests.lock().unwrap().push(RecordedRpc {
        target: target.clone(),
        authorization,
        amz_date,
        body: body.clone(),
    });

    let action = target.strip_prefix("RedshiftData.").unwrap_or(target.as_str());
    let (status, reply) = match action {
        "ListSchemas" => {
            if body.get("NextToken").and_then(Json::as_str) == Some("page2") {
                (200, json!({ "Schemas": ["public", "pg_internal"] }))
            } else {
                (
                    200,
                    json!({ "Schemas": ["analytics", "pg_catalog", "information_schema"], "NextToken": "page2" }),
                )
            }
        }
        "ListTables" => {
            let schema = body.get("SchemaPattern").and_then(Json::as_str).unwrap_or("public");
            (
                200,
                json!({
                    "Tables": [
                        { "name": "active_people", "schema": schema, "type": "LATE BINDING VIEW" },
                        { "name": "people", "schema": schema, "type": "TABLE" },
                        { "name": "we\"ird", "schema": schema, "type": "TABLE" },
                        { "name": "other_schema_noise", "schema": format!("{schema}_staging"), "type": "TABLE" }
                    ]
                }),
            )
        }
        "DescribeTable" => (
            200,
            json!({
                "ColumnList": [
                    { "name": "id", "typeName": "int8", "nullable": 0, "length": 0, "precision": 19, "scale": 0 },
                    { "name": "name", "typeName": "varchar", "nullable": 1, "length": 128, "precision": 0, "scale": 0 },
                    { "name": "amount", "typeName": "numeric", "nullable": 1, "length": 0, "precision": 18, "scale": 2 },
                    { "name": "payload", "typeName": "super", "nullable": 1, "length": 0, "precision": 0, "scale": 0 }
                ]
            }),
        ),
        "ExecuteStatement" => {
            let sql = body.get("Sql").and_then(Json::as_str).unwrap_or("").to_string();
            let id = format!("rs-stmt-{}", state.next_id.fetch_add(1, Ordering::SeqCst) + 1);
            state.statements.lock().unwrap().insert(id.clone(), sql);
            (200, json!({ "Id": id }))
        }
        "BatchExecuteStatement" => {
            let sqls: Vec<String> = body
                .get("Sqls")
                .and_then(Json::as_array)
                .map(|a| a.iter().filter_map(Json::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let id = format!("rs-batch-{}", state.next_id.fetch_add(1, Ordering::SeqCst) + 1);
            // Each sub-statement's rows are read by `<batch id>:<position>`.
            let mut statements = state.statements.lock().unwrap();
            for (i, sql) in sqls.iter().enumerate() {
                statements.insert(format!("{id}:{}", i + 1), sql.clone());
            }
            state.batches.lock().unwrap().insert(id.clone(), sqls);
            (200, json!({ "Id": id }))
        }
        "CancelStatement" => {
            if let Some(id) = body.get("Id").and_then(Json::as_str) {
                state.cancelled.lock().unwrap().insert(id.to_string());
                cancelled_ids.lock().unwrap().push(id.to_string());
            }
            (200, json!({ "Status": true }))
        }
        "DescribeStatement" => {
            let id = body.get("Id").and_then(Json::as_str).unwrap_or("");
            if state.cancelled.lock().unwrap().contains(id) {
                (200, json!({ "Id": id, "Status": "ABORTED", "HasResultSet": false }))
            } else if let Some(sqls) = state.batches.lock().unwrap().get(id).cloned() {
                (200, describe_batch(state, id, &sqls))
            } else {
                let sql = state.statements.lock().unwrap().get(id).cloned().unwrap_or_default();
                let (status, error, has_rs) = statement_outcome(state, id, &sql);
                let mut reply = json!({ "Id": id, "Status": status, "HasResultSet": has_rs });
                if let Some(error) = error {
                    reply["Error"] = json!(error);
                }
                (200, reply)
            }
        }
        "GetStatementResult" => {
            let id = body.get("Id").and_then(Json::as_str).unwrap_or("");
            let next_tok = body.get("NextToken").and_then(Json::as_str);
            let sql = state.statements.lock().unwrap().get(id).cloned().unwrap_or_default();

            if sql.contains("typed_sample") {
                (
                    200,
                    json!({
                        "ColumnMetadata": [
                            { "name": "id", "label": "id", "typeName": "int8" },
                            { "name": "name", "label": "name", "typeName": "varchar" },
                            { "name": "score", "label": "score", "typeName": "float8" },
                            { "name": "photo", "label": "photo", "typeName": "varbyte" },
                            { "name": "missing", "label": "missing", "typeName": "varchar" }
                        ],
                        "Records": [[
                            { "longValue": 1 },
                            { "stringValue": "Ada" },
                            { "doubleValue": 9.5 },
                            { "blobValue": "3q0=" },
                            { "isNull": true }
                        ]]
                    }),
                )
            } else if sql.contains("many_rows") {
                if next_tok == Some("rows-p2") {
                    (
                        200,
                        json!({
                            "ColumnMetadata": [{ "name": "n", "label": "n", "typeName": "int8" }],
                            "Records": [
                                [{ "longValue": 4 }],
                                [{ "longValue": 5 }],
                                [{ "longValue": 6 }],
                                [{ "longValue": 7 }]
                            ]
                        }),
                    )
                } else {
                    (
                        200,
                        json!({
                            "ColumnMetadata": [{ "name": "n", "label": "n", "typeName": "int8" }],
                            "Records": [
                                [{ "longValue": 1 }],
                                [{ "longValue": 2 }],
                                [{ "longValue": 3 }]
                            ],
                            "NextToken": "rows-p2"
                        }),
                    )
                }
            } else if sql.contains("exact_five") {
                (
                    200,
                    json!({
                        "ColumnMetadata": [{ "name": "n", "label": "n", "typeName": "int8" }],
                        "Records": [
                            [{ "longValue": 1 }],
                            [{ "longValue": 2 }],
                            [{ "longValue": 3 }],
                            [{ "longValue": 4 }],
                            [{ "longValue": 5 }]
                        ]
                    }),
                )
            } else if sql.to_ascii_uppercase().starts_with("SELECT COUNT(*)") {
                assert!(
                    !sql.contains("COUNT(DISTINCT \"payload\")"),
                    "Redshift SUPER column must not be passed to COUNT(DISTINCT): {sql}"
                );
                (
                    200,
                    json!({
                        "ColumnMetadata": [
                            { "name": "c0", "label": "c0", "typeName": "int8" },
                            { "name": "c1", "label": "c1", "typeName": "int8" },
                            { "name": "c2", "label": "c2", "typeName": "int8" },
                            { "name": "c3", "label": "c3", "typeName": "int8" },
                            { "name": "c4", "label": "c4", "typeName": "int8" },
                            { "name": "c5", "label": "c5", "typeName": "int8" },
                            { "name": "c6", "label": "c6", "typeName": "int8" },
                            { "name": "c7", "label": "c7", "typeName": "int8" }
                        ],
                        "Records": [[
                            { "longValue": 10 },
                            { "longValue": 10 },
                            { "longValue": 10 },
                            { "longValue": 8 },
                            { "longValue": 6 },
                            { "longValue": 9 },
                            { "longValue": 9 },
                            { "longValue": 7 }
                        ]]
                    }),
                )
            } else {
                (
                    200,
                    json!({
                        "ColumnMetadata": [{ "name": "ok", "label": "ok", "typeName": "int8" }],
                        "Records": [[{ "longValue": 1 }]]
                    }),
                )
            }
        }
        other => (
            400,
            json!({
                "__type": "ValidationException",
                "message": format!("unsupported mock action `{other}`")
            }),
        ),
    };

    let body_str = reply.to_string();
    let reason = if status == 200 { "OK" } else { "Bad Request" };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/x-amz-json-1.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_str.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body_str.as_bytes())?;
    stream.flush()
}
