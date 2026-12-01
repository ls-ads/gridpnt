//! Qdrant over its REST API (port 6333). (DB-037)
//!
//! A scan scrolls points (`/points/scroll`, following `next_page_offset`), a
//! search uses `/points/query` with Qdrant's `timeout`, and ids are fetched
//! from `/points`. The catalog is `/collections`, each collection's vector
//! configuration, and payload fields sampled from its points. Errors start
//! with `[Qdrant http_<status>]`.

use std::time::Duration;

use serde_json::{Value as Json, json};

use super::{
    Client, Records, SAMPLE, collection, encode, failure, field_name, no_filter_with_ids, sampled_fields, vector_cell,
    wanted,
};
use crate::backend::{CatalogNode, NodeKind, Result};
use crate::guard::vector::{Search, VectorQuery};

/// The most points one scroll page asks for.
const PAGE: usize = 1000;

fn check((status, reply): (u16, Json)) -> Result<Json> {
    if (200..300).contains(&status) {
        return Ok(reply["result"].clone());
    }
    let message = reply["status"]["error"]
        .as_str()
        .or_else(|| reply.as_str())
        .unwrap_or("the request failed");
    Err(failure("Qdrant", &format!("http_{status}"), message))
}

fn base(name: &str) -> String {
    format!("/collections/{}", encode(name))
}

pub(super) fn collections(client: &Client, timeout: Duration) -> Result<Vec<CatalogNode>> {
    let result = check(client.send("GET", "/collections", None, timeout)?)?;
    let mut names: Vec<String> = result["collections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["name"].as_str().map(str::to_string))
        .collect();
    names.sort();
    Ok(names.into_iter().map(|n| collection(n, String::new())).collect())
}

/// `[3] Cosine` for a vector's size and distance.
fn shape(params: &Json) -> String {
    format!(
        "[{}] {}",
        params["size"].as_u64().unwrap_or(0),
        params["distance"].as_str().unwrap_or("")
    )
}

pub(super) fn fields(client: &Client, name: &str, timeout: Duration) -> Result<Vec<CatalogNode>> {
    let info = check(client.send("GET", &base(name), None, timeout)?)?;
    let column = |name: &str, detail: String| CatalogNode {
        name: name.into(),
        kind: NodeKind::Column,
        detail,
        has_children: false,
    };
    let mut nodes = vec![column("id", "point id".into())];
    let vectors = &info["config"]["params"]["vectors"];
    if vectors.get("size").is_some() {
        nodes.push(column("vector", format!("vector{}", shape(vectors))));
    } else if let Some(named) = vectors.as_object() {
        let shapes: Vec<String> = named.iter().map(|(n, p)| format!("{n}{}", shape(p))).collect();
        nodes.push(column("vector", format!("named vectors: {}", shapes.join(", "))));
    }
    let sample = json!({"limit": SAMPLE, "with_payload": true, "with_vector": false});
    let result = check(client.send("POST", &format!("{}/points/scroll", base(name)), Some(&sample), timeout)?)?;
    let payloads: Vec<Json> = result["points"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| p["payload"].clone())
        .collect();
    nodes.extend(sampled_fields(&payloads).into_iter().map(|mut node| {
        node.name = field_name(&node.name);
        node
    }));
    Ok(nodes)
}

pub(super) fn read(client: &Client, name: &str, query: &VectorQuery, cap: usize, timeout: Duration) -> Result<Records> {
    no_filter_with_ids(query)?;
    let limit = wanted(query, cap);
    let with_payload = query.fields.as_ref().map_or(json!(true), |f| json!(f));
    let points: Vec<Json> = match &query.search {
        Search::Scan => {
            let mut points = Vec::new();
            let mut offset = Json::Null;
            while points.len() < limit {
                let mut body = json!({
                    "limit": (limit - points.len()).min(PAGE),
                    "with_payload": with_payload,
                    "with_vector": query.include_vectors,
                });
                if let Some(filter) = &query.filter {
                    body["filter"] = filter.clone();
                }
                if !offset.is_null() {
                    body["offset"] = offset;
                }
                let path = format!("{}/points/scroll", base(name));
                let result = check(client.send("POST", &path, Some(&body), timeout)?)?;
                points.extend(result["points"].as_array().cloned().unwrap_or_default());
                offset = result["next_page_offset"].clone();
                if offset.is_null() {
                    break;
                }
            }
            points
        }
        Search::Nearest(vector) => {
            let mut body = json!({
                "query": vector,
                "limit": limit,
                "with_payload": with_payload,
                "with_vector": query.include_vectors,
            });
            if let Some(filter) = &query.filter {
                body["filter"] = filter.clone();
            }
            if let Some(using) = &query.using {
                body["using"] = json!(using);
            }
            // Qdrant stops the search itself at gridpnt's deadline.
            let path = format!("{}/points/query?timeout={}", base(name), timeout.as_secs().max(1));
            let result = check(client.send("POST", &path, Some(&body), timeout)?)?;
            result["points"].as_array().cloned().unwrap_or_default()
        }
        Search::Ids(ids) => {
            // Ask for no more records than the cap allows.
            let ids = &ids[..ids.len().min(limit)];
            let body = json!({"ids": ids, "with_payload": with_payload, "with_vector": query.include_vectors});
            let result = check(client.send("POST", &format!("{}/points", base(name)), Some(&body), timeout)?)?;
            result.as_array().cloned().unwrap_or_default()
        }
    };
    let mut records = Records::default();
    for point in points.into_iter().take(limit) {
        let mut keys = vec![("id".to_string(), point["id"].clone())];
        if let Some(score) = point.get("score") {
            keys.push(("score".into(), score.clone()));
        }
        for (key, value) in point["payload"].as_object().into_iter().flatten() {
            keys.push((field_name(key), value.clone()));
        }
        if let Some(vector) = point.get("vector") {
            keys.push(("vector".into(), vector_cell(vector)));
        }
        records.push(keys);
    }
    Ok(records)
}
