//! CouchDB: a Mango find is `POST /<db>/_find`, which only reads. The find
//! asks for at most one document past the cap (CouchDB's default is 25).
//! Errors start with `[CouchDB <error>]` (not_found, bad_request ...) for
//! privacy mode.

use std::time::Duration;

use serde_json::{Value as Json, json};

use super::{Client, SAMPLE, json as parse};
use crate::backend::json_stream::Shape;
use crate::backend::{CatalogNode, NodeKind, Result, ResultSet, documents};
use crate::guard::mango;

fn encode(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn call(client: &Client, method: &str, path: &str, body: Option<Json>, timeout: Duration) -> Result<Json> {
    let (status, bytes) = client.request(
        method,
        path,
        &[("Content-Type", "application/json")],
        body.map(|b| b.to_string()),
        timeout,
    )?;
    let reply = parse("CouchDB", &bytes).unwrap_or(Json::Null);
    if !(200..300).contains(&status) {
        return Err(failure(status, &reply));
    }
    Ok(reply)
}

/// `[CouchDB <error>] reason` for a refused request.
fn failure(status: u16, reply: &Json) -> String {
    // CouchDB's `error` is a fixed token such as not_found or bad_request.
    let code = reply["error"]
        .as_str()
        .filter(|c| !c.is_empty() && c.len() <= 40 && c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
        .map_or_else(|| format!("http_{status}"), str::to_string);
    let reason = reply["reason"].as_str().unwrap_or("the request failed");
    format!("[CouchDB {code}] {reason}")
}

/// Run one Mango find (already checked) and read at most `cap` documents.
pub(super) fn query(client: &Client, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
    let find = mango::parse(text)?;
    let database = find
        .database
        .or_else(|| client.creds.database.clone())
        .ok_or("say which database to search: add \"database\" to the query or `database = ...` to the connection")?;
    let mut body = find.body;
    let wanted = cap.saturating_add(1);
    let limit = body["limit"].as_u64().map_or(wanted, |l| (l as usize).min(wanted));
    body["limit"] = json!(limit);
    let path = format!("/{}/_find", encode(&database));
    let headers = [("Content-Type", "application/json")];
    let (status, reply) = client.stream(&path, &headers, body.to_string(), Shape::Field("docs"), cap, timeout)?;
    if !(200..300).contains(&status) {
        return Err(failure(status, &Json::Object(reply.other)));
    }
    let docs = match reply.field {
        Json::Array(docs) => docs,
        _ => Vec::new(),
    };
    Ok(documents::table(&docs, &reply.columns, cap))
}

/// Databases at the top, then a database's fields from a sample. `pins`
/// stand in for the list when this user may not see it.
pub(super) fn children(
    client: &Client,
    path: &[String],
    pins: &[String],
    timeout: Duration,
) -> Result<Vec<CatalogNode>> {
    match path {
        [] => {
            let names: Vec<String> = match call(client, "GET", "/_all_dbs", None, timeout) {
                Ok(reply) => reply
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Json::as_str)
                    // `_users`, `_replicator` and `_global_changes` are CouchDB's own.
                    .filter(|name| !name.starts_with('_'))
                    .map(str::to_string)
                    .collect(),
                // CouchDB 3 lists databases only to server admins and answers
                // anyone else as it answers a wrong password. If the session
                // is good, the user sees the databases the connection names.
                Err(error)
                    if (error.starts_with("[CouchDB unauthorized]") || error.starts_with("[CouchDB forbidden]"))
                        && call(client, "GET", "/_session", None, timeout).is_ok() =>
                {
                    let mut names: Vec<String> = client.creds.database.iter().chain(pins).cloned().collect();
                    names.sort();
                    names.dedup();
                    if names.is_empty() {
                        return Err(format!(
                            "{error} Only server admins may list databases: set `database` or `pin` to the databases this user may read."
                        ));
                    }
                    names
                }
                Err(error) => return Err(error),
            };
            Ok(names
                .into_iter()
                .map(|name| CatalogNode {
                    name,
                    kind: NodeKind::Table,
                    detail: String::new(),
                    has_children: true,
                })
                .collect())
        }
        [database] => {
            let body = json!({ "selector": {}, "limit": SAMPLE });
            let reply = call(
                client,
                "POST",
                &format!("/{}/_find", encode(database)),
                Some(body),
                timeout,
            )?;
            let docs = reply["docs"].as_array().cloned().unwrap_or_default();
            Ok(documents::fields(&docs)
                .into_iter()
                .map(|(name, detail)| CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail,
                    has_children: false,
                })
                .collect())
        }
        _ => Ok(Vec::new()),
    }
}
