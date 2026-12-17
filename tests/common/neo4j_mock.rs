//! Loopback Neo4j for integration and conformance tests.
//!
//! Serves the Query API (`POST /db/neo4j/query/v2`, typed JSON) and the older
//! transaction API (`POST /db/neo4j/tx/commit`, plain JSON), answering a
//! fixed set of statements. A slow statement stays listed in
//! `SHOW TRANSACTIONS` until `TERMINATE TRANSACTIONS` stops it, so tests can
//! check that cancel stops the server's work.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

/// A value only the server knows. It is in every error reply, as a property
/// value quoted back by the database would be.
pub const SERVER_SECRET: &str = "CANARY_NEO4J_SERVER_SIDE_42";

/// The `Authorization` value the server accepts when auth is required.
pub const GOOD_AUTH: &str = "Basic bmVvNGo6c2VjcmV0"; // neo4j:secret

#[derive(Debug, Clone)]
pub struct Recorded {
    pub path: String,
    pub authorization: Option<String>,
    /// `accessMode` from a Query API body, or the `access-mode` header.
    pub access_mode: Option<String>,
    pub statement: String,
    pub parameters: Json,
}

#[derive(Default)]
struct State {
    requests: Mutex<Vec<Recorded>>,
    /// Transaction id -> statement text, for each running slow statement.
    running: Mutex<HashMap<String, String>>,
    terminated: Mutex<Vec<String>>,
    next_tx: AtomicU64,
    /// Off: the server is older than 5.19 and has only the transaction API.
    query_api: AtomicBool,
    /// Off: the server is older than 5.13 and has no valueType().
    value_type: AtomicBool,
    require_auth: AtomicBool,
}

pub struct FakeNeo4j {
    pub url: String,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeNeo4j {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        state.query_api.store(true, Ordering::SeqCst);
        state.value_type.store(true, Ordering::SeqCst);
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
        FakeNeo4j {
            url: format!("http://127.0.0.1:{port}"),
            state,
            stop,
            handle: Some(handle),
        }
    }

    /// Behave like Neo4j 4.4: no Query API and no valueType().
    pub fn old_server(&self) {
        self.state.query_api.store(false, Ordering::SeqCst);
        self.state.value_type.store(false, Ordering::SeqCst);
    }

    pub fn require_auth(&self) {
        self.state.require_auth.store(true, Ordering::SeqCst);
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }

    pub fn terminated(&self) -> Vec<String> {
        self.state.terminated.lock().unwrap().clone()
    }
}

impl Drop for FakeNeo4j {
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
    let mut lines = head.lines();
    let path = lines
        .next()
        .unwrap_or("")
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .to_string();
    let (mut length, mut authorization, mut header_mode) = (0usize, None, None);
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            match key.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "authorization" => authorization = Some(value.trim().to_string()),
                "access-mode" => header_mode = Some(value.trim().to_string()),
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
    let query_api = path.ends_with("/query/v2");
    let (statement, parameters, access_mode) = if query_api {
        (
            body["statement"].as_str().unwrap_or("").to_string(),
            body["parameters"].clone(),
            body["accessMode"].as_str().map(str::to_string),
        )
    } else {
        let first = &body["statements"][0];
        (
            first["statement"].as_str().unwrap_or("").to_string(),
            first["parameters"].clone(),
            header_mode,
        )
    };
    state.requests.lock().unwrap().push(Recorded {
        path: path.clone(),
        authorization: authorization.clone(),
        access_mode,
        statement: statement.clone(),
        parameters: parameters.clone(),
    });

    let reply = if state.require_auth.load(Ordering::SeqCst) && authorization.as_deref() != Some(GOOD_AUTH) {
        (
            401,
            error_body("Neo.ClientError.Security.Unauthorized", "The client is unauthorized"),
        )
    } else if query_api && !state.query_api.load(Ordering::SeqCst) {
        (404, Json::Null) // Neo4j 4.4 answers an unknown path with an empty 404.
    } else if !path.starts_with("/db/neo4j/") {
        (
            404,
            error_body("Neo.ClientError.Database.DatabaseNotFound", "Graph not found"),
        )
    } else {
        match answer(state, &statement, &parameters) {
            Ok(table) if query_api => (202, table.typed()),
            Ok(table) => (200, table.plain()),
            Err((code, message)) if query_api => (400, error_body(&code, &message)),
            // The transaction API reports a failed statement inside a 200.
            Err((code, message)) => (
                200,
                json!({"results": [], "errors": [{"code": code, "message": message}]}),
            ),
        }
    };
    let (status, json) = reply;
    let text = if json.is_null() {
        String::new()
    } else {
        json.to_string()
    };
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    stream.write_all(response.as_bytes())
}

fn error_body(code: &str, message: &str) -> Json {
    json!({"errors": [{"code": code, "message": format!("{message} ({SERVER_SECRET})")}]})
}

/// A cell as the server holds it, before it is written as typed or plain JSON.
#[derive(Clone)]
enum Cell {
    Int(i64),
    Float(f64),
    Str(String),
    Bytes(usize),
    Null,
    List(Vec<Cell>),
    Node(&'static str, Vec<(&'static str, Cell)>),
}

impl Cell {
    fn typed(&self) -> Json {
        match self {
            Cell::Int(i) => json!({"$type": "Integer", "_value": i.to_string()}),
            Cell::Float(f) => json!({"$type": "Float", "_value": f.to_string()}),
            Cell::Str(s) => json!({"$type": "String", "_value": s}),
            Cell::Bytes(n) => {
                // n bytes of 0xDE 0xAD ..., base64-encoded the simple way for n = 2.
                assert_eq!(*n, 2);
                json!({"$type": "Base64", "_value": "3q0="})
            }
            Cell::Null => json!({"$type": "Null", "_value": null}),
            Cell::List(items) => json!({"$type": "List", "_value": items.iter().map(Cell::typed).collect::<Vec<_>>()}),
            Cell::Node(label, props) => {
                let properties: serde_json::Map<String, Json> =
                    props.iter().map(|(k, v)| (k.to_string(), v.typed())).collect();
                json!({"$type": "Node", "_value": {
                    "_element_id": "4:mock:0", "_labels": [label], "_properties": properties,
                }})
            }
        }
    }

    fn plain(&self) -> Json {
        match self {
            Cell::Int(i) => json!(i),
            Cell::Float(f) => json!(f),
            Cell::Str(s) => json!(s),
            Cell::Bytes(_) => json!([-34, -83]),
            Cell::Null => Json::Null,
            Cell::List(items) => Json::Array(items.iter().map(Cell::plain).collect()),
            // The transaction API shows only a node's properties.
            Cell::Node(_, props) => Json::Object(props.iter().map(|(k, v)| (k.to_string(), v.plain())).collect()),
        }
    }
}

struct Table {
    fields: Vec<&'static str>,
    rows: Vec<Vec<Cell>>,
}

impl Table {
    fn new(fields: &[&'static str], rows: Vec<Vec<Cell>>) -> Self {
        Table {
            fields: fields.to_vec(),
            rows,
        }
    }

    fn typed(&self) -> Json {
        let values: Vec<Json> = self
            .rows
            .iter()
            .map(|row| Json::Array(row.iter().map(Cell::typed).collect()))
            .collect();
        json!({"data": {"fields": self.fields, "values": values}, "bookmarks": ["FB:mock"]})
    }

    fn plain(&self) -> Json {
        let data: Vec<Json> = self
            .rows
            .iter()
            .map(|row| json!({"row": row.iter().map(Cell::plain).collect::<Vec<_>>(), "meta": []}))
            .collect();
        json!({"results": [{"columns": self.fields, "data": data}], "errors": []})
    }
}

/// The statement without gridpnt's leading `/* tag */` line.
fn untagged(statement: &str) -> &str {
    match statement.strip_prefix("/* gridpnt-") {
        Some(rest) => rest.split_once("*/\n").map_or(statement, |(_, s)| s),
        None => statement,
    }
}

fn answer(state: &State, statement: &str, parameters: &Json) -> Result<Table, (String, String)> {
    let text = untagged(statement);
    let syntax = |what: &str| ("Neo.ClientError.Statement.SyntaxError".to_string(), what.to_string());
    let ints = |n: i64| (1..=n).map(|i| vec![Cell::Int(i)]).collect();
    Ok(match text {
        "RETURN 1 AS ok" => Table::new(&["ok"], vec![vec![Cell::Int(1)]]),
        "RETURN typed_sample" => Table::new(
            &["id", "name", "score", "photo", "nothing"],
            vec![vec![
                Cell::Int(1),
                Cell::Str("Ada".into()),
                Cell::Float(9.5),
                Cell::Bytes(2),
                Cell::Null,
            ]],
        ),
        // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
        "RETURN wide_rows" => Table::new(&["w"], (0..17).map(|_| vec![Cell::Str("x".repeat(1 << 20))]).collect()),
        "RETURN many_rows" => Table::new(&["x"], ints(20)),
        "RETURN exact_five" => Table::new(&["x"], ints(5)),
        "MATCH (n:people) RETURN n" | "MATCH (n:`people`) RETURN n" => Table::new(
            &["n"],
            vec![vec![Cell::Node(
                "people",
                vec![("id", Cell::Int(1)), ("name", Cell::Str("Ada".into()))],
            )]],
        ),
        "RETURN server_error" => return Err(syntax("Invalid input 'server_error'")),
        "RETURN slow_query" => {
            let id = format!("neo4j-transaction-{}", state.next_tx.fetch_add(1, Ordering::SeqCst));
            state.running.lock().unwrap().insert(id.clone(), statement.to_string());
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                if state.terminated.lock().unwrap().contains(&id) {
                    state.running.lock().unwrap().remove(&id);
                    return Err((
                        "Neo.ClientError.Transaction.Terminated".into(),
                        "The transaction has been terminated.".into(),
                    ));
                }
                thread::sleep(Duration::from_millis(10));
            }
            state.running.lock().unwrap().remove(&id);
            Table::new(&["done"], vec![vec![Cell::Int(1)]])
        }
        "CALL db.labels() YIELD label RETURN label ORDER BY label" => Table::new(
            &["label"],
            ["Secret", "people", "we\"ird"]
                .iter()
                .map(|l| vec![Cell::Str(l.to_string())])
                .collect(),
        ),
        "CALL db.relationshipTypes() YIELD relationshipType RETURN relationshipType ORDER BY relationshipType" => {
            Table::new(&["relationshipType"], vec![vec![Cell::Str("KNOWS".into())]])
        }
        t if t.starts_with("SHOW TRANSACTIONS") => {
            let tag = parameters["tag"].as_str().unwrap_or("");
            let rows = state
                .running
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, query)| !tag.is_empty() && query.contains(tag))
                .map(|(id, _)| vec![Cell::Str(id.clone())])
                .collect();
            Table::new(&["transactionId"], rows)
        }
        t if t.starts_with("TERMINATE TRANSACTIONS") => {
            let ids: Vec<String> = parameters["ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            state.terminated.lock().unwrap().extend(ids.iter().cloned());
            Table::new(
                &["transactionId", "username", "message"],
                ids.into_iter()
                    .map(|id| {
                        vec![
                            Cell::Str(id),
                            Cell::Str("neo4j".into()),
                            Cell::Str("Transaction terminated.".into()),
                        ]
                    })
                    .collect(),
            )
        }
        t if t.starts_with("MATCH (n:`people`) WITH n LIMIT 100 UNWIND keys(n) AS key") => {
            if t.contains("valueType") {
                if !state.value_type.load(Ordering::SeqCst) {
                    return Err(syntax("Unknown function 'valueType'"));
                }
                let typed = |key: &str, ty: &str| vec![Cell::Str(key.into()), Cell::List(vec![Cell::Str(ty.into())])];
                Table::new(
                    &["key", "types"],
                    vec![typed("id", "INTEGER NOT NULL"), typed("name", "STRING NOT NULL")],
                )
            } else {
                Table::new(
                    &["key"],
                    vec![vec![Cell::Str("id".into())], vec![Cell::Str("name".into())]],
                )
            }
        }
        t if t.contains(" UNWIND keys(n) AS key") => Table::new(&["key"], Vec::new()),
        _ => return Err(syntax("Invalid input")),
    })
}
