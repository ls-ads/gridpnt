//! Loopback Couchbase query service for integration, conformance and privacy
//! tests, in the shapes Couchbase Server 8.0 sends: `POST /query/service`
//! with `statement`, `readonly`, `timeout`, `client_context_id` and `$name`
//! arguments; `{"requestID", "signature", "results", "errors", "status"}`
//! replies (`SELECT *` wraps each document in its keyspace's name); running
//! requests in `GET /admin/active_requests` for administrators, stopped by
//! `DELETE /admin/active_requests/<id>`. A statement on `slow` runs until its
//! `timeout` (error 1080) or until it is stopped.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in the `vault` bucket and in every error.
pub const SERVER_SECRET: &str = "CANARY_COUCHBASE_SERVER_SIDE_42";
/// `Administrator:couchbase`, who may see and stop running requests.
pub const AUTH: &str = "Basic QWRtaW5pc3RyYXRvcjpjb3VjaGJhc2U=";
/// `reader:couchbase`, who may query but not see running requests.
pub const READER_AUTH: &str = "Basic cmVhZGVyOmNvdWNoYmFzZQ==";

#[derive(Default)]
struct State {
    /// Running requests: request id to client context id.
    running: Mutex<HashMap<String, String>>,
    stopped: Mutex<Vec<String>>,
    next: Mutex<u64>,
}

pub struct FakeCouchbase {
    pub server: Server,
    state: Arc<State>,
}

impl FakeCouchbase {
    pub fn start() -> Self {
        let state = Arc::new(State::default());
        let shared = Arc::clone(&state);
        let server = Server::start(move |request| answer(request, &shared));
        FakeCouchbase { server, state }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The body of each `/query/service` request, in order.
    pub fn statements(&self) -> Vec<Json> {
        self.requests()
            .iter()
            .filter(|r| r.path == "/query/service")
            .map(Request::json)
            .collect()
    }

    pub fn stopped(&self) -> usize {
        self.state.stopped.lock().unwrap().len()
    }
}

/// A reply with its keys in Couchbase's order: `signature` before `results`.
fn reply(status: u16, request_id: &str, body: Json) -> Response {
    let mut text = format!("{{\"requestID\": {}", json!(request_id));
    for key in ["signature", "results", "errors", "status"] {
        if let Some(value) = body.get(key) {
            text.push_str(&format!(", {}: {value}", json!(key)));
        }
    }
    text.push('}');
    Response::text(status, "application/json", text)
}

fn rows(request_id: &str, signature: Json, results: Vec<Json>) -> Response {
    reply(
        200,
        request_id,
        json!({"signature": signature, "results": results, "status": "success"}),
    )
}

fn error(status: u16, request_id: &str, code: i64, message: &str) -> Response {
    reply(
        status,
        request_id,
        json!({"errors": [{"code": code, "msg": message}], "status": "fatal"}),
    )
}

fn answer(request: &Request, state: &State) -> Response {
    let admin = request.header("authorization") == Some(AUTH);
    if !admin && request.header("authorization") != Some(READER_AUTH) {
        return error(
            401,
            "r0",
            2120,
            "Error authorizing against cluster cause: Failure to authenticate user",
        );
    }
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/query/service") => statement(&request.json(), state),
        ("GET", "/admin/active_requests") if admin => {
            let running: Vec<Json> = state
                .running
                .lock()
                .unwrap()
                .iter()
                .map(|(id, context)| json!({"requestId": id, "clientContextID": context, "state": "running"}))
                .collect();
            Response::json(200, &Json::Array(running))
        }
        ("GET", "/admin/active_requests") => Response::json(
            401,
            &json!({"code": 13014, "message": "User does not have credentials to run queries accessing the system tables."}),
        ),
        ("DELETE", path) if admin && path.starts_with("/admin/active_requests/") => {
            let id = path["/admin/active_requests/".len()..].to_string();
            if state.running.lock().unwrap().remove(&id).is_some() {
                state.stopped.lock().unwrap().push(id);
            }
            Response::json(200, &json!([]))
        }
        _ => Response::text(404, "text/plain", "not found"),
    }
}

fn statement(body: &Json, state: &State) -> Response {
    let id = {
        let mut next = state.next.lock().unwrap();
        *next += 1;
        format!("0000-{:04}", *next)
    };
    let text = body["statement"].as_str().unwrap_or("");
    let star = json!({"*": "*"});
    let any = json!({"$1": "json"});
    let people = vec![
        json!({"people": {"age": 36, "name": "Ada", "tags": ["math"]}}),
        json!({"people": {"name": "Grace"}}),
    ];
    if body["readonly"] != true {
        return error(403, &id, 1000, "Every request from gridpnt must be read-only.");
    }
    match text {
        "SELECT RAW b.name FROM system:buckets AS b ORDER BY b.name" => rows(
            &id,
            json!("json"),
            vec![json!("people"), json!("travel-sample"), json!("vault")],
        ),
        t if t.starts_with("SELECT DISTINCT RAW k.`scope` FROM system:all_keyspaces") => match body["$bucket"].as_str()
        {
            Some("people") => rows(&id, json!("json"), vec![json!("shop"), json!("_default")]),
            _ => rows(&id, json!("json"), vec![json!("_default")]),
        },
        t if t.starts_with("SELECT RAW k.name FROM system:all_keyspaces") => match body["$scope"].as_str() {
            Some("shop") => rows(&id, json!("json"), vec![json!("orders"), json!("people")]),
            _ => rows(&id, json!("json"), vec![json!("_default")]),
        },
        t if t.starts_with("INFER `people`.`shop`.`people`") => rows(
            &id,
            Json::Null,
            vec![json!([
                {"properties": {"age": {"type": "number"}, "name": {"type": "string"}, "~meta": {"type": "object"}}},
                {"properties": {"name": {"type": ["string", "null"]}, "tags": {"type": "array"}}},
            ])],
        ),
        t if t.starts_with("INFER `vault`") => rows(
            &id,
            Json::Null,
            vec![json!([{"properties": {"secret": {"type": "string"}}}])],
        ),
        t if t.starts_with("INFER ") => rows(&id, Json::Null, vec![json!([])]),
        "SELECT * FROM people" | "SELECT * FROM `people`.`shop`.`people` LIMIT 100" => rows(&id, star, people),
        "SELECT RAW name FROM people" => rows(&id, json!("json"), vec![json!("Ada"), json!("Grace")]),
        "SELECT * FROM numbers" => rows(&id, star, (1..=10).map(|n| json!({"numbers": {"n": n}})).collect()),
        "SELECT * FROM numbers LIMIT 5" => rows(&id, star, (1..=5).map(|n| json!({"numbers": {"n": n}})).collect()),
        "SELECT t.* FROM typed AS t" => rows(
            &id,
            star,
            vec![json!({"flag": true, "name": "Ada", "nested": {"a": [1, 2]}, "nothing": null, "score": 9.5})],
        ),
        "SELECT secret FROM vault" => rows(&id, json!({"secret": "json"}), vec![json!({"secret": SERVER_SECRET})]),
        // Statements that build objects: the secret becomes a field name.
        t if t.contains("FROM vault") => rows(
            &id,
            any,
            vec![json!({ "$1": { SERVER_SECRET: 1 } }), json!({ SERVER_SECRET: 1 })],
        ),
        "SELECT RAW 1" => rows(&id, json!("number"), vec![json!(1)]),
        // Unnamed results are `$1`, `$2` ... in the order selected.
        t if t.starts_with("SELECT COUNT(*), ") => {
            let keys: Vec<String> = (1..=11).map(|i| format!("\"${i}\": {i}")).collect();
            Response::text(
                200,
                "application/json",
                format!(
                    "{{\"requestID\": {}, \"signature\": {{}}, \"results\": [{{{}}}], \"status\": \"success\"}}",
                    json!(id),
                    keys.join(", ")
                ),
            )
        }
        "SELECT * FROM nosuch" => error(
            424,
            &id,
            12003,
            &format!("Keyspace not found in CB datastore: default:nosuch {SERVER_SECRET}"),
        ),
        "SELECT FROM people" => error(400, &id, 3000, &format!("syntax error - near 'FROM' {SERVER_SECRET}")),
        "SELECT * FROM slow" => {
            let context = body["client_context_id"].as_str().unwrap_or("").to_string();
            state.running.lock().unwrap().insert(id.clone(), context);
            let millis: u64 = body["timeout"]
                .as_str()
                .and_then(|t| t.strip_suffix("ms"))
                .and_then(|t| t.parse().ok())
                .unwrap_or(10_000);
            let started = Instant::now();
            let stopped = wait_until(|| {
                !state.running.lock().unwrap().contains_key(&id) || started.elapsed() >= Duration::from_millis(millis)
            });
            state.running.lock().unwrap().remove(&id);
            if stopped && started.elapsed() < Duration::from_millis(millis) {
                error(200, &id, 1010, "Request was stopped")
            } else {
                error(200, &id, 1080, &format!("Timeout {millis}ms exceeded"))
            }
        }
        _ => rows(&id, star, Vec::new()),
    }
}
