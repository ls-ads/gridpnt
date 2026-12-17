//! Loopback Azure Monitor Logs query API for integration and conformance
//! tests. (DB-043)
//!
//! Serves `POST /v1/workspaces/<id>/query` (the documented `{"tables": [{
//! "name", "columns": [{"name", "type"}], "rows"}]}` reply) and `GET
//! /v1/workspaces/<id>/metadata`, and the same under `/v1/apps/<id>` for an
//! Application Insights app, answering a fixed set of KQL queries and
//! honouring the `| take N` gridpnt appends. Errors use the API's nested
//! `{"error": {"code", "message", "innererror"}}` shape, with a value only
//! the server knows in every message. It requires `Bearer test-token`.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server};
use gridpnt::backend::azuremonitor::{Auth, AzureMonitor, Credentials};
use serde_json::{Value as Json, json};

pub const WORKSPACE: &str = "ws-0001";
/// An Application Insights app, served at `/v1/apps/<id>` alongside the
/// workspace with the same tables.
pub const APP: &str = "app-0001";
pub const SERVER_SECRET: &str = "CANARY_AZURE_MONITOR_SERVER_SIDE_42";
pub const CELL_SECRET: &str = "CANARY_AZURE_MONITOR_CELL_77";
pub const TOKEN: &str = "test-token";

pub struct FakeMonitor {
    pub server: Server,
}

impl FakeMonitor {
    pub fn start() -> Self {
        FakeMonitor {
            server: Server::start(answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    pub fn credentials(&self, timespan: Option<&str>) -> Credentials {
        Credentials {
            tls: Default::default(),
            base_url: self.url(),
            path: format!("/v1/workspaces/{WORKSPACE}"),
            timespan: timespan.map(str::to_string),
            auth: Auth::Token(TOKEN.into()),
            trust_server_certificate: false,
        }
    }

    pub fn backend(&self) -> AzureMonitor {
        AzureMonitor::new("logs".into(), self.credentials(None), &[])
    }
}

const PEOPLE: &[(&str, &str)] = &[
    ("id", "long"),
    ("name", "string"),
    ("score", "real"),
    ("photo", "string"),
    ("nothing", "string"),
];

fn table(columns: &[(&str, &str)], rows: Vec<Json>, take: Option<usize>) -> Response {
    let rows: Vec<Json> = rows.into_iter().take(take.unwrap_or(usize::MAX)).collect();
    let columns: Vec<Json> = columns.iter().map(|(n, t)| json!({"name": n, "type": t})).collect();
    Response::json(
        200,
        &json!({"tables": [{"name": "PrimaryResult", "columns": columns, "rows": rows}]}),
    )
}

fn error(status: u16, code: &str, inner: &str) -> Response {
    Response::json(
        status,
        &json!({"error": {"code": code, "message": format!("outer {SERVER_SECRET}"),
            "innererror": {"code": inner, "message": format!("'nosuch' failed to resolve {SERVER_SECRET}")}}}),
    )
}

fn answer(request: &Request) -> Response {
    if request.header("authorization") != Some(&format!("Bearer {TOKEN}")) {
        return error(401, "AuthorizationRequiredError", "InvalidTokenError");
    }
    let base = if request.path.starts_with("/v1/apps/") {
        format!("/v1/apps/{APP}")
    } else {
        format!("/v1/workspaces/{WORKSPACE}")
    };
    if request.method == "GET" && request.path == format!("{base}/metadata") {
        let people: Vec<Json> = PEOPLE.iter().map(|(n, t)| json!({"name": n, "type": t})).collect();
        return Response::json(
            200,
            &json!({"tables": [
                {"id": "t1", "name": "people", "columns": people},
                {"id": "t2", "name": "we\"ird", "columns": [{"name": "x", "type": "long"}]},
                {"id": "t3", "name": "vault", "columns": [{"name": "secret", "type": "string"}]},
            ]}),
        );
    }
    if request.method != "POST" || request.path != format!("{base}/query") {
        return error(404, "PathNotFoundError", "PathNotFoundError");
    }
    let body = request.json();
    let query = body["query"].as_str().unwrap_or("");
    let (kql, take) = match query.rsplit_once("\n| take ") {
        Some((kql, n)) => (kql, n.trim().parse().ok()),
        None => (query, None),
    };
    let numbers = |n: i64| (1..=n).map(|i| json!([i])).collect::<Vec<_>>();
    match kql {
        "print ok = 1" => table(&[("ok", "int")], vec![json!([1])], take),
        "people | project id, name, score, photo, nothing | where id == 1" => {
            table(PEOPLE, vec![json!([1, "Ada", 9.5, null, null])], take)
        }
        "['people'] | take 101" | "people" | "['people']" => table(
            PEOPLE,
            vec![
                json!([1, "Ada", 9.5, null, null]),
                json!([2, "Grace", null, null, null]),
            ],
            take,
        ),
        "['we\"ird'] | take 101" | "['we\"ird']" => table(&[("x", "long")], vec![json!([1])], take),
        "vault" | "['vault'] | take 101" => table(&[("secret", "string")], vec![json!([CELL_SECRET])], take),
        // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
        "wide" => table(&[("w", "string")], vec![json!(["x".repeat(1 << 20)]); 17], take),
        "range x from 1 to 20 step 1" => table(&[("x", "long")], numbers(20), take),
        "range x from 1 to 5 step 1" => table(&[("x", "long")], numbers(5), take),
        "slow_query" => {
            std::thread::sleep(std::time::Duration::from_secs(5));
            table(&[("x", "long")], numbers(1), take)
        }
        text if text.contains("nosuch") => error(400, "BadArgumentError", "SemanticError"),
        _ => error(400, "BadArgumentError", "SyntaxError"),
    }
}
