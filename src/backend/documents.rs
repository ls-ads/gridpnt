//! JSON documents as a table, for the document stores (SurrealDB, ArangoDB,
//! CouchDB, Couchbase): the union of the documents' top-level keys as
//! columns, in the order the server sent them when it is known (a query's
//! projection order), otherwise identity keys (`id`, `_id`, `_key`, `_rev`)
//! first and the rest in name order; scalar values typed, nested values as
//! compact JSON. A list of plain values (`RETURN 1`, `SELECT RAW name`)
//! becomes one `value` column.

use std::collections::BTreeSet;

use serde_json::Value as Json;

use super::enterprise::rows::BYTE_LIMIT;
use super::{ResultSet, Value};

const IDENTITY: &[&str] = &["id", "_id", "_key", "_rev"];

/// At most `cap` documents as rows; `truncated` when there were more.
/// `order` is the keys as the server sent them, or empty if not known. No
/// documents make no columns, since there is nothing to name them after.
pub fn table(docs: &[Json], order: &[String], cap: usize) -> ResultSet {
    let mut result = ResultSet::default();
    if docs.is_empty() {
        return result;
    }
    // Objects become columns; nulls among them are empty rows. Anything else,
    // or nulls alone, is a list of values.
    let objects = docs.iter().all(|d| d.is_object() || d.is_null()) && docs.iter().any(Json::is_object);
    let mut bytes = 0;
    if !objects {
        result.columns = vec!["value".into()];
        result.column_types = vec![String::new()];
        for doc in docs {
            if result.rows.len() >= cap || bytes > BYTE_LIMIT {
                result.truncated = true;
                break;
            }
            let value = cell(doc);
            bytes += size(&value);
            result.rows.push(vec![value]);
        }
        return result;
    }
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for doc in docs.iter().take(cap) {
        keys.extend(doc.as_object().into_iter().flatten().map(|(k, _)| k.as_str()));
    }
    let mut columns: Vec<&str> = if order.is_empty() {
        IDENTITY.iter().copied().filter(|k| keys.contains(k)).collect()
    } else {
        order.iter().map(String::as_str).filter(|k| keys.contains(k)).collect()
    };
    let placed: BTreeSet<&str> = columns.iter().copied().collect();
    columns.extend(keys.iter().copied().filter(|k| !placed.contains(k)));
    result.columns = columns.iter().map(|c| c.to_string()).collect();
    result.column_types = vec![String::new(); columns.len()];
    for doc in docs {
        if result.rows.len() >= cap || bytes > BYTE_LIMIT {
            result.truncated = true;
            break;
        }
        let row: Vec<Value> = columns.iter().map(|c| cell(&doc[*c])).collect();
        bytes += row.iter().map(size).sum::<usize>();
        result.rows.push(row);
    }
    result
}

/// One JSON value as a cell: nested values as compact JSON.
pub fn cell(value: &Json) -> Value {
    match value {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Text(b.to_string()),
        Json::Number(n) => match n.as_i64() {
            Some(i) => Value::Integer(i),
            None => n.as_f64().map_or(Value::Decimal(n.to_string()), Value::Real),
        },
        Json::String(s) => Value::Text(s.clone()),
        other => Value::Text(other.to_string()),
    }
}

fn size(value: &Value) -> usize {
    match value {
        Value::Text(s) | Value::Decimal(s) => s.len(),
        _ => 8,
    }
}

/// A short type name for a sampled JSON value, for catalog details.
pub fn type_name(value: &Json) -> &'static str {
    match value {
        Json::Null => "null",
        Json::Bool(_) => "boolean",
        Json::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Json::Number(_) => "number",
        Json::String(_) => "string",
        Json::Array(_) => "array",
        Json::Object(_) => "object",
    }
}

/// Field names and the types seen for them in sampled documents.
pub fn fields(docs: &[Json]) -> Vec<(String, String)> {
    let mut seen: std::collections::BTreeMap<String, BTreeSet<&'static str>> = Default::default();
    for doc in docs {
        for (key, value) in doc.as_object().into_iter().flatten() {
            let types = seen.entry(key.clone()).or_default();
            if !value.is_null() {
                types.insert(type_name(value));
            }
        }
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for key in IDENTITY {
        if let Some(types) = seen.remove(*key) {
            out.push((key.to_string(), join(&types)));
        }
    }
    out.extend(seen.into_iter().map(|(k, types)| (k, join(&types))));
    out
}

fn join(types: &BTreeSet<&str>) -> String {
    if types.is_empty() {
        "null".into()
    } else {
        types.iter().copied().collect::<Vec<_>>().join(" | ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn documents_become_rows_with_identity_first() {
        let docs = [
            json!({"name": "Ada", "_key": "1", "tags": ["a"]}),
            json!({"_key": "2", "age": 3}),
        ];
        let rs = table(&docs, &[], 10);
        assert_eq!(rs.columns, ["_key", "age", "name", "tags"]);
        assert_eq!(rs.rows[0][3], Value::Text("[\"a\"]".into()));
        assert_eq!(rs.rows[1][2], Value::Null);
        assert!(table(&docs, &[], 1).truncated);
        let ordered = table(&docs, &["name".into(), "_key".into()], 10);
        assert_eq!(ordered.columns, ["name", "_key", "age", "tags"]);
        assert!(table(&[], &[], 10).columns.is_empty());
        let nulls = table(&[Json::Null], &[], 10);
        assert_eq!((nulls.columns.len(), &nulls.rows[0][0]), (1, &Value::Null));
        let scalars = table(&[json!(1), json!("x")], &[], 10);
        assert_eq!(scalars.columns, ["value"]);
        assert_eq!(scalars.rows[1][0], Value::Text("x".into()));
        let f = fields(&docs);
        assert_eq!(f[0], ("_key".to_string(), "string".to_string()));
        assert_eq!(f.iter().find(|(k, _)| k == "age").unwrap().1, "integer");
    }
}
