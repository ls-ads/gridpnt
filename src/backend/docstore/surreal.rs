//! SurrealDB: `POST /sql` with the namespace and database in headers. A reply
//! is one result per statement, `{"status": "OK" | "ERR", "result", "kind"}`;
//! errors start with `[SurrealDB <kind>]` (NotFound, Validation, TimedOut ...
//! or PARSE, AUTH) for privacy mode. A SELECT carries a `TIMEOUT` clause for
//! the time gridpnt will wait, so the server stops it then too.

use std::time::Duration;

use serde_json::Value as Json;

use super::{Client, MAX_BODY_BYTES, SAMPLE, json};
use crate::backend::json_stream::{self, Shape};
use crate::backend::{CatalogNode, NodeKind, Result, ResultSet, documents};
use crate::config::SurrealAuthLevel;
use crate::guard::surrealql;

/// Run one SurrealQL statement and return its result, a list of at most
/// `cap + 1` rows when it is a list.
fn statement(client: &Client, text: &str, cap: usize, timeout: Duration) -> Result<Json> {
    let creds = &client.creds;
    let namespace = creds.namespace.as_deref().unwrap_or("");
    let database = creds.database.as_deref().unwrap_or("");
    // SurrealDB 2 and later read `surreal-ns`; version 1 read `NS`.
    let mut headers = vec![
        ("surreal-ns", namespace),
        ("surreal-db", database),
        ("NS", namespace),
        ("DB", database),
        ("Content-Type", "text/plain"),
    ];
    // A password login names where its user is defined; a token carries it.
    let password = creds.authorization.as_deref().is_some_and(|a| a.starts_with("Basic "));
    if password && creds.auth_level != SurrealAuthLevel::Root {
        headers.push(("surreal-auth-ns", namespace));
    }
    if password && creds.auth_level == SurrealAuthLevel::Database {
        headers.push(("surreal-auth-db", database));
    }
    let mut response = client.send("POST", "/sql", &headers, Some(text.to_string()), timeout)?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        // A failed request answers one small object or a line of text.
        let bytes = response
            .body_mut()
            .with_config()
            .limit(64 * 1024)
            .read_to_vec()
            .unwrap_or_default();
        return Err(failure(status, &bytes));
    }
    let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
    let reply = json_stream::read("SurrealDB", reader, Shape::FirstField("result"), cap)?;
    if reply.other.get("status").and_then(Json::as_str) == Some("ERR") {
        fn name(value: &Json) -> Option<&str> {
            value
                .as_str()
                .filter(|k| !k.is_empty() && k.len() <= 40 && k.bytes().all(|b| b.is_ascii_alphanumeric()))
        }
        // A `Query` error says what happened to the query in its details.
        let details = reply.other.get("details").map(|d| &d["kind"]);
        let kind = match reply.other.get("kind").and_then(name) {
            Some("Query") => details.and_then(name).unwrap_or("Query"),
            kind => kind.unwrap_or("ERR"),
        };
        if kind == "TimedOut" {
            // Its TIMEOUT clause fired: gridpnt's own time ran out.
            return Err("request timed out".into());
        }
        let message = reply.field.as_str().unwrap_or("the statement failed");
        return Err(format!("[SurrealDB {kind}] {message}"));
    }
    Ok(reply.field)
}

/// The error for a request SurrealDB refused with HTTP `status`.
fn failure(status: u16, bytes: &[u8]) -> String {
    if status == 401 || status == 403 {
        return format!("[SurrealDB AUTH] {}", String::from_utf8_lossy(bytes).trim());
    }
    let reply = json("SurrealDB", bytes).unwrap_or(Json::Null);
    let information = reply["information"].as_str().unwrap_or("");
    let kind = if information.starts_with("Parse error") {
        "PARSE".to_string()
    } else {
        format!("http_{status}")
    };
    let message = if information.is_empty() {
        String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
            .trim()
            .to_string()
    } else {
        information.lines().next().unwrap_or(information).to_string()
    };
    format!("[SurrealDB {kind}] {message}")
}

/// `text` with a TIMEOUT clause for `timeout`, where it can have one.
fn with_timeout(text: &str, timeout: Duration) -> String {
    match surrealql::timeout_position(text) {
        Some(at) => format!(
            "{} TIMEOUT {}ms {}",
            text[..at].trim_end(),
            timeout.as_millis().max(1),
            &text[at..]
        )
        .trim_end()
        .to_string(),
        None => text.to_string(),
    }
}

pub(super) fn query(client: &Client, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
    let bounded = with_timeout(text, timeout);
    let result = match statement(client, &bounded, cap, timeout) {
        // A parse error means nothing ran. Send the text as written, so the
        // error names the user's own mistake rather than the clause gridpnt
        // added; if the clause alone was wrong, the query then runs bounded
        // by gridpnt's own deadline.
        Err(error) if bounded != text && error.starts_with("[SurrealDB PARSE]") => {
            statement(client, text, cap, timeout)?
        }
        other => other?,
    };
    Ok(match result {
        // SurrealDB sends an object's fields in name order, so there is no
        // order to keep.
        Json::Array(docs) => documents::table(&docs, &[], cap),
        Json::Null => ResultSet::default(),
        // INFO FOR ... answers one object.
        other => documents::table(&[other], &[], cap),
    })
}

pub(super) fn children(client: &Client, path: &[String], timeout: Duration) -> Result<Vec<CatalogNode>> {
    match path {
        [] => {
            let info = statement(client, "INFO FOR DB", usize::MAX - 1, timeout)?;
            // `tables` since SurrealDB 2; `tb` before.
            let tables = info
                .get("tables")
                .or_else(|| info.get("tb"))
                .cloned()
                .unwrap_or_default();
            let mut nodes: Vec<CatalogNode> = tables
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, define)| {
                    let define = define.as_str().unwrap_or("").to_ascii_uppercase();
                    let detail = if define.contains("SCHEMAFULL") {
                        "schemafull"
                    } else {
                        "schemaless"
                    };
                    CatalogNode {
                        name: name.clone(),
                        kind: NodeKind::Table,
                        detail: detail.into(),
                        has_children: true,
                    }
                })
                .collect();
            nodes.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(nodes)
        }
        [table] => {
            let quoted = format!("`{}`", table.replace('\\', "\\\\").replace('`', "\\`"));
            let info = statement(client, &format!("INFO FOR TABLE {quoted}"), usize::MAX - 1, timeout)?;
            let fields = info
                .get("fields")
                .or_else(|| info.get("fd"))
                .cloned()
                .unwrap_or_default();
            let mut nodes: Vec<CatalogNode> = fields
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, define)| CatalogNode {
                    name: name.clone(),
                    kind: NodeKind::Column,
                    detail: field_type(define.as_str().unwrap_or("")),
                    has_children: false,
                })
                .collect();
            if nodes.is_empty() {
                // A schemaless table: learn its fields from a sample.
                let sample = statement(
                    client,
                    &format!("SELECT * FROM {quoted} LIMIT {SAMPLE}"),
                    SAMPLE,
                    timeout,
                )?;
                let docs = sample.as_array().cloned().unwrap_or_default();
                nodes = documents::fields(&docs)
                    .into_iter()
                    .map(|(name, detail)| CatalogNode {
                        name,
                        kind: NodeKind::Column,
                        detail,
                        has_children: false,
                    })
                    .collect();
            } else {
                nodes.insert(
                    0,
                    CatalogNode {
                        name: "id".into(),
                        kind: NodeKind::Column,
                        detail: "record".into(),
                        has_children: false,
                    },
                );
            }
            Ok(nodes)
        }
        _ => Ok(Vec::new()),
    }
}

/// The TYPE of a `DEFINE FIELD ... TYPE <type> ...` statement.
fn field_type(define: &str) -> String {
    let words: Vec<&str> = define.split_whitespace().collect();
    words
        .iter()
        .position(|w| w.eq_ignore_ascii_case("TYPE"))
        .and_then(|i| words.get(i + 1))
        .map_or_else(|| "any".to_string(), |t| t.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_carry_a_timeout_and_other_statements_do_not() {
        let ten = Duration::from_secs(10);
        assert_eq!(
            with_timeout("SELECT * FROM person", ten),
            "SELECT * FROM person TIMEOUT 10000ms"
        );
        assert_eq!(
            with_timeout("SELECT * FROM person EXPLAIN", ten),
            "SELECT * FROM person TIMEOUT 10000ms EXPLAIN"
        );
        assert_eq!(
            with_timeout("SELECT * FROM t TIMEOUT 1s", ten),
            "SELECT * FROM t TIMEOUT 1s"
        );
        assert_eq!(with_timeout("INFO FOR DB", ten), "INFO FOR DB");
    }

    #[test]
    fn field_types_come_from_their_definition() {
        assert_eq!(field_type("DEFINE FIELD n ON typed TYPE int PERMISSIONS FULL"), "int");
        assert_eq!(field_type("DEFINE FIELD x ON t"), "any");
    }
}
