//! etcd, read through its v3 JSON gateway. (DB-052, D-042)
//!
//! - Read-only: gridpnt calls only the range read (and the sign-in) in
//!   `client`, and a query can name nothing but a key or a key prefix (see
//!   `guard::etcd`), checked here as well as in `exec`. On the server, the
//!   read-only principal is a user whose only role holds `read` permission
//!   on the key ranges it may see, as in `etcdctl role add reader`,
//!   `etcdctl role grant-permission reader --prefix=true read /app/` and
//!   `etcdctl user grant-role gridpnt reader`. (SAFE-002, SAFE-004)
//! - Caps: a read asks for one key past the cap (its `limit` lowered, never
//!   raised), and keys are read as they arrive. (SAFE-005)
//! - Cancel only stops gridpnt waiting: the request runs on until etcd
//!   answers or the timeout passes. A timeout ends the request and closes
//!   its connection. A range read is one short request on the server.
//! - Credentials: `user` with `ETCD_PASSWORD`, exchanged at the gateway's
//!   `auth/authenticate` for a token, which is sent as `Authorization` and
//!   fetched again when etcd says it has expired. (SAFE-009)
//!
//! Each key is a row: `key`, `value`, `create_revision`, `mod_revision`,
//! `version` and `lease` (empty without one). Keys and values are bytes to
//! etcd; they show as text when they are UTF-8, else by their size.
//!
//! The catalog lists the top-level key prefixes, such as `/registry/` for
//! `/registry/pods/web` (a key with no `/` after its first character is
//! listed as itself), found by reading key names only, skipping past each
//! prefix once it is seen; under each, the columns of its rows. Keys name
//! where values live, as Redis keys do, so they are listed like table names;
//! values are data.

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use client::Client;
pub use client::Credentials;
use serde_json::{Value as Json, json};

use super::cloud_auth::{base64_decode, base64_encode};
use super::enterprise::{Operation, http};
use super::json_stream::Reply;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value};
use crate::config;
use crate::guard::{self, etcd};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// Key names read per catalog request.
const SAMPLE: usize = 500;
/// The most prefixes the catalog lists.
const CATALOG_CAP: usize = 1_000;
/// The most catalog requests, should many prefixes be unlistable (keys
/// that are not UTF-8 have no name to show).
const CATALOG_ROUNDS: usize = 50;

/// A row's columns and their types.
const COLUMNS: [(&str, &str); 6] = [
    ("key", "bytes"),
    ("value", "bytes"),
    ("create_revision", "int64"),
    ("mod_revision", "int64"),
    ("version", "int64"),
    ("lease", "int64"),
];

pub struct Etcd {
    client: Client,
    label: String,
    /// Key prefixes to list instead of the ones the keys show.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Etcd {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Etcd {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Etcd) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn range(&self, body: Json, cap: usize, timeout: Duration) -> Result<Reply> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.range(&body, cap, op.remaining()?))
    }

    fn run(&self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let range = etcd::parse(text)?;
        let most = cap as u64 + 1;
        let limit = range.limit.map_or(most, |own| own.min(most));
        let mut body = json!({"key": base64_encode(&range.key), "limit": limit});
        if let Some(end) = &range.range_end {
            body["range_end"] = json!(base64_encode(end));
        }
        if let Some(revision) = range.revision {
            body["revision"] = json!(revision);
        }
        if range.keys_only {
            body["keys_only"] = json!(true);
        }
        let reply = self.range(body, cap, timeout)?;
        // etcd says `more` when keys are left past the limit; that is a
        // cut-off only when the limit was gridpnt's.
        let more = reply.other.get("more").is_some_and(|m| *m == true) && limit == most;
        Ok(table(&reply.field, cap, range.keys_only, more))
    }

    /// The top-level prefixes of the keys: read a batch of key names, note
    /// each one's prefix, then go on from the first key after the last
    /// prefix seen, so a prefix holding millions of keys costs one batch.
    fn prefixes(&self) -> Result<Vec<String>> {
        let mut found: Vec<String> = Vec::new();
        let mut start = vec![0u8];
        for _ in 0..CATALOG_ROUNDS {
            if found.len() >= CATALOG_CAP {
                break;
            }
            let body = json!({
                "key": base64_encode(&start),
                "range_end": base64_encode(&[0]),
                "keys_only": true,
                "limit": SAMPLE,
            });
            let reply = self.range(body, SAMPLE, CATALOG_TIMEOUT)?;
            let mut last: Option<Vec<u8>> = None;
            for kv in reply.field.as_array().into_iter().flatten() {
                let key = bytes(&kv["key"]);
                let prefix = top_prefix(&key).to_vec();
                if let Ok(name) = String::from_utf8(prefix.clone())
                    && !found.contains(&name)
                {
                    found.push(name);
                }
                last = Some(prefix);
            }
            let more = reply.other.get("more").is_some_and(|m| *m == true);
            match last.and_then(|prefix| etcd::prefix_end(&prefix)) {
                Some(next) if more => start = next,
                _ => break,
            }
        }
        found.truncate(CATALOG_CAP);
        Ok(found)
    }
}

/// The part of a key up to and including the first `/` after its first
/// byte (`/registry/` of `/registry/pods/web`, `app/` of `app/x`), or the
/// whole key when it has none.
fn top_prefix(key: &[u8]) -> &[u8] {
    match key.iter().skip(1).position(|b| *b == b'/') {
        Some(at) => &key[..at + 2],
        None => key,
    }
}

/// The keys of a range reply as rows, at most `cap`.
fn table(kvs: &Json, cap: usize, keys_only: bool, more: bool) -> ResultSet {
    let kvs = kvs.as_array().map(Vec::as_slice).unwrap_or_default();
    let rows = kvs
        .iter()
        .take(cap)
        .map(|kv| {
            let value = if keys_only {
                Value::Null
            } else {
                // An empty value is left out of the reply.
                cell(&bytes(&kv["value"]))
            };
            let lease = match number(&kv["lease"]) {
                0 => Value::Null,
                id => Value::Integer(id),
            };
            vec![
                cell(&bytes(&kv["key"])),
                value,
                Value::Integer(number(&kv["create_revision"])),
                Value::Integer(number(&kv["mod_revision"])),
                Value::Integer(number(&kv["version"])),
                lease,
            ]
        })
        .collect();
    ResultSet {
        columns: COLUMNS.iter().map(|(name, _)| name.to_string()).collect(),
        column_types: COLUMNS.iter().map(|(_, ty)| ty.to_string()).collect(),
        rows,
        truncated: kvs.len() > cap || more,
    }
}

/// Bytes the gateway sends in base64.
fn bytes(value: &Json) -> Vec<u8> {
    value
        .as_str()
        .and_then(|text| base64_decode(text).ok())
        .unwrap_or_default()
}

/// Bytes as text when they are UTF-8, else by their size.
fn cell(bytes: &[u8]) -> Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => Value::Text(text.to_string()),
        Err(_) => Value::Blob(bytes.len()),
    }
}

/// A 64-bit number, which the gateway sends as a string; a zero is left out.
fn number(value: &Json) -> i64 {
    match value {
        Json::String(text) => text.parse().unwrap_or(0),
        other => other.as_i64().unwrap_or(0),
    }
}

/// A JSON string literal.
fn quoted(text: &str) -> String {
    Json::String(text.to_string()).to_string()
}

impl Backend for Etcd {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => {
                let names = if self.pins.is_empty() {
                    self.prefixes()?
                } else {
                    self.pins.clone()
                };
                Ok(names
                    .into_iter()
                    .map(|name| CatalogNode {
                        detail: if name.ends_with('/') { "prefix" } else { "key" }.into(),
                        name,
                        kind: NodeKind::Table,
                        has_children: true,
                    })
                    .collect())
            }
            [_] => Ok(COLUMNS
                .iter()
                .map(|(name, ty)| CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Column,
                    detail: ty.to_string(),
                    has_children: false,
                })
                .collect()),
            _ => Ok(Vec::new()),
        }
    }

    /// Names in a query are JSON strings.
    fn quote_ident(&self, name: &str) -> String {
        quoted(name)
    }

    fn ident_needs_quoting(&self, _name: &str) -> bool {
        true
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [prefix] = path else { return None };
        Some(quoted(prefix))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        Some(format!("{{\"prefix\": {}}}", self.relation_sql(path)?))
    }

    fn select_skeleton(&self, relation: &str, _columns: &[String]) -> String {
        format!("{{\"prefix\": {relation}, \"limit\": 100}}")
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Etcd, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(text, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Etcd
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_end_at_the_first_slash_after_the_first_byte() {
        assert_eq!(top_prefix(b"/registry/pods/web"), b"/registry/");
        assert_eq!(top_prefix(b"app/x/y"), b"app/");
        assert_eq!(top_prefix(b"people"), b"people");
        assert_eq!(top_prefix(b"/version"), b"/version");
        assert_eq!(top_prefix(b"//x"), b"//");
        assert_eq!(top_prefix(b""), b"");
    }

    #[test]
    fn keys_become_rows_with_text_or_sizes() {
        let kvs = json!([
            {"key": "YQ==", "create_revision": "2", "mod_revision": "5", "version": "3", "value": "QWRh", "lease": "7"},
            // 0xff 0xfe is not UTF-8 (0xde 0xad would be: U+07AD).
            {"key": "Yg==", "create_revision": "4", "mod_revision": "4", "version": "1", "value": "//4="},
            {"key": "Yw==", "create_revision": "6", "mod_revision": "6", "version": "1"},
        ]);
        let rs = table(&kvs, 5, false, false);
        assert_eq!(
            rs.columns,
            ["key", "value", "create_revision", "mod_revision", "version", "lease"]
        );
        assert_eq!(
            rs.rows[0],
            [
                Value::Text("a".into()),
                Value::Text("Ada".into()),
                Value::Integer(2),
                Value::Integer(5),
                Value::Integer(3),
                Value::Integer(7)
            ]
        );
        assert_eq!(
            (rs.rows[1][1].clone(), rs.rows[1][5].clone()),
            (Value::Blob(2), Value::Null)
        );
        assert_eq!(rs.rows[2][1], Value::Text(String::new()));
        assert!(!rs.truncated);
        let capped = table(&kvs, 2, true, false);
        assert_eq!(
            (capped.rows.len(), capped.truncated, capped.rows[0][1].clone()),
            (2, true, Value::Null)
        );
        assert!(table(&kvs, 5, false, true).truncated);
    }
}
