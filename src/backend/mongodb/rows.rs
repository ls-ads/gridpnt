//! Only accepted rows contribute columns. Keep rows sparse while reading, so a
//! field first seen on the last page does not move every earlier cell.

use super::{
    bson::{Bson, Document},
    scalar::{date_text, decimal_text},
};
use crate::backend::{
    ResultSet, Value,
    cloud_auth::{base64_encode, hex_lower},
};
use serde::{
    Serialize, Serializer,
    ser::{SerializeMap, SerializeSeq},
};
use serde_json::json;
use std::collections::HashMap;
use std::io::{self, Write};

pub(super) const BYTE_LIMIT: usize = 16 * 1024 * 1024;

impl Serialize for Document {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        let mut obj = ser.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            obj.serialize_entry(key, value)?;
        }
        obj.end()
    }
}

impl Serialize for Bson {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        let extended = match self {
            Self::String(value) => return ser.serialize_str(value),
            Self::Double(n) if n.is_finite() => return ser.serialize_f64(*n),
            Self::Int(n) => return ser.serialize_i32(*n),
            Self::Bool(value) => return ser.serialize_bool(*value),
            Self::Null => return ser.serialize_none(),
            Self::Doc(doc) => return doc.serialize(ser),
            Self::Array(items) => {
                let mut seq = ser.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                return seq.end();
            }
            Self::CodeScope(code, scope) => {
                let mut obj = ser.serialize_map(Some(2))?;
                obj.serialize_entry("$code", code)?;
                obj.serialize_entry("$scope", scope)?;
                return obj.end();
            }
            Self::Double(n) => {
                let name = if n.is_nan() {
                    "NaN"
                } else if n.is_sign_negative() {
                    "-Infinity"
                } else {
                    "Infinity"
                };
                json!({"$numberDouble": name})
            }
            Self::Long(n) => json!({"$numberLong": n.to_string()}),
            Self::Decimal(v) => json!({"$numberDecimal": decimal_text(*v)}),
            Self::ObjectId(bytes) => json!({"$oid": hex_lower(bytes)}),
            Self::Binary(kind, bytes) => {
                json!({"$binary": {"subType": format!("{kind:02x}"), "base64": base64_encode(bytes)}})
            }
            Self::Date(ms) => json!({"$date": {"$numberLong": ms.to_string()}}),
            Self::Timestamp { time, increment } => json!({"$timestamp": {"t": time, "i": increment}}),
            Self::Regex(pattern, options) => json!({"$regularExpression": {"pattern": pattern, "options": options}}),
            Self::Code(s) => json!({"$code": s}),
            Self::Symbol(s) => json!({"$symbol": s}),
            Self::DbPointer(ns, id) => json!({"$dbPointer": {"$ref": ns, "$id": {"$oid": hex_lower(id)}}}),
            Self::Undefined => json!({"$undefined": true}),
            Self::Min => json!({"$minKey": 1}),
            Self::Max => json!({"$maxKey": 1}),
        };
        extended.serialize(ser)
    }
}

struct JsonBuffer {
    bytes: Vec<u8>,
    limit: usize,
}
impl Write for JsonBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.limit - self.bytes.len() {
            return Err(io::Error::other("cell too large"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn cell(v: Bson, limit: usize) -> Option<(Value, usize)> {
    let value = match v {
        Bson::Double(n) => Value::Real(n),
        Bson::Int(i) => Value::Integer(i.into()),
        Bson::Long(i) => Value::Integer(i),
        Bson::String(s) | Bson::Code(s) | Bson::Symbol(s) => Value::Text(s),
        Bson::Decimal(v) => Value::Decimal(decimal_text(v)),
        Bson::Bool(b) => Value::Text(b.to_string()),
        Bson::Date(ms) => Value::Text(date_text(ms)),
        Bson::Null => Value::Null,
        Bson::ObjectId(b) => Value::Text(hex_lower(&b)),
        Bson::Binary(4, data) if data.len() == 16 => {
            let s = hex_lower(&data);
            Value::Text(format!(
                "{}-{}-{}-{}-{}",
                &s[..8],
                &s[8..12],
                &s[12..16],
                &s[16..20],
                &s[20..]
            ))
        }
        Bson::Binary(_, data) => Value::Blob(data.len()),
        other => {
            let mut out = JsonBuffer {
                bytes: Vec::new(),
                limit,
            };
            serde_json::to_writer(&mut out, &other).ok()?;
            Value::Text(String::from_utf8(out.bytes).ok()?)
        }
    };
    let bytes = match &value {
        Value::Null => 4,
        Value::Real(_) | Value::Integer(_) => 8,
        Value::Blob(n) => *n,
        Value::Text(s) | Value::Decimal(s) => s.len(),
    };
    // Count a slot even for an empty string or binary value.
    let bytes = bytes.max(4);
    (bytes <= limit).then_some((value, bytes))
}

#[derive(Default)]
pub(super) struct Fields {
    indices: HashMap<String, usize>,
    columns: Vec<(String, Vec<&'static str>)>,
    name_bytes: usize,
}
impl Fields {
    pub fn observe(&mut self, name: String, ty: &'static str) -> usize {
        let index = *self.indices.entry(name.clone()).or_insert_with(|| {
            let index = self.columns.len();
            self.name_bytes += name.len();
            self.columns.push((name, vec![]));
            index
        });
        let types = &mut self.columns[index].1;
        if !types.contains(&ty) {
            types.push(ty);
        }
        index
    }
    pub fn name_bytes(&self) -> usize {
        self.name_bytes
    }
    pub fn len(&self) -> usize {
        self.columns.len()
    }

    pub fn into_columns(mut self) -> Vec<(String, String)> {
        if let Some(index) = self.indices.get("_id") {
            self.columns[..=*index].rotate_right(1);
        }
        self.columns
            .into_iter()
            .map(|(name, types)| (name, types.join(" | ")))
            .collect()
    }
}

#[derive(Default)]
pub(super) struct Grid {
    fields: Fields,
    rows: Vec<Vec<(usize, Value)>>,
    bytes: usize,
}
impl Grid {
    pub fn add(&mut self, doc: Document) -> bool {
        let mut new_names = 0;
        let mut name_bytes = self.fields.name_bytes;
        for (name, _) in &doc.0 {
            if !self.fields.indices.contains_key(name) {
                new_names += 1;
                name_bytes += name.len();
            }
        }
        let width = self.fields.columns.len() + new_names;
        let slots = (self.rows.len() + 1).saturating_mul(width);
        // A sparse collection can produce a huge rectangular grid of absent fields.
        if name_bytes > BYTE_LIMIT || slots > BYTE_LIMIT / 4 {
            return false;
        }
        let mut row = Vec::new();
        let padding = new_names * self.rows.len() + width - doc.0.len();
        let mut used = self.bytes + 4 * padding;
        if used > BYTE_LIMIT {
            return false;
        }
        for (name, v) in doc.0 {
            let ty = v.type_name();
            let Some((v, bytes)) = cell(v, BYTE_LIMIT - used) else {
                return false;
            };
            used += bytes;
            row.push((name, ty, v));
        }
        self.bytes = used;
        self.rows.push(
            row.into_iter()
                .map(|(name, ty, v)| (self.fields.observe(name, ty), v))
                .collect(),
        );
        true
    }
    pub fn finish(self, truncated: bool) -> ResultSet {
        let id = self.fields.indices.get("_id").copied();
        let width = self.fields.columns.len();
        let rows = self
            .rows
            .into_iter()
            .map(|sparse| {
                let mut row = vec![Value::Null; width];
                for (i, v) in sparse {
                    row[i] = v;
                }
                if let Some(index) = id {
                    row[..=index].rotate_right(1);
                }
                row
            })
            .collect();
        let (columns, column_types) = self.fields.into_columns().into_iter().unzip();
        ResultSet {
            columns,
            column_types,
            rows,
            truncated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::mongodb::{bson::doc, scalar};
    #[test]
    fn rich_values_and_nested_extended_json_remain_distinguishable() {
        let blob = Bson::Binary(0x81, vec![1, 2]);
        let mut grid = Grid::default();
        let nested = doc!("oid" => Bson::ObjectId([0xab;12]),"long" => Bson::Long(i64::MAX),"array" => Bson::Array(vec![blob.clone()]));
        assert!(grid.add(doc!("v" => nested,"uuid" => Bson::Binary(4,(0..16).collect()),"m" => Bson::Decimal(scalar::decimal("12.340").unwrap()),"blob" => blob,"code" => Bson::Code("literal()".into()))));
        let row = grid.finish(false).rows.remove(0);
        let Value::Text(json) = &row[0] else { panic!() };
        let json: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(json["long"]["$numberLong"], i64::MAX.to_string());
        assert_eq!(json["oid"]["$oid"], "ab".repeat(12));
        assert_eq!(json["array"][0]["$binary"], json!({"base64":"AQI=","subType":"81"}));
        assert_eq!(row[1], Value::Text("00010203-0405-0607-0809-0a0b0c0d0e0f".into()));
        assert_eq!(row[2], Value::Decimal("12.340".into()));
        assert_eq!(row[3], Value::Blob(2));
        assert_eq!(row[4], Value::Text("literal()".into()));
    }
    #[test]
    fn byte_boundary_also_applies_to_the_first_row() {
        let mut grid = Grid::default();
        assert!(!grid.add(doc!("too_big" => "x".repeat(BYTE_LIMIT+1))));
        assert!(grid.add(doc!("fits" => "x".repeat(BYTE_LIMIT))));
        assert!(!grid.add(doc!("another" => 1)));
        let result = grid.finish(true);
        assert_eq!(result.columns, ["fits"]);
        assert_eq!(result.rows.len(), 1);
    }
}
