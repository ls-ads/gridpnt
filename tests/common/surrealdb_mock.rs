//! Loopback SurrealDB HTTP API for integration, conformance and privacy
//! tests, in the shapes SurrealDB 4 sends: `POST /sql` with the namespace and
//! database in `surreal-ns` and `surreal-db`, one `{"status", "result",
//! "time"}` per statement, `"status": "ERR"` with a `kind` for a failed
//! statement, HTTP 400 with `information` for a parse error, and HTTP 401 for
//! a bad login. A trailing `TIMEOUT <n>ms` clause is read and set aside; a
//! query on `slow` runs until that timeout (`Query`/`TimedOut`) or ten seconds.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in the `vault` table and in every error.
pub const SERVER_SECRET: &str = "CANARY_SURREALDB_SERVER_SIDE_42";
/// `root:surreal`, a root user.
pub const AUTH: &str = "Basic cm9vdDpzdXJyZWFs";
/// `reader:viewer`, a VIEWER defined on database `test` in namespace `test`.
pub const READER_AUTH: &str = "Basic cmVhZGVyOnZpZXdlcg==";

pub struct FakeSurreal {
    pub server: Server,
}

impl FakeSurreal {
    pub fn start() -> Self {
        FakeSurreal {
            server: Server::start(answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The SurrealQL text of each request, as sent, in order.
    pub fn statements(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|r| String::from_utf8_lossy(&r.body).to_string())
            .collect()
    }
}

fn ok(result: Json) -> Response {
    Response::json(
        200,
        &json!([{"result": result, "status": "OK", "time": "1ms", "type": null}]),
    )
}

fn failed(kind: &str, message: &str) -> Response {
    Response::json(
        200,
        &json!([{"details": {"kind": kind}, "kind": kind, "result": message, "status": "ERR", "time": "1ms", "type": null}]),
    )
}

fn numbers(n: i64) -> Json {
    (1..=n).map(|i| json!({"id": format!("numbers:{i}"), "n": i})).collect()
}

fn answer(request: &Request) -> Response {
    // A password login names where its user is defined, as SurrealDB 2+ reads it.
    let level = (request.header("surreal-auth-ns"), request.header("surreal-auth-db"));
    let signed_in = matches!(
        (request.header("authorization"), level),
        (Some(AUTH), (None, None)) | (Some(READER_AUTH), (Some("test"), Some("test")))
    );
    if !signed_in {
        return Response::text(401, "text/plain", "There was a problem with authentication");
    }
    if request.method != "POST" || request.path != "/sql" {
        return Response::text(404, "text/plain", "Not Found");
    }
    if request.header("surreal-ns") != Some("test") || request.header("surreal-db") != Some("test") {
        return failed("NotFound", "The namespace 'other' does not exist");
    }
    let schemaless = "TYPE ANY SCHEMALESS PERMISSIONS NONE";
    let sent = String::from_utf8_lossy(&request.body).to_string();
    let (text, timeout) = match sent.rsplit_once(" TIMEOUT ") {
        Some((text, ms)) if ms.ends_with("ms") => (text.to_string(), ms.trim_end_matches("ms").parse::<u64>().ok()),
        _ => (sent.clone(), None),
    };
    match text.as_str() {
        "INFO FOR DB" => ok(json!({
            "functions": {},
            "tables": {
                "people": format!("DEFINE TABLE people {schemaless}"),
                "typed": "DEFINE TABLE typed TYPE NORMAL SCHEMAFULL PERMISSIONS NONE",
                "vault": format!("DEFINE TABLE vault {schemaless}"),
                "we\"ird": format!("DEFINE TABLE `we\"ird` {schemaless}"),
            },
        })),
        "INFO FOR TABLE `typed`" => ok(json!({
            "events": {},
            "fields": {
                "n": "DEFINE FIELD n ON typed TYPE int PERMISSIONS FULL",
                "name": "DEFINE FIELD name ON typed TYPE string PERMISSIONS FULL",
            },
            "indexes": {},
        })),
        text if text.starts_with("INFO FOR TABLE ") => ok(json!({"events": {}, "fields": {}, "indexes": {}})),
        "SELECT * FROM `people` LIMIT 50" | "SELECT * FROM people" | "SELECT * FROM people LIMIT 1" => ok(json!([
            {"age": 36, "id": "people:1", "name": "Ada", "tags": ["a"]},
            {"id": "people:2", "name": "Grace"},
        ])),
        "SELECT * FROM `vault` LIMIT 50" => ok(json!([{"id": "vault:1", "secret": SERVER_SECRET}])),
        "SELECT secret FROM vault" => ok(json!([{"secret": SERVER_SECRET}])),
        // Queries that name fields after values: the key is the secret.
        text if text.starts_with("SELECT VALUE ") && text.ends_with(" FROM vault") => ok(json!([{ SERVER_SECRET: 1 }])),
        "SELECT * FROM numbers" => ok(numbers(10)),
        "SELECT * FROM numbers LIMIT 5" => ok(numbers(5)),
        "SELECT VALUE name FROM people" => ok(json!(["Ada", "Grace"])),
        "SELECT * FROM typed_sample" => ok(json!([{
            "flag": true,
            "id": 1,
            "name": "Ada",
            "nested": {"a": [1, 2]},
            "nothing": null,
            "score": 9.5,
        }])),
        "SELECT * FROM slow" => {
            let started = std::time::Instant::now();
            let limit = std::time::Duration::from_millis(timeout.unwrap_or(10_000));
            wait_until(|| started.elapsed() >= limit);
            Response::json(
                200,
                &json!([{"details": {"details": {"duration": "1s"}, "kind": "TimedOut"}, "kind": "Query",
                    "result": "The query was not executed because it exceeded the timeout", "status": "ERR"}]),
            )
        }
        "SELECT * FROM nosuch" => failed(
            "NotFound",
            &format!("The table 'nosuch' does not exist {SERVER_SECRET}"),
        ),
        text if text.starts_with("SELECT FROM") => {
            // SurrealDB names the first token it could not take.
            let token = if timeout.is_some() {
                "token `TIMEOUT`"
            } else {
                "end of file"
            };
            Response::json(
                400,
                &json!({
                    "code": 400,
                    "details": "Request problems detected",
                    "description": "There is a problem with your request.",
                    "information": format!("Parse error: Unexpected {token}, expected FROM {SERVER_SECRET}\n --> [1:11]"),
                }),
            )
        }
        // A statement that cannot take a TIMEOUT clause.
        "SELECT * FROM clauseless" if timeout.is_some() => Response::json(
            400,
            &json!({"code": 400, "information": "Parse error: Unexpected token `TIMEOUT`, expected Eof"}),
        ),
        "SELECT * FROM clauseless" => ok(json!([{"id": "clauseless:1"}])),
        _ => ok(json!([])),
    }
}
