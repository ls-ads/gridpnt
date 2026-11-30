//! Loopback Elasticsearch / OpenSearch for integration and conformance tests.
//!
//! Serves `_resolve/index`, `_mapping`, ES|QL (`POST /_query`), OpenSearch
//! SQL (`POST /_plugins/_sql`, with cursors), and a tasks API whose running
//! query has a root task and a child task, so tests can check which one a
//! cancel stops.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

/// A value only the server knows. It is in every error reply, as a cell
/// value quoted back by the database would be.
pub const SERVER_SECRET: &str = "CANARY_SERVER_SIDE_VALUE_42";

#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    pub target: String,
    pub authorization: Option<String>,
    pub opaque_id: Option<String>,
    pub body: String,
}

#[derive(Default)]
struct State {
    requests: Mutex<Vec<Recorded>>,
    /// Root task id -> opaque id of each running slow query.
    running: Mutex<HashMap<String, String>>,
    cancelled: Mutex<Vec<String>>,
    closed_cursors: Mutex<Vec<String>>,
    next_task: AtomicU64,
    /// Rows `FROM big` returns, to exercise the server's own row limit.
    big_rows: AtomicU64,
    partial: AtomicBool,
}

pub struct FakeSearch {
    pub url: String,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeSearch {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        state.big_rows.store(10_000, Ordering::SeqCst);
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
        FakeSearch {
            url: format!("http://127.0.0.1:{port}"),
            state,
            stop,
            handle: Some(handle),
        }
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }

    pub fn cancelled(&self) -> Vec<String> {
        self.state.cancelled.lock().unwrap().clone()
    }

    pub fn closed_cursors(&self) -> Vec<String> {
        self.state.closed_cursors.lock().unwrap().clone()
    }

    pub fn set_partial(&self, partial: bool) {
        self.state.partial.store(partial, Ordering::SeqCst);
    }
}

impl Drop for FakeSearch {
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
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("").to_string();
    let target = first.next().unwrap_or("").to_string();
    let (mut length, mut authorization, mut opaque_id) = (0usize, None, None);
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            match key.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "authorization" => authorization = Some(value.trim().to_string()),
                "x-opaque-id" => opaque_id = Some(value.trim().to_string()),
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
    let body = String::from_utf8_lossy(&raw[header_end..header_end + length]).to_string();
    state.requests.lock().unwrap().push(Recorded {
        method: method.clone(),
        target: target.clone(),
        authorization,
        opaque_id: opaque_id.clone(),
        body: body.clone(),
    });
    let (status, reply) = route(state, &method, &target, &body, opaque_id);
    let text = reply.to_string();
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    stream.write_all(response.as_bytes())
}

fn route(state: &State, method: &str, target: &str, body: &str, opaque_id: Option<String>) -> (u16, Json) {
    let path = target.split('?').next().unwrap_or("");
    let request: Json = serde_json::from_str(body).unwrap_or(Json::Null);
    match (method, path) {
        ("GET", p) if p.starts_with("/_resolve/index/") => (200, resolve(p)),
        ("GET", "/people/_mapping") | ("GET", "/staff/_mapping") => (200, people_mapping()),
        ("GET", "/_tasks") => (200, tasks(state)),
        ("POST", p) if p.starts_with("/_tasks/") && p.ends_with("/_cancel") => {
            let id = p
                .trim_start_matches("/_tasks/")
                .trim_end_matches("/_cancel")
                .replace("%3A", ":");
            state.cancelled.lock().unwrap().push(id);
            (200, json!({"nodes": {}}))
        }
        ("POST", "/_query") => esql(state, request["query"].as_str().unwrap_or(""), opaque_id),
        ("POST", "/_plugins/_sql/close") => {
            let cursor = request["cursor"].as_str().unwrap_or("").to_string();
            state.closed_cursors.lock().unwrap().push(cursor);
            (200, json!({"succeeded": true}))
        }
        ("POST", "/_plugins/_sql") => sql(state, request["query"].as_str().unwrap_or(""), opaque_id),
        _ => (
            404,
            json!({"error": {"type": "resource_not_found_exception", "reason": format!("no route {method} {path}")}, "status": 404}),
        ),
    }
}

fn resolve(path: &str) -> Json {
    let pattern = path.trim_start_matches("/_resolve/index/");
    if pattern.contains("only-people") {
        return json!({"indices": [{"name": "people", "attributes": ["open"]}], "aliases": [], "data_streams": []});
    }
    json!({
        "indices": [
            {"name": "people", "attributes": ["open"]},
            {"name": "we\"ird", "attributes": ["open"]},
            {"name": ".internal", "attributes": ["open", "hidden"]},
            {"name": ".ds-logs-2026.11.30-000001", "attributes": ["open", "hidden"], "data_stream": "logs"}
        ],
        "aliases": [{"name": "staff", "indices": ["people"]}],
        "data_streams": [{"name": "logs", "backing_indices": [".ds-logs-2026.11.30-000001"], "timestamp_field": "@timestamp"}]
    })
}

fn people_mapping() -> Json {
    json!({"people": {"mappings": {"properties": {
        "id": {"type": "long"},
        "name": {"type": "text", "fields": {"keyword": {"type": "keyword"}}},
        "user": {"properties": {"first": {"type": "keyword"}}}
    }}}})
}

fn tasks(state: &State) -> Json {
    let mut found = serde_json::Map::new();
    for (root, tag) in state.running.lock().unwrap().iter() {
        found.insert(
            root.clone(),
            json!({"action": "indices:data/read/esql", "headers": {"X-Opaque-Id": tag}}),
        );
        found.insert(
            format!("{root}-child"),
            json!({"action": "indices:data/read/esql/compute", "parent_task_id": root, "headers": {"X-Opaque-Id": tag}}),
        );
    }
    json!({"nodes": {"node-1": {"tasks": found}}})
}

/// Block like a long query until the root task is cancelled (or 10 s pass).
fn slow(state: &State, opaque_id: Option<String>) -> bool {
    let root = format!("node-1:{}", state.next_task.fetch_add(1, Ordering::SeqCst));
    state
        .running
        .lock()
        .unwrap()
        .insert(root.clone(), opaque_id.unwrap_or_default());
    let started = Instant::now();
    let cancelled = loop {
        if state.cancelled.lock().unwrap().contains(&root) {
            break true;
        }
        if started.elapsed() > Duration::from_secs(10) {
            break false;
        }
        thread::sleep(Duration::from_millis(10));
    };
    state.running.lock().unwrap().remove(&root);
    cancelled
}

fn limit(query: &str) -> usize {
    query
        .rsplit("| LIMIT ")
        .next()
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(1000)
}

fn esql(state: &State, query: &str, opaque_id: Option<String>) -> (u16, Json) {
    let text = query.split("\n| LIMIT ").next().unwrap_or("");
    let text = text.split("//").next().unwrap_or("").trim();
    let int_rows = |n: usize| (0..n).map(|i| json!([i])).collect::<Vec<_>>();
    let reply = |columns: Json, values: Vec<Json>| json!({"took": 1, "is_partial": state.partial.load(Ordering::SeqCst), "columns": columns, "values": values});
    match text {
        "ROW ok = 1" => (200, reply(json!([{"name": "ok", "type": "integer"}]), vec![json!([1])])),
        "ROW typed_sample" => (
            200,
            reply(
                json!([{"name": "i", "type": "integer"}, {"name": "s", "type": "keyword"}, {"name": "r", "type": "double"},
                       {"name": "b", "type": "unsupported"}, {"name": "n", "type": "null"}]),
                vec![json!([1, "Ada", 9.5, null, null])],
            ),
        ),
        "FROM many_rows" => (
            200,
            reply(json!([{"name": "i", "type": "integer"}]), int_rows(limit(query).min(7))),
        ),
        "FROM exact_five" => (
            200,
            reply(json!([{"name": "i", "type": "integer"}]), int_rows(limit(query).min(5))),
        ),
        "FROM big" => {
            // Like Elasticsearch: never more than 10,000 rows, and no warning.
            let n = (state.big_rows.load(Ordering::SeqCst) as usize)
                .min(limit(query))
                .min(10_000);
            (200, reply(json!([{"name": "i", "type": "integer"}]), int_rows(n)))
        }
        "FROM slow_query" => {
            if slow(state, opaque_id) {
                (
                    400,
                    json!({"error": {"type": "task_cancelled_exception", "reason": "by user request"}, "status": 400}),
                )
            } else {
                (200, reply(json!([{"name": "i", "type": "integer"}]), vec![]))
            }
        }
        _ => (
            400,
            json!({"error": {"type": "verification_exception", "reason": format!("Unknown column [{SERVER_SECRET}] in [{text}]")}, "status": 400}),
        ),
    }
}

fn sql(state: &State, query: &str, opaque_id: Option<String>) -> (u16, Json) {
    let int_rows = |n: usize| (0..n).map(|i| json!([i])).collect::<Vec<_>>();
    let reply = |schema: Json, rows: Vec<Json>| json!({"schema": schema, "datarows": rows, "total": rows.len(), "size": rows.len(), "status": 200});
    match query.trim() {
        "SELECT 1" => (200, reply(json!([{"name": "1", "type": "integer"}]), vec![json!([1])])),
        "SELECT typed_sample" => (
            200,
            reply(
                json!([{"name": "i", "type": "integer"}, {"name": "s", "type": "keyword"}, {"name": "r", "type": "double"},
                       {"name": "b", "type": "binary"}, {"name": "n", "type": "keyword"}]),
                vec![json!([1, "Ada", 9.5, "3q0=", null])],
            ),
        ),
        "SELECT many_rows" => (200, reply(json!([{"name": "i", "type": "integer"}]), int_rows(7))),
        "SELECT exact_five" => (200, reply(json!([{"name": "i", "type": "integer"}]), int_rows(5))),
        "SELECT paged" => {
            let mut page = reply(json!([{"name": "i", "type": "integer"}]), int_rows(3));
            page["cursor"] = json!("cursor-123");
            (200, page)
        }
        "SELECT slow_query" => {
            if slow(state, opaque_id) {
                (
                    400,
                    json!({"error": {"type": "task_cancelled_exception", "reason": "cancelled"}, "status": 400}),
                )
            } else {
                (200, reply(json!([{"name": "i", "type": "integer"}]), vec![]))
            }
        }
        other => (
            400,
            json!({"error": {"reason": "Invalid SQL query", "details": format!("can't resolve {other} near {SERVER_SECRET}"), "type": "SemanticCheckException"}, "status": 400}),
        ),
    }
}
