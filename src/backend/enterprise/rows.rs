//! Typed JSON pages share a single row and byte budget for the whole statement.

use serde_json::Value as Json;

use super::{Result, ResultSet, Value};

pub(in crate::backend) const BYTE_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(in crate::backend) struct Rows {
    pub result: ResultSet,
    keys: Vec<String>,
    bytes: usize,
}

impl Rows {
    pub fn page(&mut self, columns: &Json, types: &Json, rows: &Json, cap: usize) -> Result<()> {
        if let Some(cols) = columns.as_array() {
            let mut names = Vec::new();
            let mut keys = Vec::new();
            let mut declared = Vec::new();
            for (i, c) in cols.iter().enumerate() {
                let name = c
                    .as_str()
                    .or_else(|| text(c, &["columnName", "name", "label"]))
                    .ok_or("missing result column name")?;
                names.push(name.to_owned());
                keys.push(text(c, &["jsonColumnName"]).unwrap_or(name).to_owned());
                declared.push(
                    text(c, &["columnTypeName", "typeName", "dataType", "type"])
                        .or_else(|| types.get(i)?.as_str())
                        .unwrap_or("")
                        .to_owned(),
                );
            }
            if !self.keys.is_empty() && (self.result.columns != names || self.result.column_types != declared) {
                return Err("column metadata changed between result pages".into());
            }
            self.result.columns = names;
            self.result.column_types = declared;
            self.keys = keys;
        }
        let rows = rows.as_array().ok_or("missing result rows")?;
        for row in rows {
            if self.result.rows.len() == cap {
                self.result.truncated = true;
                break;
            }
            if self.keys.is_empty() || !(row.is_object() || row.as_array().is_some_and(|r| r.len() == self.keys.len()))
            {
                return Err("result row does not match column metadata".into());
            }
            let mut decoded = Vec::with_capacity(self.keys.len());
            for (i, (key, ty)) in self.keys.iter().zip(&self.result.column_types).enumerate() {
                let raw = if let Some(obj) = row.as_object() {
                    obj.get(key)
                        .or_else(|| obj.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v))
                        .unwrap_or(&Json::Null)
                } else {
                    &row[i]
                };
                let value = value(raw, ty);
                let size = match &value {
                    Value::Null => 1,
                    Value::Integer(_) | Value::Real(_) => 8,
                    Value::Decimal(s) | Value::Text(s) => s.len(),
                    Value::Blob(n) => *n,
                };
                self.bytes = self.bytes.saturating_add(size);
                if self.bytes > BYTE_LIMIT {
                    self.result.truncated = true;
                    return Ok(());
                }
                decoded.push(value);
            }
            self.result.rows.push(decoded);
        }
        Ok(())
    }
}

pub(in crate::backend) fn text<'a>(obj: &'a Json, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| obj[*key].as_str())
}

pub(in crate::backend) fn number(v: &Json) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}

fn value(raw: &Json, ty: &str) -> Value {
    if raw.is_null() {
        return Value::Null;
    }
    let base = ty.split(['(', ' ']).next().unwrap_or("").to_ascii_uppercase();
    let s = raw.as_str();
    let decimal = matches!(
        base.as_str(),
        "NUMBER" | "DECIMAL" | "NUMERIC" | "DECFLOAT" | "SMALLDECIMAL"
    );
    if decimal {
        if base == "NUMBER"
            && let Some(i) = number(raw)
        {
            return Value::Integer(i);
        }
        return Value::Decimal(s.map_or_else(|| raw.to_string(), str::to_owned));
    }
    if let Some(s) = s {
        match base.as_str() {
            "TINYINT" | "SMALLINT" | "INT" | "INTEGER" | "BIGINT" => {
                if let Ok(i) = s.parse() {
                    return Value::Integer(i);
                }
            }
            "REAL" | "FLOAT" | "DOUBLE" | "BINARY_FLOAT" | "BINARY_DOUBLE" => {
                if let Ok(f) = s.parse() {
                    return Value::Real(f);
                }
            }
            "BINARY" | "VARBINARY" | "RAW" | "BLOB" => {
                let hex = s
                    .strip_prefix("0x")
                    .or_else(|| s.strip_prefix("X'").and_then(|s| s.strip_suffix('\'')));
                if let Some(hex) = hex.or_else(|| (base != "BLOB").then_some(s))
                    && hex.len() % 2 == 0
                    && hex.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Value::Blob(hex.len() / 2);
                }
                if s.len() % 4 == 0 {
                    return Value::Blob((s.len() / 4 * 3).saturating_sub(s.len() - s.trim_end_matches('=').len()));
                }
            }
            _ => (),
        }
        return Value::Text(s.to_owned());
    }
    if let Some(i) = raw.as_i64() {
        Value::Integer(i)
    } else if raw.is_u64() {
        Value::Decimal(raw.to_string())
    } else if let Some(f) = raw.as_f64() {
        Value::Real(f)
    } else {
        Value::Text(raw.to_string())
    }
}

pub(in crate::backend) fn affected(count: Option<i64>) -> ResultSet {
    match count {
        Some(n) => ResultSet {
            columns: vec!["affected_rows".into()],
            column_types: vec!["BIGINT".into()],
            rows: vec![vec![Value::Integer(n)]],
            truncated: false,
        },
        None => ResultSet::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_byte_budget_survives_empty_pages_and_discards_whole_overflow_row() {
        let mut rows = Rows {
            bytes: BYTE_LIMIT - 4,
            ..Rows::default()
        };
        rows.page(
            &json!(["A", "B"]),
            &json!(["VARCHAR", "VARCHAR"]),
            &json!([["α", "β"]]),
            5,
        )
        .unwrap();
        rows.page(&Json::Null, &Json::Null, &json!([]), 5).unwrap();
        assert!(!rows.result.truncated);
        rows.page(&Json::Null, &Json::Null, &json!([["", "x"]]), 5).unwrap();
        assert!(rows.result.truncated);
        assert_eq!(rows.result.rows.len(), 1);
    }
}
