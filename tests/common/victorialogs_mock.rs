//! Loopback VictoriaLogs HTTP API for integration and conformance tests.
//!
//! Serves `/select/logsql/query` (JSON lines, newest first, honouring
//! `limit`), `/select/logsql/field_names`, `/select/logsql/stream_field_names`
//! and `/select/logsql/stream_field_values` (`{"values": [{"value", "hits"}]}`).
//! Errors answer 400 in plain text, as VictoriaLogs does. The stream a query
//! reads is the `job` it names; everything else in the query is ignored.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error and in one log.
pub const SERVER_SECRET: &str = "CANARY_VICTORIALOGS_SERVER_SIDE_42";
pub const TOKEN: &str = "Bearer vl-token";

pub struct FakeVictoriaLogs {
    pub server: Server,
}

impl FakeVictoriaLogs {
    pub fn start() -> Self {
        FakeVictoriaLogs {
            server: Server::start(answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The query string parameters of the last request to `path`.
    pub fn last_params(&self, path: &str) -> Vec<(String, String)> {
        let request = self
            .requests()
            .into_iter()
            .rev()
            .find(|r| r.path.starts_with(path))
            .expect("no such request");
        params(&request.path)
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap_or(b'?'));
            i += 3;
        } else {
            out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn params(path: &str) -> Vec<(String, String)> {
    path.split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("")
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

/// `n` logs of stream `job`, newest first, a second apart.
fn numbered(job: &str, n: u32) -> Vec<Json> {
    (0..n)
        .map(|i| {
            json!({
                "_msg": format!("{job} line {i}"),
                "_stream": format!("{{job=\"{job}\"}}"),
                "_time": format!("2023-11-14T22:{:02}:{:02}Z", 13 - i / 60, 59 - i % 60),
                "job": job,
            })
        })
        .collect()
}

/// The `job` a query or filter names, such as `people` in `_stream:{job="people"}`.
fn job(query: &str) -> Option<&str> {
    let start = query.find("job=\"")? + 5;
    let end = start + query[start..].find('"')?;
    Some(&query[start..end])
}

/// The logs of stream `job`.
fn logs(job: &str) -> Vec<Json> {
    match job {
        "people" => vec![
            json!({"_msg": "Ada joined", "_stream": "{job=\"people\"}", "_time": "2023-11-14T22:13:20.5Z", "id": "1", "job": "people"}),
            json!({"_msg": "Grace joined", "_stream": "{job=\"people\"}", "_time": "2023-11-14T22:13:19Z", "id": "2", "job": "people"}),
        ],
        "typed" => vec![
            json!({"_msg": "world", "_stream": "{job=\"typed\"}", "_time": "2023-11-14T22:13:20.123456789Z", "job": "typed", "level": "warn"}),
            json!({"_msg": "hello", "_stream": "{job=\"typed\"}", "_time": "2023-11-14T22:13:19Z", "job": "typed", "level": "info"}),
        ],
        "many" => numbered("many", 20),
        "five" => numbered("five", 5),
        "vault" => vec![json!({
            "_msg": format!("password={SERVER_SECRET}"),
            "_stream": "{job=\"vault\"}",
            "_time": "2023-11-14T22:13:20Z",
            "job": "vault",
            "secret": "hidden",
        })],
        _ => Vec::new(),
    }
}

fn values(names: &[&str]) -> Response {
    let values: Vec<Json> = names.iter().map(|n| json!({ "value": n, "hits": 1 })).collect();
    Response::json(200, &json!({ "values": values }))
}

fn answer(request: &Request) -> Response {
    if request.header("authorization") != Some(TOKEN) {
        return Response::text(401, "text/plain", "missing `Authorization` request header");
    }
    let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
    let params = params(&request.path);
    let param = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let query = param("query").unwrap_or_default();
    match path {
        "/select/logsql/stream_field_names" => values(&["job", "level"]),
        "/select/logsql/stream_field_values" if param("field").as_deref() == Some("job") => {
            values(&["people", "typed", "many", "five", "vault", "slow", "we\"ird"])
        }
        "/select/logsql/stream_field_values" => values(&[]),
        "/select/logsql/field_names" => match job(&query) {
            Some("people") => values(&["_msg", "_stream", "_time", "id", "job"]),
            Some("vault") => values(&["_msg", "_stream", "_time", "job", "secret"]),
            _ => values(&["_msg", "_stream", "_time"]),
        },
        "/select/logsql/query" => {
            let job = job(&query).unwrap_or("");
            if job == "slow" {
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
            if job == "error" || query.contains("boom") {
                return Response::text(
                    400,
                    "text/plain",
                    format!("cannot parse query [{query}]: unexpected token {SERVER_SECRET}"),
                );
            }
            let limit: usize = param("limit").and_then(|l| l.parse().ok()).unwrap_or(usize::MAX);
            let body: String = logs(job)
                .into_iter()
                .take(limit)
                .map(|log| format!("{log}\n"))
                .collect();
            Response::text(200, "application/stream+json", body)
        }
        _ => Response::text(404, "text/plain", "unsupported path requested"),
    }
}
