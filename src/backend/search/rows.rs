//! Rows from ES|QL and from OpenSearch SQL, kept within the row and byte caps.
//!
//! Both engines stop at 10,000 rows on their own and do not always say so, so
//! a result that reaches that size is reported as possibly cut off.

use serde_json::Value as Json;

use crate::backend::{Result, ResultSet, Value};

/// Elasticsearch and OpenSearch return at most this many rows by default.
pub(super) const SERVER_ROW_LIMIT: usize = 10_000;
/// Cell bytes kept in memory for one result (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;

/// `{"columns": [{"name", "type"}], "values": [[...]]}` from `POST /_query`.
pub(super) fn esql(reply: &Json, cap: usize) -> Result<ResultSet> {
    let columns = reply["columns"].as_array().ok_or("ES|QL reply has no columns")?;
    let names = columns
        .iter()
        .map(|c| c["name"].as_str().unwrap_or("").to_string())
        .collect();
    let types = columns
        .iter()
        .map(|c| c["type"].as_str().unwrap_or("").to_string())
        .collect();
    let rows = reply["values"].as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(table(names, types, rows, cap))
}

/// `{"schema": [{"name", "alias"?, "type"}], "datarows": [[...]]}` from
/// OpenSearch SQL. An alias, when given, is the column's display name.
pub(super) fn jdbc(reply: &Json, cap: usize) -> Result<ResultSet> {
    let schema = reply["schema"].as_array().ok_or("OpenSearch SQL reply has no schema")?;
    let names = schema
        .iter()
        .map(|c| c["alias"].as_str().or(c["name"].as_str()).unwrap_or("").to_string())
        .collect();
    let types = schema
        .iter()
        .map(|c| c["type"].as_str().unwrap_or("").to_string())
        .collect();
    let rows = reply["datarows"].as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(table(names, types, rows, cap))
}

fn table(columns: Vec<String>, column_types: Vec<String>, raw_rows: &[Json], cap: usize) -> ResultSet {
    let mut rows = Vec::with_capacity(raw_rows.len().min(cap));
    let mut bytes = 0usize;
    let mut truncated = raw_rows.len() > cap || raw_rows.len() >= SERVER_ROW_LIMIT;
    for raw in raw_rows.iter().take(cap) {
        let cells = raw.as_array().map(Vec::as_slice).unwrap_or_default();
        let row: Vec<Value> = (0..columns.len())
            .map(|i| cell(cells.get(i).unwrap_or(&Json::Null), &column_types[i]))
            .collect();
        let row_bytes: usize = row.iter().map(value_bytes).sum();
        if bytes + row_bytes > RESULT_BYTE_LIMIT && !rows.is_empty() {
            truncated = true;
            break;
        }
        bytes += row_bytes;
        rows.push(row);
    }
    ResultSet {
        columns,
        column_types,
        rows,
        truncated,
    }
}

/// One value, read by the column's declared type. A field with several
/// values comes back as an array and is shown as JSON, like an object.
fn cell(value: &Json, declared: &str) -> Value {
    match value {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Text(b.to_string()),
        Json::Number(n) => match declared {
            "double" | "float" | "half_float" | "scaled_float" => {
                n.as_f64().map_or(Value::Decimal(n.to_string()), Value::Real)
            }
            _ => match n.as_i64() {
                Some(i) => Value::Integer(i),
                // `unsigned_long` above i64, exactly as sent.
                None if n.is_u64() => Value::Decimal(n.to_string()),
                None => n.as_f64().map_or(Value::Decimal(n.to_string()), Value::Real),
            },
        },
        Json::String(text) if declared == "binary" => match base64_len(text) {
            Some(len) => Value::Blob(len),
            None => Value::Text(text.clone()),
        },
        Json::String(text) => Value::Text(text.clone()),
        Json::Array(_) | Json::Object(_) => Value::Text(value.to_string()),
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
    fn esql_values_keep_their_types() {
        let reply = json!({
            "columns": [
                {"name": "id", "type": "long"}, {"name": "big", "type": "unsigned_long"},
                {"name": "ratio", "type": "double"}, {"name": "flag", "type": "boolean"},
                {"name": "tag", "type": "keyword"}, {"name": "flat", "type": "flattened"},
                {"name": "blob", "type": "unsupported"}, {"name": "missing", "type": "keyword"}
            ],
            "values": [[1, 18446744073709551615u64, 9.5, true, ["a", "b"], {"k": "v"}, null]]
        });
        let result = esql(&reply, 10).unwrap();
        assert_eq!(
            result.rows[0],
            [
                Value::Integer(1),
                Value::Decimal("18446744073709551615".into()),
                Value::Real(9.5),
                Value::Text("true".into()),
                Value::Text(r#"["a","b"]"#.into()),
                Value::Text(r#"{"k":"v"}"#.into()),
                Value::Null,
                Value::Null,
            ]
        );
        assert!(!result.truncated);
    }

    #[test]
    fn caps_and_the_server_limit_mark_results_cut_off() {
        let reply = |n: usize| json!({"columns": [{"name": "i", "type": "long"}], "values": (0..n).map(|i| json!([i])).collect::<Vec<_>>()});
        let capped = esql(&reply(6), 5).unwrap();
        assert_eq!((capped.rows.len(), capped.truncated), (5, true));
        let exact = esql(&reply(5), 5).unwrap();
        assert_eq!((exact.rows.len(), exact.truncated), (5, false));
        // Elasticsearch stops at 10,000 rows without saying so.
        let full = esql(&reply(SERVER_ROW_LIMIT), 10_000).unwrap();
        assert!(full.truncated);
    }

    #[test]
    fn opensearch_uses_aliases_and_counts_binary_bytes() {
        let reply = json!({
            "schema": [{"name": "1", "alias": "i", "type": "integer"}, {"name": "blob", "type": "binary"},
                       {"name": "items", "type": "nested"}],
            "datarows": [[1, "3q0=", [{"sku": "x"}]], [2, "not base64!", null]]
        });
        let result = jdbc(&reply, 10).unwrap();
        assert_eq!(result.columns, ["i", "blob", "items"]);
        assert_eq!(
            result.rows[0],
            [
                Value::Integer(1),
                Value::Blob(2),
                Value::Text(r#"[{"sku":"x"}]"#.into())
            ]
        );
        assert_eq!(result.rows[1][1], Value::Text("not base64!".into()));
    }
}
