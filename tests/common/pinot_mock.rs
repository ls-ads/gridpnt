//! Loopback Pinot Broker and Controller for integration and conformance tests.
//!
//! One server answers both: `POST /query/sql` (the Broker) with a
//! `resultTable` and query errors in `exceptions` under HTTP 200, and
//! `GET /tables` and `GET /tables/<t>/schema` (the Controller). Like Pinot, a
//! query without `LIMIT` returns at most 10 rows, and `DELETE
//! /clientQuery/<id>` ends a slow query tagged with that `clientQueryId`.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error reply and in one table.
pub const SERVER_SECRET: &str = "CANARY_PINOT_SERVER_SIDE_42";
pub const AUTH: &str = "Bearer pinot-token";

pub struct FakePinot {
    pub server: Server,
}

impl FakePinot {
    pub fn start() -> Self {
        let cancelled: Arc<Mutex<HashSet<String>>> = Arc::default();
        let server = Server::start(move |request| answer(request, &cancelled));
        FakePinot { server }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The bodies of the Broker queries, in order.
    pub fn queries(&self) -> Vec<Json> {
        self.requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/query/sql")
            .map(Request::json)
            .collect()
    }
}

fn exception(code: i64, message: &str) -> Response {
    Response::json(
        200,
        &json!({"exceptions": [{"errorCode": code,
                 "message": format!("{message} {SERVER_SECRET}\n\tat org.apache.pinot.Foo(Foo.java:1)")}],
                "numServersQueried": 0, "resultTable": null}),
    )
}

fn table(columns: &[(&str, &str)], rows: Vec<Json>, sql: &str) -> Response {
    // Pinot returns at most 10 rows when the query has no LIMIT.
    let rows: Vec<Json> = if sql.to_ascii_uppercase().contains(" LIMIT ") {
        rows
    } else {
        rows.into_iter().take(10).collect()
    };
    let names: Vec<&str> = columns.iter().map(|(n, _)| *n).collect();
    let types: Vec<&str> = columns.iter().map(|(_, t)| *t).collect();
    Response::json(
        200,
        &json!({"resultTable": {"dataSchema": {"columnNames": names, "columnDataTypes": types}, "rows": rows},
                "exceptions": [], "numDocsScanned": 1, "totalDocs": 1, "timeUsedMs": 1}),
    )
}

fn option<'a>(options: &'a str, key: &str) -> Option<&'a str> {
    options
        .split(';')
        .filter_map(|pair| pair.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

fn answer(request: &Request, cancelled: &Mutex<HashSet<String>>) -> Response {
    if request.header("authorization") != Some(AUTH) {
        return Response::text(401, "text/plain", "HTTP 401 Unauthorized");
    }
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/tables") => {
            return Response::json(200, &json!({"tables": ["vault", "people", "we\"ird", "numbers"]}));
        }
        ("GET", "/tables/people/schema") => {
            return Response::json(
                200,
                &json!({"schemaName": "people",
                        "dimensionFieldSpecs": [{"name": "id", "dataType": "INT"},
                                                {"name": "name", "dataType": "STRING"},
                                                {"name": "tags", "dataType": "STRING", "singleValueField": false}],
                        "metricFieldSpecs": [{"name": "score", "dataType": "DOUBLE"}],
                        "dateTimeFieldSpecs": [{"name": "joined", "dataType": "TIMESTAMP",
                                                "format": "1:MILLISECONDS:TIMESTAMP", "granularity": "1:MILLISECONDS"}],
                        "primaryKeyColumns": ["id"]}),
            );
        }
        ("GET", "/tables/vault/schema") => {
            return Response::json(
                200,
                &json!({"schemaName": "vault", "dimensionFieldSpecs": [{"name": "secret", "dataType": "STRING"}]}),
            );
        }
        ("GET", path) if path.starts_with("/tables/") => {
            return Response::json(404, &json!({"code": 404, "error": "Schema not found"}));
        }
        ("DELETE", path) if path.starts_with("/clientQuery/") => {
            cancelled
                .lock()
                .unwrap()
                .insert(path["/clientQuery/".len()..].to_string());
            return Response::json(200, &json!({"status": "cancelled"}));
        }
        ("POST", "/query/sql") => {}
        _ => return Response::text(404, "text/plain", "not found"),
    }
    let body = request.json();
    let sql = body["sql"].as_str().unwrap_or("");
    let options = body["queryOptions"].as_str().unwrap_or("").to_string();
    let id = option(&options, "clientQueryId").unwrap_or("").to_string();
    let numbers = |n: i64| (1..=n).map(|i| json!([i])).collect::<Vec<_>>();
    match sql {
        "SELECT 1" => table(&[("1", "LONG")], vec![json!([1])], sql),
        "SELECT typed_sample" => table(
            &[
                ("id", "LONG"),
                ("name", "STRING"),
                ("score", "DOUBLE"),
                ("photo", "BYTES"),
                ("nothing", "STRING"),
            ],
            vec![json!([1, "Ada", 9.5, "dead", null])],
            sql,
        ),
        "SELECT many_rows LIMIT 20" => table(&[("n", "LONG")], numbers(20), sql),
        "SELECT many_rows" => table(&[("n", "LONG")], numbers(20), sql),
        "SELECT exact_five" => table(&[("n", "LONG")], numbers(5), sql),
        "SELECT secret FROM vault" => table(&[("secret", "STRING")], vec![json!([SERVER_SECRET])], sql),
        "SELECT * FROM \"people\" LIMIT 100" => table(&[("id", "INT")], numbers(3), sql),
        "SELECT slow_query" => {
            if wait_until(|| cancelled.lock().unwrap().contains(&id)) {
                exception(205, "QueryCancellationError: cancelled")
            } else {
                table(&[("done", "LONG")], vec![json!([1])], sql)
            }
        }
        "SELECT * FROM nosuch" => exception(190, "TableDoesNotExistError: nosuch"),
        _ => exception(150, "SQLParsingError: Caught exception while parsing query"),
    }
}
