//! Streaming CSV from command-line database clients. Physical lines can split a quoted field, and an
//! empty line is a complete row containing one empty string.

use std::io::{self, BufRead};

use crate::backend::Result;

#[derive(Debug, Default)]
pub(super) struct Output {
    pub header: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub truncated: bool,
}

/// Reads at most `cap` rows and the shared byte budget, whichever comes
/// first; either marks the output truncated. (PERF-003)
pub(super) fn read(reader: impl BufRead, null: &str, cap: usize) -> Result<Output> {
    read_bounded(reader, null, cap, crate::backend::RESULT_BYTE_BUDGET)
}

pub(super) fn read_bounded(reader: impl BufRead, null: &str, cap: usize, mut budget: usize) -> Result<Output> {
    let mut bytes = reader.bytes();
    // Before 1.5 a result with no rows prints nothing, not even the header.
    // (A failure is told apart by the exit status.)
    let Some(header) = record(&mut bytes, &mut budget)? else {
        return Ok(Output::default());
    };
    let mut output = Output {
        header: header.into_iter().map(|field| field.text).collect(),
        ..Output::default()
    };
    loop {
        let row = match record(&mut bytes, &mut budget) {
            Ok(Some(row)) => row,
            Ok(None) => break,
            Err(e) if e == BYTE_LIMIT => {
                output.truncated = true;
                break;
            }
            Err(e) => return Err(e),
        };
        if row.len() != output.header.len() {
            return Err("CSV row has a different number of fields than its header".into());
        }
        if output.rows.len() == cap {
            output.truncated = true;
            break;
        }
        output.rows.push(
            row.into_iter()
                .map(|field| (field.quoted || field.text != null).then_some(field.text))
                .collect(),
        );
    }
    Ok(output)
}

pub(super) struct Field {
    pub text: String,
    /// The field was in double quotes, so even an empty one is a value.
    pub quoted: bool,
}

fn field(bytes: Vec<u8>, quoted: bool) -> Result<Field> {
    let text = String::from_utf8(bytes).map_err(|_| "CSV contains invalid UTF-8")?;
    Ok(Field { text, quoted })
}

const BYTE_LIMIT: &str = "CSV exceeds the result byte limit";

pub(super) fn record(
    bytes: &mut impl Iterator<Item = io::Result<u8>>,
    budget: &mut usize,
) -> Result<Option<Vec<Field>>> {
    let mut fields = Vec::new();
    let mut value = Vec::new();
    let mut quoted = false;
    let mut in_quotes = false;
    loop {
        let Some(byte) = bytes.next().transpose().map_err(|e| e.to_string())? else {
            if fields.is_empty() && value.is_empty() && !quoted {
                return Ok(None);
            }
            break;
        };
        *budget = budget.checked_sub(1).ok_or(BYTE_LIMIT)?;
        match byte {
            b'"' if in_quotes => in_quotes = false,
            _ if in_quotes => value.push(byte),
            b'"' if quoted => {
                // A second quote immediately after the closing quote escapes it.
                value.push(b'"');
                in_quotes = true;
            }
            b'"' if value.is_empty() => {
                quoted = true;
                in_quotes = true;
            }
            b',' => {
                fields.push(field(std::mem::take(&mut value), quoted)?);
                quoted = false;
            }
            b'\n' => break,
            b'\r' => {
                if bytes.next().transpose().map_err(|e| e.to_string())? != Some(b'\n') {
                    return Err("invalid line ending in CSV".into());
                }
                break;
            }
            b'"' => return Err("unexpected quote in CSV".into()),
            _ if quoted => return Err("unexpected text after a quoted CSV field".into()),
            _ => value.push(byte),
        }
    }
    if in_quotes {
        return Err("unterminated quoted field in CSV".into());
    }
    fields.push(field(value, quoted)?);
    Ok(Some(fields))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    #[test]
    fn escapes_and_record_boundaries_survive_small_reads() {
        let csv = "x,x,x\r\n\"a,\"\"b\"\"\",\"雪\r\n☃\",end\r\nn,\"n\",\n";
        let result = read(BufReader::with_capacity(1, csv.as_bytes()), "n", 2).unwrap();
        assert_eq!(result.header, ["x", "x", "x"]);
        assert_eq!(
            result.rows[0],
            [Some("a,\"b\"".into()), Some("雪\r\n☃".into()), Some("end".into())]
        );
        assert_eq!(result.rows[1], [None, Some("n".into()), Some(String::new())]);
        assert!(!result.truncated);
    }

    #[test]
    fn header_empty_lines_and_end_of_stream() {
        let result = read("n\r\n\r\n\nn".as_bytes(), "n", 3).unwrap();
        assert_eq!(result.header, ["n"]); // A header can even be the NULL marker.
        assert_eq!(
            result.rows,
            [vec![Some(String::new())], vec![Some(String::new())], vec![None]]
        );
        assert!(!result.truncated);
        let empty = read("x\n".as_bytes(), "n", 0).unwrap();
        assert!(empty.rows.is_empty() && !empty.truncated);
        assert!(read("x\n\n".as_bytes(), "n", 0).unwrap().truncated);
        assert!(read("x\n1\n2\ninvalid,\"".as_bytes(), "n", 1).unwrap().truncated);
    }

    #[test]
    fn reading_stops_at_the_byte_budget() {
        let row = format!("{}\n", "x".repeat(1023));
        let rows = crate::backend::RESULT_BYTE_BUDGET / 1024 + 10;
        let csv = format!("a\n{}", row.repeat(rows));
        let out = read(csv.as_bytes(), "n", usize::MAX).unwrap();
        assert!(out.truncated && out.rows.len() < rows - 10);
    }

    #[test]
    fn headerless_empty_output_is_an_empty_result() {
        let empty = read("".as_bytes(), "n", 10).unwrap();
        assert!(empty.header.is_empty() && empty.rows.is_empty() && !empty.truncated);
    }

    #[test]
    fn malformed_or_incomplete_output_is_an_error() {
        for input in [
            "x,y\nonly one field\n",
            "x\n\"unfinished",
            "x\na\"b\n",
            "x\n\"a\"b\n",
            "x\ry",
        ] {
            assert!(read(input.as_bytes(), "n", 10).is_err(), "{input:?}");
        }
    }
}
