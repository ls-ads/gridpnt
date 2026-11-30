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
#[allow(clippy::too_many_arguments)]
pub fn profile_table<E>(
    path: &[String],
    relation_sql: &str,
    catalog_columns: &[CatalogNode],
    requested: Option<&[String]>,
    quote_ident: &dyn Fn(&str) -> String,
    is_comparable: &dyn Fn(&str) -> bool,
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
            let comparable = is_comparable(&col.detail);
            if comparable {
                exprs.push(format!("COUNT({quoted})"));
                exprs.push(format!("COUNT(DISTINCT {quoted})"));
            } else {
                // Non-comparable LOB/XML/spatial columns (e.g. SQL Server `text`,
                // `ntext`, `image`, `xml`) reject `COUNT(col)` (Error 8117);
                // `SUM(CASE ...)` works on every engine and returns NULL (-> 0) on empty tables.
                exprs.push(format!("SUM(CASE WHEN {quoted} IS NOT NULL THEN 1 ELSE 0 END)"));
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
#[allow(clippy::too_many_arguments)]
pub fn check_candidate_key<E>(
    path: &[String],
    relation_sql: &str,
    catalog_columns: &[CatalogNode],
    columns: &[String],
    quote_ident: &dyn Fn(&str) -> String,
    is_comparable: &dyn Fn(&str) -> bool,
    run: &mut dyn FnMut(&str) -> Result<ResultSet, E>,
    bad_input: impl Fn(String) -> E,
) -> Result<KeyCheck, E> {
    let counts = tuple_counts(
        relation_sql,
        catalog_columns,
        columns,
        quote_ident,
        is_comparable,
        run,
        bad_input,
    )?;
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
#[allow(clippy::too_many_arguments)]
pub fn check_duplicates<E>(
    path: &[String],
    relation_sql: &str,
    catalog_columns: &[CatalogNode],
    columns: &[String],
    quote_ident: &dyn Fn(&str) -> String,
    is_comparable: &dyn Fn(&str) -> bool,
    run: &mut dyn FnMut(&str) -> Result<ResultSet, E>,
    bad_input: impl Fn(String) -> E,
) -> Result<DuplicateCheck, E> {
    let counts = tuple_counts(
        relation_sql,
        catalog_columns,
        columns,
        quote_ident,
        is_comparable,
        run,
        bad_input,
    )?;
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
    is_comparable: &dyn Fn(&str) -> bool,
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
        if !is_comparable(&col.detail) {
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

    // Inner derived table returns only counts and a null flag, never key values.
    // Using a SQL-92 derived table (rather than `WITH`) ensures compatibility
    // across SQLite, Databricks, Postgres, SQL Server, MariaDB, and MySQL 5.7+.
    let sql = format!(
        "SELECT \
         COALESCE(SUM(group_size), 0), \
         COALESCE(SUM(CASE WHEN group_has_null = 1 THEN group_size ELSE 0 END), 0), \
         COUNT(*), \
         COALESCE(SUM(CASE WHEN group_size > 1 THEN 1 ELSE 0 END), 0), \
         COALESCE(SUM(CASE WHEN group_size > 1 THEN group_size ELSE 0 END), 0), \
         COALESCE(MAX(group_size), 0) \
         FROM (\
         SELECT COUNT(*) AS group_size, CASE WHEN {any_null} THEN 1 ELSE 0 END AS group_has_null \
         FROM {relation_sql} GROUP BY {group_by}\
         ) group_counts"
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
pub fn is_comparable_type(detail: &str) -> bool {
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
        Value::Decimal(digits) | Value::Text(digits) => digits.trim().parse::<u64>().ok(),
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

    #[test]
    fn non_comparable_columns_use_sum_case_instead_of_count_col() {
        let cols = vec![
            CatalogNode {
                name: "id".into(),
                kind: NodeKind::Column,
                detail: "int pk not null".into(),
                has_children: false,
            },
            CatalogNode {
                name: "legacy_body".into(),
                kind: NodeKind::Column,
                detail: "text".into(),
                has_children: false,
            },
        ];
        let mut seen_sql = String::new();
        let quote = |s: &str| format!("\"{s}\"");
        // Simulate SQL Server where legacy `text` is non-comparable.
        let is_cmp = |d: &str| is_comparable_type(d) && d != "text";
        let prof = profile_table(
            &["dbo".into(), "docs".into()],
            "\"dbo\".\"docs\"",
            &cols,
            None,
            &quote,
            &is_cmp,
            &mut |sql| {
                seen_sql = sql.to_string();
                Ok::<_, String>(ResultSet {
                    columns: vec!["c0".into(), "c1".into(), "c2".into(), "c3".into()],
                    column_types: vec![],
                    rows: vec![vec![
                        Value::Integer(5),
                        Value::Integer(5),
                        Value::Integer(5),
                        Value::Integer(3),
                    ]],
                    truncated: false,
                })
            },
            |e| e,
        )
        .unwrap();
        assert!(seen_sql.contains("COUNT(\"id\")"), "{seen_sql}");
        assert!(seen_sql.contains("COUNT(DISTINCT \"id\")"), "{seen_sql}");
        assert!(!seen_sql.contains("COUNT(\"legacy_body\")"), "{seen_sql}");
        assert!(
            seen_sql.contains("SUM(CASE WHEN \"legacy_body\" IS NOT NULL THEN 1 ELSE 0 END)"),
            "{seen_sql}"
        );
        assert_eq!(prof.columns[1].non_null_count, 3);
        assert_eq!(prof.columns[1].null_count, 2);
        assert_eq!(prof.columns[1].distinct_count, None);
    }
}
