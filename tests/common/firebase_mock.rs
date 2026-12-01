//! Loopback Firebase Realtime Database REST API for integration,
//! conformance and privacy tests. (DB-051)
//!
//! Serves `GET /<path>.json` over a fixed tree, as the emulator does for the
//! database named by `ns=test-db`: `shallow=true` (keys only, and refused
//! with any other parameter but `ns`), and `orderBy` with `startAt`,
//! `endAt`, `equalTo`, `limitToFirst` and `limitToLast` (filters without
//! `orderBy` are refused, as the REST API refuses them). Any other parameter
//! is refused, so a test sees one gridpnt should never send. Children come
//! back as a JSON object, in no promised order. Errors are `{"error": ...}`
//! with a value only the server knows; `locked` answers "Permission denied",
//! ordering by `unindexed` needs an index, and `slow` answers after five
//! seconds. It wants `Authorization: Bearer fb-token`.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::cmp::Ordering;

pub use super::http_mock::{Request, Response, Server, decode, split_query};
use serde_json::{Map, Value as Json, json};

/// A value only the server knows: in one child and in every error.
pub const SERVER_SECRET: &str = "CANARY_RTDB_SERVER_SIDE_42";
/// A stored key that is data (a user id), the key of a child.
pub const KEY_SECRET: &str = "CANARY_RTDB_UID_KEY_31";
/// A stored key that is data, used as a field name.
pub const FIELD_SECRET: &str = "CANARY_RTDB_FIELD_NAME_55";
pub const TOKEN: &str = "fb-token";
pub const NAMESPACE: &str = "test-db";

const PARAMETERS: &[&str] = &[
    "shallow",
    "orderBy",
    "startAt",
    "endAt",
    "equalTo",
    "limitToFirst",
    "limitToLast",
    "timeout",
    "ns",
];

pub struct FakeFirebase {
    pub server: Server,
}

impl FakeFirebase {
    pub fn start() -> Self {
        FakeFirebase {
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

pub fn tree() -> Json {
    let numbers: Map<String, Json> = (0..12).map(|n| (format!("n{n:02}"), json!(n))).collect();
    let mut vault = Map::new();
    vault.insert(KEY_SECRET.to_string(), json!({FIELD_SECRET: SERVER_SECRET}));
    json!({
        "people": {
            "1": {"id": 1, "name": "Ada", "score": 9.5},
            "2": {"id": 2, "name": "Lin", "score": 7.25},
            "3": {"id": 3, "name": SERVER_SECRET},
        },
        "numbers": numbers,
        "five": {"a": 1, "b": 2, "c": 3, "d": 4, "e": 5},
        "slow": {"x": 1},
        "we\"ird": {"x": {"v": 1}},
        "typed": {"1": {"name": "Ada", "score": 9.5}},
        "vault": vault,
        "scores": {"ada": 30, "bo": 10, "cy": 20, "di": 40},
        "locked": {"x": 1},
        "list": ["a", null, "c"],
        "count": 5,
    })
}

fn error(status: u16, message: &str) -> Response {
    Response::json(status, &json!({"error": format!("{message} {SERVER_SECRET}")}))
}

fn answer(request: &Request) -> Response {
    if request.header("authorization") != Some(&format!("Bearer {TOKEN}")) {
        return error(401, "Unauthorized request.");
    }
    if request.method != "GET" {
        return error(405, "only reads here");
    }
    let (path, params) = split_query(&request.path);
    let param = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    if let Some((name, _)) = params.iter().find(|(k, _)| !PARAMETERS.contains(&k.as_str())) {
        return error(400, &format!("Invalid parameter {name}"));
    }
    if param("ns").as_deref() != Some(NAMESPACE) {
        return error(
            404,
            "Firebase error. Please ensure that you spelled the name of your Firebase correctly",
        );
    }
    let Some(path) = path.strip_suffix(".json") else {
        return error(400, "Invalid path: Invalid token in path");
    };
    let segments: Vec<String> = path.split('/').filter(|s| !s.is_empty()).map(decode).collect();
    if segments.first().is_some_and(|s| s == "locked") {
        return error(401, "Permission denied");
    }
    if segments.first().is_some_and(|s| s == "slow") {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    let data = tree();
    let node = segments
        .iter()
        .fold(&data, |node, key| node.get(key).unwrap_or(&Json::Null));
    if param("shallow").is_some() {
        if params.iter().any(|(k, _)| k != "shallow" && k != "ns") {
            return error(400, "shallow cannot be mixed with any other query parameters");
        }
        let shallow = match node {
            Json::Object(map) => Json::Object(map.keys().map(|k| (k.clone(), json!(true))).collect()),
            other => other.clone(),
        };
        return Response::json(200, &shallow);
    }
    if !param("timeout").is_some_and(|t| t.ends_with("ms") && t[..t.len() - 2].parse::<u64>().is_ok()) {
        return error(400, "timeout must be like 3ms, 3s or 3min");
    }
    let Some(order) = param("orderBy") else {
        let filtered = ["startAt", "endAt", "equalTo", "limitToFirst", "limitToLast"]
            .iter()
            .any(|k| param(k).is_some());
        if filtered {
            return error(400, "orderBy must be defined when other query parameters are defined");
        }
        return Response::json(200, node);
    };
    let Ok(Json::String(order)) = serde_json::from_str::<Json>(&order) else {
        return error(400, "orderBy must be a valid JSON encoded path");
    };
    if order == "unindexed" {
        return error(
            400,
            &format!(
                "Index not defined, add \".indexOn\": \"unindexed\", for path \"/{}\", to the rules",
                segments.join("/")
            ),
        );
    }
    let mut children: Vec<(String, Json)> = match node {
        Json::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Json::Array(items) => items
            .iter()
            .enumerate()
            .filter(|(_, v)| !v.is_null())
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        other => return Response::json(200, other),
    };
    let ordered_by = |(key, value): &(String, Json)| -> Json {
        match order.as_str() {
            "$key" => json!(key),
            "$value" => value.clone(),
            child => child
                .split('/')
                .fold(value, |v, k| v.get(k).unwrap_or(&Json::Null))
                .clone(),
        }
    };
    children.sort_by(|a, b| compare(&ordered_by(a), &ordered_by(b)).then_with(|| a.0.cmp(&b.0)));
    let bound = |key: &str| param(key).map(|v| serde_json::from_str::<Json>(&v).unwrap_or(Json::Null));
    if let Some(start) = bound("startAt") {
        children.retain(|c| compare(&ordered_by(c), &start) != Ordering::Less);
    }
    if let Some(end) = bound("endAt") {
        children.retain(|c| compare(&ordered_by(c), &end) != Ordering::Greater);
    }
    if let Some(equal) = bound("equalTo") {
        children.retain(|c| compare(&ordered_by(c), &equal) == Ordering::Equal);
    }
    let count = |key: &str| param(key).and_then(|v| v.parse::<usize>().ok());
    if let Some(n) = count("limitToFirst") {
        children.truncate(n);
    }
    if let Some(n) = count("limitToLast") {
        let skip = children.len().saturating_sub(n);
        children.drain(..skip);
    }
    let object: Map<String, Json> = children.into_iter().collect();
    Response::json(200, &Json::Object(object))
}

fn compare(a: &Json, b: &Json) -> Ordering {
    let class = |v: &Json| match v {
        Json::Null => 0,
        Json::Bool(false) => 1,
        Json::Bool(true) => 2,
        Json::Number(_) => 3,
        Json::String(_) => 4,
        _ => 5,
    };
    match (a, b) {
        (Json::Number(x), Json::Number(y)) => x
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&y.as_f64().unwrap_or(0.0))
            .unwrap_or(Ordering::Equal),
        (Json::String(x), Json::String(y)) => x.cmp(y),
        _ => class(a).cmp(&class(b)),
    }
}
