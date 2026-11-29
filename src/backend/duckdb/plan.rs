//! The CLI renders EXPLAIN itself even in CSV mode. Give the plan a fixed
//! column name so its first line stays a value, including in MCP privacy mode.

use std::io::BufRead;

use super::csv::Output;
use crate::backend::Result;

pub(super) fn read(reader: impl BufRead, cap: usize, wrapped: &str, original: &str) -> Result<Output> {
    // DuckDB 1.2–1.5 echoes the wrapped command on one line (replacing `\n`
    // with a space) inside EXPLAIN ANALYZE output.
    let wrapped_flat = wrapped.replace('\n', " ");
    let original_flat = original.replace('\n', " ");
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
        let line = if line.contains(&wrapped_flat) {
            line.replace(&wrapped_flat, &original_flat)
        } else if line.contains(wrapped) {
            line.replace(wrapped, original)
        } else {
            line
        };
        output.rows.push(vec![Some(line)]);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_multiline_explain_analyze_echo() {
        let wrapped = "EXPLAIN ANALYZE SELECT * FROM system.main.query('SELECT\n  1')";
        let original = "EXPLAIN ANALYZE SELECT\n  1";
        let stdout = "Query Profiling Information\nEXPLAIN ANALYZE SELECT * FROM system.main.query('SELECT   1')\nTotal Time: 0.001s\n";
        let out = read(stdout.as_bytes(), 10, wrapped, original).unwrap();
        assert_eq!(out.rows[1], [Some("EXPLAIN ANALYZE SELECT   1".into())]);
    }
}
