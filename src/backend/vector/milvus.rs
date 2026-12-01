//! Milvus, and Zilliz Cloud, over the REST API v2 (`/v2/vectordb`, port
//! 19530). (DB-037)
//!
//! Every call answers `{"code": 0, "data": ...}`, or another code with a
//! `message` (often still HTTP 200). The catalog is `collections/list` and
//! `collections/describe` (field types, the primary key, vector sizes). A
//! scan is `entities/query`, a search `entities/search` on the `using` field
//! or the first vector field, and ids `entities/get`; the filter is a Milvus
//! boolean expression such as `year > 1900`. Vector fields are returned only
//! when asked for. Errors start with `[Milvus <code>]` (or Zilliz).

use std::time::Duration;

use serde_json::{Value as Json, json};

use super::{
    Client, Records, collection, failure, field_name, full_at_ceiling, no_filter_with_ids, vector_cell, wanted,
};
use crate::backend::{CatalogNode, NodeKind, Result};
use crate::guard::vector::{Search, VectorQuery};

/// Milvus refuses a limit (with offset) past this.
const MAX_LIMIT: usize = 16_384;

fn check(client: &Client, (status, reply): (u16, Json)) -> Result<Json> {
    if (200..300).contains(&status) && reply["code"] == 0 {
        return Ok(reply["data"].clone());
    }
    let code = reply["code"]
        .as_i64()
        .map_or_else(|| format!("http_{status}"), |c| c.to_string());
    let message = reply["message"]
        .as_str()
        .or_else(|| reply.as_str())
        .unwrap_or("the request failed");
    Err(failure(client.engine(), &code, message))
}

/// A request body in the connection's database.
fn request(client: &Client, body: Json) -> Json {
    let mut body = body;
    if let Some(database) = &client.creds.database {
        body["dbName"] = json!(database);
    }
    body
}

fn post(client: &Client, path: &str, body: Json, timeout: Duration) -> Result<Json> {
    let body = request(client, body);
    check(
        client,
        client.send("POST", &format!("/v2/vectordb/{path}"), Some(&body), timeout)?,
    )
}

pub(super) fn collections(client: &Client, timeout: Duration) -> Result<Vec<CatalogNode>> {
    let list = post(client, "collections/list", json!({}), timeout)?;
    let mut names: Vec<String> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_str().map(str::to_string))
        .collect();
    names.sort();
    Ok(names.into_iter().map(|n| collection(n, String::new())).collect())
}

/// A collection's fields: name, type, whether it is the primary key, and a
/// vector's size.
struct Field {
    name: String,
    kind: String,
    primary: bool,
    dim: Option<String>,
}

impl Field {
    fn is_vector(&self) -> bool {
        self.kind.ends_with("Vector")
    }
}

fn describe(client: &Client, name: &str, timeout: Duration) -> Result<Vec<Field>> {
    let info = post(
        client,
        "collections/describe",
        json!({ "collectionName": name }),
        timeout,
    )?;
    Ok(info["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let dim = f["params"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|p| p["key"] == "dim")
                .and_then(|p| p["value"].as_str().map(str::to_string));
            Some(Field {
                name: f["name"].as_str()?.to_string(),
                kind: f["type"].as_str().unwrap_or("").to_string(),
                primary: f["primaryKey"] == true,
                dim,
            })
        })
        .collect())
}

pub(super) fn fields(client: &Client, name: &str, timeout: Duration) -> Result<Vec<CatalogNode>> {
    Ok(describe(client, name, timeout)?
        .into_iter()
        .map(|f| {
            let mut detail = f.kind.to_ascii_lowercase();
            if let Some(dim) = &f.dim {
                detail = format!("{detail}[{dim}]");
            }
            if f.primary {
                detail.push_str(" pk");
            }
            CatalogNode {
                name: f.name,
                kind: NodeKind::Column,
                detail,
                has_children: false,
            }
        })
        .collect())
}

pub(super) fn read(client: &Client, name: &str, query: &VectorQuery, cap: usize, timeout: Duration) -> Result<Records> {
    no_filter_with_ids(query)?;
    let want = wanted(query, cap);
    let limit = want.min(MAX_LIMIT);
    let schema = describe(client, name, timeout)?;
    let primary = schema.iter().find(|f| f.primary).map(|f| f.name.clone());
    let vectors: Vec<&str> = schema
        .iter()
        .filter(|f| f.is_vector())
        .map(|f| f.name.as_str())
        .collect();
    let mut output: Vec<String> = match &query.fields {
        Some(fields) => fields.clone(),
        None => schema
            .iter()
            .filter(|f| !f.is_vector())
            .map(|f| f.name.clone())
            .collect(),
    };
    if query.include_vectors {
        output.extend(vectors.iter().map(|v| v.to_string()));
    }
    let filter = match &query.filter {
        Some(Json::String(expression)) => Some(expression.clone()),
        Some(_) => return Err("a Milvus filter is an expression, such as \"year > 1900\"".into()),
        None => None,
    };
    let data = match &query.search {
        Search::Scan => {
            let body = json!({
                "collectionName": name,
                "filter": filter.unwrap_or_default(),
                "limit": limit,
                "outputFields": output,
            });
            post(client, "entities/query", body, timeout)?
        }
        Search::Ids(ids) => {
            // Ask for no more records than the cap allows.
            let ids = &ids[..ids.len().min(limit)];
            let body = json!({"collectionName": name, "id": ids, "outputFields": output});
            post(client, "entities/get", body, timeout)?
        }
        Search::Nearest(vector) => {
            let field = query
                .using
                .clone()
                .or_else(|| vectors.first().map(|v| v.to_string()))
                .ok_or("this collection has no vector field")?;
            let mut body = json!({
                "collectionName": name,
                "data": [vector],
                "annsField": field,
                "limit": limit,
                "outputFields": output,
            });
            if let Some(filter) = filter {
                body["filter"] = json!(filter);
            }
            post(client, "entities/search", body, timeout)?
        }
    };
    let mut records = Records::default();
    for entity in data.as_array().into_iter().flatten().take(limit) {
        let Some(fields) = entity.as_object() else { continue };
        let mut keys = Vec::new();
        if let Some(primary) = &primary
            && let Some(id) = fields.get(primary)
        {
            keys.push((primary.clone(), id.clone()));
        }
        if let Some(distance) = fields.get("distance") {
            keys.push(("distance".into(), distance.clone()));
        }
        for (key, value) in fields {
            if Some(key) == primary.as_ref() || key == "distance" {
                continue;
            }
            let value = if vectors.contains(&key.as_str()) {
                vector_cell(value)
            } else {
                value.clone()
            };
            keys.push((field_name(key), value));
        }
        records.push(keys);
    }
    // Milvus (and Zilliz) give no more than `MAX_LIMIT` to any one read.
    records.cut = full_at_ceiling(want, MAX_LIMIT, records.rows.len());
    Ok(records)
}
