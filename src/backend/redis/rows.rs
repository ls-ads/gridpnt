//! Turn a reply into rows while it is still on the socket. Column names are
//! fixed even for maps: a field name is data and belongs in a cell.

use std::io::BufRead;

use super::resp::{self, BYTE_LIMIT, Error, Group, Head, Reply, Result, invalid};
use crate::backend::{ResultSet, Value};

fn grid(names: &[&str]) -> ResultSet {
    ResultSet {
        columns: names.iter().map(|s| s.to_string()).collect(),
        column_types: names
            .iter()
            .map(|s| match *s {
                "index" => "integer".into(),
                "next_cursor" => "cursor".into(),
                _ => "RESP".into(),
            })
            .collect(),
        ..ResultSet::default()
    }
}

/// The cursor is an unsigned 64-bit decimal string, including on RESP3.
pub(super) fn scan_body(r: &mut impl BufRead, first: Head) -> Result<(String, usize)> {
    if !matches!(first, Head::Group(Group::Array, 2)) {
        return Err(invalid("expected a scan response"));
    }
    let cursor = resp::cursor(r).map_err(Error::inside_aggregate)?;
    let Head::Group(Group::Array, count) = resp::head(r, BYTE_LIMIT).map_err(Error::inside_aggregate)? else {
        return Err(invalid("expected an array of scan entries"));
    };
    Ok((cursor, count))
}

pub(super) fn read(r: &mut impl BufRead, args: &[Vec<u8>], cap: usize) -> Result<ResultSet> {
    let cmd = args[0].as_slice();
    let first = match resp::head(r, BYTE_LIMIT) {
        Err(Error::Limit) => {
            return Ok(ResultSet {
                truncated: true,
                ..grid(&["value"])
            });
        }
        other => other?,
    };
    let mut remaining = BYTE_LIMIT;
    let mut cursor = None;
    if cmd == b"GRAPH.RO_QUERY"
        && let Head::Group(_, 3) = first
    {
        return graph(r, cap, &mut remaining);
    }
    let (mut result, count, pairs) = match first {
        Head::Group(_, _) if matches!(cmd, b"SCAN" | b"SSCAN" | b"HSCAN" | b"ZSCAN") => {
            let (next, count) = scan_body(r, first)?;
            cursor = Some(next);
            // MATCH consumes its pattern, even if the pattern is the word NOVALUES.
            let no_values = cmd == b"HSCAN"
                && args
                    .get(3..)
                    .unwrap_or_default()
                    .chunks(2)
                    .any(|o| o[0].eq_ignore_ascii_case(b"NOVALUES"));
            let names: &[_] = match cmd {
                b"HSCAN" if !no_values => &["field", "value", "next_cursor"],
                b"ZSCAN" => &["member", "score", "next_cursor"],
                b"SSCAN" => &["member", "next_cursor"],
                b"HSCAN" => &["field", "next_cursor"],
                _ => &["key", "next_cursor"],
            };
            (grid(names), count, names.len() == 3)
        }
        Head::Group(kind, count) => {
            let fields = matches!(cmd, b"HGETALL" | b"FT.INFO")
                || (cmd == b"XINFO" && args.get(1).is_some_and(|sub| sub.eq_ignore_ascii_case(b"STREAM")));
            let pairs = kind == Group::Map || (kind == Group::Array && fields);
            (
                grid(if pairs {
                    &["field", "value"]
                } else {
                    &["index", "value"]
                }),
                count,
                pairs,
            )
        }
        Head::Scalar(value) => {
            let mut result = grid(&["value"]);
            let row = cell(value, &mut remaining).map(|v| vec![v]);
            append(&mut result, row, cap)?;
            return Ok(result);
        }
    };
    if pairs && count % 2 != 0 {
        return Err(invalid("unpaired field and value"));
    }
    if count == 0
        && let Some(next) = &cursor
        && next != "0"
    {
        // A sparse SCAN can have a continuation even when it returned no keys.
        let mut row = vec![Value::Null; result.columns.len() - 1];
        row.push(Value::Text(next.clone()));
        append(&mut result, Ok(row), cap)?;
    }
    for index in 0..if pairs { count / 2 } else { count } {
        let row = (|| {
            let mut row = Vec::new();
            if !pairs && cursor.is_none() {
                charge(&mut remaining, 8)?;
                row.push(Value::Integer(index as i64));
            }
            row.push(read_cell(r, &mut remaining)?);
            if pairs {
                row.push(read_cell(r, &mut remaining)?);
            }
            if let Some(next) = &cursor {
                charge(&mut remaining, next.len())?;
                row.push(Value::Text(next.clone()));
            }
            Ok(row)
        })();
        if !append(&mut result, row, cap)? {
            break;
        }
    }
    Ok(result)
}

fn append(grid: &mut ResultSet, row: Result<Vec<Value>>, cap: usize) -> Result<bool> {
    match row {
        Ok(row) if grid.rows.len() < cap => {
            grid.rows.push(row);
            Ok(true)
        }
        Ok(_) | Err(Error::Limit) => {
            grid.truncated = true;
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// FalkorDB's reply to a graph query: `[header, rows, statistics]`. The
/// header's names (written in the query's RETURN) become the columns, and
/// each row its cells; the statistics are read and dropped. (DB-042)
fn graph(r: &mut impl BufRead, cap: usize, remaining: &mut usize) -> Result<ResultSet> {
    let Head::Group(_, columns) = resp::head(r, *remaining)? else {
        return Err(invalid("expected FalkorDB's column header"));
    };
    let mut names = Vec::with_capacity(columns);
    for _ in 0..columns {
        names.push(match read_cell(r, remaining)? {
            Value::Text(name) => name,
            _ => return Err(invalid("expected a FalkorDB column name")),
        });
    }
    let mut result = ResultSet {
        column_types: vec!["RESP".into(); names.len()],
        columns: names,
        ..ResultSet::default()
    };
    let Head::Group(_, rows) = resp::head(r, *remaining)? else {
        return Err(invalid("expected FalkorDB's rows"));
    };
    for _ in 0..rows {
        let row = (|| {
            let Head::Group(_, cells) = resp::head(r, *remaining)? else {
                return Err(invalid("expected a FalkorDB row"));
            };
            (0..cells).map(|_| read_cell(r, remaining)).collect()
        })();
        // The connection is dropped when the cap leaves the reply unread.
        if !append(&mut result, row, cap)? {
            return Ok(result);
        }
    }
    let Head::Group(_, stats) = resp::head(r, *remaining)? else {
        return Err(invalid("expected FalkorDB's statistics"));
    };
    for _ in 0..stats {
        read_cell(r, remaining)?;
    }
    Ok(result)
}

fn charge(remaining: &mut usize, n: usize) -> Result<()> {
    *remaining = remaining.checked_sub(n).ok_or(Error::Limit)?;
    Ok(())
}

fn read_cell(r: &mut impl BufRead, remaining: &mut usize) -> Result<Value> {
    match resp::head(r, *remaining).map_err(Error::inside_aggregate)? {
        Head::Scalar(v) => cell(v, remaining),
        Head::Group(kind, count) => {
            let json = super::json::group(r, kind, count, *remaining)?;
            charge(remaining, json.len())?;
            Ok(Value::Text(json))
        }
    }
}

fn cell(reply: Reply, remaining: &mut usize) -> Result<Value> {
    let value = match reply {
        Reply::Bytes(b) => match String::from_utf8(b) {
            Ok(s) => Value::Text(s),
            Err(e) => Value::Blob(e.as_bytes().len()),
        },
        Reply::Int(n) => Value::Integer(n),
        Reply::Double(n) => Value::Real(n),
        Reply::Bool(b) => Value::Text(b.to_string()),
        Reply::Big(s) => Value::Decimal(s),
        Reply::Null => Value::Null,
        Reply::Group(..) => return Err(invalid("expected a scalar")),
    };
    charge(
        remaining,
        match &value {
            Value::Integer(_) | Value::Real(_) => 8,
            Value::Decimal(s) | Value::Text(s) => s.len(),
            Value::Blob(n) => *n,
            Value::Null => 0,
        },
    )?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::read;
    use crate::backend::Value;

    #[test]
    fn a_falkordb_reply_becomes_a_table_named_by_its_header() {
        let reply = b"*3\r\n*2\r\n$6\r\np.name\r\n$5\r\np.age\r\n*2\r\n*2\r\n$3\r\nAda\r\n:36\r\n*2\r\n$5\r\nGrace\r\n:85\r\n*1\r\n$9\r\nstats: ok\r\n";
        let args = [
            b"GRAPH.RO_QUERY".to_vec(),
            b"social".to_vec(),
            b"MATCH (p) RETURN p".to_vec(),
        ];
        let table = read(&mut &reply[..], &args, 10).unwrap();
        assert_eq!(table.columns, ["p.name", "p.age"]);
        assert_eq!(
            table.rows,
            [
                vec![Value::Text("Ada".into()), Value::Integer(36)],
                vec![Value::Text("Grace".into()), Value::Integer(85)],
            ]
        );
        assert!(!table.truncated);
        let capped = read(&mut &reply[..], &args, 1).unwrap();
        assert_eq!(capped.rows.len(), 1);
        assert!(capped.truncated);
    }
}
