//! Read a JSON reply as it arrives and keep only the first rows of its result
//! list, so a query that matches millions of documents costs no more memory
//! than the rows gridpnt shows. Reading stops one row past the cap, or once
//! the reply passes `RAW_LIMIT` with at least one row read; the rest of the
//! reply is never read. (SAFE-005)
//!
//! The rows are `{"<key>": [...]}` (Couchbase's `results`) or the first
//! statement's `[{"<key>": [...]}, ...]` (SurrealDB's `result`). The other keys
//! beside the rows (status, errors ...) are kept whole. The rows' keys are
//! recorded in the order the server sent them, which a parsed JSON object
//! forgets: it is a query's column order.

use std::cell::Cell;
use std::collections::HashSet;
use std::fmt;
use std::io::{BufReader, Read};
use std::rc::Rc;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value as Json};

/// Reply bytes read before reading stops early.
const RAW_LIMIT: usize = 64 * 1024 * 1024;
const STOP: &str = "gridpnt stopped reading at the cap";

/// Where the rows are in a reply.
#[derive(Debug, Clone, Copy)]
pub enum Shape {
    /// `{"<key>": [rows], ...}`
    Field(&'static str),
    /// `[{"<key>": [rows], ...}, ...]`: the first entry's.
    FirstField(&'static str),
    /// `{"<outer>": {"<inner>": [rows], ...}, ...}` (Solr's `response` and
    /// `result-set`). The other keys of both objects are kept together.
    Nested(&'static str, &'static str),
    /// `{"<outer>": [{"<inner>": [rows], ...}, ...], ...}`: the first entry's
    /// (rqlite's `results`, one per statement). The other keys of the reply
    /// and of that entry are kept together.
    FirstIn(&'static str, &'static str),
}

#[derive(Debug, Default)]
pub struct Reply {
    /// The rows, at most one past the cap, when the field is a list;
    /// otherwise the field's own value (such as an error message).
    pub field: Json,
    /// Reading stopped early, so more rows may follow.
    pub stopped: bool,
    /// The keys of the rows that are objects, in the order first sent.
    pub columns: Vec<String>,
    /// The other keys of the object that holds the field.
    pub other: Map<String, Json>,
}

/// Read `body` in `shape`, keeping at most `cap + 1` rows. A timeout while
/// reading is the "request timed out" that `enterprise::http::run` reports
/// as the caller's own.
pub fn read(engine: &str, body: impl Read, shape: Shape, cap: usize) -> Result<Reply, String> {
    let bytes = Rc::new(Cell::new(0));
    let counted = Counted {
        inner: body,
        bytes: Rc::clone(&bytes),
    };
    let mut state = State {
        cap,
        bytes,
        reply: Reply::default(),
        stopped: false,
    };
    let mut reader = serde_json::Deserializer::from_reader(BufReader::new(counted));
    let outcome = match shape {
        Shape::Field(key) => (&mut reader).deserialize_map(Holder { state: &mut state, key }),
        Shape::FirstField(key) => (&mut reader).deserialize_seq(First { state: &mut state, key }),
        Shape::Nested(outer, inner) => (&mut reader).deserialize_map(Outer {
            state: &mut state,
            outer,
            inner,
            list: false,
        }),
        Shape::FirstIn(outer, inner) => (&mut reader).deserialize_map(Outer {
            state: &mut state,
            outer,
            inner,
            list: true,
        }),
    };
    match outcome {
        Ok(()) => {}
        Err(_) if state.stopped => {}
        Err(e) if e.is_io() => {
            let text = e.to_string().to_ascii_lowercase();
            return Err(if text.contains("timeout") || text.contains("timed out") {
                "request timed out".into()
            } else {
                format!("could not read the reply from {engine}: {e}")
            });
        }
        Err(e) => return Err(format!("[{engine} bad_reply] the reply was not the expected JSON: {e}")),
    }
    state.reply.stopped = state.stopped;
    Ok(state.reply)
}

/// Counts the bytes read from a reply.
struct Counted<R> {
    inner: R,
    bytes: Rc<Cell<usize>>,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes.set(self.bytes.get() + n);
        Ok(n)
    }
}

struct State {
    cap: usize,
    bytes: Rc<Cell<usize>>,
    reply: Reply,
    stopped: bool,
}

/// `[{...}, ...]`: the first entry holds the rows; the rest are skipped.
struct First<'a> {
    state: &'a mut State,
    key: &'static str,
}

impl<'de> DeserializeSeed<'de> for First<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for First<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of statement results")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let holder = Holder {
            state: self.state,
            key: self.key,
        };
        if seq.next_element_seed(holder)?.is_some() {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
        }
        Ok(())
    }
}

/// The object whose `outer` key holds the object with the rows, or (with
/// `list`) a list whose first entry is that object.
struct Outer<'a> {
    state: &'a mut State,
    outer: &'static str,
    inner: &'static str,
    list: bool,
}

impl<'de> Visitor<'de> for Outer<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if key == self.outer && self.list {
                map.next_value_seed(First {
                    state: &mut *self.state,
                    key: self.inner,
                })?;
            } else if key == self.outer {
                map.next_value_seed(Holder {
                    state: &mut *self.state,
                    key: self.inner,
                })?;
            } else {
                let value: Json = map.next_value()?;
                self.state.reply.other.insert(key, value);
            }
        }
        Ok(())
    }
}

/// The object whose `key` holds the rows.
struct Holder<'a> {
    state: &'a mut State,
    key: &'static str,
}

impl<'de> DeserializeSeed<'de> for Holder<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Holder<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if key == self.key {
                map.next_value_seed(Field(&mut *self.state))?;
            } else {
                let value: Json = map.next_value()?;
                self.state.reply.other.insert(key, value);
            }
        }
        Ok(())
    }
}

/// The rows, read one at a time, or any other value kept whole.
struct Field<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Field<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl Field<'_> {
    fn keep<E>(self, value: Json) -> Result<(), E> {
        self.0.reply.field = value;
        Ok(())
    }
}

impl<'de> Visitor<'de> for Field<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of rows")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let mut rows = Vec::new();
        loop {
            let full = rows.len() > self.0.cap || (self.0.bytes.get() > RAW_LIMIT && !rows.is_empty());
            if full {
                self.0.reply.field = Json::Array(rows);
                self.0.stopped = true;
                return Err(de::Error::custom(STOP));
            }
            match seq.next_element_seed(Row(&mut self.0.reply.columns))? {
                Some(row) => rows.push(row),
                None => break,
            }
        }
        self.keep(Json::Array(rows))
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<(), A::Error> {
        let value = Json::deserialize(de::value::MapAccessDeserializer::new(map))?;
        self.keep(value)
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<(), E> {
        self.keep(Json::from(v))
    }
    fn visit_string<E: de::Error>(self, v: String) -> Result<(), E> {
        self.keep(Json::from(v))
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<(), E> {
        self.keep(Json::from(v))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<(), E> {
        self.keep(Json::from(v))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<(), E> {
        self.keep(Json::from(v))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<(), E> {
        self.keep(Json::from(v))
    }
    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        self.keep(Json::Null)
    }
    fn visit_none<E: de::Error>(self) -> Result<(), E> {
        self.keep(Json::Null)
    }
}

/// One row, noting its keys' order when it is an object.
struct Row<'a>(&'a mut Vec<String>);

impl<'de> DeserializeSeed<'de> for Row<'_> {
    type Value = Json;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Json, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Row<'_> {
    type Value = Json;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a row")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
        let mut seen: HashSet<String> = self.0.iter().cloned().collect();
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let value: Json = map.next_value()?;
            if seen.insert(key.clone()) {
                self.0.push(key.clone());
            }
            object.insert(key, value);
        }
        Ok(Json::Object(object))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Json, A::Error> {
        Json::deserialize(de::value::SeqAccessDeserializer::new(seq))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Json, E> {
        Ok(Json::from(v))
    }
    fn visit_string<E: de::Error>(self, v: String) -> Result<Json, E> {
        Ok(Json::from(v))
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Json, E> {
        Ok(Json::from(v))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Json, E> {
        Ok(Json::from(v))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Json, E> {
        Ok(Json::from(v))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Json, E> {
        Ok(Json::from(v))
    }
    fn visit_unit<E: de::Error>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }
    fn visit_none<E: de::Error>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }
}

/// A JSON object with its keys in the order they came, which a parsed
/// `serde_json` object forgets. One row of a JSON-lines reply (InfluxDB 3,
/// VictoriaLogs), whose key order is the query's column order.
pub struct Ordered(pub Vec<(String, Json)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Keys;
        impl<'de> Visitor<'de> for Keys {
            type Value = Ordered;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Ordered, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry::<String, Json>()? {
                    entries.push(entry);
                }
                Ok(Ordered(entries))
            }
        }
        d.deserialize_map(Keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rows_stop_one_past_the_cap_and_other_keys_are_kept() {
        let body = r#"{"requestID": "r1", "results": [{"a": 1}, {"a": 2}, {"a": 3}, {"a": 4}], "status": "success"}"#;
        let reply = read("Couchbase", body.as_bytes(), Shape::Field("results"), 2).unwrap();
        assert_eq!(reply.field, json!([{"a": 1}, {"a": 2}, {"a": 3}]));
        assert!(reply.stopped);
        assert_eq!(reply.other["requestID"], "r1");
        assert!(!reply.other.contains_key("status"), "never read");
        let all = read("Couchbase", body.as_bytes(), Shape::Field("results"), 10).unwrap();
        assert_eq!((all.field.as_array().unwrap().len(), all.stopped), (4, false));
        assert_eq!(all.other["status"], "success");
    }

    #[test]
    fn nested_rows_are_read_and_both_objects_keep_their_other_keys() {
        let body = r#"{"responseHeader": {"status": 0}, "response": {"numFound": 9, "docs": [{"b": 1, "a": 2}, {"a": 3}, {"a": 4}]}, "facets": {"count": 9}}"#;
        let reply = read("Solr", body.as_bytes(), Shape::Nested("response", "docs"), 5).unwrap();
        assert_eq!(reply.field, json!([{"b": 1, "a": 2}, {"a": 3}, {"a": 4}]));
        assert_eq!(reply.columns, ["b", "a"]);
        assert!(!reply.stopped);
        assert_eq!(reply.other["numFound"], 9);
        assert_eq!(reply.other["facets"], json!({"count": 9}));
        let capped = read("Solr", body.as_bytes(), Shape::Nested("response", "docs"), 1).unwrap();
        assert_eq!((capped.field.as_array().unwrap().len(), capped.stopped), (2, true));
    }

    #[test]
    fn rows_in_the_first_entry_of_a_list_are_read_with_its_other_keys() {
        let body = r#"{"results": [{"columns": ["n"], "types": ["integer"], "values": [[1], [2], [3]]},
            {"values": [[9]]}], "time": 0.1}"#;
        let reply = read("rqlite", body.as_bytes(), Shape::FirstIn("results", "values"), 5).unwrap();
        assert_eq!((reply.field.clone(), reply.stopped), (json!([[1], [2], [3]]), false));
        assert_eq!(reply.other["columns"], json!(["n"]));
        assert_eq!(reply.other["time"], json!(0.1));
        let capped = read("rqlite", body.as_bytes(), Shape::FirstIn("results", "values"), 1).unwrap();
        assert_eq!((capped.field, capped.stopped), (json!([[1], [2]]), true));
        let failed = r#"{"results": [{"error": "no such table: x"}]}"#;
        let reply = read("rqlite", failed.as_bytes(), Shape::FirstIn("results", "values"), 5).unwrap();
        assert_eq!(
            (reply.field, reply.other["error"].clone()),
            (Json::Null, json!("no such table: x"))
        );
    }

    #[test]
    fn row_keys_keep_the_order_they_were_sent_in() {
        let body = r#"{"results": [{"$1": 2, "$10": 3, "$2": 4, "z": 1}, {"a": 5, "z": 6}], "status": "success"}"#;
        let reply = read("Couchbase", body.as_bytes(), Shape::Field("results"), 10).unwrap();
        assert_eq!(reply.columns, ["$1", "$10", "$2", "z", "a"]);
        assert_eq!(reply.field[1], json!({"a": 5, "z": 6}));
    }

    #[test]
    fn the_first_statement_holds_the_rows_or_its_error() {
        let ok = r#"[{"result": [1, 2, 3], "status": "OK"}, {"result": [9], "status": "OK"}]"#;
        let reply = read("SurrealDB", ok.as_bytes(), Shape::FirstField("result"), 1).unwrap();
        assert_eq!((reply.field.clone(), reply.stopped), (json!([1, 2]), true));
        let all = read("SurrealDB", ok.as_bytes(), Shape::FirstField("result"), 5).unwrap();
        assert_eq!(
            (all.field, all.other["status"].clone()),
            (json!([1, 2, 3]), json!("OK"))
        );
        let failed = r#"[{"kind": "NotFound", "result": "no such table", "status": "ERR"}]"#;
        let reply = read("SurrealDB", failed.as_bytes(), Shape::FirstField("result"), 5).unwrap();
        assert_eq!(
            (reply.field, reply.other["kind"].clone()),
            (json!("no such table"), json!("NotFound"))
        );
        let info = r#"[{"result": {"tables": {"a": "DEFINE TABLE a"}}, "status": "OK"}]"#;
        let reply = read("SurrealDB", info.as_bytes(), Shape::FirstField("result"), 5).unwrap();
        assert_eq!(reply.field, json!({"tables": {"a": "DEFINE TABLE a"}}));
    }

    #[test]
    fn a_cut_off_reply_still_gives_the_rows_before_the_cap() {
        let rows: Vec<String> = (0..100).map(|i| format!("{{\"n\": {i}}}")).collect();
        let body = format!(r#"{{"results": [{}"#, rows.join(","));
        let reply = read("Couchbase", body.as_bytes(), Shape::Field("results"), 3).unwrap();
        assert_eq!((reply.field.as_array().unwrap().len(), reply.stopped), (4, true));
        let error = read("Couchbase", &b"{\"results\": [1, 2"[..], Shape::Field("results"), 10).unwrap_err();
        assert!(error.starts_with("[Couchbase bad_reply]"), "{error}");
    }
}
