//! What Google Sheets and Excel Online share (DB-049): the one query
//! language (an A1 range, see `guard::a1`), which rows of a range to fetch
//! under the row cap, and how a grid of cells becomes a table.
//!
//! - Fetching: a range is cut to its first row, `cap` rows after it and one
//!   more, so a longer range shows as cut off and no more is ever read. The
//!   first row is the header unless the connection says `header = off`.
//! - The table: the header's cells name the columns (an empty one by its
//!   column letter, a repeated one with its letter added); with no header the
//!   columns are named by letter. Empty cells are NULL, numbers keep their
//!   type, and trailing empty rows are dropped, as Google Sheets drops them.
//!
//! A header's cells are stored values, so privacy mode shows a header-named
//! table's columns by position (`Backend::column_names_from_values`), and
//! the catalog's too. (D-024)

use serde_json::Value as Json;

use super::enterprise::rows::BYTE_LIMIT;
use super::{ResultSet, Value, documents};
use crate::guard::a1::{self, MAX_ROW, Range};

/// The rows and columns to fetch for a range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub first_row: u32,
    /// The header (if any), `cap` rows and one more, or the range's own
    /// last row if that comes first.
    pub last_row: u32,
    /// The first and last column, or `None` for every column.
    pub columns: Option<(u32, u32)>,
}

impl Window {
    /// The part of `range` worth fetching under `cap`.
    pub fn new(range: &Range, header: bool, cap: usize) -> Window {
        let (first_row, last) = range.rows;
        let wanted = u64::from(first_row) + u64::from(header) + cap as u64;
        let last_row = wanted.min(u64::from(last.unwrap_or(MAX_ROW))).min(u64::from(MAX_ROW)) as u32;
        Window {
            first_row,
            last_row,
            columns: range.columns,
        }
    }

    /// Narrow the window to a sheet's grid of `rows` by `columns`, since
    /// Google Sheets refuses a range that runs past it, keeping "every
    /// column" as it is. `None` when nothing is left.
    pub fn within_grid(self, columns: u32, rows: u32) -> Option<Window> {
        let columns = match self.columns {
            None => None,
            Some((first, _)) if first > columns => return None,
            Some((first, last)) => Some((first, last.min(columns))),
        };
        let last_row = self.last_row.min(rows);
        (self.first_row <= last_row).then_some(Window {
            first_row: self.first_row,
            last_row,
            columns,
        })
    }

    /// Narrow the window to the cells a sheet uses, which end at
    /// `last_column` and `last_row`. `None` when nothing is left.
    pub fn within(self, last_column: u32, last_row: u32) -> Option<Window> {
        let (first, last) = self.columns.unwrap_or((1, last_column));
        let columns = (first, last.min(last_column));
        let rows_end = self.last_row.min(last_row);
        (columns.0 <= columns.1 && self.first_row <= rows_end).then_some(Window {
            first_row: self.first_row,
            last_row: rows_end,
            columns: Some(columns),
        })
    }

    /// The cells as an A1 address without a sheet: `B1:D101`, or `1:101`
    /// for whole rows.
    pub fn address(&self) -> String {
        match self.columns {
            Some((first, last)) => format!(
                "{}{}:{}{}",
                a1::column_name(first),
                self.first_row,
                a1::column_name(last),
                self.last_row
            ),
            None => format!("{}:{}", self.first_row, self.last_row),
        }
    }
}

/// The table for `rows`, the cells fetched for `window` (the first is the
/// window's first row), at most `cap` rows after the header.
pub fn table(rows: &[Vec<Json>], window: &Window, header: bool, cap: usize) -> ResultSet {
    let first_column = window.columns.map_or(1, |(first, _)| first);
    let (titles, data) = match rows.split_first() {
        Some((first, rest)) if header => (Some(first.as_slice()), rest),
        _ => (None, rows),
    };
    let width = match window.columns {
        Some((first, last)) => (last - first + 1) as usize,
        None => rows.iter().map(Vec::len).max().unwrap_or(0),
    };
    let letter = |i: usize| a1::column_name(first_column + i as u32);
    let mut columns: Vec<String> = Vec::with_capacity(width);
    for i in 0..width {
        let title = titles.and_then(|t| t.get(i)).map(title).unwrap_or_default();
        let name = if title.trim().is_empty() { letter(i) } else { title };
        let name = if columns.contains(&name) {
            format!("{name} ({})", letter(i))
        } else {
            name
        };
        columns.push(name);
    }
    let truncated = data.len() > cap;
    let mut kept: Vec<&Vec<Json>> = data.iter().take(cap).collect();
    if !truncated {
        while kept.last().is_some_and(|row| row.iter().all(blank)) {
            kept.pop();
        }
    }
    let mut result = ResultSet {
        column_types: vec![String::new(); width],
        columns,
        rows: Vec::with_capacity(kept.len()),
        truncated,
    };
    let mut bytes = 0;
    for row in kept {
        if bytes > BYTE_LIMIT {
            result.truncated = true;
            break;
        }
        let cells: Vec<Value> = (0..width).map(|i| row.get(i).map_or(Value::Null, cell)).collect();
        bytes += cells
            .iter()
            .map(|v| match v {
                Value::Text(s) | Value::Decimal(s) => s.len(),
                _ => 8,
            })
            .sum::<usize>();
        result.rows.push(cells);
    }
    result
}

/// One cell: an empty one is NULL; the rest keep their JSON type.
pub fn cell(value: &Json) -> Value {
    if blank(value) {
        Value::Null
    } else {
        documents::cell(value)
    }
}

fn blank(value: &Json) -> bool {
    value.is_null() || value.as_str() == Some("")
}

/// A header cell as a column name, written as the sheet shows it.
fn title(value: &Json) -> String {
    match value {
        Json::Null => String::new(),
        Json::String(s) => s.clone(),
        Json::Bool(true) => "TRUE".into(),
        Json::Bool(false) => "FALSE".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn range(text: &str) -> Range {
        a1::parse(text).unwrap()
    }

    #[test]
    fn a_window_holds_the_header_the_cap_and_one_more_row() {
        let window = Window::new(&range("People"), true, 5);
        assert_eq!((window.first_row, window.last_row, window.columns), (1, 7, None));
        assert_eq!(window.address(), "1:7");
        let window = Window::new(&range("People!B3:D"), false, 5);
        assert_eq!(window.address(), "B3:D8");
        // A range shorter than the cap is read whole, and no further.
        assert_eq!(Window::new(&range("People!A1:C4"), true, 100).address(), "A1:C4");
        assert_eq!(Window::new(&range("People!A9"), true, 100).address(), "A9:A9");
        // A sheet's used cells narrow it, or leave nothing.
        let used = Window::new(&range("People"), true, 100).within(4, 20).unwrap();
        assert_eq!(used.address(), "A1:D20");
        assert_eq!(Window::new(&range("People!F:G"), true, 100).within(4, 20), None);
        assert_eq!(
            Window::new(&range("People!B2:Z"), true, 3)
                .within(4, 20)
                .unwrap()
                .address(),
            "B2:D6"
        );
        // A grid bounds the rows but keeps "every column" as it is.
        let grid = |text: &str, cap: usize| Window::new(&range(text), true, cap).within_grid(26, 1000);
        assert_eq!(grid("People", 5000).unwrap().address(), "1:1000");
        assert_eq!(grid("People!B:AZ", 100).unwrap().address(), "B1:Z102");
        assert_eq!(grid("People!AA:AB", 5), None);
        assert_eq!(grid("People!A2000:B", 5), None);
    }

    #[test]
    fn the_header_names_columns_and_empty_cells_are_null() {
        let rows = vec![
            vec![json!("id"), json!(""), json!("name"), json!("name")],
            vec![json!(1), json!(""), json!("Ada"), json!(9.5)],
            vec![json!(2)],
            vec![],
            vec![json!("")],
        ];
        let window = Window::new(&range("People!B1:E"), true, 10);
        let rs = table(&rows, &window, true, 10);
        assert_eq!(rs.columns, ["id", "C", "name", "name (E)"]);
        assert_eq!(
            rs.rows,
            [
                vec![
                    Value::Integer(1),
                    Value::Null,
                    Value::Text("Ada".into()),
                    Value::Real(9.5)
                ],
                vec![Value::Integer(2), Value::Null, Value::Null, Value::Null],
            ]
        );
        assert!(!rs.truncated);
        // Without a header the columns are letters and every row is data.
        let rs = table(&rows, &Window::new(&range("People"), false, 10), false, 10);
        assert_eq!(rs.columns, ["A", "B", "C", "D"]);
        assert_eq!(rs.rows[0][0], Value::Text("id".into()));
        assert_eq!(rs.rows.len(), 3);
        // One row past the cap is cut off, and empty rows inside it stay.
        let rs = table(&rows, &Window::new(&range("People"), true, 2), true, 2);
        assert_eq!((rs.rows.len(), rs.truncated), (2, true));
        let titled = table(
            &[vec![json!(2024), json!(true), json!(null)]],
            &Window::new(&range("People"), true, 5),
            true,
            5,
        );
        assert_eq!(titled.columns, ["2024", "TRUE", "C"]);
        assert!(titled.rows.is_empty());
    }
}
