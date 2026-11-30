//! Loopback Amazon Neptune openCypher endpoint for integration, conformance
//! and privacy tests, in the shapes Neptune's documentation gives: `POST
//! /openCypher` with a form `query`, `{"results": [...]}` replies with nodes as
//! `{"~id", "~entityType", "~labels", "~properties"}`, errors as `{"code",
//! "detailedMessage", "requestId"}`, the graph summary at `GET
//! /propertygraph/statistics/summary` (or `StatisticsNotAvailableException`),
//! and running queries at `POST /openCypher/status`, cancelled with
//! `cancelQuery&queryId=<id>`. A query's `USING QUERY:TIMEOUTMILLISECONDS`
//! hint is read and set aside; a query on `:slow` runs until that timeout or
//! until it is cancelled.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in the `vault` nodes and in every error.
pub const SERVER_SECRET: &str = "CANARY_NEPTUNE_SERVER_SIDE_42";

#[derive(Default)]
struct State {
    statistics: AtomicBool,
    /// Running queries: query id to query text.
    running: Mutex<HashMap<String, String>>,
    cancelled: Mutex<Vec<String>>,
    next: Mutex<u64>,
}

pub struct FakeNeptune {
    pub server: Server,
    state: Arc<State>,
}

impl FakeNeptune {
    /// A cluster that keeps no statistics, so the summary is unavailable.
    pub fn start() -> Self {
        let state = Arc::new(State::default());
        let shared = Arc::clone(&state);
        let server = Server::start(move |request| answer(request, &shared));
        FakeNeptune { server, state }
    }

    pub fn with_statistics() -> Self {
        let fake = Self::start();
        fake.state.statistics.store(true, Ordering::SeqCst);
        fake
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The `query` of each openCypher request, as sent, in order.
    pub fn queries(&self) -> Vec<String> {
        self.requests()
            .iter()
            .filter(|r| r.path == "/openCypher")
            .filter_map(|r| form(&String::from_utf8_lossy(&r.body)).remove("query"))
            .collect()
    }

    pub fn cancelled(&self) -> usize {
        self.state.cancelled.lock().unwrap().len()
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("00");
                out.push(u8::from_str_radix(hex, 16).unwrap_or(b'?'));
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn form(body: &str) -> HashMap<String, String> {
    body.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => (decode(k), decode(v)),
            None => (decode(pair), String::new()),
        })
        .collect()
}

fn error(status: u16, code: &str, message: &str) -> Response {
    Response::json(
        status,
        &json!({"requestId": "r-1", "code": code, "detailedMessage": message}),
    )
}

fn results(rows: Vec<Json>) -> Response {
    Response::json(200, &json!({ "results": rows }))
}

fn node(id: &str, label: &str, properties: Json) -> Json {
    json!({"~id": id, "~entityType": "node", "~labels": [label], "~properties": properties})
}

fn answer(request: &Request, state: &State) -> Response {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/propertygraph/statistics/summary") => {
            if state.statistics.load(Ordering::SeqCst) {
                Response::json(
                    200,
                    &json!({"status": "200 OK", "payload": {"version": "v1", "graphSummary": {
                        "numNodes": 4, "nodeLabels": ["people", "Person"], "edgeLabels": ["KNOWS"],
                    }}}),
                )
            } else {
                error(
                    400,
                    "StatisticsNotAvailableException",
                    "Statistics are not available. Summary can only be generated after statistics are available.",
                )
            }
        }
        ("POST", "/openCypher/status") => {
            let fields = form(&String::from_utf8_lossy(&request.body));
            if fields.contains_key("cancelQuery") {
                let id = fields.get("queryId").cloned().unwrap_or_default();
                if state.running.lock().unwrap().remove(&id).is_some() {
                    state.cancelled.lock().unwrap().push(id);
                }
                return Response::json(200, &json!({"status": "200 OK", "payload": true}));
            }
            let queries: Vec<Json> = state
                .running
                .lock()
                .unwrap()
                .iter()
                .map(|(id, text)| json!({"queryId": id, "queryString": text.chars().take(1024).collect::<String>()}))
                .collect();
            Response::json(
                200,
                &json!({"acceptedQueryCount": 0, "runningQueryCount": queries.len(), "queries": queries}),
            )
        }
        ("POST", "/openCypher") => {
            let sent = form(&String::from_utf8_lossy(&request.body))
                .remove("query")
                .unwrap_or_default();
            query(&sent, state)
        }
        _ => error(400, "BadRequestException", "unknown path"),
    }
}

fn query(sent: &str, state: &State) -> Response {
    // gridpnt starts each query with a timeout hint.
    let (millis, text) = match sent.strip_prefix("USING QUERY:TIMEOUTMILLISECONDS ") {
        Some(rest) => {
            let (ms, text) = rest.split_once(' ').unwrap_or((rest, ""));
            (ms.parse::<u64>().unwrap_or(0), text)
        }
        None => (0, sent),
    };
    match text {
        "MATCH (n) WITH n LIMIT 10000 UNWIND labels(n) AS name RETURN DISTINCT name" => results(vec![
            json!({"name": "Person"}),
            json!({"name": "people"}),
            json!({"name": "vault"}),
        ]),
        "MATCH ()-[r]->() WITH r LIMIT 10000 RETURN DISTINCT type(r) AS name" => {
            results(vec![json!({"name": "KNOWS"})])
        }
        "MATCH (n:`people`) RETURN n LIMIT 100" | "MATCH (n:`Person`) RETURN n LIMIT 100" => results(vec![
            json!({"n": node("1", "people", json!({"age": 36, "name": "Ada"}))}),
            json!({"n": node("2", "people", json!({"name": "Grace", "tags": ["x"]}))}),
        ]),
        "MATCH (n:`vault`) RETURN n LIMIT 100" => {
            results(vec![json!({"n": node("9", "vault", json!({"secret": SERVER_SECRET}))})])
        }
        "MATCH ()-[n:`KNOWS`]->() RETURN n LIMIT 100" => results(vec![json!({"n": {
            "~id": "e1", "~entityType": "relationship", "~start": "1", "~end": "2", "~type": "KNOWS",
            "~properties": {"since": 1840},
        }})]),
        "MATCH (v:vault) RETURN v.secret AS secret" => results(vec![json!({"secret": SERVER_SECRET})]),
        "MATCH (t:typed) RETURN t.flag AS flag, t.name AS name, t.nested AS nested, t.nothing AS nothing, t.score AS score" => {
            results(vec![
                json!({"flag": true, "name": "Ada", "nested": {"a": [1, 2]}, "nothing": null, "score": 9.5}),
            ])
        }
        "MATCH (n:numbers) RETURN n.n AS n" => results((1..=10).map(|n| json!({ "n": n })).collect()),
        "MATCH (n:numbers) RETURN n.n AS n LIMIT 5" => results((1..=5).map(|n| json!({ "n": n })).collect()),
        "RETURN 1 AS one" => results(vec![json!({"one": 1})]),
        "MATCH (n:broken) RETURN n" => error(
            400,
            "MalformedQueryException",
            &format!("Unexpected token near n {SERVER_SECRET}"),
        ),
        "MATCH (s:slow) RETURN s" => {
            let id = {
                let mut next = state.next.lock().unwrap();
                *next += 1;
                format!("q-{next}")
            };
            state.running.lock().unwrap().insert(id.clone(), sent.to_string());
            let started = Instant::now();
            let limit = Duration::from_millis(if millis == 0 { 10_000 } else { millis });
            wait_until(|| !state.running.lock().unwrap().contains_key(&id) || started.elapsed() >= limit);
            if state.running.lock().unwrap().remove(&id).is_some() {
                error(
                    500,
                    "TimeLimitExceededException",
                    "Operation terminated (deadline exceeded)",
                )
            } else {
                error(
                    500,
                    "CancelledByUserException",
                    "Operation terminated (cancelled by user)",
                )
            }
        }
        _ => results(Vec::new()),
    }
}
