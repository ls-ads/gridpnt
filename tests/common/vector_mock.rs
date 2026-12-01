//! One loopback server that answers as each vector database does, in the
//! shapes the live servers sent (Qdrant 1.20, Weaviate, Chroma 1.0, Milvus
//! REST v2, Pinecone Local), over the same collections:
//!
//! - `people`: Ada (age 36) and Grace;
//! - `numbers`: ten records, `n` = 1..10;
//! - `many`: `MANY` records, `n` = 1.., more than any store answers at once;
//! - `typed`: one record of each JSON type;
//! - `vault`: one record whose `secret` only the server knows;
//! - `slow`: any read waits ten seconds.
//!
//! Weaviate's classes are the same names capitalised (`People` ...).
//! Pinecone's index hosts are paths on this server (`/idx/<name>`).
//! Every request is recorded; one with the wrong key gets the store's 401.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

use std::borrow::Cow;
use std::sync::OnceLock;

use super::http_mock::wait_until;
pub use super::http_mock::{Request, Response, Server};
use serde_json::{Value as Json, json};

pub const SERVER_SECRET: &str = "CANARY_VECTOR_SERVER_SIDE_42";
pub const KEY: &str = "test-key";
/// Records in `many`: past Weaviate's and Pinecone's 10,000 and Milvus's 16,384.
pub const MANY: i64 = 16_500;

#[derive(Clone)]
struct Record {
    id: i64,
    payload: Json,
    vector: [f64; 3],
}

fn records(collection: &str) -> Option<Cow<'static, [Record]>> {
    let record = |id: i64, payload: Json| Record {
        id,
        payload,
        vector: [id as f64 / 10.0, 0.2, 0.3],
    };
    Some(Cow::Owned(match collection.to_ascii_lowercase().as_str() {
        "people" => vec![
            record(1, json!({"age": 36, "name": "Ada"})),
            record(2, json!({"name": "Grace"})),
        ],
        "numbers" => (1..=10).map(|n| record(n, json!({ "n": n }))).collect(),
        // Built once: a scan of it takes hundreds of requests.
        "many" => {
            static MANY_RECORDS: OnceLock<Vec<Record>> = OnceLock::new();
            let all = MANY_RECORDS.get_or_init(|| (1..=MANY).map(|n| record(n, json!({ "n": n }))).collect());
            return Some(Cow::Borrowed(all));
        }
        "typed" => vec![record(
            1,
            json!({"flag": true, "name": "Ada", "nested": {"a": [1, 2]}, "nothing": null, "score": 9.5}),
        )],
        "vault" => vec![record(1, json!({ "secret": SERVER_SECRET }))],
        "slow" => {
            wait_until(|| false);
            Vec::new()
        }
        "we\"ird" => Vec::new(),
        _ => return None,
    }))
}

const COLLECTIONS: [&str; 7] = ["many", "numbers", "people", "slow", "typed", "vault", "we\"ird"];

pub struct FakeVector {
    pub server: Server,
}

impl FakeVector {
    pub fn start() -> Self {
        FakeVector {
            server: Server::start(answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    /// The JSON body of the last request whose path contains `part`.
    pub fn last_body(&self, part: &str) -> Json {
        self.requests()
            .iter()
            .rev()
            .find(|r| r.path.contains(part))
            .map(Request::json)
            .unwrap_or(Json::Null)
    }
}

fn limit_of(body: &Json, key: &str, all: usize) -> usize {
    body[key].as_u64().map_or(all, |n| n as usize)
}

fn answer(request: &Request) -> Response {
    let path = request.path.clone();
    if path.starts_with("/collections") {
        qdrant(request, &path)
    } else if path.starts_with("/v1/") {
        weaviate(request, &path)
    } else if path.starts_with("/api/v2/") {
        chroma(request, &path)
    } else if path.starts_with("/v2/vectordb/") {
        milvus(request, &path)
    } else {
        pinecone(request, &path)
    }
}

// --- Qdrant -----------------------------------------------------------------

fn qdrant(request: &Request, path: &str) -> Response {
    if request.header("api-key") != Some(KEY) {
        return Response::text(401, "text/plain", "Invalid API key or JWT");
    }
    let missing = |name: &str| {
        Response::json(
            404,
            &json!({"status": {"error": format!("Not found: Collection `{name}` doesn't exist! {SERVER_SECRET}")}, "time": 0.0}),
        )
    };
    let ok = |result: Json| Response::json(200, &json!({"result": result, "status": "ok", "time": 0.0}));
    if path == "/collections" {
        let names: Vec<Json> = COLLECTIONS.iter().map(|n| json!({ "name": n })).collect();
        return ok(json!({ "collections": names }));
    }
    let rest = &path["/collections/".len()..];
    let (name, action) = rest.split_once('/').unwrap_or((rest, ""));
    let name = decode(name);
    let Some(records) = records(&name) else {
        return missing(&name);
    };
    let body = request.json();
    let point = |r: &Record, score: Option<f64>| {
        let mut point = json!({"id": r.id, "payload": r.payload});
        if let Some(score) = score {
            point["score"] = json!(score);
        }
        if body["with_vector"] == true {
            point["vector"] = json!(r.vector);
        }
        point
    };
    match action.split('?').next().unwrap_or("") {
        "" => ok(
            json!({"config": {"params": {"vectors": {"size": 3, "distance": "Cosine"}}}, "points_count": records.len()}),
        ),
        "points/scroll" => {
            let start = body["offset"].as_u64().unwrap_or(0) as usize;
            let limit = limit_of(&body, "limit", 10);
            let page: Vec<Json> = records.iter().skip(start).take(limit).map(|r| point(r, None)).collect();
            let next = (start + limit < records.len()).then(|| json!(start + limit));
            ok(json!({"points": page, "next_page_offset": next}))
        }
        "points/query" => {
            let limit = limit_of(&body, "limit", 10);
            let hits: Vec<Json> = records
                .iter()
                .take(limit)
                .enumerate()
                .map(|(i, r)| point(r, Some(0.99 - i as f64 / 100.0)))
                .collect();
            ok(json!({ "points": hits }))
        }
        "points" => {
            let ids: Vec<i64> = body["ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Json::as_i64)
                .collect();
            ok(Json::Array(
                records
                    .iter()
                    .filter(|r| ids.contains(&r.id))
                    .map(|r| point(r, None))
                    .collect(),
            ))
        }
        _ => missing(&name),
    }
}

// --- Weaviate ---------------------------------------------------------------

fn capitalised(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map_or(String::new(), |c| c.to_ascii_uppercase().to_string() + chars.as_str())
}

fn weaviate(request: &Request, path: &str) -> Response {
    if request.header("authorization") != Some(&format!("Bearer {KEY}")) {
        return Response::json(401, &json!({"code": 401, "message": "unauthorized: invalid api key"}));
    }
    let class = |name: &str| {
        let properties: Vec<Json> = match name {
            "People" => vec![
                json!({"name": "name", "dataType": ["text"]}),
                json!({"name": "age", "dataType": ["int"]}),
            ],
            "Numbers" | "Many" => vec![json!({"name": "n", "dataType": ["int"]})],
            "Vault" => vec![json!({"name": "secret", "dataType": ["text"]})],
            _ => vec![],
        };
        json!({"class": name, "properties": properties})
    };
    let classes = ["Many", "Numbers", "People", "Slow", "Typed", "Vault"];
    if path == "/v1/schema" {
        let all: Vec<Json> = classes.iter().map(|c| class(c)).collect();
        return Response::json(200, &json!({ "classes": all }));
    }
    if let Some(name) = path.strip_prefix("/v1/schema/") {
        return match classes.contains(&name) {
            true => Response::json(200, &class(name)),
            false => Response::text(404, "application/json", ""),
        };
    }
    // `{ Get { People(limit: 5, ...) { name age _additional { id distance } } } }`
    let graphql = request.json()["query"].as_str().unwrap_or("").to_string();
    let after_get = graphql.split("Get {").nth(1).unwrap_or("").trim_start();
    let name: String = after_get.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    let limit: usize = graphql
        .split("limit: ")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(10);
    let Some(records) = records(&name).filter(|_| classes.contains(&name.as_str())) else {
        return Response::json(
            200,
            &json!({"errors": [{"message": format!("Cannot query field \"{name}\" on type \"GetObjectsObj\". {SERVER_SECRET}")}]}),
        );
    };
    // A fetch by id: `where: {path: ["id"], operator: ContainsAny, valueText: [...]}`.
    let ids: Option<Vec<String>> = graphql.contains("path: [\"id\"]").then(|| {
        let list = graphql.split("valueText: ").nth(1).unwrap_or("[]");
        let list = &list[..list.find(']').map_or(list.len(), |i| i + 1)];
        serde_json::from_str(list).unwrap_or_default()
    });
    let uuid = |r: &Record| format!("00000000-0000-0000-0000-{:012}", r.id);
    let objects: Vec<Json> = records
        .iter()
        .filter(|r| ids.as_ref().is_none_or(|ids| ids.contains(&uuid(r))))
        .take(limit)
        .map(|r| {
            let mut object = r.payload.clone();
            object["_additional"] = json!({
                "id": format!("00000000-0000-0000-0000-{:012}", r.id),
                "distance": 0.1,
                "vector": r.vector,
            });
            object
        })
        .collect();
    Response::json(200, &json!({"data": {"Get": { name: objects }}}))
}

// --- Chroma -----------------------------------------------------------------

fn chroma_id(name: &str) -> String {
    let n = COLLECTIONS.iter().position(|c| *c == name).unwrap_or(99) + 1;
    format!("00000000-0000-4000-8000-{n:012}")
}

fn chroma(request: &Request, path: &str) -> Response {
    if request.header("x-chroma-token") != Some(KEY) {
        return Response::json(401, &json!({"error": "AuthError", "message": "Unauthorized"}));
    }
    let base = "/api/v2/tenants/default_tenant/databases/default_database/collections";
    let Some(rest) = path.strip_prefix(base) else {
        return Response::json(
            404,
            &json!({"error": "NotFoundError", "message": "no such tenant or database"}),
        );
    };
    let rest = rest.trim_start_matches('/');
    if rest.is_empty() {
        let list: Vec<Json> = COLLECTIONS
            .iter()
            .map(|n| json!({"id": chroma_id(n), "name": n, "dimension": 3}))
            .collect();
        return Response::json(200, &Json::Array(list));
    }
    let (first, action) = rest.split_once('/').unwrap_or((rest, ""));
    let first = decode(first);
    if action.is_empty() {
        return match COLLECTIONS.contains(&first.as_str()) {
            true => Response::json(200, &json!({"id": chroma_id(&first), "name": first})),
            false => Response::json(
                404,
                &json!({"error": "NotFoundError", "message": format!("Collection [{first}] does not exist {SERVER_SECRET}")}),
            ),
        };
    }
    let name = COLLECTIONS
        .iter()
        .find(|n| chroma_id(n) == first)
        .copied()
        .unwrap_or("");
    let Some(records) = records(name) else {
        return Response::json(
            400,
            &json!({"error": "InvalidArgumentError", "message": "Collection ID is not a valid UUIDv4"}),
        );
    };
    let body = request.json();
    let wanted: Vec<&Record> = match (action, body["ids"].as_array()) {
        ("get", Some(ids)) => records
            .iter()
            .filter(|r| ids.iter().any(|id| id.as_str() == Some(&r.id.to_string())))
            .collect(),
        ("get", None) => records.iter().take(limit_of(&body, "limit", records.len())).collect(),
        _ => records.iter().take(limit_of(&body, "n_results", 10)).collect(),
    };
    let ids: Vec<Json> = wanted.iter().map(|r| json!(r.id.to_string())).collect();
    let documents: Vec<Json> = wanted.iter().map(|r| json!(format!("doc {}", r.id))).collect();
    let metadatas: Vec<Json> = wanted.iter().map(|r| r.payload.clone()).collect();
    let embeddings: Vec<Json> = wanted.iter().map(|r| json!(r.vector)).collect();
    let distances: Vec<Json> = wanted.iter().map(|_| json!(0.25)).collect();
    if action == "query" {
        return Response::json(
            200,
            &json!({"ids": [ids], "documents": [documents], "metadatas": [metadatas], "embeddings": [embeddings], "distances": [distances]}),
        );
    }
    Response::json(
        200,
        &json!({"ids": ids, "documents": documents, "metadatas": metadatas, "embeddings": embeddings}),
    )
}

// --- Milvus -----------------------------------------------------------------

fn milvus(request: &Request, path: &str) -> Response {
    if request.header("authorization") != Some(&format!("Bearer {KEY}")) {
        return Response::json(401, &json!({"code": 1800, "message": "user hasn't authenticated"}));
    }
    let body = request.json();
    let action = &path["/v2/vectordb/".len()..];
    if action == "collections/list" {
        return Response::json(200, &json!({"code": 0, "data": COLLECTIONS}));
    }
    let name = body["collectionName"].as_str().unwrap_or("");
    let Some(records) = records(name) else {
        return Response::json(
            200,
            &json!({"code": 100, "message": format!("can't find collection[database=default][collection={name}] {SERVER_SECRET}")}),
        );
    };
    let entity = |r: &Record| {
        let mut entity = r.payload.clone();
        entity["id"] = json!(r.id);
        let wants_vector = body["outputFields"]
            .as_array()
            .is_some_and(|f| f.iter().any(|f| f == "embedding"));
        if wants_vector {
            entity["embedding"] = json!(r.vector);
        }
        entity
    };
    let data: Vec<Json> = match action {
        "collections/describe" => {
            let mut fields = vec![json!({"name": "id", "type": "Int64", "primaryKey": true})];
            for key in records
                .first()
                .and_then(|r| r.payload.as_object())
                .into_iter()
                .flatten()
                .map(|(k, _)| k)
            {
                fields.push(json!({"name": key, "type": "VarChar", "primaryKey": false}));
            }
            fields.push(json!({"name": "embedding", "type": "FloatVector", "primaryKey": false, "params": [{"key": "dim", "value": "3"}]}));
            return Response::json(
                200,
                &json!({"code": 0, "data": {"collectionName": name, "fields": fields}}),
            );
        }
        "entities/query" => records.iter().take(limit_of(&body, "limit", 10)).map(entity).collect(),
        "entities/get" => {
            let ids: Vec<i64> = body["id"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Json::as_i64)
                .collect();
            records.iter().filter(|r| ids.contains(&r.id)).map(entity).collect()
        }
        "entities/search" => records
            .iter()
            .take(limit_of(&body, "limit", 10))
            .map(|r| {
                let mut hit = entity(r);
                hit["distance"] = json!(0.5);
                hit
            })
            .collect(),
        _ => return Response::json(404, &json!({"code": 404, "message": "unknown path"})),
    };
    Response::json(200, &json!({"code": 0, "cost": 0, "data": data}))
}

// --- Pinecone ---------------------------------------------------------------

fn pinecone(request: &Request, path: &str) -> Response {
    if request.header("api-key") != Some(KEY) {
        return Response::json(
            401,
            &json!({"status": 401, "error": {"code": "UNAUTHENTICATED", "message": "Invalid API Key"}}),
        );
    }
    if request.header("x-pinecone-api-version").is_none() {
        return Response::json(
            400,
            &json!({"status": 400, "error": {"code": "INVALID_ARGUMENT", "message": "no API version"}}),
        );
    }
    let host = request.header("host").unwrap_or("127.0.0.1").to_string();
    let index = |name: &str| {
        // An index named `evil` answers with a host outside Pinecone.
        let host = if name == "evil" {
            "evil.example.com:443".to_string()
        } else {
            format!("{host}/idx/{}", encode(name))
        };
        json!({"name": name, "dimension": 3, "metric": "cosine", "host": host})
    };
    if path == "/indexes" {
        let all: Vec<Json> = COLLECTIONS.iter().map(|n| index(n)).collect();
        return Response::json(200, &json!({ "indexes": all }));
    }
    if let Some(name) = path.strip_prefix("/indexes/") {
        let name = decode(name);
        return match COLLECTIONS.contains(&name.as_str()) || name == "evil" {
            true => Response::json(200, &index(&name)),
            false => Response::json(
                404,
                &json!({"status": 404, "error": {"code": "NOT_FOUND", "message": ""}}),
            ),
        };
    }
    let Some(rest) = path.strip_prefix("/idx/") else {
        return Response::json(404, &json!({"code": 5, "message": "unknown path"}));
    };
    let (name, action) = rest.split_once('/').unwrap_or((rest, ""));
    let Some(records) = records(&decode(name)) else {
        return Response::json(
            404,
            &json!({"code": 5, "message": format!("index not found {SERVER_SECRET}")}),
        );
    };
    let (action, query) = action.split_once('?').unwrap_or((action, ""));
    let params: Vec<(String, String)> = query
        .split('&')
        .filter_map(|p| p.split_once('=').map(|(k, v)| (k.to_string(), decode(v))))
        .collect();
    let vector = |r: &Record, score: Option<f64>| {
        let mut v = json!({"id": r.id.to_string(), "values": r.vector, "metadata": r.payload});
        if let Some(score) = score {
            v["score"] = json!(score);
        }
        v
    };
    match action {
        "query" => {
            let body = request.json();
            let matches: Vec<Json> = records
                .iter()
                .take(limit_of(&body, "topK", 10))
                .map(|r| vector(r, Some(0.9)))
                .collect();
            Response::json(200, &json!({"matches": matches, "namespace": body["namespace"]}))
        }
        "vectors/list" => {
            let number = |key: &str, default: usize| {
                params
                    .iter()
                    .find(|(k, _)| k == key)
                    .and_then(|(_, v)| v.parse().ok())
                    .unwrap_or(default)
            };
            // The token is where the next page starts.
            let (limit, start) = (number("limit", 100), number("paginationToken", 0));
            let ids: Vec<Json> = records
                .iter()
                .skip(start)
                .take(limit)
                .map(|r| json!({"id": r.id.to_string()}))
                .collect();
            let mut reply = json!({ "vectors": ids });
            if start + limit < records.len() {
                reply["pagination"] = json!({"next": (start + limit).to_string()});
            }
            Response::json(200, &reply)
        }
        "vectors/fetch" => {
            // Sorted, so each record is looked up quickly in a large collection.
            let mut ids: Vec<i64> = params
                .iter()
                .filter(|(k, _)| k == "ids")
                .filter_map(|(_, v)| v.parse().ok())
                .collect();
            ids.sort_unstable();
            let found: serde_json::Map<String, Json> = records
                .iter()
                .filter(|r| ids.binary_search(&r.id).is_ok())
                .map(|r| (r.id.to_string(), vector(r, None)))
                .collect();
            Response::json(200, &json!({ "vectors": found }))
        }
        _ => Response::json(404, &json!({"code": 5, "message": "unknown path"})),
    }
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("3F"), 16).unwrap_or(b'?'));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
