use super::csv::Output;
use crate::backend::{ResultSet, Value};

pub(super) fn result(output: Output, describe: Option<Output>) -> ResultSet {
    let count = output.header.len();
    let column_types = describe
        .and_then(|d| types(d, count))
        .unwrap_or_else(|| vec![String::new(); count]);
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
        columns: output.header,
        column_types,
        rows,
        truncated: output.truncated,
    }
}

fn types(describe: Output, count: usize) -> Option<Vec<String>> {
    // A writer can change the table between processes. Never apply a partial
    // description to a different number of columns.
    if describe.truncated || describe.rows.len() != count {
        return None;
    }
    let index = describe.header.iter().position(|name| name == "column_type")?;
    Some(
        describe
            .rows
            .into_iter()
            .map(|mut row| row[index].take().unwrap_or_default())
            .collect(),
    )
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
}
