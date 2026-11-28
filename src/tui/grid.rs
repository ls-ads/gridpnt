//! The result pane: rows and columns with a cell cursor.
//!
//! Only the cells on screen are formatted each frame, so drawing costs the
//! same for ten rows or ten thousand.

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

#[derive(Default)]
pub struct Grid {
    result: Option<ResultSet>,
    elapsed: Duration,
    /// Display width of each column, worked out once when a result arrives.
    widths: Vec<usize>,
    row: usize,
    col: usize,
    /// First row and first column drawn.
    top: usize,
    left: usize,
    /// Rows that fit on screen, remembered from the last draw for paging.
    page: usize,
}

impl Grid {
    pub fn set_result(&mut self, result: ResultSet, elapsed: Duration) {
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
        // A new result starts with the cursor and scroll back at the top left.
        *self = Grid {
            result: Some(result),
            elapsed,
            widths,
            page: self.page,
            ..Grid::default()
        };
    }

    pub fn result(&self) -> Option<&ResultSet> {
        self.result.as_ref()
    }

    fn row_count(&self) -> usize {
        self.result.as_ref().map_or(0, |r| r.rows.len())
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
        let row = self.result.as_ref()?.rows.get(self.row)?;
        Some(plain(row.get(self.col)?))
    }

    /// The row under the cursor as tab-separated text.
    pub fn current_row(&self) -> Option<String> {
        let row = self.result.as_ref()?.rows.get(self.row)?;
        Some(row.iter().map(plain).collect::<Vec<_>>().join("\t"))
    }

    /// Move to the next cell containing `pattern`, reading across each row
    /// and then down, forward or backward from the cursor, wrapping round.
    /// Returns false, without moving, if no cell matches.
    pub fn find(&mut self, pattern: &str, forward: bool, include_current: bool) -> bool {
        let Some(result) = &self.result else { return false };
        let width = result.columns.len();
        let count = result.rows.len() * width;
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
            .find(|&index| text::matches(&plain(&result.rows[index / width][index % width]), pattern));
        if let Some(index) = found {
            (self.row, self.col) = (index / width, index % width);
        }
        found.is_some()
    }

    /// One-line summary for the status bar, and whether the result was cut
    /// off by the row cap. Truncation must never go unnoticed. (GRID-004)
    pub fn summary(&self) -> Option<(String, Option<usize>)> {
        let result = self.result.as_ref()?;
        let position = if result.rows.is_empty() {
            "0 rows".to_string()
        } else {
            format!("row {}/{}", self.row + 1, result.rows.len())
        };
        let summary = format!(
            "{position} · col {}/{} · {} ms",
            self.col + 1,
            result.columns.len(),
            self.elapsed.as_millis()
        );
        Some((summary, result.truncated.then_some(result.rows.len())))
    }

    pub fn draw(&mut self, area: Rect, buf: &mut Buffer, focused: bool, theme: &Theme) {
        // The header takes the first line.
        self.page = (area.height as usize).saturating_sub(1);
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
        if area.height == 0 || area.width == 0 {
            return;
        }

        // Scroll just enough to keep the cursor cell on screen.
        if self.row < self.top {
            self.top = self.row;
        } else if self.page > 0 && self.row >= self.top + self.page {
            self.top = self.row + 1 - self.page;
        }
        self.left = self.left.min(self.col);
        while self.left < self.col && span(&self.widths[self.left..=self.col]) > area.width as usize {
            self.left += 1;
        }

        let header_style = Style::new().fg(theme.mauve).add_modifier(Modifier::BOLD);
        let cursor_line = area.y + 1 + (self.row - self.top) as u16;
        if !result.rows.is_empty() && cursor_line < area.bottom() {
            let line = Rect::new(area.x, cursor_line, area.width, 1);
            buf.set_style(line, theme.row_style());
        }

        let mut x = area.x;
        for col in self.left..self.widths.len() {
            let room = area.right().saturating_sub(x) as usize;
            if room == 0 {
                break;
            }
            let width = self.widths[col].min(room);

            let name = text::fit(&text::clean(&result.columns[col], MAX_COLUMN_WIDTH + 1), width);
            buf.set_stringn(x, area.y, name, width, header_style);

            let visible = result.rows.iter().enumerate().skip(self.top).take(self.page);
            for (line, (row_index, row)) in visible.enumerate() {
                let y = area.y + 1 + line as u16;
                let (content, align_right, mut style) = cell(&row[col], theme);
                let content = text::fit(&content, width);

                if row_index == self.row && col == self.col {
                    style = style.patch(theme.cursor_style(focused)).add_modifier(Modifier::BOLD);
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

/// Total screen width of a run of columns, including the gaps between them.
fn span(widths: &[usize]) -> usize {
    widths.iter().sum::<usize>() + GAP * widths.len().saturating_sub(1)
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
