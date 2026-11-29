use super::csv::Output;
use crate::backend::{ResultSet, Value};

pub(super) fn result(output: Output, describe: Option<Output>) -> ResultSet {
    let header_len = output.header.len();
    let described = describe.and_then(|d| columns_and_types(d, header_len));
    let (columns, column_types) = match described {
        Some((names, types)) => (names, types),
        None => (output.header, vec![String::new(); header_len]),
    };
    let rows = output
        .rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .zip(&column_types)
                .map(|(cell, ty)| match cell {
                    None => Value::Null,
                    Some(text) => value(text, ty),
                })
                .collect()
        })
        .collect();
    ResultSet {
        columns,
        column_types,
        rows,
        truncated: output.truncated,
    }
}

/// Extract `(column_names, column_types)` from `DESCRIBE`.
///
/// Using names from `DESCRIBE` both restores duplicate column names (which
/// `SELECT * FROM system.main.query(...)` renames to `a_1`) and populates the
/// header for DuckDB < 1.5, which emits no CSV header when a query returns 0
/// rows.
fn columns_and_types(describe: Output, header_len: usize) -> Option<(Vec<String>, Vec<String>)> {
    if describe.truncated || describe.rows.is_empty() {
        return None;
    }
    // A writer can change a table between processes. When the main query
    // emitted a header, refuse to apply a description of a different width.
    if header_len > 0 && describe.rows.len() != header_len {
        return None;
    }
    let name_idx = describe.header.iter().position(|name| name == "column_name")?;
    let type_idx = describe.header.iter().position(|name| name == "column_type")?;
    let mut names = Vec::with_capacity(describe.rows.len());
    let mut types = Vec::with_capacity(describe.rows.len());
    for mut row in describe.rows {
        names.push(row[name_idx].take().unwrap_or_default());
        types.push(row[type_idx].take().unwrap_or_default());
    }
    Some((names, types))
}

fn value(text: String, ty: &str) -> Value {
    match ty {
        "TINYINT" | "SMALLINT" | "INTEGER" | "BIGINT" | "UTINYINT" | "USMALLINT" | "UINTEGER" => {
            if let Ok(n) = text.parse() {
                return Value::Integer(n);
            }
        }
        "UBIGINT" | "HUGEINT" | "UHUGEINT" => {
            if let Ok(n) = text.parse() {
                return Value::Integer(n);
            }
            let valid = match ty {
                "UBIGINT" => text.parse::<u64>().is_ok(),
                "HUGEINT" => text.parse::<i128>().is_ok(),
                _ => text.parse::<u128>().is_ok(),
            };
            if valid {
                return Value::Decimal(text);
            }
        }
        "FLOAT" | "DOUBLE" => {
            if let Ok(x) = text.parse() {
                return Value::Real(x);
            }
        }
        ty if ty == "DECIMAL" || (ty.starts_with("DECIMAL(") && ty.ends_with(')')) => {
            // Validate without ever rounding the digits through a float.
            let digits = text.strip_prefix(['-', '+']).unwrap_or(&text);
            let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
            if !whole.is_empty() && whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit()) {
                return Value::Decimal(text);
            }
        }
        _ => {}
    }
    Value::Text(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_numbers_and_unknown_types_keep_their_text() {
        for ty in ["INTEGER", "UHUGEINT", "DOUBLE", "DECIMAL(38,2)", ""] {
            assert_eq!(value("oops".into(), ty), Value::Text("oops".into()));
        }
        assert_eq!(value("3.14".into(), ""), Value::Text("3.14".into()));
        assert_eq!(
            value("-18446744073709551616".into(), "HUGEINT"),
            Value::Decimal("-18446744073709551616".into())
        );
        assert_eq!(value("42".into(), "UHUGEINT"), Value::Integer(42));
    }

    #[test]
    fn describe_restores_duplicate_names_and_empty_pre_1_5_headers() {
        let describe = Output {
            header: vec!["column_name".into(), "column_type".into()],
            rows: vec![
                vec![Some("a".into()), Some("INTEGER".into())],
                vec![Some("a".into()), Some("VARCHAR".into())],
            ],
            truncated: false,
        };
        let wrapped_rows = Output {
            header: vec!["a".into(), "a_1".into()],
            rows: vec![vec![Some("1".into()), Some("x".into())]],
            truncated: false,
        };
        let rs = result(wrapped_rows, Some(describe));
        assert_eq!(rs.columns, ["a", "a"]);
        assert_eq!(rs.column_types, ["INTEGER", "VARCHAR"]);
        assert_eq!(rs.rows, [vec![Value::Integer(1), Value::Text("x".into())]]);

        let empty_pre_15 = Output::default();
        let describe_empty = Output {
            header: vec!["column_name".into(), "column_type".into()],
            rows: vec![vec![Some("id".into()), Some("BIGINT".into())]],
            truncated: false,
        };
        let rs_empty = result(empty_pre_15, Some(describe_empty));
        assert_eq!(rs_empty.columns, ["id"]);
        assert_eq!(rs_empty.column_types, ["BIGINT"]);
        assert!(rs_empty.rows.is_empty());
    }
}
