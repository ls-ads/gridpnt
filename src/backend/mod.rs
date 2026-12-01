//! What every database must provide. One module per database implements
//! `Backend`; nothing outside that module knows which database it is.

pub mod access;
pub mod athena;
pub mod auth_ext;
pub mod azuremonitor;
pub mod azuretable;
pub mod bigquery;
pub mod cassandra;
pub mod clickhouse;
pub mod cloud_auth;
pub mod cloudwatchlogs;
pub mod cosmos;
pub mod couchbase;
mod csv;
pub mod d1;
pub mod databricks;
pub mod db2;
pub mod deltasharing;
pub mod docstore;
pub mod documents;
pub mod dremio;
pub mod druid;
pub mod duckdb;
pub mod dynamodb;
mod endpoint;
pub mod enterprise;
pub mod etcd;
pub mod excelonline;
pub mod firebase;
pub mod firebird;
pub mod firestore;
mod gcp;
pub mod hana;
pub mod hive;
pub mod influxdb;
pub mod json_stream;
pub mod kusto;
pub mod libsql;
mod logs;
pub mod loki;
pub mod meilisearch;
pub mod mongodb;
pub mod mssql;
pub mod mysql;
pub mod neo4j;
pub mod neptune;
pub mod oracle;
pub mod pinot;
pub mod postgres;
mod process;
pub mod prometheus;
pub mod questdb;
pub mod redis;
pub mod redshift;
mod refuse_once;
pub mod rqlite;
pub mod salesforce;
pub mod search;
pub mod sheets;
pub mod snowflake;
pub mod solr;
pub mod spanner;
pub mod sparql;
pub mod splunk;
mod spreadsheet;
mod sql_limit;
pub mod sqlite;
pub mod tdengine;
pub mod teradata;
pub mod tls;
pub mod trino;
pub mod vector;
pub mod victorialogs;

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// One cell of a result.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Real(f64),
    /// An exact decimal number, kept as the text the database sent.
    Decimal(String),
    Text(String),
    /// Binary data is not loaded; only its size in bytes is kept.
    Blob(usize),
}

/// The rows a query produced, held in memory up to a row cap.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResultSet {
    pub columns: Vec<String>,
    /// Declared database type for each column, in the same order as `columns`.
    /// Empty string when the database does not report a type (e.g. a SQLite expression).
    pub column_types: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// True when the query had more rows than the cap allowed.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    Catalog,
    Schema,
    Table,
    View,
    Column,
}

/// One entry in the catalog tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogNode {
    pub name: String,
    pub kind: NodeKind,
    /// Extra text about the entry: a column's type, shown beside its
    /// name, or the comment on anything else, shown when it is selected.
    pub detail: String,
    pub has_children: bool,
}

/// The limits every query runs under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Most rows kept. More than this and the result is marked truncated.
    pub row_cap: usize,
    /// Longest a query may run before it is cancelled.
    pub timeout: Duration,
}

/// The query language a backend speaks; it picks the guard's classifier. (D-032)
pub use crate::guard::QueryLanguage;

/// Stops whatever the backend is currently running. Safe to call from any
/// thread, and harmless when nothing is running.
pub type Cancel = Box<dyn Fn() + Send + Sync>;

/// Errors are plain text meant to be shown to the user.
pub type Result<T> = std::result::Result<T, String>;

pub trait Backend: Send {
    /// A short name for this connection, shown in the status line.
    fn label(&self) -> String;

    /// A name under which this connection's catalog may be remembered on
    /// disk, or `None` if listing it is already instant.
    fn cache_name(&self) -> Option<String> {
        None
    }

    /// The catalog entries directly under `path`. An empty path is the root.
    /// Called only when the user opens that part of the tree.
    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>>;

    /// Quote a single identifier (such as a column name) the way this database
    /// requires. Defaults to SQL-standard double quotes.
    fn quote_ident(&self, name: &str) -> String {
        format!("\"{}\"", name.replace('"', "\"\""))
    }

    /// Whether a plain ASCII identifier still requires quoting to preserve its
    /// exact case (e.g. lowercase letters on Snowflake, uppercase on PostgreSQL).
    fn ident_needs_quoting(&self, _name: &str) -> bool {
        false
    }

    /// Whether `COUNT(DISTINCT col)` and `GROUP BY col` are supported on a
    /// column whose catalog `detail` is `col_detail`.
    fn is_comparable_type(&self, col_detail: &str) -> bool {
        crate::profile::is_comparable_type(col_detail)
    }

    /// A quoted table or view reference for `path` (such as `"people"` or
    /// `` `main`.`sales`.`orders` ``), or `None` if `path` is not a relation.
    fn relation_sql(&self, path: &[String]) -> Option<String>;

    /// Resolve metadata needed to build a preview or skeleton from a cached path.
    fn prepare_relation(&mut self, _path: &[String]) -> Result<()> {
        Ok(())
    }

    /// A query that shows the contents of the table or view at `path`, with
    /// names quoted the way this database requires. `None` if `path` is not
    /// something with rows.
    fn preview_sql(&self, path: &[String]) -> Option<String> {
        self.relation_sql(path).map(|rel| format!("SELECT * FROM {rel}"))
    }

    /// A runnable starting query that names `columns` of `relation` (every
    /// column when the list is empty), in this database's language. (EDIT-004)
    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("SELECT *\nFROM {relation}\nLIMIT 100")
        } else {
            format!("SELECT\n    {}\nFROM {relation}\nLIMIT 100", columns.join(",\n    "))
        }
    }

    /// Run one read-only statement within `limits`.
    ///
    /// Callers must go through `exec::run`, which applies the guard first.
    /// A backend must also enforce read-only itself wherever the database
    /// allows it, so the guard is never the only barrier.
    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet>;

    /// Run a guarded preview in its catalog scope. Most languages already
    /// qualify the relation in the statement itself.
    fn query_preview(&mut self, _path: &[String], text: &str, limits: &Limits) -> Result<ResultSet> {
        self.query(text, limits)
    }

    /// Run one human-confirmed write or DDL statement on a connection where
    /// `write = on` was explicitly configured in `connections.ini`. (SAFE-006)
    ///
    /// Defaults to failing closed so read-only backends never accidentally
    /// mutate state. Callers must go through `exec::run_confirmed_write`.
    fn execute_write(&mut self, _sql: &str, _limits: &Limits) -> Result<ResultSet> {
        Err("refused (read-only): writes are not enabled on this connection".into())
    }

    /// Query language spoken by this backend (defaults to SQL).
    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Sql
    }

    /// Whether SQL-92 aggregate profiling (`COUNT(DISTINCT)`, derived-table
    /// `GROUP BY`) is supported by this backend.
    fn supports_sql_profiling(&self) -> bool {
        self.query_language() == QueryLanguage::Sql
    }

    /// Whether SQL completion/hover in `gridpnt lsp` is supported.
    fn supports_sql_lsp(&self) -> bool {
        self.query_language() == QueryLanguage::Sql
    }

    /// Whether the column names of a result of `text` may have been copied
    /// from stored values rather than written in the query (such as the keys
    /// of a nested object that Cosmos DB's `SELECT VALUE` returns). Privacy
    /// mode then shows positional names instead. (D-024)
    fn column_names_from_values(&self, _text: &str, _columns: &[String]) -> bool {
        false
    }

    /// Whether the names of the columns listed under `path` in the catalog
    /// were read from stored values (a spreadsheet's header row) rather than
    /// from a schema. Privacy mode then lists them by position. (D-024)
    fn catalog_names_from_values(&self, _path: &[String]) -> bool {
        false
    }

    /// Column names this backend gives results itself and never copies from
    /// stored values, such as the key column of a key-value read. Privacy
    /// mode keeps these when it shows the other names by position. (D-024)
    fn own_column_names(&self) -> &'static [&'static str] {
        &[]
    }

    /// A handle that cancels a running `query` from another thread.
    fn canceller(&self) -> Cancel;
}
