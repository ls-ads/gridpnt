//! Loopback Loki HTTP API for integration and conformance tests.
//!
//! Serves `/loki/api/v1/query_range` (streams for a log query, newest first
//! across streams and honouring `limit`; a matrix for a metric query),
//! `/loki/api/v1/query` (a vector; a log query is refused, as Loki does),
//! `/loki/api/v1/labels`, `/loki/api/v1/label/<name>/values` and
//! `/loki/api/v1/series`. Query errors answer 400 in plain text, as Loki's
//! own do. The stream selector (the text from the first `{` to the first
//! `}`) picks the streams; pipeline stages are ignored.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error and in one log line.
pub const SERVER_SECRET: &str = "CANARY_LOKI_SERVER_SIDE_42";
pub const TOKEN: &str = "Bearer loki-token";
/// The newest entry's time, in nanoseconds (2023-11-14T22:13:20Z).
pub const NEWEST: i128 = 1_700_000_000_000_000_000;
const SECOND: i128 = 1_000_000_000;

pub struct FakeLoki {
    pub server: Server,
}

impl FakeLoki {
    pub fn start() -> Self {
        FakeLoki {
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

/// One stream: its labels and its entries (time, line), newest first.
type Stream = (Json, Vec<(i128, String)>);

/// `n` entries a second apart, newest first, in one stream.
fn numbered(job: &str, n: i128) -> Vec<Stream> {
    let entries = (0..n)
        .map(|i| (NEWEST - i * SECOND, format!("{job} line {i}")))
        .collect();
    vec![(json!({ "job": job }), entries)]
}

/// The streams a selector matches.
fn streams(selector: &str) -> Vec<Stream> {
    match selector {
        "{job=\"people\"}" => vec![
            (json!({"job": "people", "id": "1"}), vec![(NEWEST, "Ada joined".into())]),
            (
                json!({"job": "people", "id": "2"}),
                vec![
                    (NEWEST - SECOND, "Grace joined".into()),
                    (NEWEST - 3 * SECOND, "Linus joined".into()),
                ],
            ),
        ],
        "{job=\"typed\"}" => vec![
            (
                json!({"job": "typed", "level": "info"}),
                vec![(NEWEST - SECOND, "hello".into())],
            ),
            (json!({"job": "typed", "level": "warn"}), vec![(NEWEST, "world".into())]),
        ],
        "{job=\"many\"}" => numbered("many", 20),
        "{job=\"five\"}" => numbered("five", 5),
        "{job=\"lots\"}" => numbered("lots", 6000),
        "{job=\"vault\"}" => vec![(
            json!({"job": "vault", "secret": "hidden"}),
            vec![(NEWEST, format!("password={SERVER_SECRET}"))],
        )],
        "{job=\"we\\\"ird\"}" => numbered("we\"ird", 1),
        "{job=\"json\"}" => vec![(
            json!({"job": "json", "timestamp": "2020-01-01", "user_alice": "1"}),
            vec![(NEWEST, "{\"timestamp\":\"2020-01-01\"}".into())],
        )],
        _ => Vec::new(),
    }
}

/// The selector in a query: from its first `{` to the first `}` after it.
fn selector(query: &str) -> String {
    let start = query.find('{').unwrap_or(0);
    let end = query[start..].find('}').map_or(query.len(), |e| start + e + 1);
    query[start..end].to_string()
}

fn ok(data: Json) -> Response {
    Response::json(200, &json!({ "status": "success", "data": data }))
}

fn answer(request: &Request) -> Response {
    if request.header("authorization") != Some(TOKEN) {
        return Response::text(401, "text/plain", "no org id");
    }
    let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
    let params = params(&request.path);
    let param = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    match path {
        "/loki/api/v1/labels" => {
            return ok(json!(["id", "job", "level", "secret", "__stream_shard__", "bad.name"]));
        }
        "/loki/api/v1/label/job/values" => {
            return ok(json!([
                "people", "typed", "many", "five", "vault", "slow", "we\"ird", "json"
            ]));
        }
        "/loki/api/v1/series" => {
            let sets: Vec<Json> = streams(&selector(&param("match[]").unwrap_or_default()))
                .into_iter()
                .map(|(labels, _)| labels)
                .collect();
            return ok(json!(sets));
        }
        "/loki/api/v1/query_range" | "/loki/api/v1/query" => {}
        p if p.starts_with("/loki/api/v1/label/") => return ok(json!([])),
        _ => return Response::text(404, "text/plain", "404 page not found"),
    }
    let query = param("query").unwrap_or_default();
    let selector = selector(&query);
    if selector == "{job=\"slow\"}" {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    if selector == "{job=\"error\"}" {
        return Response::text(
            400,
            "text/plain",
            format!("parse error at line 1, col 2: unexpected {SERVER_SECRET}"),
        );
    }
    let log_query = query.trim_start().starts_with('{');
    if path == "/loki/api/v1/query" {
        if log_query {
            return Response::text(
                400,
                "text/plain",
                "log queries are not supported as an instant query type, please change your query to a range query type",
            );
        }
        let now = NEWEST as f64 / 1e9;
        return ok(json!({ "resultType": "vector", "result": [
            {"metric": {"job": "many"}, "value": [now, "20"]},
            {"metric": {"job": "five"}, "value": [now, "5"]},
        ]}));
    }
    if !log_query {
        let now = NEWEST as f64 / 1e9;
        return ok(json!({ "resultType": "matrix", "result": [
            {"metric": {"job": "many"}, "values": [[now - 120.0, "1"], [now - 60.0, "2"], [now, "3"]]},
        ]}));
    }
    let limit: usize = param("limit").and_then(|l| l.parse().ok()).unwrap_or(100);
    if limit > 5000 {
        return Response::text(
            400,
            "text/plain",
            "max entries limit per query exceeded, limit > max_entries_limit_per_query (5001 > 5000)",
        );
    }
    // The newest `limit` entries across the streams, then grouped back into streams.
    let found = streams(&selector);
    let mut entries: Vec<(i128, usize, String)> = found
        .iter()
        .enumerate()
        .flat_map(|(s, (_, values))| values.iter().map(move |(t, line)| (*t, s, line.clone())))
        .collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    entries.truncate(limit);
    let result: Vec<Json> = found
        .iter()
        .enumerate()
        .filter_map(|(s, (labels, _))| {
            let values: Vec<Json> = entries
                .iter()
                .filter(|(_, owner, _)| *owner == s)
                .map(|(t, _, line)| json!([t.to_string(), line]))
                .collect();
            (!values.is_empty()).then(|| json!({ "stream": labels, "values": values }))
        })
        .collect();
    ok(json!({ "resultType": "streams", "result": result }))
}
