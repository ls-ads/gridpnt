//! A node's children as rows.
//!
//! The REST API returns filtered children in no particular order (a JSON
//! object has none), so they are sorted here the way the database orders
//! them: by key, `$key` (keys that are 32-bit integers first, in number
//! order, then the rest as text); by value or by a child (`null`, `false`,
//! `true`, numbers, text, then objects, ties broken by key). Priorities are
//! never read, so `$priority` sorts by key: the server still picks which
//! children come back. With `limitToLast` the last children are kept,
//! otherwise the first.
//!
//! Each child is a row: `$key`, then `$value` when a child is a plain value,
//! then the fields of children that are objects, in name order; nested
//! objects are JSON. `$key` and `$value` are the database's own names for a
//! child's key and value and can never be a stored key, since a key cannot
//! hold `$`. Field names are stored keys and very often data (user ids,
//! encoded emails), so privacy mode shows them by position. (D-024)

use std::cmp::Ordering;
use std::collections::BTreeSet;

use serde_json::Value as Json;

use crate::backend::enterprise::rows::BYTE_LIMIT;
use crate::backend::{ResultSet, Value, documents};
use crate::guard::rtdb::Order;

pub const KEY: &str = "$key";
pub const VALUE: &str = "$value";

/// The children in `reply`: an object's entries, a list's items keyed by
/// index (the database sends a node whose keys are 0, 1, 2 ... as a list),
/// or the node itself when it is a plain value (keyed by `name`).
pub fn children(reply: Json, name: &str) -> Vec<(String, Json)> {
    match reply {
        Json::Null => Vec::new(),
        Json::Object(map) => map.into_iter().collect(),
        Json::Array(items) => items
            .into_iter()
            .enumerate()
            .filter(|(_, v)| !v.is_null())
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        value => vec![(name.to_string(), value)],
    }
}

/// Sort `children` the way the database orders them by `order`.
pub fn sort(children: &mut [(String, Json)], order: &Order) {
    children.sort_by(|(ka, va), (kb, vb)| {
        let by_value = match order {
            Order::Key | Order::Priority => Ordering::Equal,
            Order::Value => compare_values(va, vb),
            Order::Child(path) => compare_values(at(va, path), at(vb, path)),
        };
        by_value.then_with(|| compare_keys(ka, kb))
    });
}

/// A child's value at `path`, or null.
fn at<'a>(value: &'a Json, path: &[String]) -> &'a Json {
    path.iter().fold(value, |v, key| v.get(key).unwrap_or(&Json::Null))
}

fn compare_keys(a: &str, b: &str) -> Ordering {
    match (integer(a), integer(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

/// A key that is a 32-bit integer written plainly (no `+`, no leading zero).
fn integer(key: &str) -> Option<i32> {
    key.parse::<i32>().ok().filter(|n| n.to_string() == key)
}

fn compare_values(a: &Json, b: &Json) -> Ordering {
    let class = |v: &Json| match v {
        Json::Null => 0,
        Json::Bool(false) => 1,
        Json::Bool(true) => 2,
        Json::Number(_) => 3,
        Json::String(_) => 4,
        Json::Array(_) | Json::Object(_) => 5,
    };
    match (a, b) {
        (Json::Number(x), Json::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0));
            x.partial_cmp(&y).unwrap_or(Ordering::Equal)
        }
        (Json::String(x), Json::String(y)) => x.cmp(y),
        _ => class(a).cmp(&class(b)),
    }
}

/// At most `cap` of the sorted `children` as rows: the last ones when the
/// query asked for the last, else the first. `truncated` when there were
/// more.
pub fn table(children: &[(String, Json)], last: bool, cap: usize) -> ResultSet {
    let truncated = children.len() > cap;
    let kept = if last && truncated {
        &children[children.len() - cap..]
    } else {
        &children[..children.len().min(cap)]
    };
    let plain = kept.iter().any(|(_, v)| !v.is_object());
    let fields: BTreeSet<&str> = kept
        .iter()
        .filter_map(|(_, v)| v.as_object())
        .flat_map(|object| object.keys().map(String::as_str))
        .collect();
    let mut columns = vec![KEY.to_string()];
    if plain {
        columns.push(VALUE.to_string());
    }
    columns.extend(fields.iter().map(|f| f.to_string()));
    let mut result = ResultSet {
        column_types: vec![String::new(); columns.len()],
        truncated,
        ..ResultSet::default()
    };
    let mut bytes = 0;
    for (key, value) in kept {
        if bytes > BYTE_LIMIT {
            result.truncated = true;
            break;
        }
        let mut row = vec![Value::Text(key.clone())];
        if plain {
            row.push(if value.is_object() {
                Value::Null
            } else {
                documents::cell(value)
            });
        }
        row.extend(fields.iter().map(|f| documents::cell(&value[*f])));
        bytes += row
            .iter()
            .map(|v| match v {
                Value::Text(s) | Value::Decimal(s) => s.len(),
                _ => 8,
            })
            .sum::<usize>();
        result.rows.push(row);
    }
    result.columns = columns;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn children_are_sorted_as_the_database_orders_them() {
        let mut kids = children(
            json!({"b": {"age": 30}, "10": {"age": 5}, "a": {"age": "x"}, "2": {}, "c": {"age": null}}),
            "users",
        );
        sort(&mut kids, &Order::Key);
        let keys: Vec<&str> = kids.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["2", "10", "a", "b", "c"]);
        sort(&mut kids, &Order::Child(vec!["age".into()]));
        let keys: Vec<&str> = kids.iter().map(|(k, _)| k.as_str()).collect();
        // Missing and null first (by key), then numbers, then text.
        assert_eq!(keys, ["2", "c", "10", "b", "a"]);
        let mut values = children(json!([true, null, 3, "x", false]), "flags");
        sort(&mut values, &Order::Value);
        let keys: Vec<&str> = values.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["4", "0", "2", "3"]);
        assert_eq!(children(json!(5), "count"), [("count".to_string(), json!(5))]);
        assert!(children(Json::Null, "x").is_empty());
        assert_eq!(integer("007"), None);
        assert_eq!(integer("-3"), Some(-3));
    }

    #[test]
    fn rows_name_the_key_the_value_and_the_fields() {
        let kids = vec![
            ("a".to_string(), json!({"name": "Ada", "tags": {"x": true}})),
            ("b".to_string(), json!(7)),
            ("c".to_string(), json!({"age": 3})),
        ];
        let rs = table(&kids, false, 10);
        assert_eq!(rs.columns, ["$key", "$value", "age", "name", "tags"]);
        assert_eq!(
            rs.rows[0],
            [
                Value::Text("a".into()),
                Value::Null,
                Value::Null,
                Value::Text("Ada".into()),
                Value::Text("{\"x\":true}".into())
            ]
        );
        assert_eq!(rs.rows[1][1], Value::Integer(7));
        let first = table(&kids, false, 2);
        assert_eq!((first.rows.len(), first.truncated), (2, true));
        assert_eq!(first.rows[0][0], Value::Text("a".into()));
        let last = table(&kids, true, 2);
        assert_eq!(last.rows[0][0], Value::Text("b".into()));
        assert!(last.truncated);
        let objects = table(&kids[2..], false, 10);
        assert_eq!(objects.columns, ["$key", "age"]);
    }
}
