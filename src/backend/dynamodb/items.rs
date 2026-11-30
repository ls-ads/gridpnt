//! DynamoDB items as rows. An item is a map of attribute names to typed values
//! (`{"S": "Ada"}`, `{"N": "42"}`, ...). Columns are the key attributes first,
//! then every other attribute in the order first seen. Numbers stay exact:
//! DynamoDB keeps up to 38 digits, more than an `f64` holds. (D-032)

use serde_json::{Map, Value as Json};

use crate::backend::{ResultSet, Value};

/// Cell bytes kept in memory for one result (~16 MiB).
pub(super) const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;

/// Builds a result from items, one at a time.
pub(super) struct Grid {
    columns: Vec<String>,
    types: Vec<Vec<&'static str>>,
    rows: Vec<Vec<(usize, Value)>>,
    bytes: usize,
}

impl Grid {
    /// Start with `keys` (the table's key attributes) as the first columns.
    pub fn new(keys: &[String]) -> Self {
        Grid {
            columns: keys.to_vec(),
            types: vec![Vec::new(); keys.len()],
            rows: Vec::new(),
            bytes: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Add one item. False when it would pass the byte cap.
    pub fn add(&mut self, item: &Map<String, Json>) -> bool {
        let mut row = Vec::with_capacity(item.len());
        let mut bytes = 0;
        for (name, attribute) in item {
            let index = match self.columns.iter().position(|c| c == name) {
                Some(index) => index,
                None => {
                    self.columns.push(name.clone());
                    self.types.push(Vec::new());
                    self.columns.len() - 1
                }
            };
            let (kind, value) = cell(attribute);
            if !self.types[index].contains(&kind) {
                self.types[index].push(kind);
            }
            bytes += value_bytes(&value);
            row.push((index, value));
        }
        if self.bytes + bytes > RESULT_BYTE_LIMIT && !self.rows.is_empty() {
            return false;
        }
        self.bytes += bytes;
        self.rows.push(row);
        true
    }

    pub fn finish(self, truncated: bool) -> ResultSet {
        // A key column no item had (the query did not select it) is dropped.
        let kept: Vec<usize> = (0..self.columns.len()).filter(|&i| !self.types[i].is_empty()).collect();
        let rows = self
            .rows
            .into_iter()
            .map(|cells| {
                let mut row = vec![Value::Null; self.columns.len()];
                for (index, value) in cells {
                    row[index] = value;
                }
                kept.iter()
                    .map(|&i| std::mem::replace(&mut row[i], Value::Null))
                    .collect()
            })
            .collect();
        ResultSet {
            columns: kept.iter().map(|&i| self.columns[i].clone()).collect(),
            column_types: kept.iter().map(|&i| self.types[i].join(" | ")).collect(),
            rows,
            truncated,
        }
    }
}

/// One attribute: its type letter(s) and its cell.
pub(super) fn cell(attribute: &Json) -> (&'static str, Value) {
    let Some((kind, inner)) = attribute.as_object().and_then(|o| o.iter().next()) else {
        return ("?", Value::Text(attribute.to_string()));
    };
    match kind.as_str() {
        "S" => ("S", Value::Text(inner.as_str().unwrap_or_default().to_string())),
        "N" => ("N", number(inner.as_str().unwrap_or_default())),
        "B" => match inner.as_str().and_then(base64_len) {
            Some(len) => ("B", Value::Blob(len)),
            None => ("B", Value::Text(inner.to_string())),
        },
        "BOOL" => ("BOOL", Value::Text(inner.as_bool().unwrap_or_default().to_string())),
        "NULL" => ("NULL", Value::Null),
        "M" => ("M", Value::Text(plain(attribute).to_string())),
        "L" => ("L", Value::Text(plain(attribute).to_string())),
        "SS" => ("SS", Value::Text(plain(attribute).to_string())),
        "NS" => ("NS", Value::Text(plain(attribute).to_string())),
        "BS" => ("BS", Value::Text(plain(attribute).to_string())),
        _ => ("?", Value::Text(attribute.to_string())),
    }
}

/// A DynamoDB number: an integer when it fits, a float when the float shows
/// exactly the same digits, else its exact text.
fn number(text: &str) -> Value {
    if let Ok(i) = text.parse::<i64>() {
        return Value::Integer(i);
    }
    match text.parse::<f64>() {
        Ok(f) if f.is_finite() && f.to_string() == text => Value::Real(f),
        _ => Value::Decimal(text.to_string()),
    }
}

/// A typed attribute as plain JSON for a cell: `{"M": {"a": {"N": "1"}}}`
/// becomes `{"a": 1}`. Numbers that an `f64` cannot hold exactly stay strings.
pub(super) fn plain(attribute: &Json) -> Json {
    let Some((kind, inner)) = attribute.as_object().and_then(|o| o.iter().next()) else {
        return attribute.clone();
    };
    match kind.as_str() {
        "N" => plain_number(inner.as_str().unwrap_or_default()),
        "NS" => Json::Array(
            inner
                .as_array()
                .into_iter()
                .flatten()
                .map(|n| plain_number(n.as_str().unwrap_or_default()))
                .collect(),
        ),
        "M" => Json::Object(
            inner
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), plain(v)))
                .collect(),
        ),
        "L" => Json::Array(inner.as_array().into_iter().flatten().map(plain).collect()),
        "NULL" => Json::Null,
        // S, B (base64), BOOL, SS and BS are already plain JSON.
        _ => inner.clone(),
    }
}

fn plain_number(text: &str) -> Json {
    if let Ok(i) = text.parse::<i64>() {
        return Json::from(i);
    }
    match text.parse::<f64>().ok().and_then(serde_json::Number::from_f64) {
        Some(n) if n.to_string() == text => Json::Number(n),
        _ => Json::String(text.to_string()),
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
    use serde_json::json;

    #[test]
    fn attributes_keep_their_types_and_exact_numbers() {
        assert_eq!(cell(&json!({"S": "Ada"})), ("S", Value::Text("Ada".into())));
        assert_eq!(cell(&json!({"N": "42"})), ("N", Value::Integer(42)));
        assert_eq!(cell(&json!({"N": "9.5"})), ("N", Value::Real(9.5)));
        assert_eq!(cell(&json!({"N": "1E+2"})), ("N", Value::Decimal("1E+2".into())));
        assert_eq!(
            cell(&json!({"N": "12345678901234567890.123456789"})),
            ("N", Value::Decimal("12345678901234567890.123456789".into()))
        );
        assert_eq!(cell(&json!({"B": "3q0="})), ("B", Value::Blob(2)));
        assert_eq!(cell(&json!({"BOOL": true})), ("BOOL", Value::Text("true".into())));
        assert_eq!(cell(&json!({"NULL": true})), ("NULL", Value::Null));
        assert_eq!(
            cell(&json!({"M": {"a": {"N": "1"}, "b": {"L": [{"S": "x"}, {"N": "0.1"}, {"N": "1e400"}]}}})),
            ("M", Value::Text(r#"{"a":1,"b":["x",0.1,"1e400"]}"#.into()))
        );
        assert_eq!(
            cell(&json!({"SS": ["a", "b"]})),
            ("SS", Value::Text(r#"["a","b"]"#.into()))
        );
        assert_eq!(
            cell(&json!({"NS": ["1", "2.5"]})),
            ("NS", Value::Text("[1,2.5]".into()))
        );
        assert_eq!(cell(&json!("hostile")).0, "?");
    }

    #[test]
    fn keys_come_first_and_columns_follow_first_sight() {
        let mut grid = Grid::new(&["id".to_string()]);
        let items = json!([
            {"name": {"S": "Ada"}, "id": {"S": "1"}},
            {"id": {"S": "2"}, "age": {"N": "36"}, "name": {"N": "7"}},
        ]);
        for item in items.as_array().unwrap() {
            assert!(grid.add(item.as_object().unwrap()));
        }
        let result = grid.finish(false);
        assert_eq!(result.columns, ["id", "name", "age"]);
        let mut unselected = Grid::new(&["id".to_string()]);
        assert!(unselected.add(json!({"name": {"S": "Ada"}}).as_object().unwrap()));
        assert_eq!(unselected.finish(false).columns, ["name"]);
        assert_eq!(result.column_types, ["S", "S | N", "N"]);
        assert_eq!(
            result.rows,
            [
                vec![Value::Text("1".into()), Value::Text("Ada".into()), Value::Null],
                vec![Value::Text("2".into()), Value::Integer(7), Value::Integer(36)],
            ]
        );
    }
}
