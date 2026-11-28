//! Export a query result to CSV, JSON, or Markdown. (GRID-003)
//!
//! Pure formatting plus file write: no backend knowledge, no extra crates.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::backend::{ResultSet, Value};
use crate::config;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Csv,
    Json,
    Markdown,
}

impl Format {
    /// Choose the export format from the destination file's extension.
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "csv" => Some(Format::Csv),
            "json" => Some(Format::Json),
            "md" | "markdown" => Some(Format::Markdown),
            _ => None,
        }
    }
}

/// Expand a leading `~/` (or `~\` on Windows) to the user's home directory.
pub fn expand_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\"))
        && let Some(home) = config::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

/// Write `result` to `path` in `format`, returning the number of rows written.
pub fn write_file(path: &Path, format: Format, result: &ResultSet) -> Result<usize, String> {
    let content = render(result, format);
    std::fs::write(path, content).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(result.rows.len())
}

/// Render `result` in `format` as text.
pub fn render(result: &ResultSet, format: Format) -> String {
    match format {
        Format::Csv => render_csv(result),
        Format::Json => render_json(result),
        Format::Markdown => render_markdown(result),
    }
}

/// RFC 4180 CSV: header row followed by data rows, quoting fields containing
/// commas, quotes, or line breaks. NULL is an empty field.
fn render_csv(result: &ResultSet) -> String {
    let mut out = String::new();
    for (i, col) in result.columns.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_csv_field(&mut out, col);
    }
    out.push('\n');

    for row in &result.rows {
        for (i, cell) in row.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            match cell {
                Value::Null => {}
                Value::Integer(n) => {
                    let _ = write!(out, "{n}");
                }
                Value::Real(x) => push_csv_field(&mut out, &format_real(*x)),
                Value::Decimal(digits) => push_csv_field(&mut out, digits),
                Value::Text(s) => push_csv_field(&mut out, s),
                Value::Blob(bytes) => push_csv_field(&mut out, &format!("<blob {bytes} bytes>")),
            }
        }
        out.push('\n');
    }
    out
}

fn push_csv_field(out: &mut String, text: &str) {
    if text.contains([',', '"', '\n', '\r']) {
        out.push('"');
        for ch in text.chars() {
            if ch == '"' {
                out.push_str("\"\"");
            } else {
                out.push(ch);
            }
        }
        out.push('"');
    } else {
        out.push_str(text);
    }
}

/// Pretty JSON array of row objects, preserving exact query column order and
/// exact decimal text (written as JSON numbers when valid RFC 8259 syntax).
fn render_json(result: &ResultSet) -> String {
    if result.rows.is_empty() {
        return "[]\n".into();
    }
    let quoted_cols: Vec<String> = result
        .columns
        .iter()
        .map(|name| serde_json::to_string(name).unwrap_or_default())
        .collect();

    let mut out = String::from("[\n");
    for (row_idx, row) in result.rows.iter().enumerate() {
        if row_idx > 0 {
            out.push_str(",\n");
        }
        out.push_str("  {");
        for (col_idx, (col_key, cell)) in quoted_cols.iter().zip(row).enumerate() {
            if col_idx > 0 {
                out.push_str(", ");
            }
            out.push_str(col_key);
            out.push_str(": ");
            push_json_value(&mut out, cell);
        }
        out.push('}');
    }
    out.push_str("\n]\n");
    out
}

fn push_json_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Integer(n) => {
            let _ = write!(out, "{n}");
        }
        Value::Real(x) if x.is_finite() => {
            let _ = write!(out, "{x:?}");
        }
        Value::Real(x) => push_json_str(out, &format_real(*x)),
        Value::Decimal(digits) if is_valid_json_number(digits) => out.push_str(digits),
        Value::Decimal(digits) => push_json_str(out, digits),
        Value::Text(s) => push_json_str(out, s),
        Value::Blob(bytes) => push_json_str(out, &format!("<blob {bytes} bytes>")),
    }
}

fn push_json_str(out: &mut String, s: &str) {
    out.push_str(&serde_json::to_string(s).unwrap_or_default());
}

/// Check RFC 8259 JSON number grammar so `Value::Decimal` never emits invalid JSON.
fn is_valid_json_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    match bytes.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            i += 1;
            while matches!(bytes.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
        }
        _ => return false,
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        let frac_start = i;
        while matches!(bytes.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
        if i == frac_start {
            return false;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp_start = i;
        while matches!(bytes.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == bytes.len()
}

/// GitHub-Flavored Markdown pipe table with right-aligned numeric columns.
fn render_markdown(result: &ResultSet) -> String {
    if result.columns.is_empty() {
        return String::new();
    }
    let numeric_cols: Vec<bool> = (0..result.columns.len())
        .map(|col| {
            let mut saw_value = false;
            for row in &result.rows {
                match row.get(col) {
                    Some(Value::Integer(_) | Value::Real(_) | Value::Decimal(_)) => saw_value = true,
                    Some(Value::Null) | None => {}
                    _ => return false,
                }
            }
            saw_value
        })
        .collect();

    let mut out = String::new();
    out.push('|');
    for col in &result.columns {
        out.push(' ');
        out.push_str(&escape_md(col));
        out.push_str(" |");
    }
    out.push('\n');

    out.push('|');
    for &right in &numeric_cols {
        out.push_str(if right { " ---: |" } else { " --- |" });
    }
    out.push('\n');

    for row in &result.rows {
        out.push('|');
        for cell in row {
            out.push(' ');
            match cell {
                Value::Null => out.push_str("NULL"),
                Value::Integer(n) => {
                    let _ = write!(out, "{n}");
                }
                Value::Real(x) => out.push_str(&format_real(*x)),
                Value::Decimal(digits) => out.push_str(&escape_md(digits)),
                Value::Text(s) => out.push_str(&escape_md(s)),
                Value::Blob(bytes) => {
                    let _ = write!(out, "<blob {bytes} bytes>");
                }
            }
            out.push_str(" |");
        }
        out.push('\n');
    }
    out
}

fn escape_md(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '|' => escaped.push_str("\\|"),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                escaped.push_str("<br>");
            }
            '\n' => escaped.push_str("<br>"),
            c if c.is_control() => escaped.push(' '),
            c => escaped.push(c),
        }
    }
    escaped
}

fn format_real(x: f64) -> String {
    if x.is_infinite() {
        if x < 0.0 { "-Infinity".into() } else { "Infinity".into() }
    } else if x.is_nan() {
        "NaN".into()
    } else {
        format!("{x:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ResultSet {
        ResultSet {
            columns: vec!["id".into(), "name".into(), "price".into(), "note".into()],
            column_types: vec!["integer".into(), "text".into(), "decimal".into(), "text".into()],
            rows: vec![
                vec![
                    Value::Integer(1),
                    Value::Text("Ada, \"Lovelace\"".into()),
                    Value::Decimal("9.50".into()),
                    Value::Text("line1\nline2 | pipe".into()),
                ],
                vec![
                    Value::Integer(2),
                    Value::Null,
                    Value::Real(f64::INFINITY),
                    Value::Blob(4),
                ],
            ],
            truncated: false,
        }
    }

    #[test]
    fn csv_quotes_commas_quotes_and_newlines() {
        let csv = render(&sample(), Format::Csv);
        let expected = "\
id,name,price,note
1,\"Ada, \"\"Lovelace\"\"\",9.50,\"line1\nline2 | pipe\"
2,,Infinity,<blob 4 bytes>
";
        assert_eq!(csv, expected);
    }

    #[test]
    fn json_preserves_column_order_and_valid_syntax() {
        let json_text = render(&sample(), Format::Json);
        let parsed: serde_json::Value = serde_json::from_str(&json_text).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 2);
        assert_eq!(parsed[0]["name"], "Ada, \"Lovelace\"");
        assert_eq!(parsed[1]["name"], serde_json::Value::Null);
        assert_eq!(parsed[1]["price"], "Infinity");
        // Verify declared column order in the serialized text.
        let line1 = json_text.lines().nth(1).unwrap();
        let i_id = line1.find("\"id\"").unwrap();
        let i_name = line1.find("\"name\"").unwrap();
        let i_price = line1.find("\"price\"").unwrap();
        let i_note = line1.find("\"note\"").unwrap();
        assert!(i_id < i_name && i_name < i_price && i_price < i_note);
    }

    #[test]
    fn markdown_escapes_pipes_newlines_and_aligns_numbers() {
        let md = render(&sample(), Format::Markdown);
        let lines: Vec<&str> = md.lines().collect();
        assert_eq!(lines[0], "| id | name | price | note |");
        assert_eq!(lines[1], "| ---: | --- | ---: | --- |");
        assert_eq!(lines[2], "| 1 | Ada, \"Lovelace\" | 9.50 | line1<br>line2 \\| pipe |");
        assert_eq!(lines[3], "| 2 | NULL | Infinity | <blob 4 bytes> |");
    }

    #[test]
    fn format_is_chosen_from_extension() {
        assert_eq!(Format::from_path(Path::new("out.csv")), Some(Format::Csv));
        assert_eq!(Format::from_path(Path::new("out.JSON")), Some(Format::Json));
        assert_eq!(Format::from_path(Path::new("out.md")), Some(Format::Markdown));
        assert_eq!(Format::from_path(Path::new("out.markdown")), Some(Format::Markdown));
        assert_eq!(Format::from_path(Path::new("out.txt")), None);
    }
}
