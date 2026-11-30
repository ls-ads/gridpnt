//! Rows from Neo4j's two HTTP APIs, read while the reply arrives.
//!
//! Neo4j streams a result as one JSON document. Reading stops one row past
//! the row cap (or at the byte cap) and drops the rest of the connection, so a
//! large result never has to fit in memory. (SAFE-005)
//!
//! - Query API (`/query/v2`, Neo4j 5.19 and later) answers in typed JSON:
//!   every value is `{"$type": ..., "_value": ...}`, so integers, floats,
//!   bytes, temporal values, nodes and relationships can be told apart.
//! - The older transaction API (`/tx/commit`) answers in plain JSON, where a
//!   node is only its property map.

use std::fmt;
use std::io::Read;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value as Json};

use crate::backend::{Result, ResultSet, Value};

/// Cell bytes kept in memory for one result (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;

/// Which of Neo4j's HTTP APIs a server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Api {
    /// `POST /db/<name>/query/v2`, Neo4j 5.19 and later, and Aura.
    Query,
    /// `POST /db/<name>/tx/commit`, Neo4j 4.x and 5.x.
    Transaction,
}

/// One error the server reported: its status code and message.
#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct ServerError {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
}

/// What one reply held.
#[derive(Debug, Default)]
pub(super) struct Reply {
    pub result: ResultSet,
    pub errors: Vec<ServerError>,
}

/// Read a successful reply from `body`, keeping at most `cap` rows.
pub(super) fn read(api: Api, body: impl Read, cap: usize) -> Result<Reply> {
    let mut state = State {
        api,
        cap,
        reply: Reply::default(),
        bytes: 0,
        stopped: false,
    };
    let mut reader = serde_json::Deserializer::from_reader(body);
    match (&mut reader).deserialize_map(Top(&mut state)) {
        Ok(()) => {}
        // Stopped on purpose at a cap: the rest of the reply is not needed.
        Err(_) if state.stopped => {}
        Err(e) if e.is_io() => {
            let text = e.to_string().to_ascii_lowercase();
            return Err(if text.contains("timeout") || text.contains("timed out") {
                "request timed out".into()
            } else {
                format!("could not read the reply from Neo4j: {e}")
            });
        }
        Err(e) => return Err(format!("[Neo4j bad_reply] the reply was not the expected JSON: {e}")),
    }
    let mut reply = state.reply;
    let width = reply.result.columns.len();
    reply.result.column_types = vec![String::new(); width];
    Ok(reply)
}

struct State {
    api: Api,
    cap: usize,
    reply: Reply,
    bytes: usize,
    /// Set just before reading is stopped on purpose.
    stopped: bool,
}

/// Why reading stopped early; never shown, since `State::stopped` says so.
const STOP: &str = "gridpnt stopped reading at the cap";

impl State {
    /// Keep one row, or stop when it is one past a cap.
    fn push<E: de::Error>(&mut self, raw: Vec<Json>) -> std::result::Result<(), E> {
        let typed = self.api == Api::Query;
        let row: Vec<Value> = raw.iter().map(|v| cell(v, typed)).collect();
        let row_bytes: usize = row.iter().map(value_bytes).sum();
        let over_bytes = self.bytes + row_bytes > RESULT_BYTE_LIMIT && !self.reply.result.rows.is_empty();
        if self.reply.result.rows.len() >= self.cap || over_bytes {
            self.reply.result.truncated = true;
            self.stopped = true;
            return Err(E::custom(STOP));
        }
        self.bytes += row_bytes;
        self.reply.result.rows.push(row);
        Ok(())
    }
}

/// The whole reply: `{"data": ...}` (Query API) or `{"results": [...]}`
/// (transaction API), and `{"errors": [...]}` from either.
struct Top<'a>(&'a mut State);

impl<'de> Visitor<'de> for Top<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a Neo4j reply object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match (key.as_str(), self.0.api) {
                ("data", Api::Query) => map.next_value_seed(Data(self.0))?,
                ("results", Api::Transaction) => map.next_value_seed(Results(self.0))?,
                ("errors", _) => self.0.reply.errors = map.next_value()?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// Query API: `{"fields": [names], "values": [[cell, ...], ...]}`.
struct Data<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Data<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Data<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("the data of a Neo4j reply")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "fields" => self.0.reply.result.columns = map.next_value()?,
                "values" => map.next_value_seed(Rows(self.0))?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// A list of rows, each a list of cells.
struct Rows<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Rows<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Rows<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of rows")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while let Some(row) = seq.next_element::<Vec<Json>>()? {
            self.0.push(row)?;
        }
        Ok(())
    }
}

/// Transaction API: `[{"columns": [names], "data": [{"row": [...]}, ...]}]`.
/// gridpnt sends one statement, so only the first result matters.
struct Results<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Results<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Results<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of statement results")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        if seq.next_element_seed(TxResult(&mut *self.0))?.is_some() {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
        }
        Ok(())
    }
}

struct TxResult<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for TxResult<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for TxResult<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a statement result")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "columns" => self.0.reply.result.columns = map.next_value()?,
                "data" => map.next_value_seed(TxRows(self.0))?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// `[{"row": [cells], "meta": [...]}, ...]`; only `row` is kept.
struct TxRows<'a>(&'a mut State);

#[derive(Deserialize)]
struct TxRow {
    #[serde(default)]
    row: Vec<Json>,
}

impl<'de> DeserializeSeed<'de> for TxRows<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for TxRows<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of rows")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while let Some(row) = seq.next_element::<TxRow>()? {
            self.0.push(row.row)?;
        }
        Ok(())
    }
}

/// One cell. Scalars keep their type; nodes, relationships, paths, lists
/// and maps are shown as compact JSON. (D-032)
fn cell(value: &Json, typed: bool) -> Value {
    if typed && let Some((kind, inner)) = typed_parts(value) {
        return match kind {
            "Null" => Value::Null,
            "Boolean" => Value::Text(inner.as_bool().unwrap_or_default().to_string()),
            "Integer" => match inner.as_str().map(str::parse::<i64>) {
                Some(Ok(i)) => Value::Integer(i),
                _ => Value::Text(text_of(inner)),
            },
            "Float" => match inner.as_str().map(str::parse::<f64>) {
                Some(Ok(f)) => Value::Real(f),
                _ => Value::Text(text_of(inner)),
            },
            "String" => Value::Text(text_of(inner)),
            "Base64" => match inner.as_str().and_then(base64_len) {
                Some(len) => Value::Blob(len),
                None => Value::Text(text_of(inner)),
            },
            "List" | "Map" | "Node" | "Relationship" | "Path" => Value::Text(plain(value).to_string()),
            // Dates, times, durations and points arrive as their text form.
            _ => Value::Text(text_of(inner)),
        };
    }
    match value {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Text(b.to_string()),
        Json::Number(n) => match n.as_i64() {
            Some(i) => Value::Integer(i),
            None if n.is_u64() => Value::Decimal(n.to_string()),
            None => n.as_f64().map_or(Value::Decimal(n.to_string()), Value::Real),
        },
        Json::String(text) => Value::Text(text.clone()),
        Json::Array(_) | Json::Object(_) => Value::Text(value.to_string()),
    }
}

/// `{"$type": kind, "_value": inner}`, when `value` has that shape.
fn typed_parts(value: &Json) -> Option<(&str, &Json)> {
    let object = value.as_object()?;
    let kind = object.get("$type")?.as_str()?;
    Some((kind, object.get("_value").unwrap_or(&Json::Null)))
}

fn text_of(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Typed JSON turned into the plain JSON a person reads: `42` rather than
/// `{"$type": "Integer", "_value": "42"}`.
fn plain(value: &Json) -> Json {
    let Some((kind, inner)) = typed_parts(value) else {
        return value.clone();
    };
    let properties = |entity: &Json| -> Json {
        let map: Map<String, Json> = entity["_properties"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), plain(v)))
            .collect();
        Json::Object(map)
    };
    match kind {
        "Null" => Json::Null,
        "Boolean" => inner.clone(),
        "Integer" => inner
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .map_or_else(|| inner.clone(), Json::from),
        "Float" => inner
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .and_then(serde_json::Number::from_f64)
            .map_or_else(|| inner.clone(), Json::Number),
        "List" | "Path" => Json::Array(inner.as_array().into_iter().flatten().map(plain).collect()),
        "Map" => Json::Object(
            inner
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), plain(v)))
                .collect(),
        ),
        "Node" => serde_json::json!({
            "labels": inner["_labels"],
            "properties": properties(inner),
            "elementId": inner["_element_id"],
        }),
        "Relationship" => serde_json::json!({
            "type": inner["_type"],
            "properties": properties(inner),
            "start": inner["_start_node_element_id"],
            "end": inner["_end_node_element_id"],
            "elementId": inner["_element_id"],
        }),
        // Strings, bytes (base64), dates, times, durations and points.
        _ => inner.clone(),
    }
}

/// The number of bytes `text` decodes to, if it is base64.
fn base64_len(text: &str) -> Option<usize> {
    let body = text.trim_end_matches('=');
    let valid = text.len().is_multiple_of(4)
        && text.len() - body.len() <= 2
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    valid.then(|| body.len() * 3 / 4)
}

fn value_bytes(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Integer(_) | Value::Real(_) | Value::Blob(_) => 16,
        Value::Decimal(s) | Value::Text(s) => s.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query_reply(body: &str, cap: usize) -> Reply {
        read(Api::Query, body.as_bytes(), cap).unwrap()
    }

    #[test]
    fn typed_values_keep_their_types() {
        let body = r#"{"data":{"fields":["i","f","s","b","bytes","d","nothing"],"values":[[
            {"$type":"Integer","_value":"9007199254740993"},
            {"$type":"Float","_value":"1.5"},
            {"$type":"String","_value":"Ünïcode"},
            {"$type":"Boolean","_value":true},
            {"$type":"Base64","_value":"AQID"},
            {"$type":"Date","_value":"2024-02-29"},
            {"$type":"Null","_value":null}
        ]]},"bookmarks":["b"]}"#;
        let reply = query_reply(body, 10);
        assert_eq!(reply.result.columns, ["i", "f", "s", "b", "bytes", "d", "nothing"]);
        assert_eq!(
            reply.result.rows,
            [vec![
                Value::Integer(9_007_199_254_740_993),
                Value::Real(1.5),
                Value::Text("Ünïcode".into()),
                Value::Text("true".into()),
                Value::Blob(3),
                Value::Text("2024-02-29".into()),
                Value::Null,
            ]]
        );
        assert!(!reply.result.truncated);
    }

    #[test]
    fn nodes_and_relationships_become_plain_json() {
        let body = r#"{"data":{"fields":["n","r"],"values":[[
            {"$type":"Node","_value":{"_element_id":"4:a:0","_labels":["Person"],
              "_properties":{"age":{"$type":"Integer","_value":"42"},"tags":{"$type":"List","_value":[{"$type":"String","_value":"x"}]}}}},
            {"$type":"Relationship","_value":{"_element_id":"5:a:1","_start_node_element_id":"4:a:0",
              "_end_node_element_id":"4:a:2","_type":"KNOWS","_properties":{}}}
        ]]}}"#;
        let reply = query_reply(body, 10);
        assert_eq!(
            reply.result.rows[0][0],
            Value::Text(r#"{"elementId":"4:a:0","labels":["Person"],"properties":{"age":42,"tags":["x"]}}"#.into())
        );
        assert_eq!(
            reply.result.rows[0][1],
            Value::Text(r#"{"elementId":"5:a:1","end":"4:a:2","properties":{},"start":"4:a:0","type":"KNOWS"}"#.into())
        );
    }

    #[test]
    fn reading_stops_one_row_past_the_cap() {
        let rows: Vec<String> = (0..50)
            .map(|i| format!(r#"[{{"$type":"Integer","_value":"{i}"}}]"#))
            .collect();
        // The reply is cut off after the rows: reading must not need the rest.
        let body = format!(r#"{{"data":{{"fields":["x"],"values":[{}"#, rows.join(","));
        let reply = query_reply(&body, 3);
        assert_eq!(reply.result.rows.len(), 3);
        assert!(reply.result.truncated);
    }

    #[test]
    fn exactly_the_cap_is_not_truncated() {
        let body = r#"{"data":{"fields":["x"],"values":[[{"$type":"Integer","_value":"1"}],[{"$type":"Integer","_value":"2"}]]}}"#;
        let reply = query_reply(body, 2);
        assert_eq!(reply.result.rows.len(), 2);
        assert!(!reply.result.truncated);
    }

    #[test]
    fn transaction_api_rows_and_errors() {
        let body = r#"{"results":[{"columns":["n","x"],"data":[{"row":[{"name":"A"},1.5],"meta":[{"id":0}]}]}],
            "errors":[],"lastBookmarks":["b"]}"#;
        let reply = read(Api::Transaction, body.as_bytes(), 10).unwrap();
        assert_eq!(reply.result.columns, ["n", "x"]);
        assert_eq!(
            reply.result.rows,
            [vec![Value::Text(r#"{"name":"A"}"#.into()), Value::Real(1.5)]]
        );
        let body = r#"{"results":[],"errors":[{"code":"Neo.ClientError.Statement.SyntaxError","message":"bad"}]}"#;
        let reply = read(Api::Transaction, body.as_bytes(), 10).unwrap();
        assert_eq!(reply.errors[0].code, "Neo.ClientError.Statement.SyntaxError");
    }

    #[test]
    fn hostile_replies_are_errors_not_panics() {
        for body in [
            "",
            "[]",
            "{",
            r#"{"data":{"fields":"x","values":[]}}"#,
            r#"{"data":{"fields":[],"values":[1]}}"#,
            r#"{"data":{"values":[[{"$type":"Integer","_value":{"deep":[]}}]]}}"#,
        ] {
            let _ = read(Api::Query, body.as_bytes(), 10);
        }
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(read(Api::Query, deep.as_bytes(), 10).is_err());
    }
}
