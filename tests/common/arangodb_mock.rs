//! Loopback ArangoDB HTTP API for integration, conformance and privacy tests,
//! in the shapes ArangoDB 3.12 sends: collections from `GET
//! /_db/<db>/_api/collection`, AQL through `POST /_db/<db>/_api/cursor` with
//! later batches from `POST /_api/cursor/<id>` (this server sends at most four
//! documents a batch) and `DELETE /_api/cursor/<id>`, running queries in `GET
//! /_api/query/current` and killed with `DELETE /_api/query/<id>`, and
//! `{"error": true, "errorNum", "errorMessage"}` for errors. A query on
//! `slow` runs until it is killed.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in the `vault` collection and in every error.
pub const SERVER_SECRET: &str = "CANARY_ARANGODB_SERVER_SIDE_42";
/// `root:arango`
pub const AUTH: &str = "Basic cm9vdDphcmFuZ28=";
/// The most documents this server sends in one batch.
pub const SERVER_BATCH: usize = 4;

#[derive(Default)]
struct State {
    /// Documents not yet sent, by cursor id.
    cursors: Mutex<HashMap<String, Vec<Json>>>,
    deleted: Mutex<Vec<String>>,
    /// The text of each running query, by query id.
    running: Mutex<HashMap<String, String>>,
    killed: Mutex<Vec<String>>,
    next: Mutex<u64>,
}

impl State {
    fn id(&self) -> String {
        let mut next = self.next.lock().unwrap();
        *next += 1;
        (100 + *next).to_string()
    }
}

pub struct FakeArango {
    pub server: Server,
    state: Arc<State>,
}

impl FakeArango {
    pub fn start() -> Self {
        let state = Arc::new(State::default());
        let shared = Arc::clone(&state);
        let server = Server::start(move |request| answer(request, &shared));
        FakeArango { server, state }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The body of each cursor request, in order.
    pub fn cursors(&self) -> Vec<Json> {
        self.requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path.ends_with("/_api/cursor"))
            .map(Request::json)
            .collect()
    }

    pub fn deleted(&self) -> Vec<String> {
        self.state.deleted.lock().unwrap().clone()
    }

    pub fn killed(&self) -> usize {
        self.state.killed.lock().unwrap().len()
    }
}

fn error(status: u16, num: i64, message: &str) -> Response {
    Response::json(
        status,
        &json!({"code": status, "error": true, "errorMessage": message, "errorNum": num}),
    )
}

fn numbers(n: i64) -> Vec<Json> {
    (1..=n)
        .map(|i| json!({"_id": format!("numbers/{i}"), "_key": i.to_string(), "n": i}))
        .collect()
}

fn answer(request: &Request, state: &State) -> Response {
    if request.header("authorization") != Some(AUTH) {
        return error(401, 11, "not authorized to execute this request");
    }
    let Some(path) = request.path.strip_prefix("/_db/_system") else {
        return error(404, 1228, "database not found");
    };
    match (request.method.as_str(), path) {
        ("GET", "/_api/collection?excludeSystem=true") => Response::json(
            200,
            &json!({"error": false, "code": 200, "result": [
                {"name": "people", "type": 2, "isSystem": false},
                {"name": "knows", "type": 3, "isSystem": false},
                {"name": "vault", "type": 2, "isSystem": false},
                {"name": "we\"ird", "type": 2, "isSystem": false},
            ]}),
        ),
        ("POST", "/_api/cursor") => cursor(request, state),
        ("POST", path) if path.starts_with("/_api/cursor/") => {
            let id = &path["/_api/cursor/".len()..];
            let Some(rest) = state.cursors.lock().unwrap().remove(id) else {
                return error(404, 1600, "cursor not found");
            };
            batch(rest, state, Some(id.to_string()))
        }
        ("DELETE", path) if path.starts_with("/_api/cursor/") => {
            let id = path["/_api/cursor/".len()..].to_string();
            state.cursors.lock().unwrap().remove(&id);
            state.deleted.lock().unwrap().push(id.clone());
            Response::json(202, &json!({"id": id, "error": false, "code": 202}))
        }
        ("GET", "/_api/query/current") => {
            let running: Vec<Json> = state
                .running
                .lock()
                .unwrap()
                .iter()
                .map(|(id, query)| json!({"id": id, "query": query, "state": "executing"}))
                .collect();
            Response::json(200, &Json::Array(running))
        }
        ("DELETE", path) if path.starts_with("/_api/query/") => {
            let id = path["/_api/query/".len()..].to_string();
            if state.running.lock().unwrap().remove(&id).is_none() {
                return error(404, 1591, "query ID not found");
            }
            state.killed.lock().unwrap().push(id);
            Response::json(200, &json!({"error": false, "code": 200}))
        }
        _ => error(404, 404, "unknown path"),
    }
}

fn cursor(request: &Request, state: &State) -> Response {
    let body = request.json();
    let query = body["query"].as_str().unwrap_or("");
    // gridpnt puts a tag in a comment before the query.
    let text = query.split_once("*/ ").map_or(query, |(_, text)| text);
    let docs: Vec<Json> = match text {
        "FOR d IN @@c LIMIT 50 RETURN d" => match body["bindVars"]["@c"].as_str() {
            Some("people") => vec![
                json!({"_id": "people/1", "_key": "1", "_rev": "_a", "age": 36, "name": "Ada"}),
                json!({"_id": "people/2", "_key": "2", "_rev": "_b", "name": "Grace", "tags": ["x"]}),
            ],
            Some("vault") => vec![json!({"_id": "vault/1", "_key": "1", "secret": SERVER_SECRET})],
            _ => Vec::new(),
        },
        "FOR p IN people RETURN p" => vec![json!({"_key": "1", "name": "Ada"})],
        "FOR n IN numbers RETURN n" => numbers(10),
        "FOR n IN numbers LIMIT 5 RETURN n" => numbers(5),
        "RETURN 1" => vec![json!(1)],
        "FOR v IN vault RETURN { secret: v.secret }" => vec![json!({"secret": SERVER_SECRET})],
        // Queries that name attributes after values: the key is the secret.
        text if text.starts_with("FOR v IN vault RETURN ") => vec![json!({ SERVER_SECRET: 1 })],
        "FOR t IN typed RETURN t" => vec![json!({
            "_key": "1", "flag": true, "n": 1, "name": "Ada", "nested": {"a": [1, 2]}, "nothing": null, "score": 9.5,
        })],
        "FOR x IN nosuch RETURN x" => {
            return error(
                404,
                1203,
                &format!("AQL: collection or view not found: nosuch {SERVER_SECRET}"),
            );
        }
        "FOR u IN" => {
            return error(
                400,
                1501,
                &format!("syntax error, unexpected end of query string {SERVER_SECRET}"),
            );
        }
        "FOR s IN slow RETURN s" => {
            let id = state.id();
            state.running.lock().unwrap().insert(id.clone(), query.to_string());
            if wait_until(|| !state.running.lock().unwrap().contains_key(&id)) {
                return error(
                    410,
                    1500,
                    &format!("AQL: query killed (while executing) {SERVER_SECRET}"),
                );
            }
            state.running.lock().unwrap().remove(&id);
            Vec::new()
        }
        _ => Vec::new(),
    };
    let size = body["batchSize"].as_u64().unwrap_or(1000) as usize;
    let mut docs = docs;
    let rest = docs.split_off(docs.len().min(size.min(SERVER_BATCH)));
    let id = (!rest.is_empty()).then(|| {
        let id = state.id();
        state.cursors.lock().unwrap().insert(id.clone(), rest.clone());
        id
    });
    reply(docs, !rest.is_empty(), id, 201)
}

/// The next batch of a cursor whose remaining documents are `docs`.
fn batch(mut docs: Vec<Json>, state: &State, id: Option<String>) -> Response {
    let rest = docs.split_off(docs.len().min(SERVER_BATCH));
    let more = !rest.is_empty();
    if let (true, Some(id)) = (more, &id) {
        state.cursors.lock().unwrap().insert(id.clone(), rest);
    }
    reply(docs, more, id.filter(|_| more), 200)
}

fn reply(docs: Vec<Json>, more: bool, id: Option<String>, code: u16) -> Response {
    let mut body = json!({"result": docs, "hasMore": more, "cached": false, "error": false, "code": code});
    if let Some(id) = id {
        body["id"] = json!(id);
    }
    Response::json(code, &body)
}
