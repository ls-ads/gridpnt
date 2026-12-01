//! Weaviate over REST and GraphQL (port 8080). (DB-037)
//!
//! The catalog is `/v1/schema`: classes and their properties. Every read is
//! a GraphQL `Get` that names the class's properties and
//! `_additional { id distance vector }`: `nearVector` for a search, `where`
//! for a filter (the query's JSON written as a GraphQL input object, with
//! every key checked as a name and `operator` as an enum value), and ids as
//! an `id` ContainsAny filter. `namespace` names a tenant. Errors start with
//! `[Weaviate graphql]` or `[Weaviate http_<status>]`.

use std::time::Duration;

use serde_json::{Value as Json, json};

use super::{
    Client, Records, collection, encode, failure, field_name, full_at_ceiling, no_filter_with_ids, vector_cell, wanted,
};
use crate::backend::{CatalogNode, NodeKind, Result};
use crate::guard::vector::{Search, VectorQuery};

/// Weaviate's default `QUERY_MAXIMUM_RESULTS`.
const MAX_RESULTS: usize = 10_000;

fn check((status, reply): (u16, Json)) -> Result<Json> {
    if (200..300).contains(&status) {
        if let Some(message) = reply["errors"][0]["message"].as_str() {
            return Err(failure("Weaviate", "graphql", message));
        }
        return Ok(reply);
    }
    let message = reply["error"][0]["message"]
        .as_str()
        .or_else(|| reply["message"].as_str())
        .or_else(|| reply.as_str())
        .unwrap_or("");
    Err(failure("Weaviate", &format!("http_{status}"), message))
}

/// A GraphQL name: letters, digits and `_`, not starting with a digit.
fn name(text: &str) -> Result<&str> {
    let mut chars = text.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if valid {
        Ok(text)
    } else {
        Err(format!("`{text}` is not a Weaviate name"))
    }
}

/// A GraphQL input value written from JSON: object keys as names, the value
/// of `operator` as an enum, and strings, numbers, booleans and null as the
/// literals they already are in JSON.
fn input(value: &Json, key: Option<&str>) -> Result<String> {
    Ok(match value {
        Json::Object(fields) => {
            let parts = fields
                .iter()
                .map(|(k, v)| Ok(format!("{}: {}", name(k)?, input(v, Some(k))?)))
                .collect::<Result<Vec<String>>>()?;
            format!("{{{}}}", parts.join(", "))
        }
        Json::Array(items) => {
            let parts = items.iter().map(|v| input(v, None)).collect::<Result<Vec<String>>>()?;
            format!("[{}]", parts.join(", "))
        }
        Json::String(s) if key == Some("operator") => name(s)?.to_string(),
        other => other.to_string(),
    })
}

pub(super) fn collections(client: &Client, timeout: Duration) -> Result<Vec<CatalogNode>> {
    let schema = check(client.send("GET", "/v1/schema", None, timeout)?)?;
    let mut names: Vec<String> = schema["classes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["class"].as_str().map(str::to_string))
        .collect();
    names.sort();
    Ok(names.into_iter().map(|n| collection(n, String::new())).collect())
}

/// A class's property names and data types.
fn properties(client: &Client, class: &str, timeout: Duration) -> Result<Vec<(String, String)>> {
    let schema = check(client.send("GET", &format!("/v1/schema/{}", encode(class)), None, timeout)?)?;
    Ok(schema["properties"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let types: Vec<&str> = p["dataType"].as_array()?.iter().filter_map(Json::as_str).collect();
            Some((p["name"].as_str()?.to_string(), types.join(" | ")))
        })
        .collect())
}

pub(super) fn fields(client: &Client, class: &str, timeout: Duration) -> Result<Vec<CatalogNode>> {
    let column = |name: String, detail: String| CatalogNode {
        name,
        kind: NodeKind::Column,
        detail,
        has_children: false,
    };
    let mut nodes = vec![
        column("id".into(), "uuid".into()),
        column("vector".into(), "vector".into()),
    ];
    for (property, types) in properties(client, class, timeout)? {
        nodes.push(column(field_name(&property), types));
    }
    Ok(nodes)
}

pub(super) fn read(
    client: &Client,
    class: &str,
    query: &VectorQuery,
    cap: usize,
    timeout: Duration,
) -> Result<Records> {
    no_filter_with_ids(query)?;
    let want = wanted(query, cap);
    let limit = want.min(MAX_RESULTS);
    let class = name(class)?;
    let selected: Vec<String> = match &query.fields {
        Some(fields) => fields.clone(),
        None => properties(client, class, timeout)?
            .into_iter()
            .map(|(n, _)| n)
            .collect(),
    };
    for field in &selected {
        name(field)?;
    }
    let mut args = vec![format!("limit: {limit}")];
    if let Some(tenant) = &query.namespace {
        args.push(format!("tenant: {}", Json::from(tenant.as_str())));
    }
    let nearest = matches!(query.search, Search::Nearest(_));
    match &query.search {
        Search::Nearest(vector) => {
            let targets = match &query.using {
                Some(target) => format!(", targetVectors: [{}]", Json::from(target.as_str())),
                None => String::new(),
            };
            args.push(format!(
                "nearVector: {{vector: {}{targets}}}",
                Json::from(vector.clone())
            ));
        }
        Search::Ids(ids) => {
            let ids: Vec<String> = ids
                .iter()
                .map(|id| id.as_str().map_or(id.to_string(), str::to_string))
                .collect();
            args.push(format!(
                "where: {{path: [\"id\"], operator: ContainsAny, valueText: {}}}",
                Json::from(ids)
            ));
        }
        Search::Scan => {}
    }
    match &query.filter {
        Some(filter @ Json::Object(_)) => args.push(format!("where: {}", input(filter, None)?)),
        Some(_) => return Err("a Weaviate filter is a `where` object".into()),
        None => {}
    }
    let mut additional = vec!["id"];
    if nearest {
        additional.push("distance");
    }
    if query.include_vectors {
        additional.push("vector");
    }
    let graphql = format!(
        "{{ Get {{ {class}({}) {{ {} _additional {{ {} }} }} }} }}",
        args.join(", "),
        selected.join(" "),
        additional.join(" ")
    );
    let reply = check(client.send("POST", "/v1/graphql", Some(&json!({ "query": graphql })), timeout)?)?;
    let mut records = Records::default();
    for object in reply["data"]["Get"][class].as_array().into_iter().flatten().take(limit) {
        let extra = &object["_additional"];
        let mut keys = vec![("id".to_string(), extra["id"].clone())];
        if nearest {
            keys.push(("distance".into(), extra["distance"].clone()));
        }
        for field in &selected {
            keys.push((field_name(field), object[field.as_str()].clone()));
        }
        if query.include_vectors {
            keys.push(("vector".into(), vector_cell(&extra["vector"])));
        }
        records.push(keys);
    }
    // Weaviate gives no more than its maximum to any one query.
    records.cut = full_at_ceiling(want, MAX_RESULTS, records.rows.len());
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_become_graphql_input_with_checked_names() {
        let filter = json!({"path": ["year"], "operator": "GreaterThan", "valueInt": 1900});
        assert_eq!(
            input(&filter, None).unwrap(),
            "{operator: GreaterThan, path: [\"year\"], valueInt: 1900}"
        );
        let nested =
            json!({"operator": "And", "operands": [{"path": ["a\"b"], "operator": "Equal", "valueText": "x\" }"}]});
        assert!(input(&nested, None).unwrap().contains("valueText: \"x\\\" }\""));
        assert!(input(&json!({"operator": "Equal) { x"}), None).is_err());
        assert!(input(&json!({"bad key": 1}), None).is_err());
        assert!(name("Article").is_ok() && name("1x").is_err() && name("a-b").is_err());
    }
}
