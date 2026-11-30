//! Loopback DynamoDB for integration and conformance tests.
//!
//! Serves `ListTables` (paged), `DescribeTable` and `ExecuteStatement` the way
//! DynamoDB Local does: `Limit` counts the items read, a page ends with a
//! `NextToken` while more remain, and errors carry `__type` and `Message`.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

/// A value only the server knows. It is in every error reply and in one
/// stored item.
pub const SERVER_SECRET: &str = "CANARY_DYNAMODB_SERVER_SIDE_42";

#[derive(Debug, Clone)]
pub struct Recorded {
    pub target: String,
    pub signed: bool,
    pub body: Json,
}

#[derive(Default)]
struct State {
    requests: Mutex<Vec<Recorded>>,
}

pub struct FakeDynamo {
    pub url: String,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeDynamo {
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
        FakeDynamo {
            url: format!("http://127.0.0.1:{port}"),
            state,
            stop,
            handle: Some(handle),
        }
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }

    /// The `ExecuteStatement` requests, in order.
    pub fn statements(&self) -> Vec<Json> {
        self.requests()
            .into_iter()
            .filter(|r| r.target.ends_with(".ExecuteStatement"))
            .map(|r| r.body)
            .collect()
    }
}

impl Drop for FakeDynamo {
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
    let (mut length, mut target, mut signed) = (0usize, String::new(), false);
    for line in head.lines().skip(1) {
        if let Some((key, value)) = line.split_once(':') {
            match key.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "x-amz-target" => target = value.trim().to_string(),
                "authorization" => signed = value.trim().starts_with("AWS4-HMAC-SHA256 Credential="),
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
    state.requests.lock().unwrap().push(Recorded {
        target: target.clone(),
        signed,
        body: body.clone(),
    });
    let (status, reply) = if !signed {
        error(
            400,
            "MissingAuthenticationTokenException",
            "Request is missing Authentication Token",
        )
    } else {
        match target.trim_start_matches("DynamoDB_20120810.") {
            "ListTables" => list_tables(&body),
            "DescribeTable" => describe(&body),
            "ExecuteStatement" => execute(&body),
            _ => error(400, "UnknownOperationException", "unknown operation"),
        }
    };
    let text = reply.to_string();
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/x-amz-json-1.0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    stream.write_all(response.as_bytes())
}

fn error(status: u16, kind: &str, message: &str) -> (u16, Json) {
    (
        status,
        json!({"__type": format!("com.amazonaws.dynamodb.v20120810#{kind}"), "Message": format!("{message} ({SERVER_SECRET})")}),
    )
}

const TABLES: &[&str] = &[
    "Secret",
    "exact_five",
    "health",
    "many_rows",
    "people",
    "slow_query",
    "typed_sample",
    "we\"ird",
];

/// Two names per page, so paging is exercised.
fn list_tables(body: &Json) -> (u16, Json) {
    let start = body["ExclusiveStartTableName"].as_str();
    let rest: Vec<&str> = TABLES
        .iter()
        .copied()
        .filter(|t| start.is_none_or(|s| *t > s))
        .collect();
    let page: Vec<&str> = rest.iter().copied().take(2).collect();
    let mut reply = json!({"TableNames": page});
    if rest.len() > 2 {
        reply["LastEvaluatedTableName"] = json!(page[1]);
    }
    (200, reply)
}

fn describe(body: &Json) -> (u16, Json) {
    let table = body["TableName"].as_str().unwrap_or("");
    if !TABLES.contains(&table) {
        return error(400, "ResourceNotFoundException", "Requested resource not found");
    }
    let key = if table == "typed_sample" { "a_id" } else { "id" };
    let mut description = json!({
        "TableName": table,
        "KeySchema": [{"AttributeName": key, "KeyType": "HASH"}],
        "AttributeDefinitions": [{"AttributeName": key, "AttributeType": if key == "a_id" { "N" } else { "S" }}],
    });
    if table == "people" {
        description["KeySchema"] = json!([
            {"AttributeName": "id", "KeyType": "HASH"},
            {"AttributeName": "since", "KeyType": "RANGE"},
        ]);
        description["AttributeDefinitions"] = json!([
            {"AttributeName": "id", "AttributeType": "S"},
            {"AttributeName": "since", "AttributeType": "N"},
            {"AttributeName": "city", "AttributeType": "S"},
        ]);
        description["GlobalSecondaryIndexes"] = json!([{
            "IndexName": "by_city",
            "KeySchema": [{"AttributeName": "city", "KeyType": "HASH"}],
        }]);
    }
    (200, json!({"Table": description}))
}

fn items(table: &str) -> Option<Vec<Json>> {
    let numbered = |n: usize| {
        (1..=n)
            .map(|i| json!({"id": {"S": format!("{i:03}")}, "n": {"N": i.to_string()}}))
            .collect()
    };
    Some(match table {
        "health" => vec![json!({"id": {"S": "ok"}})],
        "typed_sample" => vec![json!({
            "a_id": {"N": "1"},
            "b_name": {"S": "Ada"},
            "c_score": {"N": "9.5"},
            "d_photo": {"B": "3q0="},
            "e_nothing": {"NULL": true},
        })],
        "many_rows" => numbered(20),
        "exact_five" => numbered(5),
        "people" => vec![
            json!({"id": {"S": "1"}, "since": {"N": "2020"}, "name": {"S": "Ada"}, "big": {"N": "12345678901234567890.5"}, "tags": {"SS": ["x"]}}),
            json!({"id": {"S": "2"}, "since": {"N": "2021"}, "name": {"S": "Grace"}, "city": {"S": "Paris"}}),
        ],
        "Secret" => vec![json!({"id": {"S": "s"}, "secret": {"S": SERVER_SECRET}})],
        "we\"ird" => vec![json!({"id": {"S": "w"}})],
        _ => return None,
    })
}

/// `SELECT ... FROM "<table>" ...`: the table's items, `Limit` at a time.
fn execute(body: &Json) -> (u16, Json) {
    let statement = body["Statement"].as_str().unwrap_or("");
    let Some(table) = table_of(statement) else {
        return error(
            400,
            "ValidationException",
            "Statement wasn't well formed, can't be processed",
        );
    };
    if table == "server_error" {
        return error(400, "ValidationException", "Unexpected keyword");
    }
    if table == "slow_query" {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(10));
        }
        return (200, json!({"Items": []}));
    }
    let Some(all) = items(&table) else {
        return error(
            400,
            "ResourceNotFoundException",
            "Cannot do operations on a non-existent table",
        );
    };
    let start: usize = body["NextToken"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0);
    let limit = body["Limit"].as_u64().map_or(all.len(), |l| l as usize);
    let page: Vec<Json> = all.iter().skip(start).take(limit).cloned().collect();
    let mut reply = json!({"Items": page});
    if start + limit < all.len() {
        reply["NextToken"] = json!((start + limit).to_string());
    }
    (200, reply)
}

/// The double-quoted name after `FROM "`, with `""` unescaped.
fn table_of(statement: &str) -> Option<String> {
    let rest = statement.split_once("FROM \"")?.1;
    let mut name = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '"' {
            name.push(c);
        } else if chars.peek() == Some(&'"') {
            chars.next();
            name.push('"');
        } else {
            return Some(name);
        }
    }
    None
}

/// The tables, for tests that want them all.
pub fn tables() -> BTreeMap<&'static str, usize> {
    TABLES.iter().map(|t| (*t, items(t).map_or(0, |i| i.len()))).collect()
}
