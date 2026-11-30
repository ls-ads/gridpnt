//! Loopback InfluxDB for integration and conformance tests, in the shapes
//! InfluxDB 1.11 and 3 Core send: `GET /query` (InfluxQL) answering
//! `{"results": [{"series": [...]}]}` in chunks of `chunk_size` rows, and
//! `GET /api/v3/query_sql` (SQL) answering JSON lines that leave out null
//! columns, with plain-text errors.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::HashMap;

pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error reply and in one table.
pub const SERVER_SECRET: &str = "CANARY_INFLUX_SERVER_SIDE_42";
pub const AUTH: &str = "Token influx-token";

pub struct FakeInflux {
    pub server: Server,
}

impl FakeInflux {
    pub fn start() -> Self {
        FakeInflux {
            server: Server::start(answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The query parameters of the last request to `path`.
    pub fn last_params(&self, path: &str) -> HashMap<String, String> {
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
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn params(path: &str) -> HashMap<String, String> {
    path.split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("")
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

/// One series, sent in chunks of `chunk` rows.
fn series(name: &str, tags: Json, columns: &[&str], values: Vec<Json>, chunk: usize) -> Response {
    let mut body = String::new();
    let pieces: Vec<&[Json]> = if values.is_empty() {
        vec![&[]]
    } else {
        values.chunks(chunk.max(1)).collect()
    };
    let last = pieces.len() - 1;
    for (i, piece) in pieces.into_iter().enumerate() {
        let mut one = json!({ "name": name, "columns": columns, "values": piece });
        if !tags.is_null() {
            one["tags"] = tags.clone();
        }
        let mut result = json!({ "statement_id": 0, "series": [one] });
        if i < last {
            result["partial"] = json!(true);
        }
        body.push_str(&json!({ "results": [result] }).to_string());
        body.push('\n');
    }
    Response::text(200, "application/json", body)
}

fn influxql(sql: &str, chunk: usize) -> Response {
    let numbers = |n: i64| (1..=n).map(|i| json!(["2024-01-01T00:00:00Z", i])).collect::<Vec<_>>();
    match sql {
        "SHOW DATABASES" => series(
            "databases",
            Json::Null,
            &["name"],
            vec![json!(["telegraf"]), json!(["_internal"])],
            chunk,
        ),
        "SHOW MEASUREMENTS ON \"telegraf\"" => series(
            "measurements",
            Json::Null,
            &["name"],
            vec![json!(["cpu"]), json!(["people"]), json!(["vault"]), json!(["we\"ird"])],
            chunk,
        ),
        "SHOW TAG KEYS ON \"telegraf\" FROM \"people\"" => {
            series("people", Json::Null, &["tagKey"], vec![json!(["host"])], chunk)
        }
        "SHOW FIELD KEYS ON \"telegraf\" FROM \"people\"" => series(
            "people",
            Json::Null,
            &["fieldKey", "fieldType"],
            vec![json!(["id", "integer"]), json!(["name", "string"])],
            chunk,
        ),
        "SHOW TAG KEYS ON \"telegraf\" FROM \"vault\"" => series("vault", Json::Null, &["tagKey"], vec![], chunk),
        "SHOW FIELD KEYS ON \"telegraf\" FROM \"vault\"" => series(
            "vault",
            Json::Null,
            &["fieldKey", "fieldType"],
            vec![json!(["secret", "string"])],
            chunk,
        ),
        "SELECT 1" => series(
            "x",
            Json::Null,
            &["time", "one"],
            vec![json!(["1970-01-01T00:00:00Z", 1])],
            chunk,
        ),
        "SELECT typed_sample" => series(
            "people",
            Json::Null,
            &["id", "name", "score", "photo", "nothing"],
            vec![json!([1, "Ada", 9.5, null, null])],
            chunk,
        ),
        "SELECT many_rows" => series("n", Json::Null, &["time", "n"], numbers(20), chunk),
        "SELECT exact_five" => series("n", Json::Null, &["time", "n"], numbers(5), chunk),
        "SELECT secret FROM vault" => series(
            "vault",
            Json::Null,
            &["time", "secret"],
            vec![json!(["2024-01-01T00:00:00Z", SERVER_SECRET])],
            chunk,
        ),
        "SELECT mean(usage) FROM cpu GROUP BY host" => {
            let mut body = String::new();
            for (host, mean) in [("a", 1.5), ("b", 2.5)] {
                let one = json!({ "name": "cpu", "tags": { "host": host }, "columns": ["time", "mean"],
                                  "values": [["1970-01-01T00:00:00Z", mean]] });
                body.push_str(&json!({ "results": [{ "statement_id": 0, "series": [one] }] }).to_string());
                body.push('\n');
            }
            Response::text(200, "application/json", body)
        }
        "SELECT slow_query" => {
            std::thread::sleep(std::time::Duration::from_secs(5));
            series("x", Json::Null, &["time"], vec![], chunk)
        }
        "SELECT FROM" => Response::json(
            400,
            &json!({ "error": format!("error parsing query: found FROM, expected identifier ({SERVER_SECRET})") }),
        ),
        _ => Response::json(
            200,
            &json!({ "results": [{ "statement_id": 0, "error": format!("database not found: nosuch ({SERVER_SECRET})") }] }),
        ),
    }
}

fn lines(rows: &[Json]) -> Response {
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    Response::text(200, "application/jsonl", body)
}

fn sql(query: &str) -> Response {
    if query.contains("FROM information_schema.tables") {
        return lines(&[json!({ "table_name": "cpu" }), json!({ "table_name": "people" })]);
    }
    if query.contains("FROM information_schema.columns") && query.contains("'people'") {
        return lines(&[
            json!({ "column_name": "host", "data_type": "Dictionary(Int32, Utf8)", "is_nullable": "YES" }),
            json!({ "column_name": "id", "data_type": "Int64", "is_nullable": "YES" }),
            json!({ "column_name": "time", "data_type": "Timestamp(Nanosecond, None)", "is_nullable": "NO" }),
        ]);
    }
    match query {
        "SELECT * FROM people" => lines(&[
            json!({ "host": "a", "id": 1, "time": "2024-01-01T00:00:00" }),
            json!({ "id": 2, "time": "2024-01-01T00:01:00" }),
        ]),
        "SELECT * FROM nosuch" => Response::text(
            400,
            "text/plain",
            format!("Error during planning: table 'public.iox.nosuch' not found ({SERVER_SECRET})"),
        ),
        _ => Response::text(400, "text/plain", "SQL error: ParserError(\"Expected: identifier\")"),
    }
}

fn answer(request: &Request) -> Response {
    if request.header("authorization") != Some(AUTH) {
        return Response::json(401, &json!({ "error": "authorization failed" }));
    }
    let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
    let params = params(&request.path);
    let query = params.get("q").cloned().unwrap_or_default();
    match path {
        "/query" => {
            let chunk = params.get("chunk_size").and_then(|c| c.parse().ok()).unwrap_or(10_000);
            influxql(&query, chunk)
        }
        "/api/v3/query_sql" if params.get("db").map(String::as_str) == Some("telegraf") => sql(&query),
        "/api/v3/query_sql" => Response::json(404, &json!({ "error": "query error: database not found: x" })),
        _ => Response::text(404, "text/plain", "not found"),
    }
}
