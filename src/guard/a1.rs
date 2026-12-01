//! An A1-style range: how a query names cells in Google Sheets and in Excel
//! Online workbooks, which share it. (DB-049, D-042)
//!
//! A query is one sheet and, after `!`, at most one rectangle of cells:
//!
//! - `People`, `'My Sheet'`: every cell of the sheet;
//! - `People!A1:D50`, `People!B2`: a rectangle, or one cell;
//! - `People!A:D`, `People!2:5`: whole columns, or whole rows;
//! - `People!A5:D`: columns A to D from row 5 down.
//!
//! A sheet name that is not plain ASCII letters, digits and `_`, or that a
//! spreadsheet would read as a cell (`A1`) or an R1C1 reference (`R2C3`), is
//! quoted with `'`, a quote inside it doubled: `'Jon''s Data'!A1`. Nothing
//! else is accepted: no formula (`=`), no URL, no second range, no `$` or
//! R1C1 reference, no named range and no range that leaves the server to
//! pick the sheet.
//!
//! Reading cells changes nothing, so the point of being this strict is that
//! gridpnt reads exactly what the query names. The backends never send the
//! text as written: they send the sheet name quoted and cell addresses
//! built from the numbers parsed here, bounded by the row cap.

use super::{Kind, Verdict};

/// The widest sheet: column ZZZ, Google Sheets' limit (Excel stops at XFD).
pub const MAX_COLUMN: u32 = 18_278;
/// The longest sheet: ten million rows, Google Sheets' cell limit.
pub const MAX_ROW: u32 = 10_000_000;
/// The longest sheet name accepted. Excel allows 31 characters and Google
/// Sheets 100; anything longer is not a sheet name.
const MAX_NAME_CHARS: usize = 255;

const FORMS: &str = "cells are written A1, A1:D50, A:D, 2:5 or A5:D";

/// A checked range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub sheet: String,
    /// The first and last column (1 is A), or `None` for every column.
    pub columns: Option<(u32, u32)>,
    /// The first row (1 is the top) and the last, or `None` for no end.
    pub rows: (u32, Option<u32>),
}

pub(super) fn classify(text: &str) -> Verdict {
    match parse(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

/// Check `text` and return the range it names.
pub fn parse(text: &str) -> Result<Range, String> {
    let text = text.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'));
    if text.is_empty() {
        return Err("name a sheet, such as People, People!A1:D50 or 'My Sheet'!B:D".into());
    }
    let (sheet, rest) = sheet_name(text)?;
    let Some(cells) = rest.strip_prefix('!') else {
        return if rest.is_empty() {
            Ok(Range {
                sheet,
                columns: None,
                rows: (1, None),
            })
        } else {
            Err(format!("unexpected `{rest}` after the sheet name (write Sheet!A1:D50)"))
        };
    };
    let (columns, rows) = match cells.split_once(':') {
        None => match cell(cells)? {
            (Some(column), Some(row)) => (Some((column, column)), (row, Some(row))),
            _ => return Err(format!("one cell is written with its column and row, as B2; {FORMS}")),
        },
        Some((first, last)) => match (cell(first)?, cell(last)?) {
            ((Some(c1), Some(r1)), (Some(c2), Some(r2))) => (Some(ordered(c1, c2)), (r1.min(r2), Some(r1.max(r2)))),
            ((Some(c1), None), (Some(c2), None)) => (Some(ordered(c1, c2)), (1, None)),
            ((None, Some(r1)), (None, Some(r2))) => (None, (r1.min(r2), Some(r1.max(r2)))),
            ((Some(c1), Some(r1)), (Some(c2), None)) => (Some(ordered(c1, c2)), (r1, None)),
            _ => return Err(FORMS.into()),
        },
    };
    Ok(Range { sheet, columns, rows })
}

/// The sheet name at the start of `text`, and the text after it.
fn sheet_name(text: &str) -> Result<(String, &str), String> {
    if let Some(quoted) = text.strip_prefix('\'') {
        let mut name = String::new();
        let mut chars = quoted.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            if c == '\'' {
                if chars.peek().is_some_and(|(_, next)| *next == '\'') {
                    chars.next();
                    name.push('\'');
                    continue;
                }
                if name.is_empty() {
                    return Err("a quoted sheet name cannot be empty".into());
                }
                return Ok((name, &quoted[at + 1..]));
            }
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                return Err("control characters and line breaks are not allowed in a sheet name".into());
            }
            name.push(c);
            if name.chars().count() > MAX_NAME_CHARS {
                return Err("a sheet name this long is not a sheet name".into());
            }
        }
        return Err("a quoted sheet name is never closed (a quote inside one is doubled: 'Jon''s Data')".into());
    }
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len());
    let (name, rest) = text.split_at(end);
    let starts_well = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
    if !starts_well {
        return Err(
            "a range starts with a sheet name, such as People or 'My Sheet' (formulas, URLs and other text are not ranges)"
                .into(),
        );
    }
    match rest.chars().next() {
        None | Some('!') => {}
        Some(':') => return Err(format!("name the sheet before the cells, as in People!{text}")),
        Some(c) if c.is_whitespace() => {
            return Err("a sheet name with spaces is quoted, as in 'My Sheet'!A1".into());
        }
        Some(c) => {
            return Err(format!(
                "`{c}` is not part of a plain sheet name; quote the name, as in 'My Sheet'!A1"
            ));
        }
    }
    if looks_like_reference(name) {
        return Err(format!(
            "`{name}` reads as a cell reference; quote the sheet name, as in '{name}'"
        ));
    }
    Ok((name.to_string(), rest))
}

/// Whether a spreadsheet would read `name` as a cell (`A1`, `AB12`) or an
/// R1C1 reference (`R2C3`, `RC`) rather than as a sheet.
fn looks_like_reference(name: &str) -> bool {
    let letters = name.chars().take_while(char::is_ascii_alphabetic).count();
    let rest = &name[letters..];
    let cell = (1..=3).contains(&letters) && !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    let upper = name.to_ascii_uppercase();
    let r1c1 = upper.strip_prefix('R').is_some_and(|after_r| {
        let digits = after_r.bytes().take_while(u8::is_ascii_digit).count();
        let after = &after_r[digits..];
        after.is_empty()
            || after
                .strip_prefix('C')
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
    }) || upper
        .strip_prefix('C')
        .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
    cell || r1c1
}

/// One side of a range: a column, a row, or both (`D`, `5`, `D5`).
fn cell(text: &str) -> Result<(Option<u32>, Option<u32>), String> {
    let letters = text.bytes().take_while(u8::is_ascii_alphabetic).count();
    let (column_text, row_text) = text.split_at(letters);
    if !row_text.bytes().all(|b| b.is_ascii_digit()) || text.is_empty() {
        return Err(format!("`{text}` is not a cell; {FORMS}"));
    }
    let column = match column_text.len() {
        0 => None,
        1..=3 => Some(
            column_number(column_text)
                .filter(|n| *n <= MAX_COLUMN)
                .ok_or("the column is past ZZZ")?,
        ),
        _ => return Err(format!("`{column_text}` is not a column (columns run from A to ZZZ)")),
    };
    let row = match row_text {
        "" => None,
        digits if digits.starts_with('0') => return Err(format!("`{digits}` is not a row (rows start at 1)")),
        digits => Some(
            digits
                .parse::<u32>()
                .ok()
                .filter(|n| *n <= MAX_ROW)
                .ok_or_else(|| format!("row {digits} is past the last row a sheet can have"))?,
        ),
    };
    Ok((column, row))
}

fn ordered(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

/// The number of a column's letters: A is 1, Z 26, AA 27.
fn column_number(letters: &str) -> Option<u32> {
    letters.bytes().try_fold(0u32, |n, b| {
        let digit = u32::from(b.to_ascii_uppercase().checked_sub(b'A')?) + 1;
        n.checked_mul(26)?.checked_add(digit)
    })
}

/// The letters of column `n`: 1 is A, 27 is AA.
pub fn column_name(mut n: u32) -> String {
    let mut letters = Vec::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        letters.push(b'A' + rem as u8);
        n = (n - 1) / 26;
    }
    letters.reverse();
    String::from_utf8(letters).unwrap_or_default()
}

/// A sheet name as a range writes it: always quoted, a quote inside doubled,
/// so it can never be read as a cell, a named range or two names.
pub fn quote_sheet(name: &str) -> String {
    format!("'{}'", name.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_read_into_numbers() {
        let range = parse("'Jon''s Data'!d50:A1").unwrap();
        assert_eq!(range.sheet, "Jon's Data");
        assert_eq!((range.columns, range.rows), (Some((1, 4)), (1, Some(50))));
        assert_eq!(parse("People").unwrap().rows, (1, None));
        assert_eq!(parse("People!B:D").unwrap().columns, Some((2, 4)));
        assert_eq!(parse("People!5:2").unwrap().rows, (2, Some(5)));
        assert_eq!(parse("People!C5:A").unwrap().rows, (5, None));
        assert_eq!(parse("People!C5:A").unwrap().columns, Some((1, 3)));
        assert_eq!(parse("People!AB7").unwrap().columns, Some((28, 28)));
    }

    #[test]
    fn columns_are_named_by_letters_and_sheets_always_quoted() {
        for (n, name) in [
            (1, "A"),
            (26, "Z"),
            (27, "AA"),
            (52, "AZ"),
            (702, "ZZ"),
            (703, "AAA"),
            (18_278, "ZZZ"),
        ] {
            assert_eq!(column_name(n), name);
            assert_eq!(column_number(name), Some(n));
        }
        assert_eq!(quote_sheet("Jon's"), "'Jon''s'");
        assert_eq!(parse(&quote_sheet("it's 'quoted'")).unwrap().sheet, "it's 'quoted'");
        for name in ["A1", "xfd1048576", "R1C1", "R", "C", "RC", "r5", "c12"] {
            assert!(looks_like_reference(name), "{name}");
        }
        for name in ["People", "Sheet1", "ABCD1", "Rows", "Cash", "R1C1X", "_A1"] {
            assert!(!looks_like_reference(name), "{name}");
        }
    }
}
