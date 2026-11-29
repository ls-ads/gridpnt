//! The CLI renders EXPLAIN itself even in CSV mode. Give the plan a fixed
//! column name so its first line stays a value, including in MCP privacy mode.

use std::io::BufRead;

use super::csv::Output;
use crate::backend::Result;

pub(super) fn is_explain(mut sql: &str) -> bool {
    loop {
        sql = sql.trim_start_matches(|c: char| c.is_whitespace() || c == ';' || c == '\u{feff}');
        if let Some(comment) = sql.strip_prefix("--") {
            sql = comment.split_once(['\n', '\r']).map_or("", |(_, rest)| rest);
        } else if let Some(comment) = sql.strip_prefix("/*") {
            sql = comment.split_once("*/").map_or("", |(_, rest)| rest);
        } else {
            let word = sql
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
                .unwrap_or("");
            return word.eq_ignore_ascii_case("explain");
        }
    }
}

pub(super) fn read(reader: impl BufRead, cap: usize) -> Result<Output> {
    let mut output = Output {
        header: vec!["plan".into()],
        ..Output::default()
    };
    for line in reader.lines() {
        let line = line.map_err(|e| e.to_string())?;
        if output.rows.len() == cap {
            output.truncated = true;
            break;
        }
        output.rows.push(vec![Some(line)]);
    }
    Ok(output)
}
