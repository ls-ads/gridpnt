//! Chroma over its v2 API (port 8000), in a tenant and database
//! (`default_tenant` and `default_database` unless the connection says
//! otherwise). (DB-037)
//!
//! A collection is named in queries and found by name; reads use its id.
//! A scan or a fetch by id is `/get`, a search `/query`; both answer column
//! by column (`ids`, `documents`, `metadatas`, `embeddings`, `distances`),
//! turned here into one row per record. The filter is Chroma's `where`.
//! Errors start with `[Chroma <error>]`, such as InvalidArgumentError.

use std::time::Duration;

use serde_json::{Value as Json, json};

use super::{
    Client, Records, SAMPLE, collection, encode, failure, field_name, no_filter_with_ids, sampled_fields, selected,
    vector_cell, wanted,
};
use crate::backend::{CatalogNode, NodeKind, Result};
use crate::guard::vector::{Search, VectorQuery};

fn check((status, reply): (u16, Json)) -> Result<Json> {
    if (200..300).contains(&status) {
        return Ok(reply);
    }
    let code = reply["error"]
        .as_str()
        .filter(|c| !c.is_empty() && c.len() <= 60 && c.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map_or_else(|| format!("http_{status}"), str::to_string);
    let message = reply["message"]
        .as_str()
        .or_else(|| reply.as_str())
        .unwrap_or("the request failed");
    Err(failure("Chroma", &code, message))
}

fn base(client: &Client) -> String {
    let creds = &client.creds;
    let tenant = creds.tenant.as_deref().unwrap_or("default_tenant");
    let database = creds.database.as_deref().unwrap_or("default_database");
    format!("/api/v2/tenants/{}/databases/{}", encode(tenant), encode(database))
}

pub(super) fn collections(client: &Client, timeout: Duration) -> Result<Vec<CatalogNode>> {
    let list = check(client.send("GET", &format!("{}/collections", base(client)), None, timeout)?)?;
    let mut nodes: Vec<CatalogNode> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let detail = c["dimension"]
                .as_u64()
                .map_or(String::new(), |d| format!("vector[{d}]"));
            Some(collection(c["name"].as_str()?.to_string(), detail))
        })
        .collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(nodes)
}

/// A collection's id, which reads need, found by its name.
fn id_of(client: &Client, name: &str, timeout: Duration) -> Result<String> {
    let path = format!("{}/collections/{}", base(client), encode(name));
    let found = check(client.send("GET", &path, None, timeout)?)?;
    found["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
        .map(str::to_string)
        .ok_or_else(|| failure("Chroma", "bad_reply", "the collection has no id"))
}

pub(super) fn fields(client: &Client, name: &str, timeout: Duration) -> Result<Vec<CatalogNode>> {
    let id = id_of(client, name, timeout)?;
    let column = |name: &str, detail: &str| CatalogNode {
        name: name.into(),
        kind: NodeKind::Column,
        detail: detail.into(),
        has_children: false,
    };
    let mut nodes = vec![
        column("id", "string"),
        column("document", "string"),
        column("vector", "embedding"),
    ];
    let sample = json!({"limit": SAMPLE, "include": ["metadatas"]});
    let path = format!("{}/collections/{id}/get", base(client));
    let reply = check(client.send("POST", &path, Some(&sample), timeout)?)?;
    let metadatas = reply["metadatas"].as_array().cloned().unwrap_or_default();
    nodes.extend(sampled_fields(&metadatas).into_iter().map(|mut node| {
        node.name = metadata_name(&node.name);
        node
    }));
    Ok(nodes)
}

/// A metadata field's column: renamed when it would hide a record's own
/// columns, which in Chroma include its `document` text.
fn metadata_name(key: &str) -> String {
    if key == "document" {
        "payload.document".into()
    } else {
        field_name(key)
    }
}

pub(super) fn read(client: &Client, name: &str, query: &VectorQuery, cap: usize, timeout: Duration) -> Result<Records> {
    no_filter_with_ids(query)?;
    let limit = wanted(query, cap);
    let id = id_of(client, name, timeout)?;
    let mut include = vec!["metadatas", "documents"];
    if query.include_vectors {
        include.push("embeddings");
    }
    let (path, mut body, nested) = match &query.search {
        Search::Scan => ("get", json!({"limit": limit, "offset": 0}), false),
        Search::Ids(ids) => {
            // Chroma's ids are strings; ask for no more than the cap allows.
            let ids: Vec<String> = ids
                .iter()
                .take(limit)
                .map(|id| id.as_str().map_or(id.to_string(), str::to_string))
                .collect();
            ("get", json!({ "ids": ids }), false)
        }
        Search::Nearest(vector) => {
            include.push("distances");
            ("query", json!({"query_embeddings": [vector], "n_results": limit}), true)
        }
    };
    body["include"] = json!(include);
    match &query.filter {
        Some(filter @ Json::Object(_)) => body["where"] = filter.clone(),
        Some(_) => return Err("a Chroma filter is a `where` object".into()),
        None => {}
    }
    let path = format!("{}/collections/{id}/{path}", base(client));
    let reply = check(client.send("POST", &path, Some(&body), timeout)?)?;
    // A search answers one list per query vector; there is one.
    let column = |key: &str| -> Vec<Json> {
        let values = if nested { &reply[key][0] } else { &reply[key] };
        values.as_array().cloned().unwrap_or_default()
    };
    let (ids, documents, metadatas) = (column("ids"), column("documents"), column("metadatas"));
    let (distances, embeddings) = (column("distances"), column("embeddings"));
    let mut records = Records::default();
    for (i, id) in ids.into_iter().enumerate().take(limit) {
        let mut keys = vec![("id".to_string(), id)];
        if nested {
            keys.push(("distance".into(), distances.get(i).cloned().unwrap_or(Json::Null)));
        }
        if selected(query, "document") {
            keys.push(("document".into(), documents.get(i).cloned().unwrap_or(Json::Null)));
        }
        for (key, value) in metadatas.get(i).and_then(Json::as_object).into_iter().flatten() {
            if selected(query, key) {
                keys.push((metadata_name(key), value.clone()));
            }
        }
        if query.include_vectors {
            keys.push(("vector".into(), vector_cell(embeddings.get(i).unwrap_or(&Json::Null))));
        }
        records.push(keys);
    }
    Ok(records)
}
