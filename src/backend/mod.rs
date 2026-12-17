//! What every database must provide. One module per database implements
//! `Backend`; nothing outside that module knows which database it is.

pub mod access;
pub mod athena;
pub mod auth_ext;
pub mod azuremonitor;
pub mod azuretable;
pub mod bigquery;
pub mod billing;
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
pub(crate) mod endpoint;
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
pub mod proxy;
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

/// Most bytes of cell values one result keeps in memory, whatever its row
/// cap. A result of very wide rows stops here and is marked truncated.
/// (PERF-003)
pub const RESULT_BYTE_BUDGET: usize = 16 * 1024 * 1024;

/// Roughly how much memory a cell holds. Binary data is never loaded.
pub fn value_bytes(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Integer(_) | Value::Real(_) | Value::Blob(_) => 16,
        Value::Decimal(s) | Value::Text(s) => s.len(),
    }
}

/// Keeps a result within its row cap and [`RESULT_BYTE_BUDGET`] as rows
/// arrive, so memory depends on the budget, not on how big the result
/// is. (PERF-003)
pub struct ResultBudget {
    row_cap: usize,
    bytes: usize,
}

impl ResultBudget {
    pub fn new(row_cap: usize) -> Self {
        ResultBudget { row_cap, bytes: 0 }
    }

    /// Adds `row` to `result` if it fits; otherwise marks the result
    /// truncated. The first row is always kept, however wide, so a single
    /// large value still shows. Returns whether the row was kept.
    pub fn keep(&mut self, result: &mut ResultSet, row: Vec<Value>) -> bool {
        let size: usize = row.iter().map(value_bytes).sum();
        let kept = result.rows.len();
        if kept >= self.row_cap || (kept > 0 && self.bytes + size > RESULT_BYTE_BUDGET) {
            result.truncated = true;
            return false;
        }
        self.bytes += size;
        result.rows.push(row);
        true
    }
}

/// Keeps `rows` in `result`, in order, within `row_cap` and
/// [`RESULT_BYTE_BUDGET`], marking the result truncated past either. Rows
/// past the budget are never built, since `rows` is read lazily. (PERF-003)
pub fn keep_within_budget(result: &mut ResultSet, rows: impl IntoIterator<Item = Vec<Value>>, row_cap: usize) {
    let mut budget = ResultBudget::new(row_cap);
    for row in rows {
        if !budget.keep(result, row) {
            break;
        }
    }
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

/// A column's detail with its comment after it, SQL's way: `bigint not
/// null -- the customer's id`. The comment is kept to one line. (CAT-001)
/// How a connection is protected, in the words `status` uses: `off`
/// without TLS, `unverified` with `trust_server_certificate = on`,
/// `verified` otherwise (DIST-003).
pub fn tls_word(encrypted: bool, trust_any_certificate: bool) -> &'static str {
    match (encrypted, trust_any_certificate) {
        (false, _) => "off",
        (true, true) => "unverified",
        (true, false) => "verified",
    }
}

pub fn with_comment(detail: String, comment: Option<&str>) -> String {
    let comment = comment.map(|c| c.split_whitespace().collect::<Vec<_>>().join(" "));
    match comment {
        Some(comment) if !comment.is_empty() && detail.is_empty() => format!("-- {comment}"),
        Some(comment) if !comment.is_empty() => format!("{detail} -- {comment}"),
        _ => detail,
    }
}

/// A column's detail without the comment [`with_comment`] added: its type
/// and marks only. A comment is text a person wrote, so an agent without
/// the content power sees only this. (CAT-001, AGENT-005)
pub fn without_comment(detail: &str) -> &str {
    if detail.starts_with("-- ") {
        return "";
    }
    detail.split_once(" -- ").map_or(detail, |(kind, _)| kind)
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

/// How a SQL dialect asks for only the first rows of a `SELECT`, which the
/// starting query the `Y` key copies uses. (EDIT-004)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowLimit {
    /// `... LIMIT n`: PostgreSQL, MySQL, SQLite and most others.
    Limit,
    /// `SELECT TOP n ...`: SQL Server and its family, and Teradata, which
    /// have no `LIMIT`.
    Top,
    /// `... FETCH FIRST n ROWS ONLY`, the SQL standard's: Oracle, Db2 and
    /// Firebird, which have no `LIMIT` either.
    FetchFirst,
}

impl RowLimit {
    /// A `SELECT` of `columns` (every column when the list is empty) from
    /// `relation`, that stops after `rows` rows.
    pub fn select(self, relation: &str, columns: &[String], rows: usize) -> String {
        let list = if columns.is_empty() {
            " *".to_string()
        } else {
            format!("\n    {}", columns.join(",\n    "))
        };
        match self {
            RowLimit::Limit => format!("SELECT{list}\nFROM {relation}\nLIMIT {rows}"),
            RowLimit::Top => format!("SELECT TOP {rows}{list}\nFROM {relation}"),
            RowLimit::FetchFirst => format!("SELECT{list}\nFROM {relation}\nFETCH FIRST {rows} ROWS ONLY"),
        }
    }
}

/// What a backend's warning before a statement is about. The backend that
/// refuses a statement this way says which, so nothing has to guess it from
/// the wording. A person reads the warning and runs the statement again; an
/// agent needs confirmation, and the spend power for `Money`. (SAFE-008,
/// IFACE-015)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warning {
    /// The statement costs money: a billed scan, a stopped warehouse it
    /// would start.
    Money,
    /// The statement loads the server but costs nothing.
    Load,
}

/// A socket connected to a loopback listener that is then dropped, so it
/// reaches no server: what a test gives a wire client to make a backend
/// without one, and the address it was connected to.
#[cfg(test)]
pub(crate) fn loopback_socket() -> (std::net::TcpStream, std::net::SocketAddr) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let addr = listener.local_addr().expect("its address");
    let stream = std::net::TcpStream::connect(addr).expect("a loopback connection");
    (stream, addr)
}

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

    /// For a catalog read from a local file: a fingerprint of the file that
    /// changes whenever its listing may have, cheap enough to take before
    /// every listing. A remembered listing is used only while it matches.
    /// `None` for a server, whose cache is refreshed by asking. (PERF-001)
    fn catalog_stamp(&self) -> Option<String> {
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

    /// How this database's SQL asks for only the first rows of a query.
    fn row_limit(&self) -> RowLimit {
        RowLimit::Limit
    }

    /// A runnable starting query that names `columns` of `relation` (every
    /// column when the list is empty), in this database's language, and
    /// reads at most 100 rows. (EDIT-004)
    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        self.row_limit().select(relation, columns, 100)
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

    /// What a statement would cost, in bytes billed, where the database can
    /// say in advance and for nothing; `None` where it cannot (IFACE-015).
    fn estimate_bytes(&mut self, _sql: &str) -> Option<u64> {
        None
    }

    /// The most the person allows one statement to bill, in bytes, for a
    /// database that can hold to it itself (IFACE-015).
    fn set_budget(&mut self, _bytes: Option<u64>) {}

    /// Whether this connection can hold a statement to `--budget`: it can
    /// say what a statement will bill before running it. Where it cannot, a
    /// budget is refused at launch rather than silently ignored (IFACE-015).
    fn honours_budget(&self) -> bool {
        false
    }

    /// How the connection made is protected on the wire, as negotiated
    /// rather than as asked: `verified`, `unverified` or `off`. `None`
    /// where no connection is open, or the backend does not say. Backends
    /// with a mode that falls back to plain text (`sslmode = prefer`) say,
    /// so `status` reports what was negotiated (DIST-003).
    fn negotiated_tls(&self) -> Option<&'static str> {
        None
    }

    /// Why every statement on this connection costs money, where the
    /// service bills each one by what it reads or scans (see `billing`).
    /// An agent then needs the spend power and confirmation before each
    /// statement is sent (SAFE-008, IFACE-015). `None` where statements are
    /// free, or paid for by capacity that runs whether gridpnt asks or not.
    fn statement_cost(&self) -> Option<billing::Cost> {
        None
    }

    /// The warning this backend gives of its own accord before a statement
    /// that costs money, whatever the person's `billed` says: before every
    /// query (CloudWatch Logs Insights), or before one that would start a
    /// stopped warehouse (Snowflake, Databricks). `status` reports it, so
    /// what it says is what the gate does (SAFE-008).
    fn warns_of_cost(&self) -> Option<billing::Warns> {
        None
    }

    /// Why listing `path` reads billed documents: where this backend learns
    /// a table's fields from a sample of its stored documents, on a service
    /// that bills each read (see `billing`). An agent then needs the spend
    /// power and confirmation before the sample is read, and the grid says
    /// once that browsing reads them (SAFE-008, IFACE-015). `None` where
    /// listing `path` reads nothing billed.
    fn sampling_cost(&self, _path: &[String]) -> Option<&'static str> {
        None
    }

    /// Whether `children` may read a sample of billed documents to learn
    /// fields. When not, it lists only what needs no billed read: declared
    /// keys and the like. On until turned off, and then for the caller to
    /// turn on again.
    fn set_sampling(&mut self, _allowed: bool) {}

    /// What the warning the last statement was refused with is about, if it
    /// was refused with one. Taken, so it is read once: the next call says
    /// `None` until the backend warns again (SAFE-008).
    fn take_warning(&mut self) -> Option<Warning> {
        None
    }

    /// Whether this connection has warned that a statement would start
    /// something that costs money, such as a stopped warehouse. The warning
    /// refuses one statement, and whatever is sent next runs and starts it
    /// (SAFE-008, D-017). The language server's own reads send nothing more
    /// while this is true.
    fn start_announced(&self) -> bool {
        false
    }

    /// Why the server's own read-only mode is not in force on this
    /// connection, once a query has found that the server refused it.
    /// gridpnt's statement guard still applies; this only says the second
    /// layer is missing, so `status` and the grid's footer can show it.
    /// `None` while it is in force or the backend has none to turn on.
    /// (SAFE-004)
    fn server_read_only_off(&self) -> Option<String> {
        None
    }

    /// Where this connection's queries run, when its engine keeps things
    /// per region and the connection names one (BigQuery's `location`).
    fn location(&self) -> Option<String> {
        None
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

    /// Whether the names this backend lists in its catalog are a declared
    /// schema, the tables and columns of a SQL engine, rather than names
    /// read from stored data: a key-value store's keys, a document store's
    /// sampled fields, a search index's mapped keys. Only a schema's names
    /// may stay in the audit log as known fields, since a name read from
    /// stored data can be the data (AGENT-006). Off unless a backend says
    /// so, so a backend that has not been asked keeps nothing.
    fn catalog_is_schema(&self) -> bool {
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

#[cfg(test)]
mod tests {
    use super::{QueryLanguage, RowLimit};
    use crate::guard;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn each_row_limit_is_written_where_its_dialect_puts_it() {
        let columns = names(&["id", "name"]);
        for (limit, every, listed) in [
            (
                RowLimit::Limit,
                "SELECT *\nFROM t\nLIMIT 100",
                "SELECT\n    id,\n    name\nFROM t\nLIMIT 100",
            ),
            (
                RowLimit::Top,
                "SELECT TOP 100 *\nFROM t",
                "SELECT TOP 100\n    id,\n    name\nFROM t",
            ),
            (
                RowLimit::FetchFirst,
                "SELECT *\nFROM t\nFETCH FIRST 100 ROWS ONLY",
                "SELECT\n    id,\n    name\nFROM t\nFETCH FIRST 100 ROWS ONLY",
            ),
        ] {
            assert_eq!(limit.select("t", &[], 100), every);
            assert_eq!(limit.select("t", &columns, 100), listed);
        }
    }

    /// Every SQL dialect family's starting query, with its own row limit
    /// and quoting, passes the read-only guard of the language it is sent
    /// in. (Cosmos DB, DynamoDB, Salesforce and Solr write their own.)
    #[test]
    fn every_sql_familys_skeleton_passes_the_guard() {
        use QueryLanguage::{Cql, InfluxQl, Sql};
        use RowLimit::{FetchFirst, Limit, Top};
        for (family, limit, language, relation, column) in [
            ("PostgreSQL", Limit, Sql, "\"public\".\"orders\"", "\"select\""),
            ("MySQL", Limit, Sql, "`shop`.`orders`", "`delete`"),
            ("SQLite", Limit, Sql, "\"orders\"", "\"first name\""),
            ("T-SQL", Top, Sql, "\"dbo\".\"orders\"", "\"update\""),
            ("Oracle", FetchFirst, Sql, "\"APP\".\"ORDERS\"", "\"order\""),
            ("Db2", FetchFirst, Sql, "\"APP\".\"ORDERS\"", "\"insert\""),
            ("SAP HANA", Limit, Sql, "\"APP\".\"ORDERS\"", "\"merge\""),
            ("Teradata", Top, Sql, "\"sales\".\"orders\"", "\"drop\""),
            ("Firebird", FetchFirst, Sql, "\"ORDERS\"", "\"grant\""),
            ("Snowflake", Limit, Sql, "\"DB\".\"PUBLIC\".\"ORDERS\"", "\"lower\""),
            ("GoogleSQL", Limit, Sql, "`project`.`sales`.`orders`", "`set`"),
            ("Spark SQL", Limit, Sql, "`main`.`sales`.`orders`", "`use`"),
            ("Trino", Limit, Sql, "\"hive\".\"sales\".\"orders\"", "\"call\""),
            ("Redshift", Limit, Sql, "\"public\".\"orders\"", "\"copy\""),
            ("ClickHouse", Limit, Sql, "`default`.`orders`", "`alter`"),
            ("DuckDB", Limit, Sql, "\"main\".\"orders\"", "\"attach\""),
            ("Druid", Limit, Sql, "\"druid\".\"orders\"", "\"__time\""),
            ("Pinot", Limit, Sql, "\"orders\"", "\"create\""),
            ("Dremio", Limit, Sql, "\"space\".\"orders\"", "\"truncate\""),
            ("QuestDB", Limit, Sql, "\"orders\"", "\"ts\""),
            ("TDengine", Limit, Sql, "`power`.`meters`", "`ts`"),
            ("SQL++", Limit, Sql, "`travel-sample`.`inventory`.`airline`", "`into`"),
            ("Access", Limit, Sql, "\"orders\"", "\"exec\""),
            ("InfluxDB 3 SQL", Limit, Sql, "\"cpu\"", "\"time\""),
            ("CQL", Limit, Cql, "\"shop\".\"orders\"", "\"batch\""),
            ("InfluxQL", Limit, InfluxQl, "\"cpu\"", "\"usage_idle\""),
        ] {
            for columns in [names(&[]), names(&["id", column])] {
                let statement = limit.select(relation, &columns, 100);
                let verdict = guard::classify_in(language, &statement);
                assert!(verdict.allowed_read_only(), "{family}: {statement}\n{}", verdict.reason);
            }
        }
    }
}

#[cfg(test)]
mod comment_tests {
    use super::{RESULT_BYTE_BUDGET, ResultBudget, ResultSet, Value, with_comment};

    #[test]
    fn a_result_stops_at_its_row_cap_or_its_byte_budget() {
        let mut result = ResultSet::default();
        let mut budget = ResultBudget::new(2);
        assert!(budget.keep(&mut result, vec![Value::Integer(1)]));
        assert!(budget.keep(&mut result, vec![Value::Integer(2)]));
        assert!(!budget.keep(&mut result, vec![Value::Integer(3)]));
        assert_eq!((result.rows.len(), result.truncated), (2, true));

        let wide = "x".repeat(RESULT_BYTE_BUDGET / 3);
        let mut result = ResultSet::default();
        let mut budget = ResultBudget::new(1_000);
        while budget.keep(&mut result, vec![Value::Text(wide.clone())]) {}
        assert_eq!((result.rows.len(), result.truncated), (3, true));

        // One value wider than the whole budget still shows.
        let mut result = ResultSet::default();
        let mut budget = ResultBudget::new(1_000);
        assert!(budget.keep(&mut result, vec![Value::Text("x".repeat(RESULT_BYTE_BUDGET + 1))]));
        assert!(!budget.keep(&mut result, vec![Value::Null]));
    }

    #[test]
    fn a_comment_follows_the_detail_on_one_line() {
        assert_eq!(
            with_comment("int not null".into(), Some("the\n  id\t")),
            "int not null -- the id"
        );
        assert_eq!(with_comment("int".into(), Some("   ")), "int");
        assert_eq!(with_comment("int".into(), None), "int");
        assert_eq!(with_comment(String::new(), Some("only a note")), "-- only a note");
        assert_eq!(super::without_comment("int not null -- the id"), "int not null");
        assert_eq!(super::without_comment("-- only a note"), "");
        assert_eq!(super::without_comment("int"), "int");
    }
}
