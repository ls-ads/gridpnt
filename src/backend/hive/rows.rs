//! Rows from HiveServer2's TRowSet: one typed list per column, with a null
//! bitmap (protocol V6 and later), or one TRow of TColumnValues per row
//! (older servers). Hive sends dates, timestamps, decimals and nested types
//! as strings, so the column's declared type decides how a string is kept.

use super::thrift::{Struct, Value as Thrift};
use crate::backend::enterprise::rows::BYTE_LIMIT;
use crate::backend::{Result, Value};

/// TTypeId values gridpnt reads differently.
const DECIMAL: i32 = 15;
const BINARY: i32 = 9;

/// A result column: its name, TTypeId, and type name for display.
#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub type_id: i32,
    pub type_name: String,
}

/// A column from a TColumnDesc.
pub fn column(desc: &Struct) -> Column {
    let name = desc.string(1).unwrap_or_default();
    // TTypeDesc.types[0] is a TTypeEntry union; a primitive entry holds the type id.
    let entry = desc
        .strukt(2)
        .and_then(|d| d.list(1))
        .and_then(|types| types.first())
        .and_then(|t| match t {
            Thrift::Struct(s) => s.union(),
            _ => None,
        });
    let (type_id, type_name) = match entry {
        Some((1, Thrift::Struct(primitive))) => {
            let id = primitive.i32(1).unwrap_or(7);
            (id, type_name(id).to_string())
        }
        Some((2, _)) => (10, "ARRAY".to_string()),
        Some((3, _)) => (11, "MAP".to_string()),
        Some((4, _)) => (12, "STRUCT".to_string()),
        Some((5, _)) => (13, "UNIONTYPE".to_string()),
        _ => (7, "STRING".to_string()),
    };
    Column {
        name,
        type_id,
        type_name,
    }
}

/// Hive's names for TTypeId values.
pub fn type_name(id: i32) -> &'static str {
    match id {
        0 => "BOOLEAN",
        1 => "TINYINT",
        2 => "SMALLINT",
        3 => "INT",
        4 => "BIGINT",
        5 => "FLOAT",
        6 => "DOUBLE",
        7 => "STRING",
        8 => "TIMESTAMP",
        9 => "BINARY",
        10 => "ARRAY",
        11 => "MAP",
        12 => "STRUCT",
        13 => "UNIONTYPE",
        14 => "USER_DEFINED",
        15 => "DECIMAL",
        16 => "VOID",
        17 => "DATE",
        18 => "VARCHAR",
        19 => "CHAR",
        20 => "INTERVAL_YEAR_MONTH",
        21 => "INTERVAL_DAY_TIME",
        22 => "TIMESTAMP WITH LOCAL TIME ZONE",
        _ => "UNKNOWN",
    }
}

/// Rows of one TRowSet, appended to `rows` until `cap`; true when rows were
/// left over (past the cap or the cell budget).
pub fn append(
    rowset: &Struct,
    columns: &[Column],
    rows: &mut Vec<Vec<Value>>,
    bytes: &mut usize,
    cap: usize,
) -> Result<(usize, bool)> {
    let decoded = match rowset.list(3) {
        Some(columnar) => columnar_rows(columnar, columns)?,
        None => row_based(rowset.list(2).unwrap_or_default(), columns)?,
    };
    let count = decoded.len();
    for row in decoded {
        let size: usize = row.iter().map(size).sum();
        if rows.len() >= cap || (*bytes + size > BYTE_LIMIT && !rows.is_empty()) {
            return Ok((count, true));
        }
        *bytes += size;
        rows.push(row);
    }
    Ok((count, false))
}

fn size(value: &Value) -> usize {
    match value {
        Value::Null => 1,
        Value::Integer(_) | Value::Real(_) | Value::Blob(_) => 8,
        Value::Decimal(s) | Value::Text(s) => s.len(),
    }
}

fn columnar_rows(columnar: &[Thrift], columns: &[Column]) -> Result<Vec<Vec<Value>>> {
    if columnar.len() != columns.len() {
        return Err("the result's columns and rows do not match".into());
    }
    let mut lists = Vec::with_capacity(columns.len());
    for (column, value) in columns.iter().zip(columnar) {
        // TColumn is a union of typed columns: {1: values, 2: nulls}.
        let Thrift::Struct(union) = value else {
            return Err("a result column is not a TColumn".into());
        };
        let Some((kind, Thrift::Struct(typed))) = union.union() else {
            return Err("a result column has no values".into());
        };
        let values = typed.list(1).unwrap_or_default();
        let nulls = typed.binary(2).unwrap_or_default();
        let cells: Vec<Value> = values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let null = nulls.get(i / 8).is_some_and(|byte| byte & (1 << (i % 8)) != 0);
                if null { Value::Null } else { cell(kind, v, column) }
            })
            .collect();
        lists.push(cells);
    }
    let count = lists.first().map_or(0, Vec::len);
    if lists.iter().any(|l| l.len() != count) {
        return Err("the result's columns have different lengths".into());
    }
    let mut rows: Vec<Vec<Value>> = (0..count).map(|_| Vec::with_capacity(lists.len())).collect();
    for list in lists {
        for (row, value) in rows.iter_mut().zip(list) {
            row.push(value);
        }
    }
    Ok(rows)
}

fn row_based(rows: &[Thrift], columns: &[Column]) -> Result<Vec<Vec<Value>>> {
    rows.iter()
        .map(|row| {
            let Thrift::Struct(row) = row else {
                return Err("a result row is not a TRow".to_string());
            };
            let values = row.list(1).unwrap_or_default();
            if values.len() != columns.len() {
                return Err("a result row does not match the columns".to_string());
            }
            Ok(values
                .iter()
                .zip(columns)
                .map(|(value, column)| match value {
                    // TColumnValue is a union of {1: optional value} structs.
                    Thrift::Struct(union) => match union.union() {
                        Some((kind, Thrift::Struct(holder))) => match holder.get(1) {
                            Some(v) => cell(kind, v, column),
                            None => Value::Null,
                        },
                        _ => Value::Null,
                    },
                    _ => Value::Null,
                })
                .collect())
        })
        .collect()
}

/// One value of a column of the given TColumn kind (1 bool .. 8 binary).
fn cell(kind: i16, value: &Thrift, column: &Column) -> Value {
    match (kind, value) {
        (1, Thrift::Bool(b)) => Value::Text(b.to_string()),
        (2, Thrift::Byte(n)) => Value::Integer(i64::from(*n)),
        (3, Thrift::I16(n)) => Value::Integer(i64::from(*n)),
        (4, Thrift::I32(n)) => Value::Integer(i64::from(*n)),
        (5, Thrift::I64(n)) => Value::Integer(*n),
        (6, Thrift::Double(f)) => Value::Real(*f),
        (8, Thrift::Binary(b)) => Value::Blob(b.len()),
        (7, Thrift::Binary(b)) if column.type_id == BINARY => Value::Blob(b.len()),
        (7, Thrift::Binary(b)) => {
            let text = String::from_utf8_lossy(b).into_owned();
            if column.type_id == DECIMAL {
                Value::Decimal(text)
            } else {
                Value::Text(text)
            }
        }
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::super::thrift::{BOOL, I32, STRING};
    use super::*;

    fn desc(name: &str, id: i32) -> Struct {
        let primitive = Struct::new().with(1, Thrift::I32(id));
        let entry = Struct::new().with(1, Thrift::Struct(primitive));
        let type_desc = Struct::new().with(1, Thrift::List(12, vec![Thrift::Struct(entry)]));
        Struct::new()
            .with(1, Thrift::string(name))
            .with(2, Thrift::Struct(type_desc))
            .with(3, Thrift::I32(1))
    }

    fn typed(kind: i16, elem: u8, values: Vec<Thrift>, nulls: &[u8]) -> Thrift {
        let column = Struct::new()
            .with(1, Thrift::List(elem, values))
            .with(2, Thrift::Binary(nulls.to_vec()));
        Thrift::Struct(Struct::new().with(kind, Thrift::Struct(column)))
    }

    #[test]
    fn columnar_rows_keep_types_and_nulls() {
        let columns: Vec<Column> = [desc("id", 3), desc("amount", 15), desc("ok", 0)]
            .iter()
            .map(column)
            .collect();
        assert_eq!(columns[1].type_name, "DECIMAL");
        let rowset = Struct::new()
            .with(1, Thrift::I64(0))
            .with(2, Thrift::List(12, vec![]))
            .with(
                3,
                Thrift::List(
                    12,
                    vec![
                        typed(4, I32, vec![Thrift::I32(1), Thrift::I32(0)], &[0b10]),
                        typed(7, STRING, vec![Thrift::string("12.50"), Thrift::string("")], &[0]),
                        typed(1, BOOL, vec![Thrift::Bool(true), Thrift::Bool(false)], &[0]),
                    ],
                ),
            );
        let (mut rows, mut bytes) = (Vec::new(), 0);
        let (count, left) = append(&rowset, &columns, &mut rows, &mut bytes, 10).unwrap();
        assert_eq!((count, left), (2, false));
        assert_eq!(
            rows[0],
            [
                Value::Integer(1),
                Value::Decimal("12.50".into()),
                Value::Text("true".into())
            ]
        );
        assert_eq!(rows[1][0], Value::Null);
        let (mut capped, mut bytes) = (Vec::new(), 0);
        assert!(append(&rowset, &columns, &mut capped, &mut bytes, 1).unwrap().1);
        assert_eq!(capped.len(), 1);
    }
}
