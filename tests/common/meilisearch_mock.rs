//! Loopback Meilisearch API for integration and conformance tests. (DB-052)
//!
//! Serves `GET /indexes` (honouring `offset` and `limit`), `GET
//! /indexes/{uid}`, `GET /indexes/{uid}/settings` and `POST
//! /indexes/{uid}/search` (documents in stored order; `q` matched against
//! text fields; `limit`, `offset`, `attributesToRetrieve` and `facets`
//! honoured; a filter containing `bad` is an `invalid_search_filter`). The
//! `capped` index returns at most ten hits whatever the limit, as
//! `maxTotalHits` makes Meilisearch do, while counting all thirty. It needs
//! `Authorization: Bearer KEY`; with a search-only key, every GET is refused
//! as `invalid_api_key`. Errors use Meilisearch's `{"message", "code",
//! "type", "link"}` shape with a value only the server knows. The `slow`
//! index takes five seconds to search. Anything else is 404.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server};
use gridpnt::backend::meilisearch::{Credentials, Meilisearch};
use serde_json::{Map, Value as Json, json};

/// A value only the server knows: in every error message.
pub const SERVER_SECRET: &str = "CANARY_MEILISEARCH_SERVER_SIDE_42";
/// A value stored in the `vault` index.
pub const CELL_SECRET: &str = "CANARY_MEILISEARCH_CELL_77";
pub const KEY: &str = "test-key";

pub struct FakeMeili {
    pub server: Server,
}

impl FakeMeili {
    /// A server and a key that may read everything.
    pub fn start() -> Self {
        FakeMeili {
            server: Server::start(|request| answer(request, false, 0)),
        }
    }

    /// A key with only the `search` action.
    pub fn search_only() -> Self {
        FakeMeili {
            server: Server::start(|request| answer(request, true, 0)),
        }
    }

    /// A server with 150 more indexes, so the index list takes two pages.
    pub fn many() -> Self {
        FakeMeili {
            server: Server::start(|request| answer(request, false, 150)),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    pub fn credentials(&self) -> Credentials {
        Credentials {
            tls: Default::default(),
            base_url: self.url(),
            api_key: Some(KEY.into()),
            trust_server_certificate: false,
        }
    }

    pub fn backend(&self, index: Option<&str>) -> Meilisearch {
        Meilisearch::new("search".into(), self.credentials(), index.map(str::to_string), &[])
    }

    /// The body of the last search of `index`.
    pub fn last_search(&self, index: &str) -> Json {
        let path = format!("/indexes/{index}/search");
        self.requests()
            .into_iter()
            .rev()
            .find(|r| r.path == path)
            .map(|r| r.json())
            .unwrap_or(Json::Null)
    }
}

type Document = Vec<(&'static str, Json)>;

const INDEXES: &[&str] = &[
    "capped", "five", "movies", "numbers", "people", "slow", "typed", "vault",
];

fn documents(index: &str) -> Vec<Document> {
    match index {
        "movies" => vec![
            vec![
                ("id", json!(1)),
                ("title", json!("Batman")),
                ("genres", json!(["Action"])),
                ("year", json!(1989)),
            ],
            vec![
                ("id", json!(2)),
                ("title", json!("Heat")),
                ("genres", json!(["Crime", "Drama"])),
                ("year", json!(1995)),
            ],
            vec![
                ("id", json!(3)),
                ("title", json!("Up")),
                ("genres", json!(["Animation", "Drama"])),
                ("year", json!(2009)),
            ],
        ],
        "people" => vec![
            vec![("id", json!(1)), ("name", json!("Ada"))],
            vec![("id", json!(2)), ("name", json!("Lin"))],
        ],
        // Fields in name order, as the document stores' shared check expects.
        "typed" => vec![vec![
            ("flag", json!(true)),
            ("name", json!("Ada")),
            ("nested", json!({"a": [1, 2]})),
            ("nothing", Json::Null),
            ("score", json!(9.5)),
        ]],
        "vault" => vec![vec![("id", json!("v1")), ("secret", json!(CELL_SECRET))]],
        "numbers" => (0..12).map(|n| vec![("n", json!(n))]).collect(),
        "five" => (0..5).map(|n| vec![("n", json!(n))]).collect(),
        "capped" => (0..30).map(|n| vec![("n", json!(n))]).collect(),
        _ => Vec::new(),
    }
}

fn render(doc: &[(&str, Json)]) -> String {
    let fields: Vec<String> = doc.iter().map(|(k, v)| format!("{}:{v}", json!(k))).collect();
    format!("{{{}}}", fields.join(","))
}

fn error(status: u16, code: &str, kind: &str, message: &str) -> Response {
    Response::json(
        status,
        &json!({"message": format!("{message} {SERVER_SECRET}"), "code": code, "type": kind,
            "link": format!("https://docs.meilisearch.com/errors#{code}")}),
    )
}

fn answer(request: &Request, search_only: bool, extra: usize) -> Response {
    match request.header("authorization") {
        None => {
            return error(
                401,
                "missing_authorization_header",
                "auth",
                "The Authorization header is missing.",
            );
        }
        Some(value) if value != format!("Bearer {KEY}") => {
            return error(403, "invalid_api_key", "auth", "The provided API key is invalid.");
        }
        Some(_) => {}
    }
    let (path, query) = request.path.split_once('?').unwrap_or((request.path.as_str(), ""));
    let param = |key: &str| {
        query
            .split('&')
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.parse::<usize>().ok())
    };
    let mut names: Vec<String> = INDEXES.iter().map(|s| s.to_string()).collect();
    names.extend((0..extra).map(|n| format!("bulk{n:03}")));
    names.sort();
    if request.method == "GET" && search_only {
        return error(403, "invalid_api_key", "auth", "The provided API key is invalid.");
    }
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (request.method.as_str(), parts.as_slice()) {
        ("GET", ["indexes"]) => {
            let offset = param("offset").unwrap_or(0);
            let limit = param("limit").unwrap_or(20);
            let results: Vec<Json> = names
                .iter()
                .skip(offset)
                .take(limit)
                .map(|uid| {
                    json!({"uid": uid, "primaryKey": primary(uid),
                    "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"})
                })
                .collect();
            Response::json(
                200,
                &json!({"results": results, "offset": offset, "limit": limit, "total": names.len()}),
            )
        }
        ("GET", ["indexes", uid]) if names.iter().any(|n| n == uid) => Response::json(
            200,
            &json!({"uid": uid, "primaryKey": primary(uid), "createdAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z"}),
        ),
        ("GET", ["indexes", uid, "settings"]) if names.iter().any(|n| n == uid) => {
            let (filterable, sortable) = match *uid {
                "movies" => (json!(["genres", "year"]), json!(["year"])),
                // The granular form of Meilisearch 1.14 and later.
                "people" => (
                    json!([{"attributePatterns": ["name"], "features": {"facetSearch": false,
                        "filter": {"equality": true, "comparison": false}}}]),
                    json!([]),
                ),
                _ => (json!([]), json!([])),
            };
            Response::json(
                200,
                &json!({"displayedAttributes": ["*"], "searchableAttributes": ["*"],
                    "filterableAttributes": filterable, "sortableAttributes": sortable,
                    "rankingRules": ["words", "typo", "proximity"], "stopWords": [], "synonyms": {}}),
            )
        }
        ("POST", ["indexes", uid, "search"]) if names.iter().any(|n| n == uid) => search(uid, &request.json()),
        (_, ["indexes", ..]) => error(404, "index_not_found", "invalid_request", "Index not found."),
        _ => Response::text(404, "text/plain", "Not Found"),
    }
}

fn primary(uid: &str) -> Json {
    match uid {
        "movies" | "people" | "vault" => json!("id"),
        _ => Json::Null,
    }
}

fn search(index: &str, body: &Json) -> Response {
    if index == "slow" {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    if body["filter"].to_string().contains("bad") {
        return error(
            400,
            "invalid_search_filter",
            "invalid_request",
            "Attribute `bad` is not filterable.",
        );
    }
    let q = body["q"].as_str().unwrap_or("").to_lowercase();
    let docs: Vec<Document> = documents(index)
        .into_iter()
        .filter(|doc| {
            q.is_empty()
                || doc
                    .iter()
                    .any(|(_, v)| v.as_str().is_some_and(|s| s.to_lowercase().contains(&q)))
        })
        .collect();
    let limit = body["limit"].as_u64().unwrap_or(20) as usize;
    let offset = body["offset"].as_u64().unwrap_or(0) as usize;
    // `capped` stops at ten hits, as `maxTotalHits` would.
    let ceiling = if index == "capped" { 10 } else { usize::MAX };
    let keep: Option<Vec<String>> = body["attributesToRetrieve"]
        .as_array()
        .map(|names| names.iter().filter_map(|n| n.as_str().map(str::to_string)).collect());
    let hits: Vec<String> = docs
        .iter()
        .skip(offset)
        .take(limit.min(ceiling.saturating_sub(offset)))
        .map(|doc| {
            let kept: Document = doc
                .iter()
                .filter(|(k, _)| {
                    keep.as_ref()
                        .is_none_or(|names| names.iter().any(|n| n == k || n == "*"))
                })
                .cloned()
                .collect();
            render(&kept)
        })
        .collect();
    let mut tail = format!(
        ",\"query\":{},\"processingTimeMs\":0,\"limit\":{limit},\"offset\":{offset},\"estimatedTotalHits\":{}",
        json!(body["q"].as_str().unwrap_or("")),
        docs.len()
    );
    if let Some(facets) = body["facets"].as_array() {
        let mut distribution = Map::new();
        let mut stats = Map::new();
        for facet in facets.iter().filter_map(Json::as_str) {
            let mut counts = Map::new();
            let mut numbers: Vec<f64> = Vec::new();
            for doc in &docs {
                let Some((_, value)) = doc.iter().find(|(k, _)| *k == facet) else {
                    continue;
                };
                let values = match value {
                    Json::Array(items) => items.clone(),
                    other => vec![other.clone()],
                };
                for value in values {
                    if let Some(n) = value.as_f64() {
                        numbers.push(n);
                    }
                    let key = value.as_str().map_or_else(|| value.to_string(), str::to_string);
                    let count = counts.get(&key).and_then(Json::as_u64).unwrap_or(0) + 1;
                    counts.insert(key, json!(count));
                }
            }
            distribution.insert(facet.to_string(), Json::Object(counts));
            if !numbers.is_empty() {
                let min = numbers.iter().cloned().fold(f64::INFINITY, f64::min);
                let max = numbers.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                stats.insert(facet.to_string(), json!({"min": min, "max": max}));
            }
        }
        tail.push_str(&format!(
            ",\"facetDistribution\":{},\"facetStats\":{}",
            Json::Object(distribution),
            Json::Object(stats)
        ));
    }
    Response::text(
        200,
        "application/json",
        format!("{{\"hits\":[{}]{tail}}}", hits.join(",")),
    )
}
