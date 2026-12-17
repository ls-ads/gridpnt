//! Loopback QuestDB HTTP API for integration and conformance tests, in the
//! shapes QuestDB 10.2 sends: `GET /api/v1/sql/execute` (or the legacy
//! `/exec`) with `query`, `limit` and `count`, `{"query", "columns",
//! "timestamp", "dataset", "count"}` replies, and `{"query", "error",
//! "position"}` with HTTP 400 for errors. `tables()`, `table_columns()`,
//! `query_activity()` and `CANCEL QUERY` work as on QuestDB; a slow query
//! runs until it is cancelled.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error reply and in one table.
pub const SERVER_SECRET: &str = "CANARY_QUESTDB_SERVER_SIDE_42";
pub const AUTH: &str = "Basic YWRtaW46cXVlc3Q=";

#[derive(Default)]
struct State {
    /// The text of each running query, by query id.
    running: Mutex<HashMap<i64, String>>,
    cancelled: Mutex<HashSet<i64>>,
    next: Mutex<i64>,
    /// Answer 404 for `/api/v1/sql/execute`, as QuestDB before it existed.
    legacy: AtomicBool,
}

pub struct FakeQuestDb {
    pub server: Server,
    state: Arc<State>,
}

impl FakeQuestDb {
    pub fn start() -> Self {
        let state = Arc::new(State::default());
        let shared = Arc::clone(&state);
        let server = Server::start(move |request| answer(request, &shared));
        FakeQuestDb { server, state }
    }

    /// Behave like a QuestDB that has only `/exec`.
    pub fn legacy() -> Self {
        let fake = Self::start();
        fake.state.legacy.store(true, Ordering::SeqCst);
        fake
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    pub fn cancelled(&self) -> usize {
        self.state.cancelled.lock().unwrap().len()
    }

    /// The query parameters of each SQL request, in order.
    pub fn queries(&self) -> Vec<HashMap<String, String>> {
        self.requests()
            .iter()
            .filter(|r| r.path.contains("/exec?") || r.path.contains("/execute?"))
            .map(|r| params(&r.path))
            .collect()
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap_or(b'?'));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn params(path: &str) -> HashMap<String, String> {
    path.split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("")
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

fn error(query: &str, message: &str, position: i64) -> Response {
    Response::json(
        400,
        &json!({ "query": query, "error": format!("{message} ({SERVER_SECRET})"), "position": position }),
    )
}

fn table(query: &str, columns: &[(&str, &str)], rows: Vec<Json>, limit: usize) -> Response {
    let count = rows.len();
    let columns: Vec<Json> = columns.iter().map(|(n, t)| json!({ "name": n, "type": t })).collect();
    let dataset: Vec<Json> = rows.into_iter().take(limit).collect();
    Response::json(
        200,
        &json!({ "query": query, "columns": columns, "timestamp": -1, "dataset": dataset, "count": count }),
    )
}

fn answer(request: &Request, state: &State) -> Response {
    if request.header("authorization") != Some(AUTH) {
        return Response::text(401, "text/plain", "Unauthorized");
    }
    let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
    match path {
        "/api/v1/sql/execute" if state.legacy.load(Ordering::SeqCst) => {
            return Response::text(404, "text/plain", "Not Found");
        }
        "/api/v1/sql/execute" | "/exec" => {}
        _ => return Response::text(404, "text/plain", "Not Found"),
    }
    let params = params(&request.path);
    let query = params.get("query").cloned().unwrap_or_default();
    let limit = params.get("limit").and_then(|l| l.parse().ok()).unwrap_or(usize::MAX);
    // gridpnt tags each query with a leading comment.
    let sql = match query.strip_prefix("/* gridpnt:") {
        Some(rest) => rest.split_once("*/").map_or(rest, |(_, s)| s).trim().to_string(),
        None => query.clone(),
    };
    let numbers = |n: i64| (1..=n).map(|i| json!([i])).collect::<Vec<_>>();
    if let Some(id) = sql.strip_prefix("CANCEL QUERY ") {
        if let Ok(id) = id.trim().parse::<i64>() {
            state.cancelled.lock().unwrap().insert(id);
        }
        return Response::json(200, &json!({ "ddl": "OK" }));
    }
    if sql.starts_with("SELECT query_id FROM query_activity()") {
        let rows: Vec<Json> = state
            .running
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, text)| sql.split('%').nth(1).is_some_and(|needle| text.contains(needle)))
            .map(|(id, _)| json!([id]))
            .collect();
        return table(&query, &[("query_id", "LONG")], rows, limit);
    }
    match sql.as_str() {
        "SELECT * FROM tables()" => table(
            &query,
            &[("id", "INT"), ("table_name", "STRING"), ("matView", "BOOLEAN")],
            vec![
                json!([1, "people", false]),
                json!([2, "vault", false]),
                json!([3, "we\"ird", false]),
                json!([4, "daily", true]),
            ],
            limit,
        ),
        "SELECT * FROM table_columns('people')" => table(
            &query,
            &[
                ("column", "STRING"),
                ("type", "STRING"),
                ("indexed", "BOOLEAN"),
                ("designated", "BOOLEAN"),
            ],
            vec![
                json!(["id", "LONG", false, false]),
                json!(["name", "STRING", false, false]),
                json!(["tag", "SYMBOL", true, false]),
                json!(["ts", "TIMESTAMP", false, true]),
            ],
            limit,
        ),
        "SELECT * FROM table_columns('vault')" => table(
            &query,
            &[
                ("column", "STRING"),
                ("type", "STRING"),
                ("indexed", "BOOLEAN"),
                ("designated", "BOOLEAN"),
            ],
            vec![json!(["secret", "STRING", false, false])],
            limit,
        ),
        "SELECT 1" => table(&query, &[("1", "INT")], vec![json!([1])], limit),
        "SELECT typed_sample" => table(
            &query,
            &[
                ("id", "LONG"),
                ("name", "STRING"),
                ("score", "DOUBLE"),
                ("photo", "VARCHAR"),
                ("nothing", "VARCHAR"),
            ],
            vec![json!([1, "Ada", 9.5, null, null])],
            limit,
        ),
        // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
        "SELECT wide_rows" => table(
            &query,
            &[("w", "STRING")],
            vec![json!(["x".repeat(1 << 20)]); 17],
            limit,
        ),
        "SELECT many_rows" => table(&query, &[("x", "LONG")], numbers(20), limit),
        "SELECT exact_five" => table(&query, &[("x", "LONG")], numbers(5), limit),
        "SELECT secret FROM vault" => table(&query, &[("secret", "STRING")], vec![json!([SERVER_SECRET])], limit),
        "SELECT slow_query" => {
            let id = {
                let mut next = state.next.lock().unwrap();
                *next += 1;
                *next
            };
            state.running.lock().unwrap().insert(id, query.clone());
            let cancelled = wait_until(|| state.cancelled.lock().unwrap().contains(&id));
            state.running.lock().unwrap().remove(&id);
            if cancelled {
                error(&query, "cancelled by user [fd=1]", 0)
            } else {
                table(&query, &[("x", "LONG")], numbers(1), limit)
            }
        }
        "SELECT nosuch FROM people" => error(&query, "Invalid column: nosuch", 7),
        _ => error(&query, "table does not exist [table=nosuch]", 14),
    }
}
