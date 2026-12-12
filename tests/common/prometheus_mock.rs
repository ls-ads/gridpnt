//! Loopback Prometheus HTTP API for integration and conformance tests.
//!
//! Serves `/api/v1/query` and `/api/v1/query_range` (vectors and matrices
//! in the documented `{"status", "data": {"resultType", "result"}}` shape,
//! honouring `limit` on series), `/api/v1/label/__name__/values`,
//! `/api/v1/metadata` and `/api/v1/labels`. A query it cannot parse answers
//! 400 with `errorType: bad_data`.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error reply and in one series.
pub const SERVER_SECRET: &str = "CANARY_PROMETHEUS_SERVER_SIDE_42";
pub const TOKEN: &str = "Bearer prom-token";
pub const NOW: f64 = 1_700_000_000.5;

pub struct FakePrometheus {
    pub server: Server,
}

impl FakePrometheus {
    pub fn start() -> Self {
        FakePrometheus {
            server: Server::start(answer),
        }
    }

    /// Shaped like a Thanos Querier: the API at the root, and each query
    /// reply carrying Thanos's `warnings` beside the data.
    pub fn start_thanos() -> Self {
        FakePrometheus {
            server: Server::start(|request| {
                let mut reply = answer(request);
                if request.path.starts_with("/api/v1/query")
                    && let Ok(mut body) = serde_json::from_slice::<Json>(&reply.body)
                {
                    body["warnings"] = json!(["No StoreAPIs matched for this query"]);
                    reply = Response::json(reply.status, &body);
                }
                reply
            }),
        }
    }

    /// Shaped like Cortex: the API under `/prometheus`, and every request
    /// refused without an `X-Scope-OrgID` tenant.
    pub fn start_cortex() -> Self {
        FakePrometheus {
            server: Server::start(|request| {
                let Some(path) = request.path.strip_prefix("/prometheus") else {
                    return Response::text(404, "text/plain", "404 page not found");
                };
                if request.header("x-scope-orgid").is_none() {
                    return Response::text(401, "text/plain", "no org id");
                }
                answer(&Request {
                    path: path.to_string(),
                    ..request.clone()
                })
            }),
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

fn params(path: &str) -> Vec<(String, String)> {
    path.split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("")
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

fn ok(data: Json) -> Response {
    Response::json(200, &json!({ "status": "success", "data": data }))
}

fn vector(series: Vec<(Json, &str)>, limit: usize) -> Response {
    let result: Vec<Json> = series
        .into_iter()
        .take(limit)
        .map(|(metric, value)| json!({ "metric": metric, "value": [NOW, value] }))
        .collect();
    ok(json!({ "resultType": "vector", "result": result }))
}

fn numbered(name: &str, n: usize) -> Vec<(Json, &'static str)> {
    (1..=n)
        .map(|i| (json!({ "__name__": name, "i": i.to_string() }), "1"))
        .collect()
}

fn answer(request: &Request) -> Response {
    // The fixed token, or any SigV4 signature (the test checks its parts).
    let signed = request
        .header("authorization")
        .is_some_and(|a| a.starts_with("AWS4-HMAC-SHA256 Credential="));
    if request.header("authorization") != Some(TOKEN) && !signed {
        return Response::text(401, "text/plain", "Unauthorized");
    }
    let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
    let params = params(&request.path);
    let param = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let limit = param("limit")
        .and_then(|l| l.parse().ok())
        .filter(|l| *l > 0)
        .unwrap_or(usize::MAX);
    match path {
        "/api/v1/label/__name__/values" => {
            return ok(json!([
                "http_requests_total",
                "people",
                "up",
                "vault_secret",
                "we\"ird"
            ]));
        }
        "/api/v1/metadata" => {
            return ok(json!({
                "up": [{ "type": "gauge", "help": "1 if the target is up", "unit": "" }],
                "http_requests_total": [{ "type": "counter", "help": "requests", "unit": "" }],
            }));
        }
        "/api/v1/labels" => {
            let labels = match param("match[]").as_deref() {
                Some("people") => json!(["__name__", "id", "job"]),
                Some("vault_secret") => json!(["__name__", "secret"]),
                _ => json!(["__name__", "instance", "job"]),
            };
            return ok(labels);
        }
        "/api/v1/query" | "/api/v1/query_range" => {}
        _ => return Response::text(404, "text/plain", "not found"),
    }
    let query = param("query").unwrap_or_default();
    // The range directive line is a PromQL comment; the expression follows it.
    let expression = query
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    if path == "/api/v1/query_range" {
        let result: Vec<Json> = (1..=2)
            .map(|i| {
                json!({ "metric": { "job": format!("job{i}") },
                        "values": [[NOW - 120.0, "1"], [NOW - 60.0, "2"], [NOW, "3"]] })
            })
            .collect();
        return ok(json!({ "resultType": "matrix", "result": result }));
    }
    match expression.trim() {
        "up" => vector(vec![(json!({ "__name__": "up", "job": "prometheus" }), "1")], limit),
        "typed_sample" => vector(
            vec![
                (json!({ "__name__": "typed_sample", "job": "api" }), "9.5"),
                (json!({ "__name__": "typed_sample", "job": "nan" }), "NaN"),
            ],
            limit,
        ),
        "many_rows" => vector(numbered("many_rows", 20), limit),
        "exact_five" => vector(numbered("exact_five", 5), limit),
        "people" => vector(numbered("people", 3), limit),
        "vault_secret" => vector(
            vec![(json!({ "__name__": "vault_secret", "secret": SERVER_SECRET }), "42")],
            limit,
        ),
        "scalar(up)" => ok(json!({ "resultType": "scalar", "result": [NOW, "1"] })),
        "slow_query" => {
            std::thread::sleep(std::time::Duration::from_secs(5));
            vector(vec![(json!({ "__name__": "slow_query" }), "1")], limit)
        }
        "nosuch" => ok(json!({ "resultType": "vector", "result": [] })),
        other => Response::json(
            400,
            &json!({ "status": "error", "errorType": "bad_data",
                     "error": format!("1:1: parse error: unexpected {other:?} ({SERVER_SECRET})") }),
        ),
    }
}
