//! Loopback CloudWatch Logs JSON 1.1 API for integration tests.
//!
//! Serves DescribeLogGroups (paged, with a name prefix), GetLogGroupFields,
//! StartQuery, GetQueryResults and StopQuery the way CloudWatch Logs does:
//! `POST /` with `X-Amz-Target: Logs_20140328.<Action>`, and errors that
//! carry `__type` and `message`. Words in a query's text pick its fate:
//! `slow` runs until stopped, `fail` fails, `boom` is malformed, `twice` is
//! still running at the first ask, and `many`, `five`, `vault` and `stats`
//! pick its rows. Every request must carry a SigV4 signature for `logs`.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error and in one row.
pub const SERVER_SECRET: &str = "CANARY_CLOUDWATCH_SERVER_SIDE_42";

struct Query {
    body: Json,
    polls: usize,
    stopped: bool,
}

#[derive(Default)]
struct State {
    queries: Vec<Query>,
}

pub struct FakeCloudWatch {
    pub server: Server,
    state: Arc<Mutex<State>>,
}

impl FakeCloudWatch {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let shared = Arc::clone(&state);
        FakeCloudWatch {
            server: Server::start(move |request| answer(request, &shared)),
            state,
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The actions called, in order.
    pub fn actions(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|r| {
                r.header("x-amz-target")
                    .unwrap_or("")
                    .trim_start_matches("Logs_20140328.")
                    .to_string()
            })
            .collect()
    }

    /// The bodies of the queries started, in order; query `q-<n>` is the nth.
    pub fn started(&self) -> Vec<Json> {
        self.state
            .lock()
            .unwrap()
            .queries
            .iter()
            .map(|q| q.body.clone())
            .collect()
    }

    /// Whether StopQuery reached query `q-<n>`.
    pub fn stopped(&self, n: usize) -> bool {
        self.state.lock().unwrap().queries.get(n).is_some_and(|q| q.stopped)
    }
}

/// Sixty log groups, so listing them takes two pages of fifty.
pub fn groups() -> Vec<String> {
    let mut names: Vec<String> = (0..57).map(|i| format!("/aws/lambda/fn-{i:02}")).collect();
    names.extend(["/ecs/web", "people", "vault"].map(String::from));
    names
}

fn error(kind: &str, message: &str) -> Response {
    Response {
        status: 400,
        content_type: "application/x-amz-json-1.1",
        body: json!({ "__type": kind, "message": message }).to_string().into_bytes(),
        headers: Vec::new(),
    }
}

fn reply(body: Json) -> Response {
    Response {
        status: 200,
        content_type: "application/x-amz-json-1.1",
        body: body.to_string().into_bytes(),
        headers: Vec::new(),
    }
}

/// One result row: `@timestamp`, the given fields, `@message` and `@ptr`.
fn row(time: &str, message: &str, fields: &[(&str, &str)]) -> Json {
    let mut row = vec![json!({"field": "@timestamp", "value": time})];
    row.extend(fields.iter().map(|(f, v)| json!({"field": f, "value": v})));
    row.push(json!({"field": "@message", "value": message}));
    row.push(json!({"field": "@ptr", "value": "CmAKJgoiMTIzNDU2Nzg5MDEy"}));
    Json::Array(row)
}

/// The rows a finished query returns, before its `limit`.
fn rows(text: &str) -> Vec<Json> {
    let numbered = |n: usize| -> Vec<Json> {
        (0..n)
            .map(|i| {
                row(
                    &format!("2023-11-14 22:13:{:02}.000", 59 - i),
                    &format!("line {i}"),
                    &[],
                )
            })
            .collect()
    };
    if text.contains("many") {
        numbered(20)
    } else if text.contains("five") {
        numbered(5)
    } else if text.contains("vault") {
        vec![row(
            "2023-11-14 22:13:20.000",
            &format!("password={SERVER_SECRET}"),
            &[("secret", "hidden")],
        )]
    } else if text.contains("stats") {
        vec![json!([{"field": "level", "value": "info"}, {"field": "count()", "value": "3"}])]
    } else {
        vec![
            row("2023-11-14 22:13:20.000", "world", &[("level", "warn")]),
            row("2023-11-14 22:13:19.000", "hello", &[("level", "info")]),
        ]
    }
}

fn answer(request: &Request, state: &Mutex<State>) -> Response {
    let signed = request
        .header("authorization")
        .is_some_and(|a| a.starts_with("AWS4-HMAC-SHA256 Credential=") && a.contains("/logs/aws4_request"));
    if !signed {
        return error(
            "InvalidSignatureException",
            "The request signature we calculated does not match",
        );
    }
    let body = request.json();
    let id_index = |body: &Json| {
        body["queryId"]
            .as_str()
            .and_then(|id| id.strip_prefix("q-"))
            .and_then(|n| n.parse::<usize>().ok())
    };
    match request.header("x-amz-target").unwrap_or("") {
        "Logs_20140328.DescribeLogGroups" => {
            let prefix = body["logGroupNamePrefix"].as_str().unwrap_or("");
            let limit = body["limit"].as_u64().unwrap_or(50) as usize;
            let offset: usize = body["nextToken"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0);
            let matching: Vec<String> = groups().into_iter().filter(|g| g.starts_with(prefix)).collect();
            let page: Vec<Json> = matching
                .iter()
                .skip(offset)
                .take(limit)
                .map(|name| {
                    json!({ "logGroupName": name, "logGroupClass": "STANDARD", "storedBytes": 2048,
                            "arn": format!("arn:aws:logs:us-east-1:123456789012:log-group:{name}:*") })
                })
                .collect();
            let mut out = json!({ "logGroups": page });
            if offset + limit < matching.len() {
                out["nextToken"] = json!((offset + limit).to_string());
            }
            reply(out)
        }
        "Logs_20140328.GetLogGroupFields" => {
            let group = body["logGroupName"].as_str().unwrap_or("");
            let extra = if group == "vault" { "secret" } else { "level" };
            reply(json!({ "logGroupFields": [
                {"name": "@message", "percent": 100},
                {"name": extra, "percent": 40},
                {"name": "@timestamp", "percent": 100},
                {"name": "@logStream", "percent": 100},
            ]}))
        }
        "Logs_20140328.StartQuery" => {
            let named = body["logGroupNames"].as_array().is_some_and(|g| !g.is_empty());
            if !named {
                return error("InvalidParameterException", "logGroupNames is required");
            }
            if body["queryString"].as_str().unwrap_or("").contains("boom") {
                return error(
                    "MalformedQueryException",
                    &format!("unexpected symbol found {SERVER_SECRET} at line 1"),
                );
            }
            let mut state = state.lock().unwrap();
            state.queries.push(Query {
                body,
                polls: 0,
                stopped: false,
            });
            reply(json!({ "queryId": format!("q-{}", state.queries.len() - 1) }))
        }
        "Logs_20140328.GetQueryResults" => {
            let mut state = state.lock().unwrap();
            let Some(query) = id_index(&body).and_then(|n| state.queries.get_mut(n)) else {
                return error("ResourceNotFoundException", "no such query");
            };
            query.polls += 1;
            let text = query.body["queryString"].as_str().unwrap_or("").to_string();
            let status = if query.stopped {
                "Cancelled"
            } else if text.contains("slow") || (text.contains("twice") && query.polls == 1) {
                "Running"
            } else if text.contains("fail") {
                "Failed"
            } else {
                "Complete"
            };
            let limit = query.body["limit"].as_u64().unwrap_or(1000) as usize;
            let results: Vec<Json> = if status == "Complete" {
                rows(&text).into_iter().take(limit).collect()
            } else {
                Vec::new()
            };
            reply(json!({
                "status": status,
                "results": results,
                "statistics": {"recordsMatched": 20.0, "recordsScanned": 100.0, "bytesScanned": 2048.0},
            }))
        }
        "Logs_20140328.StopQuery" => {
            let mut state = state.lock().unwrap();
            match id_index(&body).and_then(|n| state.queries.get_mut(n)) {
                Some(query) => {
                    query.stopped = true;
                    reply(json!({ "success": true }))
                }
                None => error("ResourceNotFoundException", "no such query"),
            }
        }
        _ => error("UnknownOperationException", "unknown operation"),
    }
}
