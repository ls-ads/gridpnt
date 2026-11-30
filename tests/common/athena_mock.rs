//! Loopback Amazon Athena AWS SigV4 JSON-RPC 1.1 server for integration & conformance tests.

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
    pub target: Option<String>,
    pub authorization: Option<String>,
    pub amz_date: Option<String>,
    pub body: Option<Json>,
}

pub struct FakeAthena {
    pub url: String,
    stop: Arc<AtomicBool>,
    pub requests: Arc<Mutex<Vec<RecordedRequest>>>,
    pub stopped: Arc<Mutex<Vec<String>>>,
    handle: Option<JoinHandle<()>>,
}

impl FakeAthena {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stopped = Arc::new(Mutex::new(Vec::new()));

        let s_stop = Arc::clone(&stop);
        let s_reqs = Arc::clone(&requests);
        let s_stop_ids = Arc::clone(&stopped);

        let handle = thread::spawn(move || {
            let queries: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
            let polls: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
            let next_id = Arc::new(AtomicUsize::new(1));
            while !s_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reqs = Arc::clone(&s_reqs);
                        let sids = Arc::clone(&s_stop_ids);
                        let qmap = Arc::clone(&queries);
                        let pmap = Arc::clone(&polls);
                        let ids = Arc::clone(&next_id);
                        thread::spawn(move || {
                            let _ = handle_conn(stream, &reqs, &sids, &qmap, &pmap, &ids);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeAthena {
            url: format!("http://127.0.0.1:{port}"),
            stop,
            requests,
            stopped,
            handle: Some(handle),
        }
    }
}

impl Drop for FakeAthena {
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
    stopped: &Mutex<Vec<String>>,
    queries: &Mutex<HashMap<String, String>>,
    polls: &Mutex<HashMap<String, usize>>,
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
    let mut content_len = 0usize;
    let mut target = None;
    let mut authorization = None;
    let mut amz_date = None;
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            if kl == "content-length" {
                content_len = v.parse().unwrap_or(0);
            } else if kl == "x-amz-target" {
                target = Some(v);
            } else if kl == "authorization" {
                authorization = Some(v);
            } else if kl == "x-amz-date" {
                amz_date = Some(v);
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
    let body: Option<Json> = serde_json::from_slice(body_bytes).ok();

    requests.lock().unwrap().push(RecordedRequest {
        target: target.clone(),
        authorization,
        amz_date,
        body: body.clone(),
    });

    let action = target
        .as_deref()
        .and_then(|t| t.strip_prefix("AmazonAthena."))
        .unwrap_or("");
    let b = body.unwrap_or(Json::Null);

    match action {
        "ListDataCatalogs" => write_json(
            &mut stream,
            200,
            &json!({ "DataCatalogsSummary": [{ "CatalogName": "AwsDataCatalog" }] }),
        ),
        "ListDatabases" => write_json(
            &mut stream,
            200,
            &json!({
                "DatabaseList": [
                    { "Name": "analytics", "Description": "Analytics Glue DB" },
                    { "Name": "raw" }
                ]
            }),
        ),
        "ListTableMetadata" => write_json(
            &mut stream,
            200,
            &json!({
                "TableMetadataList": [
                    { "Name": "active_people", "TableType": "VIRTUAL_VIEW" },
                    { "Name": "people", "TableType": "EXTERNAL_TABLE", "Parameters": { "comment": "People table" } },
                    { "Name": "we\"ird", "TableType": "EXTERNAL_TABLE" }
                ]
            }),
        ),
        "GetTableMetadata" => write_json(
            &mut stream,
            200,
            &json!({
                "TableMetadata": {
                    "Name": "people",
                    "TableType": "EXTERNAL_TABLE",
                    "Columns": [
                        { "Name": "id", "Type": "bigint" },
                        { "Name": "name", "Type": "string" },
                        { "Name": "tags", "Type": "array<string>" }
                    ],
                    "PartitionKeys": [
                        { "Name": "dt", "Type": "string" }
                    ]
                }
            }),
        ),
        "StartQueryExecution" => {
            let sql = b.get("QueryString").and_then(Json::as_str).unwrap_or("").to_string();
            let id = format!("exec-{}", next_id.fetch_add(1, Ordering::SeqCst));
            queries.lock().unwrap().insert(id.clone(), sql);
            write_json(&mut stream, 200, &json!({ "QueryExecutionId": id }))
        }
        "StopQueryExecution" => {
            if let Some(id) = b.get("QueryExecutionId").and_then(Json::as_str) {
                stopped.lock().unwrap().push(id.to_string());
            }
            write_json(&mut stream, 200, &json!({}))
        }
        "GetQueryExecution" => {
            let id = b.get("QueryExecutionId").and_then(Json::as_str).unwrap_or("");
            let sql = queries.lock().unwrap().get(id).cloned().unwrap_or_default();
            if stopped.lock().unwrap().iter().any(|s| s == id) {
                return write_json(
                    &mut stream,
                    200,
                    &json!({ "QueryExecution": { "Status": { "State": "CANCELLED" } } }),
                );
            }
            if sql.contains("slow_query") {
                return write_json(
                    &mut stream,
                    200,
                    &json!({ "QueryExecution": { "Status": { "State": "RUNNING" } } }),
                );
            }
            if sql.contains("error_canary") {
                return write_json(
                    &mut stream,
                    200,
                    &json!({
                        "QueryExecution": {
                            "Status": {
                                "State": "FAILED",
                                "StateChangeReason": "INVALID_CAST_ARGUMENT: Cannot cast 'ATHENA_CANARY_88' to BIGINT"
                            }
                        }
                    }),
                );
            }
            let mut p = polls.lock().unwrap();
            let count = p.entry(id.to_string()).or_insert(0);
            *count += 1;
            let state = if *count == 1 && sql.contains("many_rows") {
                "RUNNING"
            } else {
                "SUCCEEDED"
            };
            write_json(
                &mut stream,
                200,
                &json!({ "QueryExecution": { "Status": { "State": state } } }),
            )
        }
        "GetQueryResults" => {
            let id = b.get("QueryExecutionId").and_then(Json::as_str).unwrap_or("");
            let sql = queries.lock().unwrap().get(id).cloned().unwrap_or_default();
            let next_tok = b.get("NextToken").and_then(Json::as_str).unwrap_or("");

            if sql.contains("typed_sample") {
                return write_json(
                    &mut stream,
                    200,
                    &json!({
                        "ResultSet": {
                            "ResultSetMetadata": {
                                "ColumnInfo": [
                                    {"Name": "id", "Type": "bigint"},
                                    {"Name": "name", "Type": "varchar"},
                                    {"Name": "score", "Type": "double"},
                                    {"Name": "photo", "Type": "varbinary"},
                                    {"Name": "empty", "Type": "varchar"}
                                ]
                            },
                            "Rows": [
                                {"Data": [{"VarCharValue": "id"}, {"VarCharValue": "name"}, {"VarCharValue": "score"}, {"VarCharValue": "photo"}, {"VarCharValue": "empty"}]},
                                {"Data": [{"VarCharValue": "1"}, {"VarCharValue": "Ada"}, {"VarCharValue": "9.5"}, {"VarCharValue": "de ad"}, {}]}
                            ]
                        }
                    }),
                );
            }

            if sql.contains("many_rows") {
                if next_tok.is_empty() {
                    return write_json(
                        &mut stream,
                        200,
                        &json!({
                            "NextToken": "page2",
                            "ResultSet": {
                                "ResultSetMetadata": {"ColumnInfo": [{"Name": "n", "Type": "bigint"}]},
                                "Rows": [
                                    {"Data": [{"VarCharValue": "n"}]},
                                    {"Data": [{"VarCharValue": "1"}]},
                                    {"Data": [{"VarCharValue": "2"}]},
                                    {"Data": [{"VarCharValue": "3"}]},
                                    {"Data": [{"VarCharValue": "4"}]}
                                ]
                            }
                        }),
                    );
                }
                return write_json(
                    &mut stream,
                    200,
                    &json!({
                        "ResultSet": {
                            "ResultSetMetadata": {"ColumnInfo": [{"Name": "n", "Type": "bigint"}]},
                            "Rows": [
                                {"Data": [{"VarCharValue": "5"}]},
                                {"Data": [{"VarCharValue": "6"}]},
                                {"Data": [{"VarCharValue": "7"}]},
                                {"Data": [{"VarCharValue": "8"}]}
                            ]
                        }
                    }),
                );
            }

            if sql.contains("exact_five") {
                return write_json(
                    &mut stream,
                    200,
                    &json!({
                        "ResultSet": {
                            "ResultSetMetadata": {"ColumnInfo": [{"Name": "n", "Type": "bigint"}]},
                            "Rows": [
                                {"Data": [{"VarCharValue": "n"}]},
                                {"Data": [{"VarCharValue": "1"}]},
                                {"Data": [{"VarCharValue": "2"}]},
                                {"Data": [{"VarCharValue": "3"}]},
                                {"Data": [{"VarCharValue": "4"}]},
                                {"Data": [{"VarCharValue": "5"}]}
                            ]
                        }
                    }),
                );
            }

            if sql.contains("COUNT(*)") {
                let col_count = sql.split(',').count();
                let cols: Vec<Json> = (0..col_count)
                    .map(|i| json!({"Name": format!("c{i}"), "Type": "bigint"}))
                    .collect();
                let hdr: Vec<Json> = (0..col_count)
                    .map(|i| json!({"VarCharValue": format!("c{i}")}))
                    .collect();
                let vals: Vec<Json> = (0..col_count).map(|_| json!({"VarCharValue": "5"})).collect();
                return write_json(
                    &mut stream,
                    200,
                    &json!({
                        "ResultSet": {
                            "ResultSetMetadata": {"ColumnInfo": cols},
                            "Rows": [{"Data": hdr}, {"Data": vals}]
                        }
                    }),
                );
            }

            write_json(
                &mut stream,
                200,
                &json!({
                    "ResultSet": {
                        "ResultSetMetadata": {"ColumnInfo": [{"Name": "ok", "Type": "bigint"}]},
                        "Rows": [{"Data": [{"VarCharValue": "ok"}]}, {"Data": [{"VarCharValue": "1"}]}]
                    }
                }),
            )
        }
        _ => write_json(
            &mut stream,
            400,
            &json!({ "__type": "InvalidRequestException", "Message": "unknown action" }),
        ),
    }
}

fn write_json(stream: &mut TcpStream, status: u16, body: &Json) -> std::io::Result<()> {
    let reason = if status == 200 { "OK" } else { "Bad Request" };
    let raw = body.to_string();
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/x-amz-json-1.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        raw.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(raw.as_bytes())?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}
