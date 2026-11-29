//! Wraps every user statement in `system.main.query('...')` so DuckDB itself
//! enforces single-SELECT execution, regardless of lexer edge cases. (SAFE-003)

use super::literal;

pub(super) enum Plan {
    Query {
        wrapped: String,
        describe: String,
        describe_fallback: String,
        has_pivot: bool,
    },
    Explain {
        wrapped: String,
        original: String,
    },
}

/// Prepare a guarded read statement for execution through `system.main.query`.
///
/// Applying `LIMIT <cap + 1>` on the outer `SELECT` lets DuckDB push the row
/// cap down instead of materializing unbounded inputs (e.g. `range(10^12)`)
/// inside `query()`, while still emitting one extra row so `csv::read` detects
/// truncation accurately. (PERF-003)
pub(super) fn prepare(sql: &str, cap: usize) -> Plan {
    if let Some((analyze, inner)) = split_explain(sql) {
        let prefix = if analyze { "EXPLAIN ANALYZE" } else { "EXPLAIN" };
        return Plan::Explain {
            wrapped: format!("{prefix} SELECT * FROM system.main.query({})", literal(inner)),
            original: format!("{prefix} {}", inner.trim()),
        };
    }

    let sql_lit = literal(sql);
    let desc_lit = literal(&format!("DESCRIBE {sql}"));
    let limit = cap.saturating_add(1).min(i64::MAX as usize);
    Plan::Query {
        wrapped: format!("SELECT * FROM system.main.query({sql_lit}) LIMIT {limit}"),
        describe: format!("SELECT column_name, column_type FROM system.main.query({desc_lit})"),
        describe_fallback: format!(
            "SELECT column_name, column_type FROM (DESCRIBE SELECT * FROM system.main.query({sql_lit}))"
        ),
        has_pivot: contains_word(sql, "PIVOT"),
    }
}

/// Strip the internal `LINE n: SELECT * FROM system.main.query(...)` snippet
/// and its caret line from DuckDB errors, and add a helpful hint for dynamic
/// `PIVOT` without an explicit `IN (...)` list.
pub(super) fn clean_error(err: &str, has_pivot: bool) -> String {
    let lines: Vec<&str> = err.lines().collect();
    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim_start();
        if trimmed.starts_with("LINE ") && lines[i].contains("system.main.query(") {
            if kept.last().is_some_and(|l| l.trim().is_empty()) {
                kept.pop();
            }
            i += 1;
            if i < lines.len() && is_caret_line(lines[i]) {
                i += 1;
            }
            continue;
        }
        kept.push(lines[i]);
        i += 1;
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }

    let mut out = kept.join("\n").replace(
        "not supported in query() function",
        "not supported in gridpnt's read-only query wrapper",
    );
    if has_pivot && out.contains("Expected a single SELECT statement") {
        out.push_str(
            "\nHint: dynamic PIVOT without an explicit IN (...) list is not supported in gridpnt's read-only query wrapper; specify the values with IN (...)",
        );
    }
    out
}

fn is_caret_line(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty() && trimmed.bytes().all(|b| b == b'^')
}

/// If `sql` starts with `EXPLAIN [ANALYZE] <inner>`, return `(analyze, inner)`.
fn split_explain(sql: &str) -> Option<(bool, &str)> {
    let rest = skip_leading(sql);
    let (first, after_first) = take_word(rest)?;
    if !first.eq_ignore_ascii_case("EXPLAIN") {
        return None;
    }
    let after_explain = skip_leading(after_first);
    if let Some((second, after_second)) = take_word(after_explain)
        && second.eq_ignore_ascii_case("ANALYZE")
    {
        let inner = skip_leading(after_second);
        return (!inner.is_empty()).then_some((true, inner));
    }
    (!after_explain.is_empty()).then_some((false, after_explain))
}

fn skip_leading(mut sql: &str) -> &str {
    loop {
        sql = sql.trim_start_matches(|c: char| c.is_whitespace() || c == ';' || c == '\u{feff}');
        if let Some(comment) = sql.strip_prefix("--") {
            sql = comment.split_once('\n').map_or("", |(_, rest)| rest);
        } else if let Some(comment) = sql.strip_prefix("/*") {
            sql = comment.split_once("*/").map_or("", |(_, rest)| rest);
        } else {
            return sql;
        }
    }
}

fn take_word(sql: &str) -> Option<(&str, &str)> {
    let end = sql
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(sql.len());
    (end > 0).then_some((&sql[..end], &sql[end..]))
}

fn contains_word(sql: &str, needle: &str) -> bool {
    sql.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| word.eq_ignore_ascii_case(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_explain_and_explain_analyze_past_comments() {
        match prepare("  -- note\n/* block */ ExPlAiN SELECT 1", 100) {
            Plan::Explain { wrapped, original } => {
                assert_eq!(wrapped, "EXPLAIN SELECT * FROM system.main.query('SELECT 1')");
                assert_eq!(original, "EXPLAIN SELECT 1");
            }
            Plan::Query { .. } => panic!("expected Explain"),
        }

        match prepare("EXPLAIN /* fast */ ANALYZE SELECT count(*) FROM t", 100) {
            Plan::Explain { wrapped, original } => {
                assert_eq!(
                    wrapped,
                    "EXPLAIN ANALYZE SELECT * FROM system.main.query('SELECT count(*) FROM t')"
                );
                assert_eq!(original, "EXPLAIN ANALYZE SELECT count(*) FROM t");
            }
            Plan::Query { .. } => panic!("expected Explain"),
        }

        match prepare("SELECT 1", 5) {
            Plan::Query { wrapped, .. } => {
                assert_eq!(wrapped, "SELECT * FROM system.main.query('SELECT 1') LIMIT 6");
            }
            Plan::Explain { .. } => panic!("expected Query"),
        }
    }

    #[test]
    fn strips_wrapper_line_and_caret_from_errors_and_hints_on_dynamic_pivot() {
        let raw = "Binder Error: Referenced column \"nope\" not found in FROM clause!\nCandidate bindings: \"x\"\n\nLINE 1: SELECT * FROM system.main.query('SELECT nope FROM t')\n                      ^^^^";
        assert_eq!(
            clean_error(raw, false),
            "Binder Error: Referenced column \"nope\" not found in FROM clause!\nCandidate bindings: \"x\""
        );

        let pivot_old = "Parser Error: Expected a single SELECT statement\n\nLINE 1: SELECT * FROM system.main.query('SELECT * FROM (PIVOT t ON x)')\n                      ^";
        let cleaned = clean_error(pivot_old, true);
        assert!(cleaned.contains("Hint: dynamic PIVOT"), "{cleaned}");
        assert!(!cleaned.contains("system.main.query"), "{cleaned}");

        let pivot_new = "Parser Error: PIVOT statements without explicit IN clauses are not supported in query() function. Please specify the pivot values explicitly, e.g.: PIVOT ... ON col IN (val1, val2, ...)";
        let cleaned_new = clean_error(pivot_new, true);
        assert!(cleaned_new.contains("read-only query wrapper"), "{cleaned_new}");
    }
}
