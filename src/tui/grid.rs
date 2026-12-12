//! The result pane: rows and columns with a cell cursor, plus in-memory
//! sorting and filtering of the loaded window. (GRID-001, GRID-004, GRID-005)
//!
//! Only the cells on screen are formatted each frame, so drawing costs the
//! same for ten rows or ten thousand.

use std::cmp::Ordering;
use std::time::Duration;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::text;
use super::theme::Theme;
use crate::backend::{ResultSet, Value};

/// Widest a column is ever drawn. Longer values are cut with `…`.
const MAX_COLUMN_WIDTH: usize = 40;
/// Blank columns between two grid columns.
const GAP: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Sort {
    col: usize,
    ascending: bool,
}

#[derive(Default)]
pub struct Grid {
    result: Option<ResultSet>,
    elapsed: Duration,
    /// Display width of each column, worked out once when a result arrives.
    widths: Vec<usize>,
    /// Indices into `result.rows` after applying `filter` and `sort`.
    view: Vec<usize>,
    sort: Option<Sort>,
    filter: String,
    row: usize,
    col: usize,
    /// First row and first column drawn.
    top: usize,
    left: usize,
    /// Rows that fit on screen, remembered from the last draw for paging.
    page: usize,
    /// Where a selection started (`v`); it runs to the cursor.
    anchor: Option<(usize, usize)>,
}

impl Grid {
    pub fn set_result(&mut self, result: ResultSet, elapsed: Duration) {
        self.anchor = None;
        let default_theme = Theme::default();
        let widths = result
            .columns
            .iter()
            .enumerate()
            .map(|(col, name)| {
                let widest_cell = result
                    .rows
                    .iter()
                    .map(|row| text::width(&cell(&row[col], &default_theme).0))
                    .max();
                text::width(name)
                    .max(widest_cell.unwrap_or(0))
                    .clamp(1, MAX_COLUMN_WIDTH)
            })
            .collect();
        let view = (0..result.rows.len()).collect();
        // A new result starts with cursor, scroll, sort, and filter reset.
        *self = Grid {
            result: Some(result),
            elapsed,
            widths,
            view,
            page: self.page,
            ..Grid::default()
        };
    }

    pub fn has_result(&self) -> bool {
        self.result.is_some()
    }

    /// The currently visible rows (respecting active filter and sort) as a
    /// `ResultSet`, used by `:w FILE` export.
    pub fn visible_result(&self) -> Option<ResultSet> {
        let result = self.result.as_ref()?;
        let rows = self.view.iter().map(|&idx| result.rows[idx].clone()).collect();
        Some(ResultSet {
            columns: result.columns.clone(),
            column_types: result.column_types.clone(),
            rows,
            truncated: result.truncated,
        })
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Filter the loaded rows in memory by smartcase substring match across
    /// every cell in each row. An empty pattern clears the filter. (GRID-005)
    pub fn set_filter(&mut self, pattern: &str) {
        self.filter = pattern.to_string();
        self.rebuild_view();
    }

    pub fn clear_filter(&mut self) -> bool {
        if self.filter.is_empty() {
            return false;
        }
        self.filter.clear();
        self.rebuild_view();
        true
    }

    /// Cycle sort on the current column: ascending → descending → off.
    /// Sorting a different column starts ascending. (GRID-005)
    pub fn toggle_sort(&mut self) -> Option<String> {
        let result = self.result.as_ref()?;
        let col_name = result.columns.get(self.col)?.clone();
        let message = match self.sort {
            Some(Sort { col, ascending: true }) if col == self.col => {
                self.sort = Some(Sort {
                    col: self.col,
                    ascending: false,
                });
                format!("sorted by {col_name} desc")
            }
            Some(Sort { col, ascending: false }) if col == self.col => {
                self.sort = None;
                "sort cleared".into()
            }
            _ => {
                self.sort = Some(Sort {
                    col: self.col,
                    ascending: true,
                });
                format!("sorted by {col_name} asc")
            }
        };
        self.rebuild_view();
        Some(message)
    }

    fn rebuild_view(&mut self) {
        let Some(result) = &self.result else {
            self.view.clear();
            self.row = 0;
            self.top = 0;
            return;
        };

        let mut indices: Vec<usize> = if self.filter.is_empty() {
            (0..result.rows.len()).collect()
        } else {
            let pattern = &self.filter;
            result
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row.iter().any(|val| text::matches(&plain(val), pattern)))
                .map(|(idx, _)| idx)
                .collect()
        };

        if let Some(Sort { col, ascending }) = self.sort
            && col < result.columns.len()
        {
            indices.sort_by(|&a, &b| cmp_cell(&result.rows[a][col], &result.rows[b][col], ascending));
        }

        self.view = indices;
        self.row = self.row.min(self.view.len().saturating_sub(1));
        self.top = self.top.min(self.row);
    }

    fn row_count(&self) -> usize {
        self.view.len()
    }

    pub fn half_page(&self) -> usize {
        (self.page / 2).max(1)
    }

    pub fn move_rows(&mut self, delta: isize) {
        self.move_to_row(self.row.saturating_add_signed(delta));
    }

    pub fn move_to_row(&mut self, index: usize) {
        self.row = index.min(self.row_count().saturating_sub(1));
    }

    pub fn move_cols(&mut self, delta: isize) {
        self.move_to_col(self.col.saturating_add_signed(delta));
    }

    pub fn move_to_col(&mut self, index: usize) {
        self.col = index.min(self.widths.len().saturating_sub(1));
    }

    pub fn position(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    pub fn set_position(&mut self, (row, col): (usize, usize)) {
        self.move_to_row(row);
        self.move_to_col(col);
    }

    /// The full text of the cell under the cursor.
    pub fn current_cell(&self) -> Option<String> {
        let result = self.result.as_ref()?;
        let &real_row = self.view.get(self.row)?;
        let row = result.rows.get(real_row)?;
        Some(plain(row.get(self.col)?))
    }

    /// Start a selection at the cursor, or end the one there is. Returns
    /// whether one is now open.
    pub fn toggle_selection(&mut self) -> bool {
        self.anchor = match self.anchor {
            Some(_) => None,
            None if self.has_result() => Some((self.row, self.col)),
            None => None,
        };
        self.anchor.is_some()
    }

    /// End the selection, if there is one. Returns whether there was.
    pub fn clear_selection(&mut self) -> bool {
        self.anchor.take().is_some()
    }

    /// The selected rows and columns, first and last of each.
    fn selection(&self) -> Option<(usize, usize, usize, usize)> {
        let (row, col) = self.anchor?;
        Some((
            row.min(self.row),
            row.max(self.row),
            col.min(self.col),
            col.max(self.col),
        ))
    }

    /// The selected cells as text: tabs between cells, a line per row.
    pub fn selected_block(&self) -> Option<String> {
        let (top, bottom, first, last) = self.selection()?;
        let result = self.result.as_ref()?;
        let lines: Vec<String> = (top..=bottom)
            .filter_map(|index| self.view.get(index))
            .map(|&real_row| {
                let row = &result.rows[real_row];
                (first..=last)
                    .filter_map(|col| row.get(col))
                    .map(plain)
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect();
        Some(lines.join("\n"))
    }

    /// The name of the column under the cursor.
    pub fn current_column_name(&self) -> Option<String> {
        self.result.as_ref()?.columns.get(self.col).cloned()
    }

    /// The row under the cursor as tab-separated text.
    pub fn current_row(&self) -> Option<String> {
        let result = self.result.as_ref()?;
        let &real_row = self.view.get(self.row)?;
        let row = result.rows.get(real_row)?;
        Some(row.iter().map(plain).collect::<Vec<_>>().join("\t"))
    }

    /// Move to the next visible cell containing `pattern`, reading across each
    /// row and then down, forward or backward from the cursor, wrapping round.
    /// Returns false, without moving, if no cell matches.
    pub fn find(&mut self, pattern: &str, forward: bool, include_current: bool) -> bool {
        let Some(result) = &self.result else { return false };
        let width = result.columns.len();
        let count = self.view.len() * width;
        if count == 0 {
            return false;
        }
        let here = self.row * width + self.col;
        let first = if include_current { 0 } else { 1 };
        let found = (first..count + first)
            .map(|step| {
                let step = if forward { step } else { count - step % count };
                (here + step) % count
            })
            .find(|&index| {
                let real_row = self.view[index / width];
                text::matches(&plain(&result.rows[real_row][index % width]), pattern)
            });
        if let Some(index) = found {
            (self.row, self.col) = (index / width, index % width);
        }
        found.is_some()
    }

    /// One-line summary for the status bar, and whether the result was cut
    /// off by the row cap. Truncation must never go unnoticed. (GRID-004)
    pub fn summary(&self) -> Option<(String, Option<usize>)> {
        let result = self.result.as_ref()?;
        let total = result.rows.len();
        let visible = self.view.len();
        let position = if self.filter.is_empty() {
            if visible == 0 {
                "0 rows".to_string()
            } else {
                format!("row {}/{visible}", self.row + 1)
            }
        } else if visible == 0 {
            format!("0/{total} filtered")
        } else {
            format!("row {}/{visible} (of {total})", self.row + 1)
        };
        let summary = format!(
            "{position} · col {}/{} · {} ms",
            self.col + 1,
            result.columns.len(),
            self.elapsed.as_millis()
        );
        Some((summary, result.truncated.then_some(total)))
    }

    fn col_width(&self, col: usize) -> usize {
        let base = self.widths[col];
        if self.sort.is_some_and(|s| s.col == col) {
            let name_w = self.result.as_ref().map_or(0, |r| text::width(&r.columns[col]) + 2);
            base.max(name_w).min(MAX_COLUMN_WIDTH)
        } else {
            base
        }
    }

    fn span(&self, from: usize, to: usize) -> usize {
        let widths: usize = (from..=to).map(|c| self.col_width(c)).sum();
        widths + GAP * (to - from)
    }

    pub fn draw(&mut self, area: Rect, buf: &mut Buffer, focused: bool, theme: &Theme) {
        // The header takes the first line.
        self.page = (area.height as usize).saturating_sub(1);
        if area.height == 0 || area.width == 0 {
            return;
        }
        let Some(result) = &self.result else {
            let hint = "Enter on a table to preview it, or : to run a query";
            buf.set_stringn(
                area.x,
                area.y,
                hint,
                area.width as usize,
                Style::new().fg(theme.overlay),
            );
            return;
        };

        // Scroll just enough to keep the cursor cell on screen.
        if self.row < self.top {
            self.top = self.row;
        } else if self.page > 0 && self.row >= self.top + self.page {
            self.top = self.row + 1 - self.page;
        }
        self.left = self.left.min(self.col);
        while self.left < self.col && self.span(self.left, self.col) > area.width as usize {
            self.left += 1;
        }

        let header_style = Style::new().fg(theme.mauve).add_modifier(Modifier::BOLD);
        let cursor_line = area.y + 1 + (self.row - self.top) as u16;
        if !self.view.is_empty() && cursor_line < area.bottom() {
            let line = Rect::new(area.x, cursor_line, area.width, 1);
            buf.set_style(line, theme.row_style());
        }

        let mut x = area.x;
        for col in self.left..self.widths.len() {
            let room = area.right().saturating_sub(x) as usize;
            if room == 0 {
                break;
            }
            let width = self.col_width(col).min(room);

            let raw_header = match self.sort {
                Some(Sort { col: c, ascending }) if c == col => {
                    let arrow = if ascending { '▲' } else { '▼' };
                    format!("{} {arrow}", text::clean(&result.columns[col], MAX_COLUMN_WIDTH))
                }
                _ => text::clean(&result.columns[col], MAX_COLUMN_WIDTH + 1),
            };
            let name = text::fit(&raw_header, width);
            buf.set_stringn(x, area.y, name, width, header_style);

            let visible = self.view.iter().enumerate().skip(self.top).take(self.page);
            for (line, (view_index, &real_row)) in visible.enumerate() {
                let y = area.y + 1 + line as u16;
                let (content, align_right, mut style) = cell(&result.rows[real_row][col], theme);
                let content = text::fit(&content, width);

                let selected = self.selection().is_some_and(|(top, bottom, first, last)| {
                    (top..=bottom).contains(&view_index) && (first..=last).contains(&col)
                });
                if view_index == self.row && col == self.col {
                    style = style.patch(theme.cursor_style(focused)).add_modifier(Modifier::BOLD);
                    buf.set_style(Rect::new(x, y, width as u16, 1), style);
                } else if selected {
                    style = style.patch(theme.cursor_style(false));
                    buf.set_style(Rect::new(x, y, width as u16, 1), style);
                }
                let pad = if align_right {
                    width.saturating_sub(text::width(&content))
                } else {
                    0
                };
                buf.set_stringn(x + pad as u16, y, content, width - pad, style);
            }
            x += (width + GAP) as u16;
        }
    }
}

/// Compare two cells for in-memory sorting. `NULL` always sorts last in both
/// ascending and descending order, matching SQL `NULLS LAST`.
fn cmp_cell(a: &Value, b: &Value, ascending: bool) -> Ordering {
    match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Greater,
        (_, Value::Null) => Ordering::Less,
        _ => {
            let ord = cmp_non_null(a, b);
            if ascending { ord } else { ord.reverse() }
        }
    }
}

fn cmp_non_null(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Integer(x), Value::Integer(y)) => x.cmp(y),
        (Value::Real(x), Value::Real(y)) => x.total_cmp(y),
        (Value::Integer(x), Value::Real(y)) => (*x as f64).total_cmp(y),
        (Value::Real(x), Value::Integer(y)) => x.total_cmp(&(*y as f64)),
        (Value::Decimal(x), Value::Decimal(y)) => cmp_decimal(x, y),
        (Value::Blob(x), Value::Blob(y)) => x.cmp(y),
        (Value::Text(x), Value::Text(y)) => x.to_lowercase().cmp(&y.to_lowercase()).then_with(|| x.cmp(y)),
        _ => plain(a).to_lowercase().cmp(&plain(b).to_lowercase()),
    }
}

/// Exact comparison of two arbitrary-precision decimal strings (`-12.50`, `100`,
/// `9.999999999999999999`), avoiding `f64` rounding.
fn cmp_decimal(a: &str, b: &str) -> Ordering {
    let Some(pa) = split_decimal(a) else {
        return a.cmp(b);
    };
    let Some(pb) = split_decimal(b) else {
        return a.cmp(b);
    };
    // Canonicalise `-0` to `+0`.
    let a_zero = pa.1.is_empty() && pa.2.is_empty();
    let b_zero = pb.1.is_empty() && pb.2.is_empty();
    let neg_a = pa.0 && !a_zero;
    let neg_b = pb.0 && !b_zero;

    match (neg_a, neg_b) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (neg, _) => {
            let mag =
                pa.1.len()
                    .cmp(&pb.1.len())
                    .then_with(|| pa.1.cmp(pb.1))
                    .then_with(|| pa.2.cmp(pb.2));
            if neg { mag.reverse() } else { mag }
        }
    }
}

fn split_decimal(raw: &str) -> Option<(bool, &str, &str)> {
    let s = raw.trim();
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let (int_raw, frac_raw) = rest.split_once('.').unwrap_or((rest, ""));
    if int_raw.is_empty() && frac_raw.is_empty() {
        return None;
    }
    if !int_raw.bytes().all(|b| b.is_ascii_digit()) || !frac_raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let int_part = int_raw.trim_start_matches('0');
    let frac_part = frac_raw.trim_end_matches('0');
    Some((neg, int_part, frac_part))
}

/// A value as plain text in full, for searching, copying, and inspecting.
fn plain(value: &Value) -> String {
    match value {
        Value::Null => "NULL".into(),
        Value::Integer(n) => n.to_string(),
        Value::Real(x) => real(*x),
        Value::Decimal(digits) => digits.clone(),
        Value::Text(text) => text.clone(),
        Value::Blob(bytes) => format!("<blob {bytes} bytes>"),
    }
}

/// A floating-point number as text. Infinity is spelled out, as Databricks
/// writes it, rather than as Rust's `inf`.
fn real(x: f64) -> String {
    if x.is_infinite() {
        let sign = if x < 0.0 { "-" } else { "" };
        format!("{sign}Infinity")
    } else {
        format!("{x:?}")
    }
}

/// How one value is shown: its text, whether it is right-aligned, its style.
fn cell(value: &Value, theme: &Theme) -> (String, bool, Style) {
    let dim = Style::new().fg(theme.overlay).add_modifier(Modifier::ITALIC);
    let number = Style::new().fg(theme.peach);
    match value {
        Value::Null => ("NULL".into(), false, dim),
        Value::Integer(n) => (n.to_string(), true, number),
        Value::Real(x) => (real(*x), true, number),
        Value::Decimal(digits) => (text::clean(digits, MAX_COLUMN_WIDTH + 1), true, number),
        Value::Text(s) => (text::clean(s, MAX_COLUMN_WIDTH + 1), false, Style::new().fg(theme.text)),
        Value::Blob(bytes) => (format!("<blob {bytes} bytes>"), false, dim),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_decimal_comparison_handles_signs_zeros_and_high_precision() {
        assert_eq!(cmp_decimal("-100.5", "2.5"), Ordering::Less);
        assert_eq!(cmp_decimal("9.50", "100.00"), Ordering::Less);
        assert_eq!(cmp_decimal("-0.00", "0"), Ordering::Equal);
        assert_eq!(cmp_decimal("-10", "-2"), Ordering::Less);
        assert_eq!(
            cmp_decimal("12345678901234567890.0000000001", "12345678901234567890.0000000002"),
            Ordering::Less
        );
    }

    #[test]
    fn null_always_sorts_last_in_both_directions() {
        assert_eq!(cmp_cell(&Value::Null, &Value::Integer(1), true), Ordering::Greater);
        assert_eq!(cmp_cell(&Value::Null, &Value::Integer(1), false), Ordering::Greater);
        assert_eq!(cmp_cell(&Value::Integer(2), &Value::Integer(10), true), Ordering::Less);
        assert_eq!(
            cmp_cell(&Value::Integer(2), &Value::Integer(10), false),
            Ordering::Greater
        );
    }
}
