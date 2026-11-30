//! Rows from Spanner's `executeStreamingSql`, read while the reply arrives.
//!
//! The reply is a stream of PartialResultSets. The first one names the
//! columns and their types; together they carry one flat list of values in
//! which every N values (N columns) make a row. A large value may be split
//! across messages ("chunked"); the parts are merged exactly as Spanner's
//! documentation describes. Reading stops one row past the row cap, or at
//! 16 MiB of cells, and the connection is dropped, which ends the query on
//! the server. (SAFE-005)

use std::fmt::Write as _;
use std::io::Read;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::Value as Json;

use crate::backend::gcp::base64_len;
use crate::backend::gcp::stream::{self, Ended, Handler, STOP};
use crate::backend::{Result, ResultSet, Value};

/// Cell bytes kept in memory for one result (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;

/// A column's type, as Spanner describes it in `metadata.rowType`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Type {
    code: String,
    #[serde(rename = "arrayElementType")]
    element: Option<Box<Type>>,
    #[serde(rename = "structType")]
    structure: Option<StructType>,
    /// `PG_NUMERIC`, `PG_JSONB` or `PG_OID` in a PostgreSQL-dialect database.
    #[serde(rename = "typeAnnotation")]
    annotation: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct StructType {
    fields: Vec<Field>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Field {
    name: String,
    #[serde(rename = "type")]
    ty: Type,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Metadata {
    #[serde(rename = "rowType")]
    row_type: StructType,
}

/// Read a reply from `body`, keeping at most `cap` rows. `cancelled` is
/// asked after each message; when it says yes, reading stops.
pub(super) fn read(body: impl Read, cap: usize, cancelled: impl Fn() -> bool) -> Result<ResultSet> {
    let mut rows = Rows {
        cap,
        fields: None,
        held: None,
        pending: None,
        at_message_start: true,
        chunked: false,
        row: Vec::new(),
        result: ResultSet::default(),
        bytes: 0,
        stopped: false,
        cancelled,
    };
    let ended = stream::read("Spanner", body, &mut rows)?;
    if ended == Ended::Complete && (rows.pending.is_some() || !rows.row.is_empty()) {
        return Err("[Spanner bad_reply] the reply ended in the middle of a row".into());
    }
    Ok(rows.result)
}

struct Rows<C> {
    cap: usize,
    fields: Option<Vec<Field>>,
    /// The latest value of the current message. It is complete unless the
    /// message ends by saying its last value is chunked.
    held: Option<Json>,
    /// A chunked value waiting for its next part.
    pending: Option<Json>,
    /// True until the current message's first value has been read.
    at_message_start: bool,
    /// The current message's `chunkedValue`.
    chunked: bool,
    /// Complete values of the row being built.
    row: Vec<Json>,
    result: ResultSet,
    bytes: usize,
    stopped: bool,
    cancelled: C,
}

impl<C: Fn() -> bool> Rows<C> {
    /// Keep the column names and types from the first message's metadata.
    fn columns(&mut self, fields: Vec<Field>) {
        self.result.columns = fields.iter().map(|f| f.name.clone()).collect();
        self.result.column_types = fields.iter().map(|f| type_name(&f.ty)).collect();
        self.fields = Some(fields);
    }

    /// One value from a message, merged with a chunk left by the last one.
    fn value<E: de::Error>(&mut self, value: Json) -> std::result::Result<(), E> {
        let value = match (std::mem::take(&mut self.at_message_start), self.pending.take()) {
            (true, Some(part)) => merge(part, value).map_err(E::custom)?,
            (_, pending) => {
                self.pending = pending;
                value
            }
        };
        // The value held so far was not this message's last, so it is whole.
        match self.held.replace(value) {
            Some(previous) => self.complete(previous),
            None => Ok(()),
        }
    }

    /// A whole value: add it to the row, and keep the row once it is full.
    fn complete<E: de::Error>(&mut self, value: Json) -> std::result::Result<(), E> {
        let width = match &self.fields {
            None => return Err(E::custom("values arrived before the column types")),
            Some(fields) if fields.is_empty() => return Err(E::custom("values arrived for a result with no columns")),
            Some(fields) => fields.len(),
        };
        self.row.push(value);
        if self.row.len() < width {
            return Ok(());
        }
        let raw = std::mem::take(&mut self.row);
        if self.result.rows.len() >= self.cap {
            return self.stop();
        }
        let fields = self.fields.as_deref().unwrap_or_default();
        let row: Vec<Value> = raw.into_iter().zip(fields).map(|(v, f)| cell(v, &f.ty)).collect();
        let row_bytes: usize = row.iter().map(value_bytes).sum();
        if self.bytes + row_bytes > RESULT_BYTE_LIMIT && !self.result.rows.is_empty() {
            return self.stop();
        }
        self.bytes += row_bytes;
        self.result.rows.push(row);
        Ok(())
    }

    /// One past a cap: mark the result truncated and stop reading.
    fn stop<E: de::Error>(&mut self) -> std::result::Result<(), E> {
        self.result.truncated = true;
        self.stopped = true;
        Err(E::custom(STOP))
    }
}

impl<C: Fn() -> bool> Handler for Rows<C> {
    fn field<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> std::result::Result<(), A::Error> {
        match key {
            "metadata" => {
                let metadata: Metadata = map.next_value()?;
                // Only the first message carries the columns.
                if self.fields.is_none() {
                    self.columns(metadata.row_type.fields);
                }
                Ok(())
            }
            "values" => map.next_value_seed(Values(self)),
            "chunkedValue" => {
                self.chunked = map.next_value()?;
                Ok(())
            }
            _ => stream::skip(map),
        }
    }

    fn end<E: de::Error>(&mut self) -> std::result::Result<(), E> {
        let last = self.held.take();
        let chunked = std::mem::take(&mut self.chunked);
        self.at_message_start = true;
        match (last, chunked) {
            (Some(value), true) => self.pending = Some(value),
            (Some(value), false) => self.complete(value)?,
            (None, true) => return Err(E::custom("a message said its last value was chunked but had none")),
            (None, false) => {}
        }
        if (self.cancelled)() {
            self.stopped = true;
            return Err(E::custom(STOP));
        }
        Ok(())
    }

    fn stopped(&self) -> bool {
        self.stopped
    }
}

/// A message's `values`, read one at a time.
struct Values<'a, C>(&'a mut Rows<C>);

impl<'de, C: Fn() -> bool> DeserializeSeed<'de> for Values<'_, C> {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de, C: Fn() -> bool> Visitor<'de> for Values<'_, C> {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a list of values")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while let Some(value) = seq.next_element::<Json>()? {
            self.0.value(value)?;
        }
        Ok(())
    }
}

/// Merge two parts of a chunked value, as Spanner documents: strings join;
/// lists join, and when the first list ends in a string, list or object,
/// that element merges with the second list's first element; objects join
/// their fields, merging a field both have.
fn merge(first: Json, second: Json) -> std::result::Result<Json, &'static str> {
    match (first, second) {
        (Json::String(mut a), Json::String(b)) => {
            a.push_str(&b);
            Ok(Json::String(a))
        }
        (Json::Array(mut a), Json::Array(b)) => {
            let mut rest = b.into_iter();
            if let Some(last) = a.pop() {
                let mergeable = matches!(last, Json::String(_) | Json::Array(_) | Json::Object(_));
                match rest.next() {
                    Some(next) if mergeable => a.push(merge(last, next)?),
                    Some(next) => {
                        a.push(last);
                        a.push(next);
                    }
                    None => a.push(last),
                }
            }
            a.extend(rest);
            Ok(Json::Array(a))
        }
        (Json::Object(mut a), Json::Object(b)) => {
            for (key, value) in b {
                let merged = match a.remove(&key) {
                    Some(earlier) => merge(earlier, value)?,
                    None => value,
                };
                a.insert(key, merged);
            }
            Ok(Json::Object(a))
        }
        _ => Err("a chunked value could not be merged with its next part"),
    }
}

/// A type as text: `INT64`, `ARRAY<STRING>`, `STRUCT<a INT64, b STRING>`,
/// or the annotation (`PG_NUMERIC`) of a PostgreSQL-dialect type.
pub(super) fn type_name(ty: &Type) -> String {
    match ty.code.as_str() {
        "ARRAY" => format!("ARRAY<{}>", ty.element.as_deref().map(type_name).unwrap_or_default()),
        "STRUCT" => {
            let fields: Vec<String> = struct_fields(ty)
                .iter()
                .map(|f| {
                    if f.name.is_empty() {
                        type_name(&f.ty)
                    } else {
                        format!("{} {}", f.name, type_name(&f.ty))
                    }
                })
                .collect();
            format!("STRUCT<{}>", fields.join(", "))
        }
        code => match ty.annotation.as_deref() {
            Some(annotation @ ("PG_NUMERIC" | "PG_JSONB" | "PG_OID")) => annotation.to_string(),
            _ => code.to_string(),
        },
    }
}

fn struct_fields(ty: &Type) -> &[Field] {
    ty.structure.as_ref().map(|s| s.fields.as_slice()).unwrap_or_default()
}

/// One cell, by its column's type. Spanner sends INT64 and NUMERIC as
/// strings, so they keep every digit; arrays and structs become compact
/// JSON. (D-032)
fn cell(value: Json, ty: &Type) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    match ty.code.as_str() {
        "BOOL" => match value {
            Json::Bool(b) => Value::Text(b.to_string()),
            other => text(other),
        },
        "INT64" | "ENUM" => match value {
            Json::String(s) => s.parse::<i64>().map_or(Value::Text(s), Value::Integer),
            Json::Number(n) => n.as_i64().map_or_else(|| Value::Decimal(n.to_string()), Value::Integer),
            other => text(other),
        },
        "FLOAT64" | "FLOAT32" => float(&value).map_or_else(|| text(value), Value::Real),
        "NUMERIC" => match value {
            Json::String(s) => Value::Decimal(s),
            Json::Number(n) => Value::Decimal(n.to_string()),
            other => text(other),
        },
        "BYTES" | "PROTO" => match value {
            Json::String(s) => base64_len(&s).map_or(Value::Text(s), Value::Blob),
            other => text(other),
        },
        "ARRAY" | "STRUCT" => {
            let mut out = String::new();
            write_nested(&mut out, &value, ty);
            Value::Text(out)
        }
        // STRING, JSON, DATE, TIMESTAMP, UUID, INTERVAL and anything newer.
        _ => text(value),
    }
}

fn text(value: Json) -> Value {
    match value {
        Json::String(s) => Value::Text(s),
        other => Value::Text(other.to_string()),
    }
}

/// A FLOAT64 or FLOAT32: a number, or the text `NaN`, `Infinity` or `-Infinity`.
fn float(value: &Json) -> Option<f64> {
    match value {
        Json::Number(n) => n.as_f64(),
        Json::String(s) => match s.as_str() {
            "NaN" => Some(f64::NAN),
            "Infinity" => Some(f64::INFINITY),
            "-Infinity" => Some(f64::NEG_INFINITY),
            _ => None,
        },
        _ => None,
    }
}

/// Write a nested value as compact JSON for reading: INT64 as numbers, and a
/// struct with distinct field names as an object in declared order (a
/// struct is a list in Spanner's JSON). Anything unexpected is written as
/// sent, so no value is ever lost.
fn write_nested(out: &mut String, value: &Json, ty: &Type) {
    match (ty.code.as_str(), value) {
        ("ARRAY", Json::Array(items)) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                match ty.element.as_deref() {
                    Some(element) => write_nested(out, item, element),
                    None => out.push_str(&item.to_string()),
                }
            }
            out.push(']');
        }
        ("STRUCT", Json::Array(items)) => {
            let fields = struct_fields(ty);
            let named = !fields.is_empty()
                && fields.len() == items.len()
                && fields
                    .iter()
                    .enumerate()
                    .all(|(i, f)| !f.name.is_empty() && fields[..i].iter().all(|g| g.name != f.name));
            out.push(if named { '{' } else { '[' });
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let field = fields.get(i);
                if named && let Some(field) = field {
                    let _ = write!(out, "{}:", Json::String(field.name.clone()));
                }
                match field {
                    Some(field) => write_nested(out, item, &field.ty),
                    None => out.push_str(&item.to_string()),
                }
            }
            out.push(if named { '}' } else { ']' });
        }
        ("INT64" | "ENUM", Json::String(s)) if s.parse::<i64>().is_ok() => out.push_str(s),
        _ => out.push_str(&value.to_string()),
    }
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

    fn rows(body: &str, cap: usize) -> Result<ResultSet> {
        read(body.as_bytes(), cap, || false)
    }

    const META: &str = r#""metadata": {"rowType": {"fields": [
        {"name": "id", "type": {"code": "INT64"}},
        {"name": "name", "type": {"code": "STRING"}}]}}"#;

    #[test]
    fn values_become_rows_across_messages() {
        let body = format!(r#"[{{{META}, "values": ["1", "Ada", "2"]}}, {{"values": ["Grace"]}}]"#);
        let result = rows(&body, 10).unwrap();
        assert_eq!(result.columns, ["id", "name"]);
        assert_eq!(result.column_types, ["INT64", "STRING"]);
        assert_eq!(
            result.rows,
            [
                vec![Value::Integer(1), Value::Text("Ada".into())],
                vec![Value::Integer(2), Value::Text("Grace".into())]
            ]
        );
        assert!(!result.truncated);
    }

    #[test]
    fn chunked_values_merge_as_documented() {
        let body = format!(
            r#"[{{{META}, "values": ["1", "Hel"], "chunkedValue": true}},
                {{"values": ["lo W"], "chunkedValue": true}},
                {{"values": ["orld", "2", "x"]}}]"#
        );
        let result = rows(&body, 10).unwrap();
        assert_eq!(result.rows[0][1], Value::Text("Hello World".into()));
        assert_eq!(result.rows[1], [Value::Integer(2), Value::Text("x".into())]);
        let examples = [
            (r#""foo""#, r#""bar""#, r#""foobar""#),
            ("[2, 3]", "[4]", "[2, 3, 4]"),
            (r#"["a", "b"]"#, r#"["c", "d"]"#, r#"["a", "bc", "d"]"#),
            (r#"["a", ["b", "c"]]"#, r#"[["d"], "e"]"#, r#"["a", ["b", "cd"], "e"]"#),
            (r#"{"a": "1"}"#, r#"{"b": "2"}"#, r#"{"a": "1", "b": "2"}"#),
            (r#"{"a": "1"}"#, r#"{"a": "2"}"#, r#"{"a": "12"}"#),
            (r#"{"a": ["1"]}"#, r#"{"a": ["2"]}"#, r#"{"a": ["12"]}"#),
        ];
        for (a, b, merged) in examples {
            let parse = |s: &str| serde_json::from_str::<Json>(s).unwrap();
            assert_eq!(merge(parse(a), parse(b)).unwrap(), parse(merged), "{a} + {b}");
        }
        assert!(merge(Json::Bool(true), Json::Bool(false)).is_err());
        assert!(merge(Json::String("a".into()), Json::from(1)).is_err());
    }

    #[test]
    fn every_type_becomes_the_right_cell() {
        let ty = |json: &str| serde_json::from_str::<Type>(json).unwrap();
        let cell_of = |value: Json, t: &str| cell(value, &ty(t));
        assert_eq!(
            cell_of(Json::from("-9223372036854775808"), r#"{"code":"INT64"}"#),
            Value::Integer(i64::MIN)
        );
        assert_eq!(
            cell_of(Json::from(true), r#"{"code":"BOOL"}"#),
            Value::Text("true".into())
        );
        assert_eq!(cell_of(Json::from(1.5), r#"{"code":"FLOAT32"}"#), Value::Real(1.5));
        assert!(matches!(cell_of(Json::from("NaN"), r#"{"code":"FLOAT64"}"#), Value::Real(x) if x.is_nan()));
        assert_eq!(
            cell_of(Json::from("-Infinity"), r#"{"code":"FLOAT64"}"#),
            Value::Real(f64::NEG_INFINITY)
        );
        assert_eq!(
            cell_of(
                Json::from("123.456"),
                r#"{"code":"NUMERIC","typeAnnotation":"PG_NUMERIC"}"#
            ),
            Value::Decimal("123.456".into())
        );
        assert_eq!(cell_of(Json::from("3q0="), r#"{"code":"BYTES"}"#), Value::Blob(2));
        assert_eq!(
            cell_of(Json::from("{\"a\":1}"), r#"{"code":"JSON"}"#),
            Value::Text("{\"a\":1}".into())
        );
        assert_eq!(cell_of(Json::Null, r#"{"code":"STRING"}"#), Value::Null);
        let array = r#"{"code":"ARRAY","arrayElementType":{"code":"INT64"}}"#;
        assert_eq!(
            cell_of(serde_json::json!(["1", null, "3"]), array),
            Value::Text("[1,null,3]".into())
        );
        let structure = r#"{"code":"STRUCT","structType":{"fields":[
            {"name":"z","type":{"code":"INT64"}},{"name":"a","type":{"code":"STRING"}}]}}"#;
        assert_eq!(
            cell_of(serde_json::json!(["7", "x"]), structure),
            Value::Text(r#"{"z":7,"a":"x"}"#.into())
        );
        let unnamed =
            r#"{"code":"STRUCT","structType":{"fields":[{"type":{"code":"INT64"}},{"type":{"code":"BOOL"}}]}}"#;
        assert_eq!(
            cell_of(serde_json::json!(["7", true]), unnamed),
            Value::Text("[7,true]".into())
        );
        assert_eq!(type_name(&ty(structure)), "STRUCT<z INT64, a STRING>");
        assert_eq!(type_name(&ty(array)), "ARRAY<INT64>");
    }

    #[test]
    fn reading_stops_one_row_past_the_cap() {
        let values: Vec<String> = (0..50).map(|i| format!(r#""{i}", "n{i}""#)).collect();
        // Cut off after the values: reading must not need the rest.
        let body = format!(r#"[{{{META}, "values": [{}"#, values.join(","));
        let result = rows(&body, 3).unwrap();
        assert_eq!(result.rows.len(), 3);
        assert!(result.truncated);
        let exact = format!(r#"[{{{META}, "values": ["1", "a", "2", "b"]}}]"#);
        let result = rows(&exact, 2).unwrap();
        assert_eq!(result.rows.len(), 2);
        assert!(!result.truncated);
    }

    #[test]
    fn hostile_replies_are_errors_not_panics() {
        for body in [
            r#"[{"values": ["1"]}]"#,
            r#"[{"metadata": {"rowType": {"fields": []}}, "values": ["1"]}]"#,
            &format!(r#"[{{{META}, "values": ["1"]}}]"#),
            &format!(r#"[{{{META}, "values": ["1", "a"], "chunkedValue": true}}]"#),
            &format!(r#"[{{{META}, "values": [], "chunkedValue": true}}]"#),
            &format!(r#"[{{{META}, "values": ["1", true], "chunkedValue": true}}, {{"values": [false]}}]"#),
            r#"[{"metadata": {"rowType": {"fields": "x"}}}]"#,
        ] {
            assert!(rows(body, 10).is_err(), "{body}");
        }
        let deep = format!(
            r#"[{{"metadata": {{"rowType": {{"fields": [{{"name": "a", "type": {}}}]}}}}}}]"#,
            r#"{"code":"ARRAY","arrayElementType":"#.repeat(200) + "{}" + &"}".repeat(200)
        );
        assert!(rows(&deep, 10).is_err());
    }
}
