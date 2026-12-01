//! Loopback Salesforce REST API for integration, conformance and privacy
//! tests. (DB-049)
//!
//! Serves, under `/services/data/v62.0`: `query?q=<SOQL>` for a fixed set of
//! statements (records with `attributes`, a parent relationship, a child
//! subquery, a `COUNT()` total), later pages at `query/<locator>` (the
//! `numbers` query pages five records at a time), one query whose
//! `nextRecordsUrl` points at another host, `sobjects` and
//! `sobjects/<name>/describe`. Errors are Salesforce's `[{"message",
//! "errorCode"}]` with a value only the server knows. It wants
//! `Authorization: Bearer sf-token`; the `slow` query answers after five
//! seconds.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server, split_query};
use serde_json::{Value as Json, json};

/// A value only the server knows: in one record and in every error.
pub const SERVER_SECRET: &str = "CANARY_SALESFORCE_SERVER_SIDE_42";
pub const TOKEN: &str = "sf-token";
pub const BASE: &str = "/services/data/v62.0";

pub struct FakeSalesforce {
    pub server: Server,
}

impl FakeSalesforce {
    pub fn start() -> Self {
        FakeSalesforce {
            server: Server::start(answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }
}

fn error(status: u16, code: &str, message: &str) -> Response {
    Response::json(
        status,
        &json!([{"message": format!("{message} {SERVER_SECRET}"), "errorCode": code}]),
    )
}

fn record(object: &str, fields: Json) -> Json {
    let mut record = json!({"attributes": {"type": object, "url": format!("{BASE}/sobjects/{object}/x")}});
    for (key, value) in fields.as_object().unwrap() {
        record[key] = value.clone();
    }
    record
}

/// A page as Salesforce writes it, keys in its order (a `serde_json`
/// object would sort them, so the records are written out by hand).
fn page(total: usize, records: &[String], next: Option<&str>) -> Response {
    let next = next.map_or(String::new(), |n| format!("\"nextRecordsUrl\":\"{n}\","));
    let text = format!(
        "{{\"totalSize\":{total},\"done\":{},{next}\"records\":[{}]}}",
        next.is_empty(),
        records.join(",")
    );
    Response::text(200, "application/json", text)
}

fn numbers(from: usize, to: usize) -> Vec<String> {
    (from..to)
        .map(|n| format!("{{\"attributes\":{{\"type\":\"numbers\"}},\"n\":{n}}}"))
        .collect()
}

fn answer(request: &Request) -> Response {
    if request.header("authorization") != Some(&format!("Bearer {TOKEN}")) {
        return error(401, "INVALID_SESSION_ID", "Session expired or invalid");
    }
    if request.method != "GET" {
        return error(405, "METHOD_NOT_ALLOWED", "only reads here");
    }
    let (path, params) = split_query(&request.path);
    let Some(rest) = path.strip_prefix(BASE) else {
        return error(404, "NOT_FOUND", "The requested resource does not exist");
    };
    match rest {
        "/query" => {
            let Some((_, soql)) = params.iter().find(|(k, _)| k == "q") else {
                return error(400, "MALFORMED_QUERY", "q is missing");
            };
            query(soql)
        }
        "/query/01gNUM-5" => page(12, &numbers(5, 10), Some(&format!("{BASE}/query/01gNUM-10"))),
        "/query/01gNUM-10" => page(12, &numbers(10, 12), None),
        "/sobjects" => {
            let object = |name: &str, queryable: bool| json!({"name": name, "label": format!("{name} label"), "queryable": queryable});
            Response::json(
                200,
                &json!({"encoding": "UTF-8", "maxBatchSize": 200, "sobjects": [
                    object("people", true), object("numbers", true), object("five", true),
                    object("slow", true), object("vault", true), object("We_Ird__c", true),
                    object("Hidden", false), object("../evil", true),
                ]}),
            )
        }
        "/sobjects/people/describe" => Response::json(
            200,
            &json!({"name": "people", "fields": [
                {"name": "id", "type": "int", "length": 0, "precision": 9, "scale": 0},
                {"name": "name", "type": "string", "length": 80},
                {"name": "score", "type": "double", "length": 0, "precision": 18, "scale": 2},
                {"name": "OwnerId", "type": "reference", "referenceTo": ["User"], "length": 18},
            ]}),
        ),
        "/sobjects/vault/describe" => Response::json(
            200,
            &json!({"name": "vault", "fields": [
                {"name": "Id", "type": "id", "length": 18},
                {"name": "secret", "type": "string", "length": 255},
            ]}),
        ),
        other if other.starts_with("/sobjects/") && other.ends_with("/describe") => {
            error(404, "NOT_FOUND", "The requested resource does not exist")
        }
        _ => error(404, "NOT_FOUND", "The requested resource does not exist"),
    }
}

fn query(soql: &str) -> Response {
    match soql {
        "SELECT id, name, score, photo, nothing FROM people WHERE id = 1" => {
            let one = "{\"attributes\":{\"type\":\"people\"},\"id\":1,\"name\":\"Ada\",\"score\":9.5,\"photo\":null,\"nothing\":null}";
            page(1, &[one.into()], None)
        }
        "SELECT Id FROM people LIMIT 1" | "SELECT FIELDS(STANDARD) FROM people LIMIT 200" => {
            page(1, &[record("people", json!({"Id": "001A"})).to_string()], None)
        }
        "SELECT n FROM numbers" => page(12, &numbers(0, 5), Some(&format!("{BASE}/query/01gNUM-5"))),
        "SELECT n FROM five" => page(5, &numbers(0, 5), None),
        "SELECT COUNT() FROM numbers" => page(12, &[], None),
        "SELECT n FROM elsewhere" => page(
            12,
            &numbers(0, 5),
            Some("https://evil.example/services/data/v62.0/query/01gNUM-5"),
        ),
        "SELECT secret FROM vault" => page(
            1,
            &[record("vault", json!({"secret": SERVER_SECRET})).to_string()],
            None,
        ),
        "SELECT Name, Owner.Name, (SELECT LastName FROM Contacts) FROM Account" => {
            let text = "{\"attributes\":{\"type\":\"Account\"},\"Name\":\"Acme\",\"Owner\":{\"attributes\":{\"type\":\"User\"},\"Name\":\"Ada\"},\"Contacts\":{\"totalSize\":1,\"done\":true,\"records\":[{\"attributes\":{\"type\":\"Contact\"},\"LastName\":\"Lovelace\"}]}}";
            let empty = "{\"attributes\":{\"type\":\"Account\"},\"Name\":\"Bare\",\"Owner\":null,\"Contacts\":null}";
            page(2, &[text.into(), empty.into()], None)
        }
        "SELECT Id FROM slow" => {
            std::thread::sleep(std::time::Duration::from_secs(5));
            page(0, &[], None)
        }
        "SELECT Id FROM nosuch" => error(400, "INVALID_TYPE", "sObject type 'nosuch' is not supported."),
        _ => error(400, "MALFORMED_QUERY", &format!("unexpected token: '{soql}'")),
    }
}
