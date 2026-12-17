//! Loopback Spanner and Firestore REST APIs for integration and conformance
//! tests, following the replies the official emulators and Google send.
//!
//! - Spanner: sessions, `:executeStreamingSql` answered as a JSON array of
//!   PartialResultSets (Google's framing) or, with `emulator_framing`, as
//!   newline-delimited `{"result": ...}` objects (the emulator's).
//! - Firestore: `:listCollectionIds` (two ids per page) and `:runQuery`
//!   answered as a JSON array of `{"document", "readTime"}` items.

#![allow(dead_code)]

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

/// A value only the server knows: in every error reply and in one row.
pub const SERVER_SECRET: &str = "CANARY_GCP_SERVER_SIDE_42";
pub const PROJECT: &str = "p";
pub const DATABASE_PATH: &str = "projects/p/instances/i/databases/d";

#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub authorization: Option<String>,
    pub body: Json,
}

#[derive(Default)]
struct State {
    requests: Mutex<Vec<Recorded>>,
    next_session: AtomicU64,
    deleted: Mutex<HashSet<String>>,
    emulator_framing: AtomicBool,
}

pub struct FakeGcp {
    pub url: String,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeGcp {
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
        FakeGcp {
            url: format!("http://127.0.0.1:{port}"),
            state,
            stop,
            handle: Some(handle),
        }
    }

    /// Answer streams the way the Spanner emulator does.
    pub fn emulator_framing(&self) {
        self.state.emulator_framing.store(true, Ordering::SeqCst);
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }

    /// The SQL of every Spanner statement, in order.
    pub fn statements(&self) -> Vec<Json> {
        self.requests()
            .into_iter()
            .filter(|r| r.path.ends_with(":executeStreamingSql"))
            .map(|r| r.body)
            .collect()
    }

    pub fn deleted_sessions(&self) -> Vec<String> {
        let mut deleted: Vec<String> = self.state.deleted.lock().unwrap().iter().cloned().collect();
        deleted.sort();
        deleted
    }

    /// Forget every session, as Spanner does after an hour idle.
    pub fn expire_sessions(&self) {
        let mut deleted = self.state.deleted.lock().unwrap();
        for n in 0..self.state.next_session.load(Ordering::SeqCst) {
            deleted.insert(format!("{DATABASE_PATH}/sessions/s{n}"));
        }
    }
}

impl Drop for FakeGcp {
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
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("").to_string();
    let path = first.next().unwrap_or("").to_string();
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
    state.requests.lock().unwrap().push(Recorded {
        method: method.clone(),
        path: path.clone(),
        authorization,
        body: body.clone(),
    });
    let (status, text) = route(state, &method, &path, &body);
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    stream.write_all(response.as_bytes())
}

fn error(status: u16, name: &str, message: &str) -> (u16, String) {
    (
        status,
        json!({"error": {"code": status, "message": format!("{message} ({SERVER_SECRET})"), "status": name}})
            .to_string(),
    )
}

fn route(state: &State, method: &str, path: &str, body: &Json) -> (u16, String) {
    let sessions = format!("/v1/{DATABASE_PATH}/sessions");
    let firestore_root = format!("/v1/projects/{PROJECT}/databases/(default)/documents");
    match method {
        "POST" if path == sessions => {
            let n = state.next_session.fetch_add(1, Ordering::SeqCst);
            (
                200,
                json!({"name": format!("{DATABASE_PATH}/sessions/s{n}")}).to_string(),
            )
        }
        "DELETE" if path.starts_with(&sessions) => {
            let name = path.trim_start_matches("/v1/").to_string();
            state.deleted.lock().unwrap().insert(name);
            (200, "{}".into())
        }
        "POST" if path.starts_with(&sessions) && path.ends_with(":executeStreamingSql") => {
            let session = path.trim_start_matches("/v1/").trim_end_matches(":executeStreamingSql");
            if state.deleted.lock().unwrap().contains(session) {
                return error(404, "NOT_FOUND", "Session not found");
            }
            spanner(state, session, body)
        }
        "POST" if path == format!("{firestore_root}:listCollectionIds") => list_collections(body),
        "POST" if path.starts_with(&firestore_root) && path.ends_with(":runQuery") => {
            let parent = path
                .trim_start_matches(&firestore_root)
                .trim_end_matches(":runQuery")
                .trim_start_matches('/');
            run_query(parent, body)
        }
        _ => error(404, "NOT_FOUND", "no such route"),
    }
}

// ---------------------------------------------------------------------------
// Spanner
// ---------------------------------------------------------------------------

/// A result as PartialResultSets: `fields` once, then `values` flattened
/// row by row, split into two messages to exercise streaming.
fn result_set(state: &State, fields: &[(&str, Json)], rows: Vec<Vec<Json>>) -> (u16, String) {
    let fields: Vec<Json> = fields
        .iter()
        .map(|(name, ty)| json!({"name": name, "type": ty}))
        .collect();
    let values: Vec<Json> = rows.into_iter().flatten().collect();
    let half = values.len() / 2;
    let messages = vec![
        json!({"metadata": {"rowType": {"fields": fields}}, "values": values[..half]}),
        json!({"values": values[half..]}),
    ];
    framed(state, messages)
}

fn framed(state: &State, messages: Vec<Json>) -> (u16, String) {
    if state.emulator_framing.load(Ordering::SeqCst) {
        let lines: Vec<String> = messages.iter().map(|m| json!({"result": m}).to_string()).collect();
        (200, lines.join("\n"))
    } else {
        (200, Json::Array(messages).to_string())
    }
}

fn spanner(state: &State, session: &str, body: &Json) -> (u16, String) {
    let sql = body["sql"].as_str().unwrap_or("");
    let read_only = body["transaction"] == json!({"singleUse": {"readOnly": {"strong": true}}});
    if !read_only {
        return error(
            400,
            "FAILED_PRECONDITION",
            "gridpnt must read in a read-only transaction",
        );
    }
    let int = json!({"code": "INT64"});
    let string = json!({"code": "STRING"});
    let table = body["params"]["table"].as_str().unwrap_or("");
    match sql {
        s if s.contains("AS DIALECT") => {
            result_set(state, &[("DIALECT", string)], vec![vec![json!("GOOGLE_STANDARD_SQL")]])
        }
        s if s.contains("INFORMATION_SCHEMA.TABLES") => result_set(
            state,
            &[
                ("TABLE_SCHEMA", string.clone()),
                ("TABLE_NAME", string.clone()),
                ("TABLE_TYPE", string),
            ],
            vec![
                vec![json!(""), json!("Select"), json!("BASE TABLE")],
                vec![json!(""), json!("adults"), json!("VIEW")],
                vec![json!(""), json!("people"), json!("BASE TABLE")],
            ],
        ),
        // `Select`'s id refers to people's primary key, column for column
        // (CAT-004).
        s if s.contains("INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS") => {
            let rows = match table {
                "Select" => vec![vec![json!("id"), json!(""), json!("people"), json!("id")]],
                _ => Vec::new(),
            };
            result_set(
                state,
                &[
                    ("COLUMN_NAME", string.clone()),
                    ("TABLE_SCHEMA", string.clone()),
                    ("TABLE_NAME", string.clone()),
                    ("COLUMN_NAME", string),
                ],
                rows,
            )
        }
        s if s.contains("INFORMATION_SCHEMA.COLUMNS") => {
            let rows = match table {
                "people" => vec![
                    vec![json!("id"), json!("INT64"), json!("NO")],
                    vec![json!("name"), json!("STRING(MAX)"), json!("YES")],
                ],
                _ => vec![vec![json!("id"), json!("INT64"), json!("NO")]],
            };
            result_set(
                state,
                &[
                    ("COLUMN_NAME", string.clone()),
                    ("SPANNER_TYPE", string.clone()),
                    ("IS_NULLABLE", string),
                ],
                rows,
            )
        }
        s if s.contains("INFORMATION_SCHEMA.INDEX_COLUMNS") => {
            result_set(state, &[("COLUMN_NAME", string)], vec![vec![json!("id")]])
        }
        "SELECT 1" => result_set(state, &[("", int)], vec![vec![json!("1")]]),
        "SELECT typed_sample" => result_set(
            state,
            &[
                ("id", int),
                ("name", string.clone()),
                ("score", json!({"code": "FLOAT64"})),
                ("photo", json!({"code": "BYTES"})),
                ("nothing", string),
            ],
            vec![vec![json!("1"), json!("Ada"), json!(9.5), json!("3q0="), Json::Null]],
        ),
        // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
        "SELECT wide_rows" => result_set(state, &[("w", string)], vec![vec![json!("x".repeat(1 << 20))]; 17]),
        "SELECT many_rows" => result_set(
            state,
            &[("n", int)],
            (1..=20).map(|i| vec![json!(i.to_string())]).collect(),
        ),
        "SELECT exact_five" => result_set(
            state,
            &[("n", int)],
            (1..=5).map(|i| vec![json!(i.to_string())]).collect(),
        ),
        "SELECT secret" => result_set(state, &[("secret", string)], vec![vec![json!(SERVER_SECRET)]]),
        "SELECT chunked" => framed(
            state,
            vec![
                json!({"metadata": {"rowType": {"fields": [{"name": "s", "type": string}, {"name": "n", "type": int}]}},
                       "values": ["Hel"], "chunkedValue": true}),
                json!({"values": ["lo", "2"]}),
            ],
        ),
        "SELECT server_error" => error(400, "INVALID_ARGUMENT", "Unrecognized name: server_error"),
        "SELECT slow_query" => {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                if state.deleted.lock().unwrap().contains(session) {
                    return error(400, "CANCELLED", "Session was deleted");
                }
                thread::sleep(Duration::from_millis(10));
            }
            result_set(state, &[("done", int)], vec![vec![json!("1")]])
        }
        _ => error(400, "INVALID_ARGUMENT", "Table not found"),
    }
}

// ---------------------------------------------------------------------------
// Firestore
// ---------------------------------------------------------------------------

const COLLECTIONS: &[&str] = &["exact", "many", "people", "secrets", "slow", "typed"];

/// Two collection ids per page, so paging is exercised.
fn list_collections(body: &Json) -> (u16, String) {
    let start: usize = body["pageToken"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0);
    let page: Vec<&str> = COLLECTIONS.iter().skip(start).take(2).copied().collect();
    let mut reply = json!({"collectionIds": page});
    if start + 2 < COLLECTIONS.len() {
        reply["nextPageToken"] = json!((start + 2).to_string());
    }
    (200, reply.to_string())
}

fn document(path: &str, fields: Json) -> Json {
    json!({"document": {"name": format!("projects/{PROJECT}/databases/(default)/documents/{path}"),
                        "fields": fields, "createTime": "2026-11-30T00:00:00Z", "updateTime": "2026-11-30T00:00:00Z"},
           "readTime": "2026-11-30T00:00:01Z"})
}

fn documents(collection: &str) -> Option<Vec<Json>> {
    let numbered = |n: usize| -> Vec<Json> {
        (1..=n)
            .map(|i| {
                document(
                    &format!("{collection}/d{i:03}"),
                    json!({"i": {"integerValue": i.to_string()}}),
                )
            })
            .collect()
    };
    Some(match collection {
        "people" => vec![
            document(
                "people/ada",
                json!({"id": {"integerValue": "1"}, "name": {"stringValue": "Ada"}, "age": {"integerValue": "36"}}),
            ),
            document(
                "people/grace",
                json!({"id": {"integerValue": "2"}, "name": {"stringValue": "Grace"}, "age": {"integerValue": "85"},
                                            "tags": {"arrayValue": {"values": [{"stringValue": "x"}]}}}),
            ),
        ],
        "typed" => vec![document(
            "typed/1",
            json!({"a_id": {"integerValue": "1"}, "b_name": {"stringValue": "Ada"}, "c_score": {"doubleValue": 9.5},
                   "d_photo": {"bytesValue": "3q0="}, "e_nothing": {"nullValue": null}}),
        )],
        "many" => numbered(20),
        "exact" => numbered(5),
        "secrets" => vec![document(
            "secrets/s1",
            json!({"secret": {"stringValue": SERVER_SECRET}}),
        )],
        "pets" => vec![document("people/ada/pets/rex", json!({"kind": {"stringValue": "dog"}}))],
        _ => return None,
    })
}

fn run_query(parent: &str, body: &Json) -> (u16, String) {
    let query = &body["structuredQuery"];
    let collection = query["from"][0]["collectionId"].as_str().unwrap_or("");
    if collection == "server_error" {
        return error(400, "FAILED_PRECONDITION", "The query requires an index");
    }
    if collection == "slow" {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(10));
        }
    }
    if !parent.is_empty() && parent != "people/ada" {
        return (
            200,
            json!([{"readTime": "2026-11-30T00:00:01Z", "done": true}]).to_string(),
        );
    }
    let mut items = documents(collection).unwrap_or_default();
    if let Some(limit) = query["limit"].as_u64() {
        items.truncate(limit as usize);
    }
    match items.last_mut() {
        Some(last) => last["done"] = json!(true),
        None => items.push(json!({"readTime": "2026-11-30T00:00:01Z", "done": true})),
    }
    (200, Json::Array(items).to_string())
}
