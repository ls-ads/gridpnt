//! Loopback CouchDB HTTP API for integration, conformance and privacy tests,
//! in the shapes CouchDB 3.5 sends: databases from `GET /_all_dbs`, Mango
//! finds through `POST /<db>/_find` (`{"docs", "bookmark", "warning"}`, at
//! most `limit` documents, 25 by default), and `{"error", "reason"}` for
//! errors. A find on `slow` takes ten seconds.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in the `vault` database and in every error.
pub const SERVER_SECRET: &str = "CANARY_COUCHDB_SERVER_SIDE_42";
/// `admin:couch`, a server admin.
pub const AUTH: &str = "Basic YWRtaW46Y291Y2g=";
/// `reader:couch`, a member of `people` only: not a server admin, so
/// `_all_dbs` answers 401, as on CouchDB 3.
pub const READER_AUTH: &str = "Basic cmVhZGVyOmNvdWNo";

pub struct FakeCouch {
    pub server: Server,
}

impl FakeCouch {
    pub fn start() -> Self {
        FakeCouch {
            server: Server::start(answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The path and body of each find, in order.
    pub fn finds(&self) -> Vec<(String, Json)> {
        self.requests()
            .iter()
            .filter(|r| r.path.ends_with("/_find"))
            .map(|r| (r.path.clone(), r.json()))
            .collect()
    }
}

fn error(status: u16, error: &str, reason: &str) -> Response {
    Response::json(status, &json!({"error": error, "reason": reason}))
}

fn answer(request: &Request) -> Response {
    let reader = request.header("authorization") == Some(READER_AUTH);
    if request.header("authorization") != Some(AUTH) && !reader {
        return error(401, "unauthorized", "Name or password is incorrect.");
    }
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/_all_dbs") if reader => error(401, "unauthorized", "You are not a server admin."),
        ("GET", "/_session") => Response::json(
            200,
            &json!({"ok": true, "userCtx": {"name": if reader { "reader" } else { "admin" }, "roles": []}}),
        ),
        ("POST", path) if reader && path != "/people/_find" => {
            error(403, "forbidden", "You are not allowed to access this db.")
        }
        ("GET", "/_all_dbs") => Response::json(
            200,
            &json!([
                "_replicator",
                "_users",
                "numbers",
                "people",
                "slow",
                "typed",
                "vault",
                "we(ird)"
            ]),
        ),
        ("POST", path) if path.ends_with("/_find") => find(&path[1..path.len() - "/_find".len()], &request.json()),
        _ => error(404, "not_found", "missing"),
    }
}

fn find(database: &str, body: &Json) -> Response {
    if !body["selector"].is_object() {
        return error(
            400,
            "invalid_selector_json",
            &format!("Selector must be a JSON object {SERVER_SECRET}"),
        );
    }
    let docs: Vec<Json> = match database {
        "people" => vec![
            json!({"_id": "ada", "_rev": "1-a", "age": 36, "name": "Ada"}),
            json!({"_id": "grace", "_rev": "1-b", "name": "Grace"}),
        ],
        "vault" => vec![json!({"_id": "v1", "_rev": "1-c", "secret": SERVER_SECRET})],
        "numbers" => (1..=10).map(|i| json!({"_id": format!("n{i:02}"), "n": i})).collect(),
        "typed" => vec![json!({
            "_id": "t1", "flag": true, "n": 1, "name": "Ada", "nested": {"a": [1, 2]}, "nothing": null, "score": 9.5,
        })],
        "slow" => {
            wait_until(|| false);
            Vec::new()
        }
        _ => return error(404, "not_found", &format!("Database does not exist. {SERVER_SECRET}")),
    };
    let limit = body["limit"].as_u64().unwrap_or(25) as usize;
    let docs: Vec<Json> = docs.into_iter().take(limit).collect();
    Response::json(
        200,
        &json!({"docs": docs, "bookmark": "g1AAAA", "warning": "No matching index found, create an index to optimize query time."}),
    )
}
