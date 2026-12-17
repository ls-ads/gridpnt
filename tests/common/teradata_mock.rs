//! Loopback Teradata Query Service for integration and conformance tests.
//!
//! Serves `POST /systems/<SYSTEM>/queries` in the documented shape:
//! `{"queryDuration", "queueDuration", "results": [{"resultSet", "columns",
//! "data", "rowCount", "rowLimitExceeded"}]}`, honouring `row_limit`. Errors
//! answer HTTP 420 with `{"error": "<code>", "message": ...}` and the trailing
//! comma Teradata's own example shows. `GET /queries?clientId=` and `DELETE
//! /queries/<id>` find and abort a running query.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error reply and in one table.
pub const SERVER_SECRET: &str = "CANARY_TERADATA_SERVER_SIDE_42";
pub const SYSTEM: &str = "tdprod";
/// `dbc:dbc`.
pub const AUTH: &str = "Basic ZGJjOmRiYw==";
pub const ACCEPT: &str = "application/vnd.com.teradata.rest-v1.0+json";

#[derive(Default)]
struct State {
    /// client_id -> query_id of queries still running.
    running: Mutex<HashMap<String, u64>>,
    aborted: Mutex<HashSet<u64>>,
    next: Mutex<u64>,
}

pub struct FakeTeradata {
    pub server: Server,
    state: Arc<State>,
}

impl FakeTeradata {
    pub fn start() -> Self {
        let state = Arc::new(State::default());
        let shared = Arc::clone(&state);
        let server = Server::start(move |request| answer(request, &shared));
        FakeTeradata { server, state }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The bodies of the submitted queries, in order.
    pub fn queries(&self) -> Vec<Json> {
        self.requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path.ends_with("/queries"))
            .map(Request::json)
            .collect()
    }

    pub fn aborted(&self) -> Vec<u64> {
        self.state.aborted.lock().unwrap().iter().copied().collect()
    }
}

fn error(code: &str, message: &str) -> Response {
    // Teradata's documented example ends in a trailing comma.
    let body = format!(
        "{{\"error\":\"{code}\",\"message\":{},}}",
        json!(format!("{message} ({SERVER_SECRET})"))
    );
    Response::text(420, "application/json", body)
}

fn table(columns: &[(&str, &str)], rows: Vec<Json>, limit: usize) -> Response {
    let exceeded = rows.len() > limit;
    let data: Vec<Json> = rows.into_iter().take(limit).collect();
    let columns: Vec<Json> = columns.iter().map(|(n, t)| json!({ "name": n, "type": t })).collect();
    Response::json(
        200,
        &json!({ "queryDuration": 3, "queueDuration": 1, "results": [{
            "resultSet": true, "columns": columns, "data": data,
            "rowCount": data.len(), "rowLimitExceeded": exceeded }]}),
    )
}

fn answer(request: &Request, state: &State) -> Response {
    if request.header("authorization") != Some(AUTH) {
        return Response::json(401, &json!({ "message": "Unauthorized" }));
    }
    if request.header("accept") != Some(ACCEPT) {
        return Response::json(406, &json!({ "message": "Not Acceptable" }));
    }
    let base = format!("/systems/{SYSTEM}/queries");
    let Some(rest) = request.path.strip_prefix(&base) else {
        return Response::json(404, &json!({ "message": "no such system" }));
    };
    match (request.method.as_str(), rest) {
        ("GET", query) if query.starts_with("?clientId=") => {
            let client = &query["?clientId=".len()..];
            let listed: Vec<Json> = state
                .running
                .lock()
                .unwrap()
                .get(client)
                .map(|id| vec![json!({ "query_id": id, "client_id": client, "query_state": "RESPONDING" })])
                .unwrap_or_default();
            return Response::json(200, &Json::Array(listed));
        }
        ("DELETE", id) if id.starts_with('/') => {
            if let Ok(id) = id[1..].parse::<u64>() {
                state.aborted.lock().unwrap().insert(id);
            }
            return Response::json(200, &json!({}));
        }
        ("POST", "") => {}
        _ => return Response::json(404, &json!({ "message": "not found" })),
    }
    let body = request.json();
    let sql = body["query"].as_str().unwrap_or("").to_string();
    let limit = body["row_limit"].as_u64().map_or(1000, |n| n as usize);
    let numbers = |n: i64| (1..=n).map(|i| json!([i])).collect::<Vec<_>>();
    if sql.contains("FROM DBC.DatabasesV") {
        return table(
            &[("DatabaseName", "VARCHAR")],
            vec![json!(["hr"]), json!(["sales"])],
            limit,
        );
    }
    if sql.contains("FROM DBC.TablesV") {
        let rows = if sql.contains("DatabaseName = 'sales'") {
            vec![
                json!(["adults", "V"]),
                json!(["people", "T"]),
                json!(["vault", "T"]),
                json!(["we\"ird", "T"]),
            ]
        } else {
            Vec::new()
        };
        return table(&[("TableName", "VARCHAR"), ("TableKind", "CHAR")], rows, limit);
    }
    if sql.contains("FROM DBC.ColumnsV") {
        let rows = if sql.contains("c.TableName = 'people'") {
            vec![
                json!(["id", "INTEGER", "N", "P", null, null, null]),
                json!(["name", "VARCHAR(100)", "Y", null, null, null, null]),
                json!(["team_id", "INTEGER", "Y", null, "sales", "teams", "id"]),
            ]
        } else if sql.contains("c.TableName = 'vault'") {
            vec![json!(["secret", "VARCHAR(100)", "Y", null, null, null, null])]
        } else {
            Vec::new()
        };
        let columns = [
            ("ColumnName", "VARCHAR"),
            ("ColumnType", "VARCHAR"),
            ("Nullable", "CHAR"),
            ("Pk", "CHAR"),
            ("ParentDB", "VARCHAR"),
            ("ParentTable", "VARCHAR"),
            ("ParentKeyColumn", "VARCHAR"),
        ];
        return table(&columns, rows, limit);
    }
    match sql.as_str() {
        "SELECT 1" => table(&[("1", "INTEGER")], vec![json!([1])], limit),
        "SELECT typed_sample" => table(
            &[
                ("id", "INTEGER"),
                ("name", "VARCHAR"),
                ("score", "FLOAT"),
                ("photo", "VARBYTE"),
                ("nothing", "VARCHAR"),
            ],
            vec![json!([1, "Ada", 9.5, "dead", null])],
            limit,
        ),
        // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
        "SELECT wide_rows" => table(&[("w", "VARCHAR")], vec![json!(["x".repeat(1 << 20)]); 17], limit),
        "SELECT many_rows" => table(&[("n", "INTEGER")], numbers(20), limit),
        "SELECT exact_five" => table(&[("n", "INTEGER")], numbers(5), limit),
        "SELECT secret FROM vault" => table(&[("secret", "VARCHAR")], vec![json!([SERVER_SECRET])], limit),
        "UPDATE people SET name = 'x' WHERE id = 1" => Response::json(
            200,
            &json!({ "queryDuration": 1, "queueDuration": 0, "results": [{ "resultSet": false, "rowCount": 1 }] }),
        ),
        "SELECT slow_query" => {
            let client = body["client_id"].as_str().unwrap_or("").to_string();
            let id = {
                let mut next = state.next.lock().unwrap();
                *next += 1;
                *next
            };
            state.running.lock().unwrap().insert(client.clone(), id);
            let aborted = wait_until(|| state.aborted.lock().unwrap().contains(&id));
            state.running.lock().unwrap().remove(&client);
            if aborted {
                error("2631", "Transaction ABORTed due to abort request")
            } else {
                table(&[("done", "INTEGER")], vec![json!([1])], limit)
            }
        }
        _ => error("3807", "Object 'nosuch' does not exist."),
    }
}
