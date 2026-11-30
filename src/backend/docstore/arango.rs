//! ArangoDB: AQL through cursors. `POST /_db/<db>/_api/cursor` answers the
//! first batch (`result`, `hasMore`, `id`); later batches come from `POST
//! /_api/cursor/<id>`, and a cursor left open is deleted. Each query carries
//! `maxRuntime` (the server kills it then) and a tag in a comment, which
//! cancel finds in `/_api/query/current` and kills. Errors start with
//! `[ArangoDB <errorNum>]` for privacy mode.

use std::time::Duration;

use serde_json::{Value as Json, json};

use super::{Client, SAMPLE, json as parse};
use crate::backend::enterprise::Operation;
use crate::backend::enterprise::http::Job;
use crate::backend::json_stream::{self, Shape};
use crate::backend::{CatalogNode, NodeKind, Result, ResultSet, documents, endpoint};

const BATCH: usize = 1000;
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

fn database(client: &Client) -> String {
    encode(client.creds.database.as_deref().unwrap_or("_system"))
}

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

/// `[ArangoDB <errorNum>] message`, or `http_<status>` for a failed login
/// (ArangoDB sends errorNum 11 for both 401 and 403) or a reply without one.
fn error(status: u16, reply: &Json) -> String {
    let code = match reply["errorNum"].as_i64() {
        Some(n) if status != 401 => n.to_string(),
        _ => format!("http_{status}"),
    };
    let message = reply["errorMessage"].as_str().unwrap_or("the request failed");
    format!("[ArangoDB {code}] {message}")
}

fn call(client: &Client, method: &str, path: &str, body: Option<Json>, timeout: Duration) -> Result<Json> {
    let (status, bytes) = client.request(
        method,
        path,
        &[("Content-Type", "application/json")],
        body.map(|b| b.to_string()),
        timeout,
    )?;
    let reply = parse("ArangoDB", &bytes).unwrap_or(Json::Null);
    if !(200..300).contains(&status) || reply["error"] == true {
        return Err(error(status, &reply));
    }
    Ok(reply)
}

/// One cursor batch: its documents (and their keys' order) and the rest of
/// the reply (`hasMore`, `id`, or an error).
fn batch(client: &Client, path: &str, body: Option<Json>, timeout: Duration) -> Result<json_stream::Reply> {
    let body = body.map_or_else(String::new, |b| b.to_string());
    let headers = [("Content-Type", "application/json")];
    let (status, reply) = client.stream(path, &headers, body, Shape::Field("result"), usize::MAX - 1, timeout)?;
    if !(200..300).contains(&status) || reply.other.get("error") == Some(&Json::Bool(true)) {
        return Err(error(status, &Json::Object(reply.other)));
    }
    Ok(reply)
}

/// Run `text` (already checked) and read at most `cap` rows.
pub(super) fn query(client: &Client, text: &str, cap: usize, op: &Operation, job: &Job) -> Result<ResultSet> {
    let (docs, order) = fetch(client, text, Json::Null, cap, op, job)?;
    Ok(documents::table(&docs, &order, cap))
}

/// Run `text` with `binds` and read batches until there is one document past
/// `cap` or no more; also the documents' keys in the order ArangoDB sent them.
fn fetch(
    client: &Client,
    text: &str,
    binds: Json,
    cap: usize,
    op: &Operation,
    job: &Job,
) -> Result<(Vec<Json>, Vec<String>)> {
    let db = database(client);
    let tag = endpoint::tag();
    let (stopper, stop_tag) = (client.clone(), tag.clone());
    // Cancel and timeout kill the query on the server as well.
    job.track(move || kill(&stopper, &stop_tag))?;
    let seconds = op.remaining()?.as_secs_f64().max(1.0);
    let mut body = json!({
        // A comment carries the tag; it cannot change what the query does.
        "query": format!("/* gridpnt:{tag} */ {text}"),
        "batchSize": cap.saturating_add(1).clamp(1, BATCH),
        "ttl": 60,
        "options": { "maxRuntime": seconds },
    });
    if !binds.is_null() {
        body["bindVars"] = binds;
    }
    let result = (|| {
        let mut reply = batch(client, &format!("/_db/{db}/_api/cursor"), Some(body), op.remaining()?)?;
        let mut docs: Vec<Json> = Vec::new();
        let mut order: Vec<String> = Vec::new();
        loop {
            if let Json::Array(rows) = reply.field {
                docs.extend(rows);
            }
            for key in reply.columns {
                if !order.contains(&key) {
                    order.push(key);
                }
            }
            let more = reply.other.get("hasMore") == Some(&Json::Bool(true));
            let id = reply.other.get("id").and_then(Json::as_str).map(str::to_string);
            if docs.len() > cap || !more {
                if let (true, Some(id)) = (more, id) {
                    let _ = call(
                        client,
                        "DELETE",
                        &format!("/_db/{db}/_api/cursor/{id}"),
                        None,
                        STOP_TIMEOUT,
                    );
                }
                break;
            }
            let id = id.ok_or("[ArangoDB bad_reply] a cursor with more rows has no id")?;
            reply = batch(client, &format!("/_db/{db}/_api/cursor/{id}"), None, op.remaining()?)?;
        }
        Ok((docs, order))
    })();
    job.finished(op, &result);
    result
}

/// Kill the running query tagged `tag`. Best effort.
fn kill(client: &Client, tag: &str) {
    let db = database(client);
    let Ok(current) = call(
        client,
        "GET",
        &format!("/_db/{db}/_api/query/current"),
        None,
        STOP_TIMEOUT,
    ) else {
        return;
    };
    for running in current.as_array().into_iter().flatten() {
        let tagged = running["query"]
            .as_str()
            .is_some_and(|q| q.contains(&format!("gridpnt:{tag}")));
        if let (true, Some(id)) = (tagged, running["id"].as_str()) {
            let _ = call(
                client,
                "DELETE",
                &format!("/_db/{db}/_api/query/{}", encode(id)),
                None,
                STOP_TIMEOUT,
            );
        }
    }
}

pub(super) fn children(client: &Client, path: &[String], op: &Operation, job: &Job) -> Result<Vec<CatalogNode>> {
    match path {
        [] => {
            let db = database(client);
            let reply = call(
                client,
                "GET",
                &format!("/_db/{db}/_api/collection?excludeSystem=true"),
                None,
                op.remaining()?,
            )?;
            let mut nodes: Vec<CatalogNode> = reply["result"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    Some(CatalogNode {
                        name: c["name"].as_str()?.to_string(),
                        kind: NodeKind::Table,
                        detail: if c["type"] == 3 { "edge" } else { "document" }.into(),
                        has_children: true,
                    })
                })
                .collect();
            nodes.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(nodes)
        }
        [collection] => {
            // The name travels as a bind parameter, never in the query text.
            let sample = format!("FOR d IN @@c LIMIT {SAMPLE} RETURN d");
            let (docs, _) = fetch(client, &sample, json!({ "@c": collection }), SAMPLE, op, job)?;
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
