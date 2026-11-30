//! Loopback Dremio REST API for integration and conformance tests.
//!
//! Serves Dremio Software's `/api/v3` and Dremio Cloud's
//! `/v0/projects/<PROJECT>` the same way: `/catalog` and
//! `/catalog/by-path/...`, `/sql` jobs that are RUNNING on their first poll,
//! `/job/<id>/results` pages of at most 500 rows, and `/job/<id>/cancel`.
//! `POST /apiv2/login` hands out session tokens, which `expire_sessions`
//! invalidates.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error reply and in one table.
pub const SERVER_SECRET: &str = "CANARY_DREMIO_SERVER_SIDE_42";
pub const PAT: &str = "pat-123";
pub const USER: &str = "analyst";
pub const PASSWORD: &str = "pw";
pub const PROJECT: &str = "proj-1";

struct Job {
    schema: Json,
    rows: Vec<Json>,
    error: Option<String>,
    polls: usize,
    slow: bool,
}

#[derive(Default)]
struct State {
    jobs: Mutex<HashMap<String, Job>>,
    cancelled: Mutex<HashSet<String>>,
    sessions: Mutex<HashSet<String>>,
    logins: Mutex<usize>,
}

pub struct FakeDremio {
    pub server: Server,
    state: Arc<State>,
}

impl FakeDremio {
    pub fn start() -> Self {
        let state = Arc::new(State::default());
        let shared = Arc::clone(&state);
        let server = Server::start(move |request| answer(request, &shared));
        FakeDremio { server, state }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// Every session token stops working, as after Dremio's session timeout.
    pub fn expire_sessions(&self) {
        self.state.sessions.lock().unwrap().clear();
    }

    pub fn logins(&self) -> usize {
        *self.state.logins.lock().unwrap()
    }

    pub fn cancelled(&self) -> Vec<String> {
        self.state.cancelled.lock().unwrap().iter().cloned().collect()
    }
}

fn error(status: u16, message: &str) -> Response {
    Response::json(
        status,
        &json!({ "errorMessage": format!("{message} ({SERVER_SECRET})") }),
    )
}

fn field(name: &str, ty: &str) -> Json {
    json!({ "name": name, "type": { "name": ty } })
}

fn job_for(sql: &str) -> Job {
    let ok = |schema: Json, rows: Vec<Json>| Job {
        schema,
        rows,
        error: None,
        polls: 0,
        slow: false,
    };
    let numbers = |n: i64| (1..=n).map(|i| json!({ "n": i })).collect::<Vec<_>>();
    match sql {
        "SELECT 1" => ok(json!([field("EXPR$0", "INTEGER")]), vec![json!({ "EXPR$0": 1 })]),
        "SELECT typed_sample" => ok(
            json!([
                field("id", "BIGINT"),
                field("name", "VARCHAR"),
                field("score", "DOUBLE"),
                field("photo", "VARBINARY"),
                field("nothing", "VARCHAR")
            ]),
            vec![json!({ "id": 1, "name": "Ada", "score": 9.5, "photo": "3q0=", "nothing": null })],
        ),
        "SELECT many_rows" => ok(json!([field("n", "BIGINT")]), numbers(1200)),
        "SELECT exact_five" => ok(json!([field("n", "BIGINT")]), numbers(5)),
        "SELECT nothing_at_all" => ok(json!([field("n", "BIGINT")]), Vec::new()),
        "SELECT secret FROM vault" => ok(
            json!([field("secret", "VARCHAR")]),
            vec![json!({ "secret": SERVER_SECRET })],
        ),
        "SELECT slow_query" => Job {
            slow: true,
            ..ok(json!([field("done", "BIGINT")]), vec![json!({ "done": 1 })])
        },
        _ => Job {
            error: Some(format!("Table 'nosuch' not found ({SERVER_SECRET})")),
            ..ok(Json::Null, Vec::new())
        },
    }
}

fn catalog(path: &str) -> Response {
    let child = |path: &[&str], ty: &str, extra: Json| {
        let mut c = json!({ "id": path.join("/"), "path": path, "type": ty });
        if let (Json::Object(c), Json::Object(extra)) = (&mut c, extra) {
            c.extend(extra);
        }
        c
    };
    match path {
        "" => Response::json(
            200,
            &json!({ "data": [
                child(&["lake"], "CONTAINER", json!({ "containerType": "SPACE" })),
                child(&["Samples"], "CONTAINER", json!({ "containerType": "SOURCE" })),
                child(&["@analyst"], "CONTAINER", json!({ "containerType": "HOME" })),
            ]}),
        ),
        "/by-path/lake" => Response::json(
            200,
            &json!({ "entityType": "space", "path": ["lake"], "children": [
                child(&["lake", "people"], "DATASET", json!({ "datasetType": "PROMOTED" })),
                child(&["lake", "adults"], "DATASET", json!({ "datasetType": "VIRTUAL" })),
                child(&["lake", "we\"ird"], "DATASET", json!({ "datasetType": "PROMOTED" })),
                child(&["lake", "vault"], "DATASET", json!({ "datasetType": "PROMOTED" })),
                child(&["lake", "raw"], "CONTAINER", json!({ "containerType": "FOLDER" })),
                child(&["lake", "raw.csv"], "FILE", json!({})),
            ]}),
        ),
        "/by-path/lake/people" => Response::json(
            200,
            &json!({ "entityType": "dataset", "type": "PHYSICAL_DATASET", "path": ["lake", "people"],
                     "fields": [field("id", "BIGINT"), field("name", "VARCHAR"),
                                { "name": "amount", "type": { "name": "DECIMAL", "precision": 10, "scale": 2 } }] }),
        ),
        "/by-path/lake/vault" => Response::json(
            200,
            &json!({ "entityType": "dataset", "type": "PHYSICAL_DATASET", "path": ["lake", "vault"],
                     "fields": [field("secret", "VARCHAR")] }),
        ),
        "/by-path/lake/raw" => Response::json(
            200,
            &json!({ "entityType": "folder", "path": ["lake", "raw"], "children": [] }),
        ),
        _ => error(404, "Could not find entity"),
    }
}

fn answer(request: &Request, state: &State) -> Response {
    let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
    if path == "/apiv2/login" {
        let body = request.json();
        if body["userName"] != USER || body["password"] != PASSWORD {
            return error(401, "Login failed");
        }
        let mut logins = state.logins.lock().unwrap();
        *logins += 1;
        let token = format!("tok{}", *logins);
        state.sessions.lock().unwrap().insert(token.clone());
        return Response::json(200, &json!({ "token": token, "userName": USER }));
    }
    let auth = request.header("authorization").unwrap_or("");
    let session = auth.strip_prefix("_dremio").map(str::to_string);
    let allowed =
        auth == format!("Bearer {PAT}") || session.is_some_and(|s| state.sessions.lock().unwrap().contains(&s));
    if !allowed {
        return error(401, "Unauthorized");
    }
    let api = path
        .strip_prefix("/api/v3")
        .or_else(|| path.strip_prefix(&format!("/v0/projects/{PROJECT}")));
    let Some(api) = api else {
        return error(404, "no such API");
    };
    if let Some(rest) = api.strip_prefix("/catalog") {
        return catalog(rest);
    }
    if api == "/sql" && request.method == "POST" {
        let sql = request.json()["sql"].as_str().unwrap_or("").to_string();
        let mut jobs = state.jobs.lock().unwrap();
        let id = format!("job-{}", jobs.len() + 1);
        jobs.insert(id.clone(), job_for(&sql));
        return Response::json(200, &json!({ "id": id }));
    }
    let Some(rest) = api.strip_prefix("/job/") else {
        return error(404, "no such API");
    };
    let (id, action) = rest.split_once('/').unwrap_or((rest, ""));
    if action == "cancel" {
        state.cancelled.lock().unwrap().insert(id.to_string());
        return Response::text(204, "application/json", "");
    }
    let slow = match state.jobs.lock().unwrap().get(id) {
        Some(job) => job.slow,
        None => return error(404, "Job not found"),
    };
    if slow && action.is_empty() {
        // A slow job runs until it is cancelled.
        if wait_until(|| state.cancelled.lock().unwrap().contains(id)) {
            return Response::json(
                200,
                &json!({ "jobState": "CANCELED", "cancellationReason": "Query cancelled by user" }),
            );
        }
    }
    let mut jobs = state.jobs.lock().unwrap();
    let job = jobs.get_mut(id).unwrap();
    if action.is_empty() {
        job.polls += 1;
        let status = if job.polls == 1 {
            json!({ "jobState": "RUNNING", "rowCount": 0 })
        } else if let Some(message) = &job.error {
            json!({ "jobState": "FAILED", "rowCount": 0, "errorMessage": message })
        } else {
            json!({ "jobState": "COMPLETED", "rowCount": job.rows.len() })
        };
        return Response::json(200, &status);
    }
    let param = |key: &str| {
        query
            .split('&')
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.parse::<usize>().ok())
    };
    let (offset, limit) = (param("offset").unwrap_or(0), param("limit").unwrap_or(100));
    if limit > 500 {
        return error(400, "limit cannot be more than 500");
    }
    let rows: Vec<Json> = job.rows.iter().skip(offset).take(limit).cloned().collect();
    Response::json(
        200,
        &json!({ "rowCount": job.rows.len(), "schema": job.schema, "rows": rows }),
    )
}
