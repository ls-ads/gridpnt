use std::time::Duration;

use super::{DuckDb, Source, literal, process::Operation};
use crate::backend::{CatalogNode, NodeKind, Result};

impl DuckDb {
    pub(super) fn catalog(&self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let sql = match (&self.source, path) {
            (Source::DataFile { views, .. }, []) => {
                return Ok(views
                    .iter()
                    .map(|(view, _)| CatalogNode {
                        name: view.clone(),
                        kind: NodeKind::View,
                        detail: String::new(),
                        has_children: true,
                    })
                    .collect());
            }
            (Source::DataFile { views, .. }, [name]) if views.iter().any(|(view, _)| view == name) => {
                columns("main", name)
            }
            // DuckDB marks its default schema internal, even in a user database
            // where main is the home of ordinary tables and views. Qualify all
            // system table functions with `system.main.` so user macros cannot
            // shadow catalog browsing.
            (Source::Database { .. } | Source::MotherDuck { .. }, []) => "SELECT schema_name, 'schema', comment
                FROM system.main.duckdb_schemas() WHERE database_name = current_database()
                AND (NOT internal OR schema_name = 'main') ORDER BY schema_name"
                .into(),
            (Source::Database { .. } | Source::MotherDuck { .. }, [schema]) => {
                let filter = format!(
                    "database_name = current_database() AND NOT internal AND schema_name = {}",
                    literal(schema)
                );
                format!(
                    "SELECT table_name AS name, 'table', comment FROM system.main.duckdb_tables() WHERE {filter}
                         UNION ALL SELECT view_name, 'view', comment FROM system.main.duckdb_views() WHERE {filter}
                         ORDER BY name"
                )
            }
            (Source::Database { .. } | Source::MotherDuck { .. }, [schema, table]) => columns(schema, table),
            _ => return Ok(Vec::new()),
        };
        let operation = Operation::start(&self.cancelled, Duration::from_secs(30));
        let output = self.raw_csv(&sql, 50_000, &operation)?;
        if output.truncated {
            return Err("DuckDB catalog listing exceeds 50,000 entries".into());
        }
        output.rows.into_iter().map(node).collect()
    }
}

fn node(row: Vec<Option<String>>) -> Result<CatalogNode> {
    let [Some(name), Some(kind), detail] = <[_; 3]>::try_from(row).map_err(|_| "invalid DuckDB catalog row")? else {
        return Err("missing DuckDB catalog name or kind".into());
    };
    let kind = match kind.as_str() {
        "schema" => NodeKind::Schema,
        "table" => NodeKind::Table,
        "view" => NodeKind::View,
        "column" => NodeKind::Column,
        _ => return Err("unknown DuckDB catalog entry".into()),
    };
    Ok(CatalogNode {
        name,
        kind,
        detail: detail.unwrap_or_default(),
        has_children: kind != NodeKind::Column,
    })
}

fn columns(schema: &str, table: &str) -> String {
    let filter = format!(
        "database_name = current_database() AND schema_name = {} AND table_name = {}",
        literal(schema),
        literal(table)
    );
    // Side-by-side unnest pairs each member of a composite foreign key with
    // its own referenced column. Identifiers can themselves contain commas.
    format!(
        "WITH key_columns AS (
                 SELECT unnest(constraint_column_names) AS col, constraint_type,
                        referenced_table || '.' || unnest(referenced_column_names) AS target
                 FROM system.main.duckdb_constraints() WHERE {filter} AND constraint_type IN ('PRIMARY KEY', 'FOREIGN KEY')
             ), notes AS (
                 SELECT col, bool_or(constraint_type = 'PRIMARY KEY') AS pk,
                        string_agg(DISTINCT target, ', ' ORDER BY target) AS targets
                 FROM key_columns GROUP BY col
             )
             SELECT column_name, 'column',
                    lower(data_type) || CASE WHEN pk THEN ' pk' ELSE '' END ||
                    CASE WHEN is_nullable THEN '' ELSE ' not null' END ||
                    coalesce(' fk -> ' || targets, '')
             FROM system.main.duckdb_columns() LEFT JOIN notes ON column_name = col
             WHERE {filter} AND NOT internal ORDER BY column_index"
    )
}
