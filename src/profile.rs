//! Whole-table structural profiling: null rates, distinct counts, candidate
//! keys, and duplicate checks. (AGENT-004, D-024)
//!
//! Every statement generated here returns integer counts only — never sample
//! values, group keys, or min/max values — and runs through the caller's
//! execution callback so the guard, limits, privacy boundary, and audit log
//! apply identically.

use serde::Serialize;

use crate::backend::{CatalogNode, NodeKind, ResultSet, Value};

/// Most columns profiled in one call, to keep responses compact (AGENT-008).
/// Callers with wider tables can pass an explicit `columns` subset.
pub const MAX_PROFILE_COLUMNS: usize = 100;
/// Columns measured per aggregate SQL statement, so wide tables do not build
/// a single gigantic query.
const COLUMNS_PER_BATCH: usize = 20;

#[derive(Debug, Clone, Serialize)]
pub struct ColumnProfile {
    pub name: String,
    #[serde(rename = "type")]
    pub data_type: String,
    pub non_null_count: u64,
    pub null_count: u64,
    pub null_rate: f64,
    pub distinct_count: Option<u64>,
    pub is_unique: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TableProfile {
    pub path: Vec<String>,
    pub row_count: u64,
    pub columns: Vec<ColumnProfile>,
    pub total_columns: usize,
    pub truncated_columns: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct KeyCheck {
    pub path: Vec<String>,
    pub columns: Vec<String>,
    pub total_rows: u64,
    pub null_rows: u64,
    pub distinct_tuples: u64,
    pub duplicate_groups: u64,
    pub duplicate_rows: u64,
    pub is_candidate_key: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DuplicateCheck {
    pub path: Vec<String>,
    pub columns: Vec<String>,
    pub total_rows: u64,
    pub null_rows: u64,
    pub distinct_tuples: u64,
    pub duplicate_groups: u64,
    pub duplicate_rows: u64,
    pub max_group_size: u64,
    pub has_duplicates: bool,
}

/// Whole-table aggregate profile: row count plus per-column null rate,
/// distinct count, and uniqueness. Never fetches min/max, samples, or group keys.
pub fn profile_table<E>(
    path: &[String],
    relation_sql: &str,
    catalog_columns: &[CatalogNode],
    requested: Option<&[String]>,
    quote_ident: &dyn Fn(&str) -> String,
    run: &mut dyn FnMut(&str) -> Result<ResultSet, E>,
    bad_input: impl Fn(String) -> E,
) -> Result<TableProfile, E> {
    let all_cols: Vec<&CatalogNode> = catalog_columns.iter().filter(|n| n.kind == NodeKind::Column).collect();
    let total_columns = all_cols.len();
    let (selected, truncated_columns) = select_columns(&all_cols, requested, &bad_input)?;

    if selected.is_empty() {
        let result = run(&format!("SELECT COUNT(*) FROM {relation_sql}"))?;
        let row_count = cell_u64(&result, 0).unwrap_or(0);
        return Ok(TableProfile {
            path: path.to_vec(),
            row_count,
            columns: Vec::new(),
            total_columns,
            truncated_columns,
        });
    }

    let mut row_count = 0u64;
    let mut profiles = Vec::with_capacity(selected.len());

    for (batch_idx, batch) in selected.chunks(COLUMNS_PER_BATCH).enumerate() {
        let mut exprs = Vec::new();
        if batch_idx == 0 {
            exprs.push("COUNT(*)".to_string());
        }
        let mut specs = Vec::with_capacity(batch.len());
        for col in batch {
            let quoted = quote_ident(&col.name);
            let comparable = is_comparable_type(&col.detail);
            exprs.push(format!("COUNT({quoted})"));
            if comparable {
                exprs.push(format!("COUNT(DISTINCT {quoted})"));
            }
            specs.push((*col, comparable));
        }

        let sql = format!("SELECT {} FROM {relation_sql}", exprs.join(", "));
        let result = run(&sql)?;

        let mut offset = 0;
        if batch_idx == 0 {
            row_count = cell_u64(&result, 0).unwrap_or(0);
            offset = 1;
        }
        for (col, comparable) in specs {
            let non_null_count = cell_u64(&result, offset).unwrap_or(0);
            offset += 1;
            let distinct_count = if comparable {
                let d = cell_u64(&result, offset);
                offset += 1;
                d
            } else {
                None
            };
            let null_count = row_count.saturating_sub(non_null_count);
            let null_rate = if row_count == 0 {
                0.0
            } else {
                ((null_count as f64 / row_count as f64) * 10_000.0).round() / 10_000.0
            };
            let is_unique = distinct_count.map(|d| d == non_null_count);
            profiles.push(ColumnProfile {
                name: col.name.clone(),
                data_type: col.detail.clone(),
                non_null_count,
                null_count,
                null_rate,
                distinct_count,
                is_unique,
            });
        }
    }

    Ok(TableProfile {
        path: path.to_vec(),
        row_count,
        columns: profiles,
        total_columns,
        truncated_columns,
    })
}

/// Check whether `columns` form a candidate key (non-empty table, no nulls,
/// no duplicate tuples).
pub fn check_candidate_key<E>(
    path: &[String],
    relation_sql: &str,
    catalog_columns: &[CatalogNode],
    columns: &[String],
    quote_ident: &dyn Fn(&str) -> String,
    run: &mut dyn FnMut(&str) -> Result<ResultSet, E>,
    bad_input: impl Fn(String) -> E,
) -> Result<KeyCheck, E> {
    let counts = tuple_counts(relation_sql, catalog_columns, columns, quote_ident, run, bad_input)?;
    let is_candidate_key = counts.total_rows > 0 && counts.null_rows == 0 && counts.duplicate_groups == 0;
    Ok(KeyCheck {
        path: path.to_vec(),
        columns: columns.to_vec(),
        total_rows: counts.total_rows,
        null_rows: counts.null_rows,
        distinct_tuples: counts.distinct_tuples,
        duplicate_groups: counts.duplicate_groups,
        duplicate_rows: counts.duplicate_rows,
        is_candidate_key,
    })
}

/// Count duplicate groups and rows for `columns` without returning any key values.
pub fn check_duplicates<E>(
    path: &[String],
    relation_sql: &str,
    catalog_columns: &[CatalogNode],
    columns: &[String],
    quote_ident: &dyn Fn(&str) -> String,
    run: &mut dyn FnMut(&str) -> Result<ResultSet, E>,
    bad_input: impl Fn(String) -> E,
) -> Result<DuplicateCheck, E> {
    let counts = tuple_counts(relation_sql, catalog_columns, columns, quote_ident, run, bad_input)?;
    Ok(DuplicateCheck {
        path: path.to_vec(),
        columns: columns.to_vec(),
        total_rows: counts.total_rows,
        null_rows: counts.null_rows,
        distinct_tuples: counts.distinct_tuples,
        duplicate_groups: counts.duplicate_groups,
        duplicate_rows: counts.duplicate_rows,
        max_group_size: counts.max_group_size,
        has_duplicates: counts.duplicate_groups > 0,
    })
}

struct TupleCounts {
    total_rows: u64,
    null_rows: u64,
    distinct_tuples: u64,
    duplicate_groups: u64,
    duplicate_rows: u64,
    max_group_size: u64,
}

fn tuple_counts<E>(
    relation_sql: &str,
    catalog_columns: &[CatalogNode],
    columns: &[String],
    quote_ident: &dyn Fn(&str) -> String,
    run: &mut dyn FnMut(&str) -> Result<ResultSet, E>,
    bad_input: impl Fn(String) -> E,
) -> Result<TupleCounts, E> {
    if columns.is_empty() {
        return Err(bad_input("at least one column name is required".into()));
    }
    let all_cols: Vec<&CatalogNode> = catalog_columns.iter().filter(|n| n.kind == NodeKind::Column).collect();
    for name in columns {
        let Some(col) = all_cols.iter().find(|c| c.name == *name) else {
            return Err(bad_input(format!("column `{name}` was not found on this table")));
        };
        if !is_comparable_type(&col.detail) {
            return Err(bad_input(format!(
                "column `{name}` has type `{}` which cannot be grouped",
                col.detail
            )));
        }
    }

    let quoted: Vec<String> = columns.iter().map(|c| quote_ident(c)).collect();
    let group_by = quoted.join(", ");
    let any_null = quoted
        .iter()
        .map(|q| format!("{q} IS NULL"))
        .collect::<Vec<_>>()
        .join(" OR ");

    // Inner CTE returns only counts and a null flag, never key values.
    // Works identically on SQLite, Databricks, Postgres, and SQL Server.
    let sql = format!(
        "WITH _g AS (\
         SELECT COUNT(*) AS _n, CASE WHEN {any_null} THEN 1 ELSE 0 END AS _has_null \
         FROM {relation_sql} GROUP BY {group_by}\
         ) \
         SELECT \
         COALESCE(SUM(_n), 0), \
         COALESCE(SUM(CASE WHEN _has_null = 1 THEN _n ELSE 0 END), 0), \
         COUNT(*), \
         COALESCE(SUM(CASE WHEN _n > 1 THEN 1 ELSE 0 END), 0), \
         COALESCE(SUM(CASE WHEN _n > 1 THEN _n ELSE 0 END), 0), \
         COALESCE(MAX(_n), 0) \
         FROM _g"
    );
    let result = run(&sql)?;
    Ok(TupleCounts {
        total_rows: cell_u64(&result, 0).unwrap_or(0),
        null_rows: cell_u64(&result, 1).unwrap_or(0),
        distinct_tuples: cell_u64(&result, 2).unwrap_or(0),
        duplicate_groups: cell_u64(&result, 3).unwrap_or(0),
        duplicate_rows: cell_u64(&result, 4).unwrap_or(0),
        max_group_size: cell_u64(&result, 5).unwrap_or(0),
    })
}

fn select_columns<'a, E>(
    all: &[&'a CatalogNode],
    requested: Option<&[String]>,
    bad_input: &impl Fn(String) -> E,
) -> Result<(Vec<&'a CatalogNode>, bool), E> {
    match requested {
        Some(names) => {
            if names.len() > MAX_PROFILE_COLUMNS {
                return Err(bad_input(format!(
                    "at most {MAX_PROFILE_COLUMNS} columns may be profiled at once"
                )));
            }
            let mut chosen = Vec::with_capacity(names.len());
            for name in names {
                let Some(col) = all.iter().find(|c| c.name == *name) else {
                    return Err(bad_input(format!("column `{name}` was not found on this table")));
                };
                chosen.push(*col);
            }
            Ok((chosen, false))
        }
        None => {
            let truncated = all.len() > MAX_PROFILE_COLUMNS;
            Ok((all.iter().take(MAX_PROFILE_COLUMNS).copied().collect(), truncated))
        }
    }
}

/// Columns whose database types have no equality operator (`MAP`/`VARIANT` on
/// Databricks, `json`/`xml` on PostgreSQL, `xml`/`ntext`/`image`/`geography`/
/// `geometry` on SQL Server) cannot be used in `COUNT(DISTINCT)` or `GROUP BY`.
/// (`jsonb` on PostgreSQL *is* comparable and remains allowed.)
fn is_comparable_type(detail: &str) -> bool {
    // Ignore any trailing `fk -> target` suffix so target names never masquerade as types.
    let type_part = detail.split(" fk -> ").next().unwrap_or(detail);
    !type_part
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| {
            word.eq_ignore_ascii_case("map")
                || word.eq_ignore_ascii_case("variant")
                || word.eq_ignore_ascii_case("json")
                || word.eq_ignore_ascii_case("xml")
                || word.eq_ignore_ascii_case("ntext")
                || word.eq_ignore_ascii_case("image")
                || word.eq_ignore_ascii_case("geography")
                || word.eq_ignore_ascii_case("geometry")
        })
}

fn cell_u64(result: &ResultSet, index: usize) -> Option<u64> {
    match result.rows.first()?.get(index)? {
        Value::Integer(n) if *n >= 0 => Some(*n as u64),
        Value::Decimal(digits) => digits.parse::<u64>().ok(),
        Value::Null => Some(0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_comparable_types_are_recognised() {
        assert!(is_comparable_type("bigint not null"));
        assert!(is_comparable_type("array<string>"));
        assert!(is_comparable_type("struct<id: int, map_name: string>"));
        assert!(!is_comparable_type("map<string, int>"));
        assert!(!is_comparable_type("array<map<string, int>>"));
        assert!(!is_comparable_type("VARIANT"));
        assert!(!is_comparable_type("struct<v: variant>"));
        assert!(!is_comparable_type("json"));
        assert!(!is_comparable_type("xml not null"));
        assert!(!is_comparable_type("ntext"));
        assert!(!is_comparable_type("image"));
        assert!(!is_comparable_type("geography"));
        assert!(!is_comparable_type("geometry not null"));
        assert!(is_comparable_type("nvarchar(max) not null"));
        assert!(is_comparable_type("jsonb not null"));
        // FK targets containing non-comparable type names must not poison column profiling.
        assert!(is_comparable_type("bigint not null fk -> events.json"));
        assert!(is_comparable_type("integer fk -> geo.map.id"));
        assert!(!is_comparable_type("json fk -> payloads.id"));
    }
}
