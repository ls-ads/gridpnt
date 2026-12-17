//! Loopback Druid SQL API for integration and conformance tests.
//!
//! Serves `POST /druid/v2/sql` in the `arrayLines` format with all three
//! header rows and the blank last line, honours `sqlOuterLimit`, binds `?`
//! parameters, answers errors in Druid 28's shape, and ends a slow query when
//! `DELETE /druid/v2/sql/<id>` names it.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error reply and in one table.
pub const SERVER_SECRET: &str = "CANARY_DRUID_SERVER_SIDE_42";
pub const AUTH: &str = "Basic ZHJ1aWQ6c2VjcmV0";

pub struct FakeDruid {
    pub server: Server,
}

impl FakeDruid {
    pub fn start() -> Self {
        let cancelled: Arc<Mutex<HashSet<String>>> = Arc::default();
        let server = Server::start(move |request| answer(request, &cancelled));
        FakeDruid { server }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The bodies of the SQL requests, in order.
    pub fn queries(&self) -> Vec<Json> {
        self.requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/druid/v2/sql")
            .map(Request::json)
            .collect()
    }
}

fn error(status: u16, category: &str, message: &str) -> Response {
    Response::json(
        status,
        &json!({"error": "druidException", "errorCode": "x", "persona": "USER", "category": category,
                "errorMessage": format!("{message} ({SERVER_SECRET})"), "context": {}}),
    )
}

/// One `arrayLines` reply. `limit` is the request's `sqlOuterLimit`.
fn lines(columns: &[(&str, &str)], rows: &[Json], limit: usize, finished: bool) -> Response {
    let names: Vec<&str> = columns.iter().map(|(n, _)| *n).collect();
    let druid: Vec<&str> = columns.iter().map(|_| "STRING").collect();
    let sql: Vec<&str> = columns.iter().map(|(_, t)| *t).collect();
    let mut text = format!("{}\n{}\n{}\n", json!(names), json!(druid), json!(sql));
    for row in rows.iter().take(limit) {
        text.push_str(&row.to_string());
        text.push('\n');
    }
    if finished {
        text.push('\n');
    }
    Response::text(200, "application/x-ndjson", text)
}

fn answer(request: &Request, cancelled: &Mutex<HashSet<String>>) -> Response {
    if request.header("authorization") != Some(AUTH) {
        return Response::text(401, "text/html", "<html>Unauthorized</html>");
    }
    if request.method == "DELETE"
        && let Some(id) = request.path.strip_prefix("/druid/v2/sql/")
    {
        cancelled.lock().unwrap().insert(id.to_string());
        return Response::text(202, "application/json", "");
    }
    if request.method != "POST" || request.path != "/druid/v2/sql" {
        return Response::text(404, "text/plain", "not found");
    }
    let body = request.json();
    let sql = body["query"].as_str().unwrap_or("");
    let limit = body["context"]["sqlOuterLimit"].as_u64().unwrap_or(u64::MAX) as usize;
    let id = body["context"]["sqlQueryId"].as_str().unwrap_or("").to_string();
    let param = |i: usize| body["parameters"][i]["value"].as_str().unwrap_or("").to_string();
    let numbers = |n: i64| (1..=n).map(|i| json!([i])).collect::<Vec<_>>();
    if sql.starts_with("SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA") {
        let rows = [json!(["druid"]), json!(["lookup"]), json!(["sys"])];
        return lines(&[("SCHEMA_NAME", "VARCHAR")], &rows, limit, true);
    }
    if sql.starts_with("SELECT TABLE_NAME, TABLE_TYPE FROM INFORMATION_SCHEMA.TABLES") {
        let rows: Vec<Json> = match param(0).as_str() {
            "druid" => vec![
                json!(["adults", "VIEW"]),
                json!(["people", "TABLE"]),
                json!(["vault", "TABLE"]),
                json!(["we\"ird", "TABLE"]),
            ],
            "sys" => vec![json!(["segments", "SYSTEM_TABLE"])],
            _ => vec![],
        };
        return lines(
            &[("TABLE_NAME", "VARCHAR"), ("TABLE_TYPE", "VARCHAR")],
            &rows,
            limit,
            true,
        );
    }
    if sql.starts_with("SELECT COLUMN_NAME, DATA_TYPE, IS_NULLABLE FROM INFORMATION_SCHEMA.COLUMNS") {
        let rows = match (param(0).as_str(), param(1).as_str()) {
            ("druid", "people") => vec![
                json!(["__time", "TIMESTAMP", "NO"]),
                json!(["id", "BIGINT", "NO"]),
                json!(["name", "VARCHAR", "YES"]),
            ],
            ("druid", "vault") => vec![json!(["secret", "VARCHAR", "YES"])],
            _ => vec![],
        };
        let columns = [
            ("COLUMN_NAME", "VARCHAR"),
            ("DATA_TYPE", "VARCHAR"),
            ("IS_NULLABLE", "VARCHAR"),
        ];
        return lines(&columns, &rows, limit, true);
    }
    match sql {
        "SELECT 1" => lines(&[("EXPR$0", "INTEGER")], &[json!([1])], limit, true),
        "SELECT typed_sample" => lines(
            &[
                ("id", "BIGINT"),
                ("name", "VARCHAR"),
                ("score", "DOUBLE"),
                ("photo", "VARCHAR"),
                ("nothing", "VARCHAR"),
            ],
            &[json!([1, "Ada", 9.5, null, null])],
            limit,
            true,
        ),
        // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
        "SELECT wide_rows" => lines(
            &[("w", "VARCHAR")],
            &vec![json!(["x".repeat(1 << 20)]); 17],
            limit,
            true,
        ),
        "SELECT many_rows" => lines(&[("n", "BIGINT")], &numbers(20), limit, true),
        "SELECT exact_five" => lines(&[("n", "BIGINT")], &numbers(5), limit, true),
        "SELECT secret FROM vault" => lines(&[("secret", "VARCHAR")], &[json!([SERVER_SECRET])], limit, true),
        "SELECT cut_short" => lines(&[("n", "BIGINT")], &numbers(3), limit, false),
        "SELECT slow_query" => {
            if wait_until(|| cancelled.lock().unwrap().contains(&id)) {
                error(500, "CANCELED", "Query cancelled")
            } else {
                lines(&[("done", "BIGINT")], &[json!([1])], limit, true)
            }
        }
        _ => error(400, "INVALID_INPUT", "Object 'nosuch' not found"),
    }
}
