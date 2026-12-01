//! Pinecone over its REST API. (DB-037)
//!
//! The control plane (`https://api.pinecone.io`, or Pinecone Local) lists
//! indexes, each with its own host, where reads go: `/query` for a search
//! (with the filter), `/vectors/fetch` for ids, and for a scan
//! `/vectors/list` (serverless indexes) followed by a fetch. The API key is
//! sent only to the control plane and to index hosts under `pinecone.io`
//! (or, for a local control plane, on this machine). `namespace` names a
//! namespace. Errors start with `[Pinecone <code>]`.

use std::time::Duration;

use serde_json::{Value as Json, json};

use super::{
    Client, Records, SAMPLE, collection, encode, failure, field_name, full_at_ceiling, no_filter_with_ids,
    sampled_fields, selected, vector_cell, wanted,
};
use crate::backend::{CatalogNode, NodeKind, Result, endpoint};
use crate::guard::vector::{Search, VectorQuery};

pub const API_VERSION: &str = "2025-04";
/// Ids listed, or fetched, per request.
const PAGE: usize = 100;
/// Pinecone's largest `topK`.
const MAX_TOP_K: usize = 10_000;

fn check((status, reply): (u16, Json)) -> Result<Json> {
    if (200..300).contains(&status) {
        return Ok(reply);
    }
    // The control plane says `{"error": {"code": "NOT_FOUND"}}`; index hosts
    // `{"code": 3}` (a gRPC status).
    let code = reply["error"]["code"]
        .as_str()
        .map(str::to_string)
        .or_else(|| reply["code"].as_i64().map(|c| c.to_string()))
        .filter(|c| !c.is_empty() && c.len() <= 40 && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .unwrap_or_else(|| format!("http_{status}"));
    let message = reply["error"]["message"]
        .as_str()
        .or_else(|| reply["message"].as_str())
        .or_else(|| reply.as_str())
        .unwrap_or("");
    Err(failure("Pinecone", &code, message))
}

pub(super) fn collections(client: &Client, timeout: Duration) -> Result<Vec<CatalogNode>> {
    let list = check(client.send("GET", "/indexes", None, timeout)?)?;
    let mut nodes: Vec<CatalogNode> = list["indexes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let detail = format!(
                "vector[{}] {}",
                i["dimension"].as_u64().unwrap_or(0),
                i["metric"].as_str().unwrap_or("")
            );
            Some(collection(i["name"].as_str()?.to_string(), detail))
        })
        .collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(nodes)
}

/// The base URL of an index's own host, which receives the API key: under
/// `pinecone.io`, or on this machine when the control plane is too.
fn index_url(client: &Client, name: &str, timeout: Duration) -> Result<(String, u64)> {
    let index = check(client.send("GET", &format!("/indexes/{}", encode(name)), None, timeout)?)?;
    let host = index["host"].as_str().ok_or("Pinecone gave no host for this index")?;
    let local = client.creds.base_url.starts_with("http://");
    Ok((index_base_url(host, local)?, index["dimension"].as_u64().unwrap_or(0)))
}

/// The base URL for an index host Pinecone reported: a plain host and port
/// under `pinecone.io`, or on this machine when the control plane is too.
/// `#`, `?` or `@` could send the request somewhere other than the name
/// checked, so only letters, digits, `.`, `-` and a port may name the host,
/// and a path (which Pinecone Local's stand-ins use) holds only plain
/// characters.
fn index_base_url(host: &str, local: bool) -> Result<String> {
    let rest = host.trim_start_matches("https://").trim_start_matches("http://");
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let plain_authority = !authority.is_empty()
        && authority
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'));
    let plain_path = path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'/'));
    if !(plain_authority && plain_path) {
        return Err("refusing to send the API key to an index host that is not a plain host name".into());
    }
    let domain = authority.split(':').next().unwrap_or("");
    let trusted = if local {
        endpoint::is_loopback(domain)
    } else {
        domain.ends_with(".pinecone.io")
    };
    if !trusted {
        return Err(format!("refusing to send the API key to index host `{domain}`"));
    }
    let scheme = if local { "http" } else { "https" };
    Ok(format!("{scheme}://{rest}"))
}

fn namespace_param(query: &VectorQuery) -> String {
    query
        .namespace
        .as_deref()
        .map_or(String::new(), |ns| format!("&namespace={}", encode(ns)))
}

/// Fetch these ids, in the order given.
fn fetch(client: &Client, url: &str, ids: &[String], namespace: &str, timeout: Duration) -> Result<Vec<Json>> {
    let mut found = Vec::new();
    for chunk in ids.chunks(PAGE) {
        let params: Vec<String> = chunk.iter().map(|id| format!("ids={}", encode(id))).collect();
        let path = format!("{url}/vectors/fetch?{}{namespace}", params.join("&"));
        let reply = check(client.send("GET", &path, None, timeout)?)?;
        found.extend(chunk.iter().filter_map(|id| reply["vectors"].get(id).cloned()));
    }
    Ok(found)
}

/// Up to `limit` ids, listed page by page (serverless indexes only).
fn list(client: &Client, url: &str, limit: usize, namespace: &str, timeout: Duration) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    let mut token: Option<String> = None;
    while ids.len() < limit {
        let page = (limit - ids.len()).min(PAGE);
        let next = token
            .as_deref()
            .map_or(String::new(), |t| format!("&paginationToken={}", encode(t)));
        let path = format!("{url}/vectors/list?limit={page}{namespace}{next}");
        let reply = check(client.send("GET", &path, None, timeout)?)?;
        ids.extend(
            reply["vectors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["id"].as_str().map(str::to_string)),
        );
        token = reply["pagination"]["next"].as_str().map(str::to_string);
        if token.is_none() {
            break;
        }
    }
    ids.truncate(limit);
    Ok(ids)
}

pub(super) fn fields(client: &Client, name: &str, timeout: Duration) -> Result<Vec<CatalogNode>> {
    let (url, dimension) = index_url(client, name, timeout)?;
    let column = |name: &str, detail: String| CatalogNode {
        name: name.into(),
        kind: NodeKind::Column,
        detail,
        has_children: false,
    };
    let mut nodes = vec![
        column("id", "string".into()),
        column("vector", format!("vector[{dimension}]")),
    ];
    // Pod-based indexes cannot list; their metadata fields stay unknown.
    if let Ok(ids) = list(client, &url, SAMPLE, "", timeout) {
        let vectors = fetch(client, &url, &ids, "", timeout)?;
        let metadata: Vec<Json> = vectors.iter().map(|v| v["metadata"].clone()).collect();
        nodes.extend(sampled_fields(&metadata).into_iter().map(|mut node| {
            node.name = field_name(&node.name);
            node
        }));
    }
    Ok(nodes)
}

pub(super) fn read(client: &Client, name: &str, query: &VectorQuery, cap: usize, timeout: Duration) -> Result<Records> {
    no_filter_with_ids(query)?;
    // Only a search stops at `topK`; ids are fetched, and a scan listed,
    // page by page, so they can go one past the cap.
    let limit = wanted(query, cap);
    let top_k = limit.min(MAX_TOP_K);
    let (url, _) = index_url(client, name, timeout)?;
    let namespace = namespace_param(query);
    let ids = |values: &[Json]| -> Vec<String> {
        values
            .iter()
            .map(|id| id.as_str().map_or(id.to_string(), str::to_string))
            .collect()
    };
    let vectors: Vec<Json> = match &query.search {
        Search::Nearest(vector) => {
            let mut body = json!({
                "vector": vector,
                "topK": top_k,
                "includeMetadata": true,
                "includeValues": query.include_vectors,
            });
            if let Some(ns) = &query.namespace {
                body["namespace"] = json!(ns);
            }
            match &query.filter {
                Some(filter @ Json::Object(_)) => body["filter"] = filter.clone(),
                Some(_) => return Err("a Pinecone filter is an object".into()),
                None => {}
            }
            let reply = check(client.send("POST", &format!("{url}/query"), Some(&body), timeout)?)?;
            reply["matches"].as_array().cloned().unwrap_or_default()
        }
        // Ask for no more records than the cap allows.
        Search::Ids(values) => fetch(
            client,
            &url,
            &ids(&values[..values.len().min(limit)]),
            &namespace,
            timeout,
        )?,
        Search::Scan => {
            if query.filter.is_some() {
                return Err("Pinecone filters apply to vector searches".into());
            }
            let listed = list(client, &url, limit, &namespace, timeout)?;
            fetch(client, &url, &listed, &namespace, timeout)?
        }
    };
    let mut records = Records::default();
    for vector in vectors.into_iter().take(limit) {
        let mut keys = vec![("id".to_string(), vector["id"].clone())];
        if let Some(score) = vector.get("score") {
            keys.push(("score".into(), score.clone()));
        }
        for (key, value) in vector["metadata"].as_object().into_iter().flatten() {
            if selected(query, key) {
                keys.push((field_name(key), value.clone()));
            }
        }
        if query.include_vectors {
            keys.push(("vector".into(), vector_cell(&vector["values"])));
        }
        records.push(keys);
    }
    if matches!(query.search, Search::Nearest(_)) {
        records.cut = full_at_ceiling(limit, MAX_TOP_K, records.rows.len());
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::index_base_url;

    #[test]
    fn the_key_goes_only_to_plain_pinecone_hosts() {
        assert_eq!(
            index_base_url("idx-1.svc.aped-1.pinecone.io", false).unwrap(),
            "https://idx-1.svc.aped-1.pinecone.io"
        );
        assert_eq!(index_base_url("localhost:5081", true).unwrap(), "http://localhost:5081");
        assert_eq!(
            index_base_url("127.0.0.1:5081/idx/people", true).unwrap(),
            "http://127.0.0.1:5081/idx/people"
        );
        for (host, local) in [
            ("evil.example#.pinecone.io", false),
            ("evil.example?.pinecone.io", false),
            ("user@idx.pinecone.io", false),
            ("evil.example/x.pinecone.io", false),
            ("idx.pinecone.io/a#b", false),
            ("evil.example", false),
            ("idx.pinecone.io.evil.example", false),
            ("evil.example:5081", true),
            ("idx.pinecone.io", true),
        ] {
            assert!(index_base_url(host, local).is_err(), "{host}");
        }
    }
}
