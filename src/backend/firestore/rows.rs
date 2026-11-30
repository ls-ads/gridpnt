//! Documents from Firestore's `runQuery`, read while the reply arrives.
//!
//! The reply is a stream of items, most holding one document. Each document
//! becomes a row: `__name__` (the document id, or its full path for a
//! collection-group query), then the union of the documents' top-level
//! fields, in the order they were first seen. Scalars keep their type; arrays,
//! maps and geopoints are compact JSON. Reading stops one document past the
//! row cap, or at 16 MiB of cells, and the connection is dropped. (SAFE-005)

use std::collections::HashMap;
use std::fmt;
use std::io::Read;

use serde::Deserialize;
use serde::de::{self, MapAccess, Visitor};
use serde_json::{Map, Value as Json};

use crate::backend::gcp::base64_len;
use crate::backend::gcp::stream::{self, Handler, STOP};
use crate::backend::{Result, ResultSet, Value};

/// Cell bytes kept in memory for one result (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// The first column of every result.
pub(super) const NAME: &str = "__name__";

/// One document in a `runQuery` item.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Document {
    name: String,
    fields: Fields,
}

/// A document's fields in the order the server sent them.
#[derive(Default)]
struct Fields(Vec<(String, Json)>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Ordered;
        impl<'de> Visitor<'de> for Ordered {
            type Value = Fields;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a map of fields")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Fields, A::Error> {
                let mut fields = Vec::new();
                while let Some(pair) = map.next_entry::<String, Json>()? {
                    fields.push(pair);
                }
                Ok(Fields(fields))
            }
        }
        d.deserialize_map(Ordered)
    }
}

/// How to show a reply's documents.
pub(super) struct Shape<'a> {
    /// The database's `projects/<p>/databases/<d>/documents`.
    pub root: &'a str,
    /// A collection-group query, whose documents are shown by full path.
    pub group: bool,
    /// Fields to show first, in this order.
    pub first: &'a [String],
}

/// Read a reply from `body`, keeping at most `cap` documents. `cancelled`
/// is asked after each item; when it says yes, reading stops.
pub(super) fn read(body: impl Read, shape: &Shape, cap: usize, cancelled: impl Fn() -> bool) -> Result<ResultSet> {
    let mut documents = Documents {
        shape,
        cap,
        grid: Grid::new(shape),
        truncated: false,
        stopped: false,
        cancelled,
    };
    stream::read("Firestore", body, &mut documents)?;
    let truncated = documents.truncated;
    Ok(documents.grid.finish(truncated))
}

struct Documents<'a, C> {
    shape: &'a Shape<'a>,
    cap: usize,
    grid: Grid,
    truncated: bool,
    stopped: bool,
    cancelled: C,
}

impl<C: Fn() -> bool> Handler for Documents<'_, C> {
    fn field<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> std::result::Result<(), A::Error> {
        if key != "document" {
            // readTime, skippedResults, done, transaction, explainMetrics.
            return stream::skip(map);
        }
        let document: Document = map.next_value()?;
        if self.grid.rows.len() >= self.cap {
            return self.stop();
        }
        let mut cells = vec![(NAME.to_string(), self.name_cell(&document.name), self.name_type())];
        for (field, value) in document.fields.0 {
            let (cell, kind) = cell(&value, self.shape.root);
            cells.push((field, cell, kind));
        }
        if !self.grid.add(cells) {
            return self.stop();
        }
        Ok(())
    }

    fn end<E: de::Error>(&mut self) -> std::result::Result<(), E> {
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

impl<C> Documents<'_, C> {
    /// One past a cap: mark the result truncated and stop reading.
    fn stop<E: de::Error>(&mut self) -> std::result::Result<(), E> {
        self.truncated = true;
        self.stopped = true;
        Err(E::custom(STOP))
    }

    /// A document's id, or for a collection-group query its path below the
    /// database, since ids repeat across collections.
    fn name_cell(&self, name: &str) -> Value {
        let below = relative(name, self.shape.root);
        if self.shape.group {
            Value::Text(below.to_string())
        } else {
            Value::Text(below.rsplit('/').next().unwrap_or(below).to_string())
        }
    }

    fn name_type(&self) -> &'static str {
        if self.shape.group {
            "document path"
        } else {
            "document id"
        }
    }
}

/// A document or reference name below the database root, when it is in
/// this database; the full name otherwise.
fn relative<'a>(name: &'a str, root: &str) -> &'a str {
    name.strip_prefix(root)
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(name)
}

/// One field value and the name of its type, from Firestore's
/// `{"<kind>Value": ...}` form.
pub(super) fn cell(value: &Json, root: &str) -> (Value, &'static str) {
    let Some((kind, inner)) = value.as_object().and_then(|object| object.iter().next()) else {
        return (Value::Text(value.to_string()), "unknown");
    };
    match kind.as_str() {
        "nullValue" => (Value::Null, "null"),
        "booleanValue" => (text(inner), "boolean"),
        // int64 travels as a string, so every digit is kept.
        "integerValue" => {
            let parsed = match inner {
                Json::String(s) => s.parse::<i64>().ok(),
                Json::Number(n) => n.as_i64(),
                _ => None,
            };
            (parsed.map_or_else(|| text(inner), Value::Integer), "integer")
        }
        "doubleValue" => (float(inner).map_or_else(|| text(inner), Value::Real), "double"),
        "timestampValue" => (text(inner), "timestamp"),
        "stringValue" => (text(inner), "string"),
        "bytesValue" => (
            inner
                .as_str()
                .and_then(base64_len)
                .map_or_else(|| text(inner), Value::Blob),
            "bytes",
        ),
        "referenceValue" => (
            inner
                .as_str()
                .map_or_else(|| text(inner), |name| Value::Text(relative(name, root).to_string())),
            "reference",
        ),
        "geoPointValue" => (Value::Text(plain(value, root).to_string()), "geopoint"),
        "arrayValue" => (Value::Text(plain(value, root).to_string()), "array"),
        "mapValue" => (Value::Text(plain(value, root).to_string()), "map"),
        _ => (Value::Text(value.to_string()), "unknown"),
    }
}

fn text(value: &Json) -> Value {
    match value {
        Json::String(s) => Value::Text(s.clone()),
        other => Value::Text(other.to_string()),
    }
}

/// A double: a number, or the text `NaN`, `Infinity` or `-Infinity`.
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

/// A Firestore value as the plain JSON a person reads: `18` rather than
/// `{"integerValue": "18"}`. Anything unexpected is kept as sent.
fn plain(value: &Json, root: &str) -> Json {
    let Some((kind, inner)) = value.as_object().and_then(|object| object.iter().next()) else {
        return value.clone();
    };
    match kind.as_str() {
        "nullValue" => Json::Null,
        "integerValue" => inner
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .map_or_else(|| inner.clone(), Json::from),
        "referenceValue" => inner
            .as_str()
            .map_or_else(|| inner.clone(), |name| Json::from(relative(name, root))),
        "arrayValue" => Json::Array(
            inner["values"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| plain(item, root))
                .collect(),
        ),
        "mapValue" => Json::Object(
            inner["fields"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, item)| (key.clone(), plain(item, root)))
                .collect::<Map<String, Json>>(),
        ),
        // booleans, doubles, strings, timestamps, bytes (base64) and geopoints.
        _ => inner.clone(),
    }
}

/// Rows with a column for every field seen, kept sparse until the end.
struct Grid {
    columns: Vec<(String, Vec<&'static str>)>,
    index: HashMap<String, usize>,
    rows: Vec<Vec<(usize, Value)>>,
    bytes: usize,
    name_bytes: usize,
}

impl Grid {
    fn new(shape: &Shape) -> Self {
        let mut grid = Grid {
            columns: Vec::new(),
            index: HashMap::new(),
            rows: Vec::new(),
            bytes: 0,
            name_bytes: 0,
        };
        grid.column(NAME);
        for name in shape.first {
            grid.column(name);
        }
        grid
    }

    fn column(&mut self, name: &str) -> usize {
        if let Some(&at) = self.index.get(name) {
            return at;
        }
        self.name_bytes += name.len();
        self.columns.push((name.to_string(), Vec::new()));
        self.index.insert(name.to_string(), self.columns.len() - 1);
        self.columns.len() - 1
    }

    /// Add one document's cells; false when it would pass a cap. Absent
    /// fields count as four bytes each, so many sparse fields cannot build
    /// a huge grid of NULLs.
    fn add(&mut self, cells: Vec<(String, Value, &'static str)>) -> bool {
        let new: Vec<&str> = cells
            .iter()
            .map(|(name, _, _)| name.as_str())
            .filter(|name| !self.index.contains_key(*name))
            .collect();
        let new_bytes: usize = new.iter().map(|name| name.len()).sum();
        let width = self.columns.len() + new.len();
        let slots = (self.rows.len() + 1).saturating_mul(width);
        if self.name_bytes + new_bytes > RESULT_BYTE_LIMIT || slots > RESULT_BYTE_LIMIT / 4 {
            return false;
        }
        let cell_bytes: usize = cells.iter().map(|(_, value, _)| value_bytes(value)).sum();
        let padding = new.len() * self.rows.len() + width.saturating_sub(cells.len());
        let used = self.bytes + cell_bytes + 4 * padding;
        if used > RESULT_BYTE_LIMIT && !self.rows.is_empty() {
            return false;
        }
        self.bytes = used;
        let row = cells
            .into_iter()
            .map(|(name, value, kind)| {
                let at = self.column(&name);
                let kinds = &mut self.columns[at].1;
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
                (at, value)
            })
            .collect();
        self.rows.push(row);
        true
    }

    /// Field names with the types seen, `__name__` left out: a catalog sample.
    fn field_types(self) -> Vec<(String, String)> {
        self.columns
            .into_iter()
            .skip(1)
            .filter(|(_, kinds)| !kinds.is_empty())
            .map(|(name, kinds)| (name, kinds.join(" | ")))
            .collect()
    }

    fn finish(self, truncated: bool) -> ResultSet {
        let width = self.columns.len();
        let rows = self
            .rows
            .into_iter()
            .map(|sparse| {
                let mut row = vec![Value::Null; width];
                for (at, value) in sparse {
                    row[at] = value;
                }
                row
            })
            .collect();
        let (columns, column_types) = self
            .columns
            .into_iter()
            .map(|(name, kinds)| (name, kinds.join(" | ")))
            .unzip();
        ResultSet {
            columns,
            column_types,
            rows,
            truncated,
        }
    }
}

/// Read a sample of documents and return each top-level field with the
/// value types seen in it.
pub(super) fn sample(
    body: impl Read,
    shape: &Shape,
    cap: usize,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<(String, String)>> {
    let mut documents = Documents {
        shape,
        cap,
        grid: Grid::new(shape),
        truncated: false,
        stopped: false,
        cancelled,
    };
    stream::read("Firestore", body, &mut documents)?;
    Ok(documents.grid.field_types())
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

    const ROOT: &str = "projects/p/databases/(default)/documents";

    fn shape(group: bool, first: &[String]) -> Shape<'_> {
        Shape {
            root: ROOT,
            group,
            first,
        }
    }

    fn document(id: &str, fields: &str) -> String {
        format!(r#"{{"document": {{"name": "{ROOT}/{id}", "fields": {fields}, "createTime": "x"}}, "readTime": "t"}}"#)
    }

    #[test]
    fn one_row_per_document_with_the_union_of_fields() {
        let body = format!(
            "[{}, {}, {{\"readTime\": \"t\", \"done\": true}}]",
            document(
                "people/ada",
                r#"{"name": {"stringValue": "Ada"}, "age": {"integerValue": "36"}}"#
            ),
            document(
                "people/bob",
                r#"{"age": {"doubleValue": 41.5}, "email": {"nullValue": null}}"#
            ),
        );
        let result = read(body.as_bytes(), &shape(false, &[]), 10, || false).unwrap();
        assert_eq!(result.columns, ["__name__", "name", "age", "email"]);
        assert_eq!(
            result.column_types,
            ["document id", "string", "integer | double", "null"]
        );
        assert_eq!(
            result.rows,
            [
                vec![
                    Value::Text("ada".into()),
                    Value::Text("Ada".into()),
                    Value::Integer(36),
                    Value::Null
                ],
                vec![Value::Text("bob".into()), Value::Null, Value::Real(41.5), Value::Null],
            ]
        );
        assert!(!result.truncated);
        // Selected fields come first; a group query shows full paths.
        let first = ["email".to_string()];
        let result = read(body.as_bytes(), &shape(true, &first), 10, || false).unwrap();
        assert_eq!(result.columns[..2], ["__name__", "email"]);
        assert_eq!(result.rows[0][0], Value::Text("people/ada".into()));
    }

    #[test]
    fn every_value_type_becomes_the_right_cell() {
        let cases = [
            (r#"{"nullValue": null}"#, Value::Null, "null"),
            (r#"{"booleanValue": true}"#, Value::Text("true".into()), "boolean"),
            (
                r#"{"integerValue": "-9223372036854775808"}"#,
                Value::Integer(i64::MIN),
                "integer",
            ),
            (r#"{"doubleValue": 9.5}"#, Value::Real(9.5), "double"),
            (
                r#"{"doubleValue": "-Infinity"}"#,
                Value::Real(f64::NEG_INFINITY),
                "double",
            ),
            (
                r#"{"timestampValue": "2024-01-01T00:00:00.123Z"}"#,
                Value::Text("2024-01-01T00:00:00.123Z".into()),
                "timestamp",
            ),
            (r#"{"stringValue": "ünï"}"#, Value::Text("ünï".into()), "string"),
            (r#"{"bytesValue": "3q0="}"#, Value::Blob(2), "bytes"),
            (
                &format!(r#"{{"referenceValue": "{ROOT}/users/alice"}}"#),
                Value::Text("users/alice".into()),
                "reference",
            ),
            (
                r#"{"referenceValue": "projects/other/databases/x/documents/a/b"}"#,
                Value::Text("projects/other/databases/x/documents/a/b".into()),
                "reference",
            ),
            (
                r#"{"geoPointValue": {"latitude": 51.5, "longitude": -0.1}}"#,
                Value::Text(r#"{"latitude":51.5,"longitude":-0.1}"#.into()),
                "geopoint",
            ),
            (
                r#"{"arrayValue": {"values": [{"integerValue": "1"}, {"stringValue": "x"}, {"nullValue": null}]}}"#,
                Value::Text(r#"[1,"x",null]"#.into()),
                "array",
            ),
            (r#"{"arrayValue": {}}"#, Value::Text("[]".into()), "array"),
            (
                r#"{"mapValue": {"fields": {"b": {"booleanValue": false}, "a": {"mapValue": {}}}}}"#,
                Value::Text(r#"{"a":{},"b":false}"#.into()),
                "map",
            ),
            (
                r#"{"vectorValue": [1]}"#,
                Value::Text(r#"{"vectorValue":[1]}"#.into()),
                "unknown",
            ),
        ];
        for (json, expected, kind) in cases {
            let value: Json = serde_json::from_str(json).unwrap();
            assert_eq!(cell(&value, ROOT), (expected, kind), "{json}");
        }
    }

    #[test]
    fn reading_stops_one_document_past_the_cap() {
        let documents: Vec<String> = (0..30)
            .map(|i| document(&format!("many/d{i}"), r#"{"n": {"integerValue": "1"}}"#))
            .collect();
        // Cut off after the documents: reading must not need the rest.
        let body = format!("[{}", documents.join(","));
        let result = read(body.as_bytes(), &shape(false, &[]), 4, || false).unwrap();
        assert_eq!(result.rows.len(), 4);
        assert!(result.truncated);
        let exact = format!("[{}]", documents[..4].join(","));
        let result = read(exact.as_bytes(), &shape(false, &[]), 4, || false).unwrap();
        assert_eq!(result.rows.len(), 4);
        assert!(!result.truncated);
    }

    #[test]
    fn sparse_fields_cannot_build_a_huge_grid() {
        // 1,000 new fields a document pass the cell budget within 65 documents.
        let documents: Vec<String> = (0..100)
            .map(|i| {
                let fields: Vec<String> = (0..1_000)
                    .map(|j| format!(r#""f{i}_{j}": {{"nullValue": null}}"#))
                    .collect();
                document(&format!("wide/d{i}"), &format!("{{{}}}", fields.join(",")))
            })
            .collect();
        let body = format!("[{}]", documents.join(","));
        let result = read(body.as_bytes(), &shape(false, &[]), 10_000, || false).unwrap();
        assert!(result.truncated);
        assert!(result.rows.len() * result.columns.len() <= RESULT_BYTE_LIMIT / 4);
    }

    #[test]
    fn an_empty_result_and_hostile_replies() {
        let empty = r#"[{"readTime": "2024-01-01T00:00:00Z", "done": true}]"#;
        let result = read(empty.as_bytes(), &shape(false, &[]), 10, || false).unwrap();
        assert_eq!(result.columns, ["__name__"]);
        assert!(result.rows.is_empty());
        for body in [
            "",
            "[{\"document\": 5}]",
            "[{\"document\": {\"fields\": []}}]",
            "{\"result\": []}",
        ] {
            assert!(
                read(body.as_bytes(), &shape(false, &[]), 10, || false).is_err(),
                "{body}"
            );
        }
    }
}
