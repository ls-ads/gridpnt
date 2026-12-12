//! Delta Sharing, the open protocol for sharing tables (Databricks shares
//! among them): gridpnt lists the share and asks for a table's files over
//! the protocol, and DuckDB reads those Parquet files. (DB-048, D-042)
//!
//! - Read-only: the protocol has no call that writes, gridpnt sends only
//!   the requests in `client`, every query passes the SQL guard, and DuckDB
//!   runs in safe mode allowed exactly the files the server named.
//!   (SAFE-002, SAFE-004)
//! - A query names tables by name (`orders`), or as `schema_table` when two
//!   schemas share a name; only the tables it names are asked for.
//! - Presigned URLs are credentials in themselves: they reach DuckDB only
//!   on standard input and are cut out of errors. The bearer token never
//!   reaches DuckDB at all. (SAFE-009)
//! - Partition values, which the files do not hold, become columns; a table
//!   with no files reads as empty with its declared columns.
//! - Caps: the server is asked for one row past the cap (`limitHint`, which
//!   it may ignore), and DuckDB stops one row past it. (SAFE-005)

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use client::Client;
pub use client::{Credentials, Files, Table};
use serde_json::Value as Json;

use super::duckdb::{DuckDb, literal, mentions};
use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet};
use crate::config;
use crate::guard;

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);

pub struct DeltaSharing {
    client: Client,
    label: String,
    /// The share's tables, listed once.
    tables: Option<Vec<Table>>,
    epoch: Arc<AtomicU64>,
}

impl DeltaSharing {
    pub fn new(label: String, creds: Credentials) -> Self {
        DeltaSharing {
            client: Client::new(creds),
            label,
            tables: None,
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::DeltaSharing) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?))
    }

    fn run<T: Send + 'static>(
        &self,
        timeout: Duration,
        call: impl FnOnce(&Client, Duration) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| call(&client, op.remaining()?))
    }

    fn tables(&mut self) -> Result<Vec<Table>> {
        if self.tables.is_none() {
            self.tables = Some(self.run(CATALOG_TIMEOUT, |client, timeout| client.tables(timeout))?);
        }
        Ok(self.tables.clone().unwrap_or_default())
    }
}

/// The view a table is read through: its name, or `schema_table` when
/// another schema has a table of the same name.
pub fn view_name(tables: &[Table], table: &Table) -> String {
    let shared = tables.iter().filter(|t| t.name == table.name).count() > 1;
    if shared {
        format!("{}_{}", table.schema, table.name)
    } else {
        table.name.clone()
    }
}

/// A Spark type name as a DuckDB type, for partition values and empty
/// tables; anything nested is read as text.
fn duck_type(spark: &Json) -> String {
    match spark.as_str() {
        Some("string") => "VARCHAR".into(),
        Some("long") => "BIGINT".into(),
        Some("integer") => "INTEGER".into(),
        Some("short") => "SMALLINT".into(),
        Some("byte") => "TINYINT".into(),
        Some("double") => "DOUBLE".into(),
        Some("float") => "FLOAT".into(),
        Some("boolean") => "BOOLEAN".into(),
        Some("date") => "DATE".into(),
        Some("timestamp") => "TIMESTAMPTZ".into(),
        Some("timestamp_ntz") => "TIMESTAMP".into(),
        Some("binary") => "BLOB".into(),
        Some(t)
            if t.starts_with("decimal(")
                && t.ends_with(')')
                && t[8..t.len() - 1]
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b',' || b == b' ') =>
        {
            t.to_ascii_uppercase()
        }
        _ => "VARCHAR".into(),
    }
}

fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The table's columns and their DuckDB types, from its Spark schema.
fn columns(schema: &Json) -> Vec<(String, String)> {
    schema["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|field| Some((field["name"].as_str()?.to_string(), duck_type(&field["type"]))))
        .collect()
}

/// The query a view reads the files through.
pub fn reader(files: &Files) -> String {
    let typed = columns(&files.schema);
    if files.files.is_empty() {
        if typed.is_empty() {
            return "(SELECT 1 AS empty WHERE false)".into();
        }
        let list: Vec<String> = typed
            .iter()
            .map(|(name, kind)| format!("CAST(NULL AS {kind}) AS {}", ident(name)))
            .collect();
        return format!("(SELECT {} WHERE false)", list.join(", "));
    }
    if files.partition_columns.is_empty() {
        let urls: Vec<String> = files.files.iter().map(|(url, _)| literal(url)).collect();
        return format!("read_parquet([{}], union_by_name = true)", urls.join(", "));
    }
    let parts: Vec<String> = files
        .files
        .iter()
        .map(|(url, values)| {
            let constants: Vec<String> = files
                .partition_columns
                .iter()
                .map(|column| {
                    let kind = typed
                        .iter()
                        .find(|(name, _)| name == column)
                        .map_or("VARCHAR".to_string(), |(_, kind)| kind.clone());
                    let value = values[column].as_str().map_or("NULL".to_string(), literal);
                    format!("CAST({value} AS {kind}) AS {}", ident(column))
                })
                .collect();
            format!(
                "SELECT *, {} FROM read_parquet([{}])",
                constants.join(", "),
                literal(url)
            )
        })
        .collect();
    format!("({})", parts.join(" UNION ALL BY NAME "))
}

impl Backend for DeltaSharing {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let node = |name: String, kind: NodeKind, detail: String| CatalogNode {
            has_children: kind != NodeKind::Column,
            name,
            kind,
            detail,
        };
        match path {
            [] => Ok(self
                .run(CATALOG_TIMEOUT, |client, timeout| client.schemas(timeout))?
                .into_iter()
                .map(|schema| node(schema, NodeKind::Schema, String::new()))
                .collect()),
            [schema] => Ok(self
                .tables()?
                .into_iter()
                .filter(|t| &t.schema == schema)
                .map(|t| node(t.name, NodeKind::Table, "shared table".into()))
                .collect()),
            [schema, name] => {
                let table = Table {
                    schema: schema.clone(),
                    name: name.clone(),
                };
                let files = self.run(CATALOG_TIMEOUT, move |client, timeout| client.metadata(&table, timeout))?;
                Ok(files.schema["fields"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|field| {
                        let detail = match &field["type"] {
                            Json::String(kind) => kind.clone(),
                            other => other.to_string(),
                        };
                        Some(node(field["name"].as_str()?.to_string(), NodeKind::Column, detail))
                    })
                    .collect())
            }
            _ => Ok(Vec::new()),
        }
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [schema, name] = path else { return None };
        let table = Table {
            schema: schema.clone(),
            name: name.clone(),
        };
        let tables = self.tables.clone().unwrap_or_default();
        Some(ident(&view_name(&tables, &table)))
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Sql, sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let started = Instant::now();
        // A cancel from now on stops the query, even one that comes before
        // DuckDB has started.
        let since = self.epoch.load(Ordering::SeqCst);
        let tables = self.tables()?;
        let wanted: Vec<(String, Table)> = tables
            .iter()
            .map(|t| (view_name(&tables, t), t.clone()))
            .filter(|(view, _)| mentions(sql, view))
            .collect();
        let mut views = Vec::new();
        let mut urls = Vec::new();
        let rows = limits.row_cap.saturating_add(1);
        for (view, table) in wanted {
            let left = limits.timeout.saturating_sub(started.elapsed());
            let files = self.run(left, move |client, timeout| client.files(&table, rows, timeout))?;
            urls.extend(files.files.iter().map(|(url, _)| url.clone()));
            views.push((view, reader(&files)));
        }
        let mut duck = DuckDb::over_presigned_files(self.label.clone(), views, urls, (Arc::clone(&self.epoch), since))?;
        let within = Limits {
            row_cap: limits.row_cap,
            timeout: limits
                .timeout
                .checked_sub(started.elapsed())
                .ok_or_else(|| format!("timed out after {} s", limits.timeout.as_secs()))?,
        };
        duck.query(sql, &within)
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn table(schema: &str, name: &str) -> Table {
        Table {
            schema: schema.into(),
            name: name.into(),
        }
    }

    #[test]
    fn views_are_named_after_tables_unless_two_schemas_share_a_name() {
        let tables = [
            table("sales", "orders"),
            table("ops", "orders"),
            table("sales", "people"),
        ];
        assert_eq!(view_name(&tables, &tables[0]), "sales_orders");
        assert_eq!(view_name(&tables, &tables[2]), "people");
    }

    #[test]
    fn partitions_become_typed_columns_and_empty_tables_keep_their_columns() {
        let schema = json!({"type": "struct", "fields": [
            {"name": "id", "type": "long"}, {"name": "day", "type": "date"}, {"name": "amount", "type": "decimal(10,2)"}]});
        let files = Files {
            schema: schema.clone(),
            partition_columns: vec!["day".into()],
            files: vec![
                ("https://b.example.com/1.parquet".into(), json!({"day": "2026-01-02"})),
                ("https://b.example.com/2.parquet".into(), json!({"day": null})),
            ],
        };
        assert_eq!(
            reader(&files),
            "(SELECT *, CAST('2026-01-02' AS DATE) AS \"day\" FROM read_parquet(['https://b.example.com/1.parquet']) \
             UNION ALL BY NAME SELECT *, CAST(NULL AS DATE) AS \"day\" FROM read_parquet(['https://b.example.com/2.parquet']))"
        );
        let empty = Files {
            schema,
            partition_columns: Vec::new(),
            files: Vec::new(),
        };
        assert_eq!(
            reader(&empty),
            "(SELECT CAST(NULL AS BIGINT) AS \"id\", CAST(NULL AS DATE) AS \"day\", CAST(NULL AS DECIMAL(10,2)) AS \"amount\" WHERE false)"
        );
    }
}
