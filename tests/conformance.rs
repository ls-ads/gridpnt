//! Shared backend conformance test suite. (DB-010, D-004)
//!
//! Every supported backend must pass the same behavioral, quoting, truncation,
//! safety, cancellation, and timeout contract through the `Backend` trait —
//! with zero backend-specific branching inside the test assertions.

mod common;

#[path = "common/arangodb_mock.rs"]
mod arangodb_mock;
#[path = "common/athena_mock.rs"]
mod athena_mock;
#[path = "common/azuremonitor_mock.rs"]
mod azuremonitor_mock;
#[path = "common/azuretable_mock.rs"]
mod azuretable_mock;
#[path = "common/bigquery_mock.rs"]
mod bigquery_mock;
#[path = "common/clickhouse_mock.rs"]
mod clickhouse_mock;
#[path = "common/cloudwatchlogs_mock.rs"]
mod cloudwatchlogs_mock;
#[path = "common/cosmos_mock.rs"]
mod cosmos_mock;
#[path = "common/couchbase_mock.rs"]
mod couchbase_mock;
#[path = "common/couchdb_mock.rs"]
mod couchdb_mock;
#[path = "common/cql_mock.rs"]
mod cql_mock;
#[path = "common/d1_mock.rs"]
mod d1_mock;
#[path = "common/deltasharing_mock.rs"]
mod deltasharing_mock;
#[path = "common/dremio_mock.rs"]
mod dremio_mock;
#[path = "common/druid_mock.rs"]
mod druid_mock;
#[path = "common/duckdb.rs"]
mod duckdb;
#[path = "common/dynamodb_mock.rs"]
mod dynamodb_mock;
#[path = "common/etcd_mock.rs"]
mod etcd_mock;
#[path = "common/firebase_mock.rs"]
mod firebase_mock;
#[path = "common/firebird_mock.rs"]
mod firebird_mock;
#[path = "common/gcp_mock.rs"]
mod gcp_mock;
#[path = "common/hive_mock.rs"]
mod hive_mock;
#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/influxdb_mock.rs"]
mod influxdb_mock;
#[path = "common/kusto_mock.rs"]
mod kusto_mock;
#[path = "common/libsql_mock.rs"]
mod libsql_mock;
#[path = "common/loki_mock.rs"]
mod loki_mock;
#[path = "common/meilisearch_mock.rs"]
mod meilisearch_mock;
#[path = "common/mongodb_mock.rs"]
mod mongodb_mock;
#[path = "common/mssql_mock.rs"]
mod mssql_mock;
#[path = "common/mysql_mock.rs"]
mod mysql_mock;
#[path = "common/neo4j_mock.rs"]
mod neo4j_mock;
#[path = "common/neptune_mock.rs"]
mod neptune_mock;
#[path = "common/pg_mock.rs"]
mod pg_mock;
#[path = "common/pinot_mock.rs"]
mod pinot_mock;
#[path = "common/prometheus_mock.rs"]
mod prometheus_mock;
#[path = "common/questdb_mock.rs"]
mod questdb_mock;
#[path = "common/redis_mock.rs"]
mod redis_mock;
#[path = "common/redshift_mock.rs"]
mod redshift_mock;
#[path = "common/rqlite_mock.rs"]
mod rqlite_mock;
#[path = "common/salesforce_mock.rs"]
mod salesforce_mock;
#[path = "common/search_mock.rs"]
mod search_mock;
#[path = "common/snowflake_mock.rs"]
mod snowflake_mock;
#[path = "common/solr_mock.rs"]
mod solr_mock;
#[path = "common/sparql_mock.rs"]
mod sparql_mock;
#[path = "common/splunk_mock.rs"]
mod splunk_mock;
#[path = "common/spreadsheet_mock.rs"]
mod spreadsheet_mock;
#[path = "common/surrealdb_mock.rs"]
mod surrealdb_mock;
#[path = "common/tdengine_mock.rs"]
mod tdengine_mock;
#[path = "common/teradata_mock.rs"]
mod teradata_mock;
#[path = "common/trino_mock.rs"]
mod trino_mock;
#[path = "common/vector_mock.rs"]
mod vector_mock;
#[path = "common/victorialogs_mock.rs"]
mod victorialogs_mock;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use athena_mock::FakeAthena;
use bigquery_mock::FakeBigQuery;
use clickhouse_mock::FakeClickHouse;
use common::TempDb;
use gridpnt::backend::athena::{Athena, Credentials as AthenaCredentials};
use gridpnt::backend::bigquery::{BigQuery, Credentials as BqCredentials, DEFAULT_WARN_BYTES};
use gridpnt::backend::cassandra::Cassandra;
use gridpnt::backend::clickhouse::{ClickHouse, Credentials as ChCredentials};
use gridpnt::backend::cloud_auth::{AwsCredentials, GcpTokenSource};
use gridpnt::backend::databricks::Databricks;
use gridpnt::backend::databricks::auth::{Credentials, TokenSource};
use gridpnt::backend::duckdb::DuckDb;
use gridpnt::backend::libsql::{Credentials as LibSqlCredentials, LibSql};
use gridpnt::backend::mssql::Mssql;
use gridpnt::backend::mysql::Mysql;
use gridpnt::backend::neo4j::{Credentials as Neo4jCredentials, Neo4j};
use gridpnt::backend::postgres::Postgres;
use gridpnt::backend::redshift::{Credentials as RedshiftCredentials, Redshift};
use gridpnt::backend::search::{Auth as SearchAuth, Credentials as SearchCredentials, Search};
use gridpnt::backend::snowflake::Snowflake;
use gridpnt::backend::snowflake::auth::{Credentials as SfCredentials, TokenSource as SfTokenSource};
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::backend::trino::{Auth as TrinoAuth, Credentials as TrinoCredentials, HeaderDialect, Trino};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config::{Mssql as MssqlConfig, Mysql as MysqlConfig, Postgres as PgConfig, SearchEngine, SslMode};
use gridpnt::exec;
use libsql_mock::FakeLibSql;
use mssql_mock::FakeMssql;
use mysql_mock::FakeMysql;
use pg_mock::{AuthMode, FakePg};
use redshift_mock::FakeRedshift;
use search_mock::FakeSearch;
use snowflake_mock::FakeSnowflake;
use trino_mock::FakeTrino;

trait ConformanceFixture {
    fn backend(&mut self) -> &mut dyn Backend;
    /// Path to the parent container holding relations (`[]` for SQLite,
    /// `["public"]` for Postgres, `["main", "sales"]` for Databricks).
    fn relation_parent(&self) -> Vec<String>;
    /// Full path to the `people` table.
    fn people_path(&self) -> Vec<String>;
    /// Path containing awkward characters (spaces / quotes) to verify quoting.
    fn awkward_path(&self) -> Vec<String>;
    /// Query that exercises the native result types checked by `check_typed_rows`.
    fn typed_query(&self) -> &'static str;
    /// Query returning more than 5 rows.
    fn many_rows_query(&self) -> &'static str;
    /// Query returning exactly 5 rows.
    fn exact_five_query(&self) -> &'static str;
    /// Query that blocks long enough to exercise cancel and timeout.
    fn slow_query(&self) -> &'static str;
    /// True when the database engine itself enforces read-only even if the
    /// guard is bypassed (SAFE-004).
    fn enforces_engine_readonly(&self) -> bool;
    /// Column names that must appear under people. A leaf relation has none.
    fn people_columns(&self) -> &[&str] {
        &["id"]
    }
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], Value::Integer(1));
        assert_eq!(rows[0][1], Value::Text("Ada".into()));
        assert_eq!(rows[0][2], Value::Real(9.5));
        match &rows[0][3] {
            Value::Blob(2) => {}
            Value::Text(s) if s == "X'DEAD'" || s == r"\xDE\xAD" => {}
            Value::Null if !self.has_binary_type() => {}
            other => panic!("expected 2-byte binary value, got {other:?}"),
        }
        assert_eq!(rows[0][4], Value::Null);
    }
    /// A trivial read in this database's query language.
    fn health_query(&self) -> &'static str {
        "SELECT 1"
    }
    /// How a preview query starts in this database's query language.
    fn preview_prefix(&self) -> &'static str {
        "SELECT * FROM "
    }
    /// Ways the awkward name may appear once quoted.
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["we\"\"ird", "we``ird", "we\\`ird", "we\"ird"]
    }
    /// False when the database has no binary type, so the typed query's
    /// fourth value is NULL instead.
    fn has_binary_type(&self) -> bool {
        true
    }
    /// A query whose rows hold more cell bytes than the result byte budget,
    /// such as 17 rows of one text value of 1 MiB (17 MiB in all, past 16 MiB).
    /// `None` where the fixture's mock cannot answer one yet.
    fn wide_rows_query(&self) -> Option<&'static str> {
        None
    }
}

/// A result of very wide rows stops at the byte budget, not at its size:
/// cut short, holding at most the budget's bytes plus the one row that
/// crossed it. (PERF-003)
fn check_byte_budget(f: &mut dyn ConformanceFixture) {
    let Some(wide) = f.wide_rows_query() else { return };
    let res = exec::run(f.backend(), wide).expect("wide query");
    let row_bytes: Vec<usize> = res
        .rows
        .iter()
        .map(|row| row.iter().map(gridpnt::backend::value_bytes).sum())
        .collect();
    let kept: usize = row_bytes.iter().sum();
    let widest = row_bytes.iter().copied().max().unwrap_or(0);
    assert!(
        res.truncated,
        "{} rows of {kept} bytes in all were kept from a result over the budget",
        res.rows.len()
    );
    assert!(
        kept <= gridpnt::backend::RESULT_BYTE_BUDGET + widest,
        "{kept} bytes kept, over the {} byte budget",
        gridpnt::backend::RESULT_BYTE_BUDGET
    );
    assert!(!res.rows.is_empty(), "the first row always shows");
}

fn run_conformance(f: &mut dyn ConformanceFixture) {
    let health = f.health_query();
    // 1. Label & catalog browsing (relations and columns).
    assert!(!f.backend().label().is_empty());
    let parent = f.relation_parent();
    let relations = f.backend().children(&parent).expect("list relations");
    assert!(
        relations
            .iter()
            .any(|n| n.name == "people" && n.kind == NodeKind::Table),
        "expected table `people` in {relations:?}"
    );
    let people_path = f.people_path();
    let cols = f.backend().children(&people_path).expect("list columns");
    assert_eq!(cols.is_empty(), f.people_columns().is_empty());
    for name in f.people_columns() {
        assert!(
            cols.iter()
                .any(|c| c.name == *name && c.kind == NodeKind::Column && !c.detail.is_empty()),
            "expected typed column {name} in {cols:?}"
        );
    }

    // 2. Preview & relation quoting on awkward identifiers.
    let awkward = f.awkward_path();
    let preview = f.backend().preview_sql(&awkward).expect("preview_sql for relation");
    assert!(preview.starts_with(f.preview_prefix()), "{preview}");
    assert!(
        f.quoted_awkward().iter().any(|quoted| preview.contains(quoted)),
        "expected quoted awkward identifier: {preview}"
    );

    // 3. Typed result values.
    let typed_sql = f.typed_query();
    let res = exec::run(f.backend(), typed_sql).expect("typed query");
    assert!(!res.truncated);
    f.check_typed_rows(&res.rows);

    // 4. Row cap truncation vs exact cap.
    let cap5 = Limits {
        row_cap: 5,
        timeout: Duration::from_secs(10),
    };
    let many_sql = f.many_rows_query();
    let capped = exec::run_within(f.backend(), many_sql, &cap5).expect("capped query");
    assert_eq!(capped.rows.len(), 5);
    assert!(capped.truncated, "exceeding row_cap must report truncated = true");

    let exact_sql = f.exact_five_query();
    let exact = exec::run_within(f.backend(), exact_sql, &cap5).expect("exact-cap query");
    assert_eq!(exact.rows.len(), 5);
    assert!(!exact.truncated, "exactly at row_cap must not report truncated");

    // 5. Guard refuses writes, DDL, multi-statement, and CTE writes before reaching backend.
    for bad in [
        "DELETE FROM people",
        "DROP TABLE people",
        "INSERT INTO people VALUES (99)",
        "SELECT 1; DELETE FROM people",
        "WITH x AS (SELECT 1) DELETE FROM people",
    ] {
        let err = exec::run(f.backend(), bad).unwrap_err();
        assert!(err.starts_with("refused (read-only)"), "{bad}: {err}");
    }

    // 6. Engine-level read-only (SAFE-004): bypassing the guard still fails.
    if f.enforces_engine_readonly() {
        assert!(
            f.backend().query("DELETE FROM people", &cap5).is_err(),
            "backend must refuse direct writes at the engine level"
        );
        // Session stays healthy afterwards.
        assert!(exec::run(f.backend(), health).is_ok());
    }

    // 7. Server-side / engine cancellation leaves connection healthy. (SAFE-005)
    let slow_sql = f.slow_query();
    let cancel = f.backend().canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(90));
        cancel();
    });
    let err = exec::run(f.backend(), slow_sql).unwrap_err();
    killer.join().unwrap();
    assert_eq!(err, "cancelled");
    assert!(exec::run(f.backend(), health).is_ok());

    // 8. Timeout stops slow query and leaves connection healthy. (SAFE-005)
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(120),
    };
    let err = exec::run_within(f.backend(), slow_sql, &short).unwrap_err();
    assert!(err.starts_with("timed out"), "{err}");
    assert!(exec::run(f.backend(), health).is_ok());

    // 9. The byte budget holds whatever the result's size. (PERF-003)
    check_byte_budget(f);
    assert!(exec::run(f.backend(), health).is_ok());
}

// ---------------------------------------------------------------------------
// 1. SQLite conformance
// ---------------------------------------------------------------------------

struct SqliteFixture {
    _db: TempDb,
    sqlite: Sqlite,
}

impl ConformanceFixture for SqliteFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 17) SELECT hex(zeroblob(524288)) AS w FROM n",
        )
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.sqlite
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT id, name, score, photo, NULL FROM people WHERE id = 1"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT n FROM numbers"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT n FROM numbers LIMIT 5"
    }
    fn slow_query(&self) -> &'static str {
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n"
    }
    fn enforces_engine_readonly(&self) -> bool {
        true
    }
}

#[test]
fn sqlite_passes_conformance() {
    let db = TempDb::new(20);
    let sqlite = Sqlite::open(&db.path).unwrap();
    let mut fixture = SqliteFixture { _db: db, sqlite };
    run_conformance(&mut fixture);
}

struct DuckDbFixture(DuckDb);

impl ConformanceFixture for DuckDbFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.0
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["main".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["main".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["main".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT id, name, score, photo, NULL FROM people"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT * FROM range(20)"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT * FROM range(5)"
    }
    fn slow_query(&self) -> &'static str {
        duckdb::SLOW
    }
    fn enforces_engine_readonly(&self) -> bool {
        true
    }
}

#[test]
fn duckdb_passes_conformance() {
    let Some(dir) = duckdb::workspace("conformance") else {
        return;
    };
    let db = dir.0.join("people.db");
    duckdb::setup(
        &db,
        "CREATE TABLE people AS SELECT 1 AS id, 'Ada' AS name, 9.5::DOUBLE AS score, from_hex('dead') AS photo",
    );
    run_conformance(&mut DuckDbFixture(DuckDb::open(&db).unwrap()));
}

// ---------------------------------------------------------------------------
// 2. PostgreSQL conformance (via loopback PG v3 server)
// ---------------------------------------------------------------------------

struct PostgresFixture {
    _server: FakePg,
    pg: Postgres,
}

impl ConformanceFixture for PostgresFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT w FROM wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.pg
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["public".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["public".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["public".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT pg_sleep(10)"
    }
    fn enforces_engine_readonly(&self) -> bool {
        true
    }
}

#[test]
fn postgres_passes_conformance() {
    let server = FakePg::start(AuthMode::ScramSha256, "pg-secret");
    let cfg = PgConfig {
        host: "127.0.0.1".into(),
        port: server.port,
        database: "app".into(),
        user: Some("alice".into()),
        sslmode: Some(SslMode::Prefer),
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls: Default::default(),
        auth: gridpnt::config::PostgresAuth::Standard,
        spn: None,
        pins: Vec::new(),
    };
    // Connect via Postgres::connect using explicit wire client password via PGPASSFILE.
    let pgpass = std::env::temp_dir().join(format!("gridpnt-conf-pgpass-{}", std::process::id()));
    std::fs::write(&pgpass, format!("127.0.0.1:{}:app:alice:pg-secret\n", server.port)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&pgpass, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    // Use Trust for the conformance connection so parallel tests never race on process env vars;
    // SCRAM-SHA-256 + pgpass parsing are tested directly without env mutation in `tests/postgres.rs`
    // and `src/backend/postgres/auth.rs`.
    drop(server);
    let _ = std::fs::remove_file(&pgpass);

    let trust_server = FakePg::start(AuthMode::Trust, "");
    let cfg = PgConfig {
        port: trust_server.port,
        ..cfg
    };
    let pg = Postgres::connect("pg-conf".into(), &cfg).unwrap();
    let mut fixture = PostgresFixture {
        _server: trust_server,
        pg,
    };
    run_conformance(&mut fixture);
}

// ---------------------------------------------------------------------------
// 3. Databricks conformance (via tiny in-process HTTP mock)
// ---------------------------------------------------------------------------

struct DatabricksFixture {
    dbx: Databricks,
    stop: Arc<AtomicBool>,
}

impl Drop for DatabricksFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl ConformanceFixture for DatabricksFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.dbx
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["main".into(), "sales".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["main".into(), "sales".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["main".into(), "sales".into(), "we`ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // Databricks SQL warehouses have no session-level read-only toggle;
        // the guard + least-privilege credentials protect writes.
        false
    }
}

#[test]
fn databricks_passes_conformance() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let canc_srv = Arc::clone(&cancelled);

    thread::spawn(move || {
        while !stop_srv.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = handle_dbx_http(&mut stream, &canc_srv);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let creds = Credentials {
        tls: Default::default(),
        host: format!("http://127.0.0.1:{port}"),
        source: TokenSource::Fixed("test-token".into()),
    };
    let dbx = Databricks::new("dbx-conf".into(), creds, "wh1".into(), &["main.sales".into()]);
    let mut fixture = DatabricksFixture { dbx, stop };
    run_conformance(&mut fixture);
}

fn handle_dbx_http(stream: &mut std::net::TcpStream, cancelled: &AtomicBool) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let content_len: usize = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse().ok())
        .unwrap_or(0);
    while raw.len() < header_end + content_len {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&raw[header_end..raw.len().min(header_end + content_len)]);

    let resp_json: String = if method == "GET" && path.contains("/sql/warehouses/wh1") {
        r#"{"state":"RUNNING"}"#.into()
    } else if method == "GET" && path.contains("/table-summaries") {
        r#"{"tables":[{"full_name":"main.sales.people","table_type":"MANAGED"}]}"#.into()
    } else if method == "GET" && path.contains("/tables/main.sales.people") {
        r#"{"columns":[{"name":"id","type_text":"INT","nullable":false}]}"#.into()
    } else if method == "POST" && path.ends_with("/cancel") {
        cancelled.store(true, Ordering::SeqCst);
        "{}".into()
    } else if method == "GET" && path.contains("/sql/statements/stmt-slow") {
        if cancelled.load(Ordering::SeqCst) {
            r#"{"statement_id":"stmt-slow","status":{"state":"CANCELED"}}"#.into()
        } else {
            r#"{"statement_id":"stmt-slow","status":{"state":"RUNNING"}}"#.into()
        }
    } else if method == "POST" && path.ends_with("/sql/statements") {
        if body.contains("slow_query") {
            cancelled.store(false, Ordering::SeqCst);
            r#"{"statement_id":"stmt-slow","status":{"state":"RUNNING"}}"#.into()
        } else if body.contains("typed_sample") {
            // Note: Databricks sends BINARY as base64 (`3q0=` -> 2 bytes: 0xde, 0xad),
            // which `gridpnt` formats as hex text `X'DEAD'`. Wait: `Value::Blob` vs `Value::Text`!
            r#"{"statement_id":"s1","status":{"state":"SUCCEEDED"},"manifest":{"truncated":false,"schema":{"columns":[{"name":"id","type_name":"INT","type_text":"INT"},{"name":"name","type_name":"STRING","type_text":"STRING"},{"name":"score","type_name":"DOUBLE","type_text":"DOUBLE"},{"name":"photo","type_name":"BINARY","type_text":"BINARY"},{"name":"missing","type_name":"STRING","type_text":"STRING"}]},"chunks":[{"chunk_index":0,"row_count":1}]},"result":{"chunk_index":0,"data_array":[["1","Ada","9.5","3q0=",null]]}}"#.into()
        } else if body.contains("many_rows") {
            r#"{"statement_id":"s2","status":{"state":"SUCCEEDED"},"manifest":{"truncated":true,"schema":{"columns":[{"name":"n","type_name":"INT","type_text":"INT"}]},"chunks":[{"chunk_index":0,"row_count":5}]},"result":{"chunk_index":0,"data_array":[["1"],["2"],["3"],["4"],["5"]]}}"#.into()
        } else if body.contains("exact_five") {
            r#"{"statement_id":"s3","status":{"state":"SUCCEEDED"},"manifest":{"truncated":false,"schema":{"columns":[{"name":"n","type_name":"INT","type_text":"INT"}]},"chunks":[{"chunk_index":0,"row_count":5}]},"result":{"chunk_index":0,"data_array":[["1"],["2"],["3"],["4"],["5"]]}}"#.into()
        } else {
            r#"{"statement_id":"s4","status":{"state":"SUCCEEDED"},"manifest":{"truncated":false,"schema":{"columns":[{"name":"ok","type_name":"INT","type_text":"INT"}]},"chunks":[{"chunk_index":0,"row_count":1}]},"result":{"chunk_index":0,"data_array":[["1"]]}}"#.into()
        }
    } else {
        "{}".into()
    };

    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        resp_json.len(),
        resp_json
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

// ---------------------------------------------------------------------------
// 4. SQL Server conformance (via loopback TDS 7.4 server)
// ---------------------------------------------------------------------------

struct MssqlFixture {
    _server: FakeMssql,
    ms: Mssql,
}

impl ConformanceFixture for MssqlFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.ms
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["dbo".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["dbo".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["dbo".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        true
    }
}

#[test]
fn mssql_passes_conformance() {
    let server = FakeMssql::start("ms-secret");
    let cfg = MssqlConfig {
        host: "127.0.0.1".into(),
        port: server.port,
        database: "app".into(),
        user: Some("readonly".into()),
        auth: gridpnt::config::MssqlAuth::Sql,
        spn: None,
        sslmode: Some(SslMode::Prefer),
        trust_server_certificate: false,
        tls: Default::default(),
        pins: Vec::new(),
        entra_resource: None,
    };
    let ms = Mssql::connect_with_password("ms-conf".into(), &cfg, "ms-secret".into()).unwrap();
    let mut fixture = MssqlFixture { _server: server, ms };
    run_conformance(&mut fixture);
}

// ---------------------------------------------------------------------------
// 5. MySQL / MariaDB conformance (via loopback MySQL v10 server)
// ---------------------------------------------------------------------------

struct MysqlFixture {
    _server: FakeMysql,
    my: Mysql,
}

impl ConformanceFixture for MysqlFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT w FROM wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.my
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["app".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["app".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["app".into(), "we`ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        true
    }
}

#[test]
fn mysql_passes_conformance() {
    let server = FakeMysql::start("my-secret");
    let cfg = MysqlConfig {
        host: "127.0.0.1".into(),
        port: server.port,
        database: Some("app".into()),
        user: Some("readonly".into()),
        auth: gridpnt::config::MysqlAuth::Standard,
        sslmode: Some(SslMode::Prefer),
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls: Default::default(),
        pins: Vec::new(),
    };
    let my = Mysql::connect_with_password("my-conf".into(), &cfg, Some("my-secret".into())).unwrap();
    let mut fixture = MysqlFixture { _server: server, my };
    run_conformance(&mut fixture);
}

// ---------------------------------------------------------------------------
// 6. Snowflake conformance (via loopback SQL REST API v2 server)
// ---------------------------------------------------------------------------

struct SnowflakeFixture {
    _server: FakeSnowflake,
    sf: Snowflake,
}

impl ConformanceFixture for SnowflakeFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.sf
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["ANALYTICS".into(), "PUBLIC".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["ANALYTICS".into(), "PUBLIC".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["ANALYTICS".into(), "PUBLIC".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        false
    }
}

#[test]
fn snowflake_passes_conformance() {
    let server = FakeSnowflake::start();
    let creds = SfCredentials {
        tls: Default::default(),
        host: server.url.clone(),
        source: SfTokenSource::Pat("sf-conf-pat".into()),
        warehouse: Some("COMPUTE_WH".into()),
        role: Some("ANALYST_RO".into()),
        database: Some("ANALYTICS".into()),
        schema: Some("PUBLIC".into()),
    };
    let sf = Snowflake::new("sf-conf".into(), creds, &[]);
    let mut fixture = SnowflakeFixture { _server: server, sf };
    run_conformance(&mut fixture);
}

// ---------------------------------------------------------------------------
// 8. ClickHouse conformance (via loopback HTTP server)
// ---------------------------------------------------------------------------

struct ClickHouseFixture {
    _server: FakeClickHouse,
    ch: ClickHouse,
}

impl ConformanceFixture for ClickHouseFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.ch
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["analytics".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["analytics".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["analytics".into(), "we`ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        true
    }
}

#[test]
fn clickhouse_passes_conformance() {
    let server = FakeClickHouse::start();
    let creds = ChCredentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        user: "default".into(),
        password: None,
        database: Some("analytics".into()),
        trust_server_certificate: false,
    };
    let ch = ClickHouse::new("ch-conf".into(), creds, &[]);
    let mut fixture = ClickHouseFixture { _server: server, ch };
    run_conformance(&mut fixture);
}

// ---------------------------------------------------------------------------
// 9. Google BigQuery conformance (via loopback REST API v2 server)
// ---------------------------------------------------------------------------

struct BigQueryFixture {
    _server: FakeBigQuery,
    bq: BigQuery,
}

impl ConformanceFixture for BigQueryFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.bq
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["analytics".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["analytics".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["analytics".into(), "we`ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        false
    }
}

#[test]
fn bigquery_passes_conformance() {
    let server = FakeBigQuery::start();
    let creds = BqCredentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        project: "demo-proj".into(),
        location: Some("US".into()),
        max_bytes_billed: None,
        warn_bytes: DEFAULT_WARN_BYTES,
        source: GcpTokenSource::Bearer("bq-conf-token".into()),
    };
    let bq = BigQuery::new("bq-conf".into(), creds, &[]);
    let mut fixture = BigQueryFixture { _server: server, bq };
    run_conformance(&mut fixture);
}

// ---------------------------------------------------------------------------
// 10. Trino / Presto conformance (via loopback `/v1/statement` server)
// ---------------------------------------------------------------------------

struct TrinoFixture {
    _server: FakeTrino,
    trino: Trino,
}

impl ConformanceFixture for TrinoFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.trino
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["iceberg".into(), "public".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["iceberg".into(), "public".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["iceberg".into(), "public".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        false
    }
}

#[test]
fn trino_passes_conformance() {
    let server = FakeTrino::start();
    let creds = TrinoCredentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        user: "analyst".into(),
        auth: TrinoAuth::None,
        catalog: Some("iceberg".into()),
        schema: Some("public".into()),
        role: None,
        dialect: HeaderDialect::Trino,
        trust_server_certificate: false,
    };
    let trino = Trino::new("tr-conf".into(), creds, &[]);
    let mut fixture = TrinoFixture { _server: server, trino };
    run_conformance(&mut fixture);
}

// ---------------------------------------------------------------------------
// 11. Amazon Athena conformance (via loopback AWS SigV4 JSON-RPC server)
// ---------------------------------------------------------------------------

struct AthenaFixture {
    _server: FakeAthena,
    athena: Athena,
}

impl ConformanceFixture for AthenaFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.athena
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["AwsDataCatalog".into(), "analytics".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["AwsDataCatalog".into(), "analytics".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["AwsDataCatalog".into(), "analytics".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        false
    }
}

#[test]
fn athena_passes_conformance() {
    let server = FakeAthena::start();
    let host_header = server.url.trim_start_matches("http://").to_string();
    let creds = AthenaCredentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        host_header,
        region: "us-east-1".into(),
        aws: AwsCredentials {
            access_key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
        },
        catalog: Some("AwsDataCatalog".into()),
        database: Some("analytics".into()),
        workgroup: Some("primary".into()),
        output_location: None,
    };
    let athena = Athena::new("athena-conf".into(), creds, &[]);
    let mut fixture = AthenaFixture {
        _server: server,
        athena,
    };
    run_conformance(&mut fixture);
}

// ---------------------------------------------------------------------------
// 12. libSQL / Turso conformance (via loopback Hrana `/v2/pipeline` server)
// ---------------------------------------------------------------------------

struct LibSqlFixture {
    _server: FakeLibSql,
    libsql: LibSql,
}

impl ConformanceFixture for LibSqlFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.libsql
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        true
    }
}

#[test]
fn libsql_passes_conformance() {
    let server = FakeLibSql::start();
    let creds = LibSqlCredentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        auth_token: Some("turso-conf-token".into()),
        trust_server_certificate: false,
    };
    let libsql = LibSql::new("libsql-conf".into(), creds, &[]);
    let mut fixture = LibSqlFixture {
        _server: server,
        libsql,
    };
    run_conformance(&mut fixture);
}

// ---------------------------------------------------------------------------
// 13. Amazon Redshift Data API conformance (via loopback SigV4 server)
// ---------------------------------------------------------------------------

struct RedshiftFixture {
    _server: FakeRedshift,
    redshift: Redshift,
}

impl ConformanceFixture for RedshiftFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.redshift
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["analytics".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["analytics".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["analytics".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        false
    }
}

#[test]
fn redshift_passes_conformance() {
    let server = FakeRedshift::start();
    let host_header = server.url.trim_start_matches("http://").to_string();
    let creds = RedshiftCredentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        host_header,
        region: "us-east-1".into(),
        aws: AwsCredentials {
            access_key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
        },
        database: "analytics_db".into(),
        workgroup: Some("prod-wg".into()),
        cluster: None,
        db_user: None,
        secret_arn: None,
    };
    let redshift = Redshift::new("redshift-conf".into(), creds, &[]);
    let mut fixture = RedshiftFixture {
        _server: server,
        redshift,
    };
    run_conformance(&mut fixture);
}

#[path = "common/db2_mock.rs"]
mod db2_mock;
#[path = "common/enterprise_mock.rs"]
mod enterprise_mock;
#[path = "common/hana_mock.rs"]
mod hana_mock;
#[path = "common/oracle_mock.rs"]
mod oracle_mock;

struct EnterpriseFixture(gridpnt::backend::enterprise::EnterpriseBackend);

impl ConformanceFixture for EnterpriseFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.0
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["APP".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["APP".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["APP".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    // Exercise direct-query refusal as well as the front-door guard.
    fn enforces_engine_readonly(&self) -> bool {
        true
    }
}

#[test]
fn oracle_passes_conformance() {
    let server = oracle_mock::start();
    run_conformance(&mut EnterpriseFixture(enterprise_mock::configured(
        "oracle", &server, "",
    )));
}

#[test]
fn db2_passes_conformance() {
    let server = db2_mock::start();
    run_conformance(&mut EnterpriseFixture(enterprise_mock::configured("db2", &server, "")));
}

#[test]
fn hana_passes_conformance() {
    let server = hana_mock::start();
    run_conformance(&mut EnterpriseFixture(enterprise_mock::configured("hana", &server, "")));
}

// ---------------------------------------------------------------------------
// Elasticsearch (ES|QL) and OpenSearch (SQL) conformance (via loopback REST server)
// ---------------------------------------------------------------------------

struct SearchFixture {
    _server: FakeSearch,
    search: Search,
    engine: SearchEngine,
}

impl SearchFixture {
    fn start(engine: SearchEngine) -> Self {
        let server = FakeSearch::start();
        let creds = SearchCredentials {
            tls: Default::default(),
            engine,
            base_url: server.url.clone(),
            auth: SearchAuth::None,
            trust_server_certificate: false,
        };
        let search = Search::new("search-conf".into(), creds, &[]);
        SearchFixture {
            _server: server,
            search,
            engine,
        }
    }

    fn es(&self) -> bool {
        self.engine == SearchEngine::Elasticsearch
    }
}

impl ConformanceFixture for SearchFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.search
    }
    fn relation_parent(&self) -> Vec<String> {
        vec![]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        if self.es() {
            "ROW typed_sample"
        } else {
            "SELECT typed_sample"
        }
    }
    fn many_rows_query(&self) -> &'static str {
        if self.es() {
            "FROM many_rows"
        } else {
            "SELECT many_rows"
        }
    }
    fn exact_five_query(&self) -> &'static str {
        if self.es() {
            "FROM exact_five"
        } else {
            "SELECT exact_five"
        }
    }
    fn slow_query(&self) -> &'static str {
        if self.es() {
            "FROM slow_query"
        } else {
            "SELECT slow_query"
        }
    }
    fn enforces_engine_readonly(&self) -> bool {
        // Neither endpoint has a statement that changes data.
        true
    }
    fn health_query(&self) -> &'static str {
        if self.es() { "ROW ok = 1" } else { "SELECT 1" }
    }
    fn preview_prefix(&self) -> &'static str {
        if self.es() { "FROM " } else { "SELECT * FROM " }
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        if self.es() { &["\"we\\\"ird\""] } else { &["`we\"ird`"] }
    }
    fn has_binary_type(&self) -> bool {
        // ES|QL reports binary fields as `unsupported`, with no value.
        !self.es()
    }
}

#[test]
fn elasticsearch_passes_conformance() {
    run_conformance(&mut SearchFixture::start(SearchEngine::Elasticsearch));
}

#[test]
fn opensearch_passes_conformance() {
    run_conformance(&mut SearchFixture::start(SearchEngine::OpenSearch));
}

// ---------------------------------------------------------------------------
// Firebird conformance (via a loopback server speaking its wire protocol,
// SRP login and ChaCha wire encryption included) (DB-054)
// ---------------------------------------------------------------------------

struct FirebirdFixture {
    _server: firebird_mock::FakeFirebird,
    fb: gridpnt::backend::firebird::Firebird,
}

impl ConformanceFixture for FirebirdFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.fb
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // Read-only transactions, the server's statement type, and the
        // guard run again by the backend itself.
        true
    }
    fn people_columns(&self) -> &[&str] {
        &["ID"]
    }
    fn health_query(&self) -> &'static str {
        "SELECT 1 FROM RDB$DATABASE"
    }
}

#[test]
fn firebird_passes_conformance() {
    let server = firebird_mock::FakeFirebird::start();
    let cfg = gridpnt::config::Firebird {
        host: "127.0.0.1".into(),
        port: server.port,
        database: "/data/shop.fdb".into(),
        user: None,
        role: None,
        wire_crypt: true,
        pins: Vec::new(),
    };
    let fb = gridpnt::backend::firebird::Firebird::connect_with_password(
        "fb-conf".into(),
        &cfg,
        Some(firebird_mock::USER),
        Some(firebird_mock::PASSWORD),
    )
    .unwrap();
    run_conformance(&mut FirebirdFixture { _server: server, fb });
}

// ---------------------------------------------------------------------------
// Cassandra / ScyllaDB conformance (via loopback CQL native protocol server)
// ---------------------------------------------------------------------------

struct CassandraFixture {
    _server: cql_mock::FakeCql,
    cql: Cassandra,
}

impl ConformanceFixture for CassandraFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.cql
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["shop".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["shop".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["shop".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks every statement with the CQL guard itself.
        true
    }
}

#[test]
fn cassandra_passes_conformance() {
    let server = cql_mock::FakeCql::start();
    let cql = Cassandra::plain("cql-conf".into(), "127.0.0.1", server.port, None, None);
    run_conformance(&mut CassandraFixture { _server: server, cql });
}

// Redis and Valkey share one RESP implementation.
struct RedisFixture {
    _server: redis_mock::FakeRedis,
    redis: gridpnt::backend::redis::Redis,
}

impl ConformanceFixture for RedisFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("LRANGE wide 0 -1")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.redis
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["0".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["0".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["0".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "MGET name photo missing"
    }
    fn many_rows_query(&self) -> &'static str {
        "LRANGE many 0 -1"
    }
    fn exact_five_query(&self) -> &'static str {
        "LRANGE five 0 -1"
    }
    fn slow_query(&self) -> &'static str {
        "GET slow"
    }
    fn enforces_engine_readonly(&self) -> bool {
        false
    } // Only the user's ACL can enforce this on a primary.
    fn people_columns(&self) -> &[&str] {
        &[]
    }
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        assert_eq!(
            rows,
            [
                vec![Value::Integer(0), Value::Text("Ada".into())],
                vec![Value::Integer(1), Value::Blob(2)],
                vec![Value::Integer(2), Value::Null]
            ]
        );
    }
    fn health_query(&self) -> &'static str {
        "PING"
    }
    fn preview_prefix(&self) -> &'static str {
        "GET "
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &[r#""we\"ird""#]
    }
}

#[test]
fn redis_and_valkey_pass_conformance() {
    for flavor in [
        gridpnt::config::RedisFlavor::Redis,
        gridpnt::config::RedisFlavor::Valkey,
    ] {
        let server = redis_mock::FakeRedis::start();
        let mut cfg = server.settings();
        cfg.flavor = flavor;
        let redis = gridpnt::backend::redis::Redis::from_config("cache".into(), &cfg);
        run_conformance(&mut RedisFixture { _server: server, redis });
    }
}

// ---------------------------------------------------------------------------
// Neo4j conformance (via loopback Query API server)
// ---------------------------------------------------------------------------

struct Neo4jFixture {
    _server: neo4j_mock::FakeNeo4j,
    neo: Neo4j,
}

impl ConformanceFixture for Neo4jFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("RETURN wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.neo
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["Node labels".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["Node labels".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["Node labels".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "RETURN typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "RETURN many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "RETURN exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "RETURN slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // Every statement runs in a read transaction, and the backend checks
        // the Cypher guard itself.
        true
    }
    fn health_query(&self) -> &'static str {
        "RETURN 1 AS ok"
    }
    fn preview_prefix(&self) -> &'static str {
        "MATCH "
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["`we\"ird`"]
    }
}

#[test]
fn neo4j_passes_conformance() {
    let server = neo4j_mock::FakeNeo4j::start();
    let creds = Neo4jCredentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        database: "neo4j".into(),
        authorization: None,
        trust_server_certificate: false,
    };
    let neo = Neo4j::new("neo4j-conf".into(), creds, &[]);
    run_conformance(&mut Neo4jFixture { _server: server, neo });
}

struct MongoFixture {
    _server: mongodb_mock::FakeMongo,
    db: gridpnt::backend::mongodb::MongoDb,
}
impl ConformanceFixture for MongoFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("db.wide.find({})")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.db
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["shop".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["shop".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["shop".into(), "we\"ird".into()]
    }
    fn preview_prefix(&self) -> &'static str {
        r#"{"find":"#
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &[r#"we\"ird"#]
    }
    fn typed_query(&self) -> &'static str {
        "db.people.find({})"
    }
    fn many_rows_query(&self) -> &'static str {
        "db.many.find({})"
    }
    fn exact_five_query(&self) -> &'static str {
        "db.exact.find({})"
    }
    fn slow_query(&self) -> &'static str {
        "db.slow.find({})"
    }
    fn health_query(&self) -> &'static str {
        "db.health.find({})"
    }
    fn enforces_engine_readonly(&self) -> bool {
        false
    } // MongoDB enforces privileges through roles.
}

#[test]
fn mongodb_passes_conformance() {
    let server = mongodb_mock::FakeMongo::start();
    let db = server.backend();
    run_conformance(&mut MongoFixture { _server: server, db });
}

// ---------------------------------------------------------------------------
// Amazon DynamoDB conformance (via loopback JSON API server)
// ---------------------------------------------------------------------------

struct DynamoFixture {
    _server: dynamodb_mock::FakeDynamo,
    ddb: gridpnt::backend::dynamodb::DynamoDb,
}

impl ConformanceFixture for DynamoFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.ddb
    }
    fn relation_parent(&self) -> Vec<String> {
        vec![]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT * FROM \"typed_sample\""
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT * FROM \"many_rows\""
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT * FROM \"exact_five\""
    }
    fn slow_query(&self) -> &'static str {
        "SELECT * FROM \"slow_query\""
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the PartiQL guard itself; IAM is the server side.
        true
    }
    fn health_query(&self) -> &'static str {
        "SELECT * FROM \"health\""
    }
}

#[test]
fn dynamodb_passes_conformance() {
    use gridpnt::backend::cloud_auth::AwsCredentials;
    use gridpnt::backend::dynamodb::{Credentials, DynamoDb};

    let server = dynamodb_mock::FakeDynamo::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        region: "us-east-1".into(),
        aws: AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "secret".into(),
            session_token: None,
        },
        trust_server_certificate: false,
    };
    let ddb = DynamoDb::new("ddb-conf".into(), creds, &[]);
    run_conformance(&mut DynamoFixture { _server: server, ddb });
}

// ---------------------------------------------------------------------------
// Cloudflare D1 conformance (via loopback Cloudflare API server)
// ---------------------------------------------------------------------------

struct D1Fixture {
    _server: d1_mock::FakeD1,
    d1: gridpnt::backend::d1::D1,
}

impl ConformanceFixture for D1Fixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.d1
    }
    fn relation_parent(&self) -> Vec<String> {
        vec![]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the SQL guard itself; a D1 Read token is the server side.
        true
    }
}

#[test]
fn d1_passes_conformance() {
    use gridpnt::backend::d1::{Credentials, D1};

    let server = d1_mock::FakeD1::start();
    let creds = Credentials {
        tls: Default::default(),
        database_url: server.database_url(),
        authorization: Some(format!("Bearer {}", d1_mock::TOKEN)),
        trust_server_certificate: false,
    };
    let d1 = D1::new("d1-conf".into(), creds, &[]);
    run_conformance(&mut D1Fixture { _server: server, d1 });
}

// ---------------------------------------------------------------------------
// Kusto conformance (via loopback query and management endpoints, DB-024)
// ---------------------------------------------------------------------------

struct KustoFixture {
    _server: kusto_mock::FakeKusto,
    kusto: gridpnt::backend::kusto::Kusto,
}

impl ConformanceFixture for KustoFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.kusto
    }
    fn relation_parent(&self) -> Vec<String> {
        vec![kusto_mock::DATABASE.into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec![kusto_mock::DATABASE.into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec![kusto_mock::DATABASE.into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "people | project id, name, score, photo, nothing | where id == 1"
    }
    fn many_rows_query(&self) -> &'static str {
        "range x from 1 to 20 step 1"
    }
    fn exact_five_query(&self) -> &'static str {
        "range x from 1 to 5 step 1"
    }
    fn slow_query(&self) -> &'static str {
        "slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // Every request asks the server to run read-only, and the backend
        // checks the KQL guard itself.
        true
    }
    fn health_query(&self) -> &'static str {
        "print ok = 1"
    }
    fn preview_prefix(&self) -> &'static str {
        "['"
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["['we\"ird']"]
    }
    fn has_binary_type(&self) -> bool {
        false
    }
}

#[test]
fn kusto_passes_conformance() {
    let server = kusto_mock::FakeKusto::start();
    let kusto = server.backend();
    run_conformance(&mut KustoFixture { _server: server, kusto });
}

// ---------------------------------------------------------------------------
// Azure Monitor Logs conformance (via a loopback Logs query API) (DB-043)
// ---------------------------------------------------------------------------

struct AzureMonitorFixture {
    _server: azuremonitor_mock::FakeMonitor,
    logs: gridpnt::backend::azuremonitor::AzureMonitor,
}

impl ConformanceFixture for AzureMonitorFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("wide")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.logs
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "people | project id, name, score, photo, nothing | where id == 1"
    }
    fn many_rows_query(&self) -> &'static str {
        "range x from 1 to 20 step 1"
    }
    fn exact_five_query(&self) -> &'static str {
        "range x from 1 to 5 step 1"
    }
    fn slow_query(&self) -> &'static str {
        "slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The Logs API only runs queries, and the backend checks the KQL guard.
        true
    }
    fn health_query(&self) -> &'static str {
        "print ok = 1"
    }
    fn preview_prefix(&self) -> &'static str {
        "['"
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["['we\"ird']"]
    }
    fn has_binary_type(&self) -> bool {
        false
    }
}

#[test]
fn azure_monitor_passes_conformance() {
    let server = azuremonitor_mock::FakeMonitor::start();
    let logs = server.backend();
    run_conformance(&mut AzureMonitorFixture { _server: server, logs });
}

// ---------------------------------------------------------------------------
// Azure Cosmos DB conformance (via a loopback server that checks signatures)
// ---------------------------------------------------------------------------

struct CosmosFixture {
    _server: cosmos_mock::FakeCosmos,
    cosmos: gridpnt::backend::cosmos::Cosmos,
}

impl ConformanceFixture for CosmosFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.cosmos
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["shop".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["shop".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["shop".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "-- container: shop/people\nSELECT c.n, c.name, c.score, c.photo, c.nothing FROM c"
    }
    fn many_rows_query(&self) -> &'static str {
        "-- container: shop/many\nSELECT * FROM c"
    }
    fn exact_five_query(&self) -> &'static str {
        "-- container: shop/exact\nSELECT * FROM c"
    }
    fn slow_query(&self) -> &'static str {
        "-- container: shop/slow\nSELECT * FROM c"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The query API has no statement that writes, and the backend checks
        // the guard itself.
        true
    }
    fn health_query(&self) -> &'static str {
        "-- container: shop/people\nSELECT VALUE 1"
    }
    fn preview_prefix(&self) -> &'static str {
        "-- container: "
    }
    fn has_binary_type(&self) -> bool {
        false
    }
}

#[test]
fn cosmos_passes_conformance() {
    let server = cosmos_mock::FakeCosmos::start();
    let cosmos = server.backend(None, None, &[]);
    run_conformance(&mut CosmosFixture {
        _server: server,
        cosmos,
    });
}

// ---------------------------------------------------------------------------
// Google Cloud Spanner and Firestore conformance (via loopback REST server)
// ---------------------------------------------------------------------------

struct SpannerFixture {
    _server: gcp_mock::FakeGcp,
    spanner: gridpnt::backend::spanner::Spanner,
}

impl ConformanceFixture for SpannerFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.spanner
    }
    fn relation_parent(&self) -> Vec<String> {
        vec![]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        // Spanner names hold only letters, digits and `_`; a reserved word
        // is the name that needs quoting.
        vec!["Select".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // Single-use read-only transactions, and the backend's own guard check.
        true
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["`Select`"]
    }
}

#[test]
fn spanner_passes_conformance() {
    use gridpnt::backend::spanner::{Access, Auth, Database, Spanner};

    let server = gcp_mock::FakeGcp::start();
    let access = Access {
        tls: Default::default(),
        base_url: server.url.clone(),
        auth: Auth::Emulator(None),
        trust_server_certificate: false,
    };
    let database = Database {
        project: "p".into(),
        instance: "i".into(),
        database: "d".into(),
    };
    let spanner = Spanner::new("spanner-conf".into(), access, database, &[]).unwrap();
    run_conformance(&mut SpannerFixture {
        _server: server,
        spanner,
    });
}

struct FirestoreFixture {
    _server: gcp_mock::FakeGcp,
    firestore: gridpnt::backend::firestore::Firestore,
}

impl ConformanceFixture for FirestoreFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.firestore
    }
    fn relation_parent(&self) -> Vec<String> {
        vec![]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        r#"{"collection": "typed"}"#
    }
    fn many_rows_query(&self) -> &'static str {
        r#"{"collection": "many"}"#
    }
    fn exact_five_query(&self) -> &'static str {
        r#"{"collection": "exact"}"#
    }
    fn slow_query(&self) -> &'static str {
        r#"{"collection": "slow"}"#
    }
    fn enforces_engine_readonly(&self) -> bool {
        // runQuery cannot write, and the backend checks the Firestore guard.
        true
    }
    fn health_query(&self) -> &'static str {
        r#"{"collection": "people", "limit": 1}"#
    }
    fn preview_prefix(&self) -> &'static str {
        "{\"collection\": "
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["\"we\\\"ird\""]
    }
    /// Every document row starts with its id; the typed values follow.
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], Value::Text("1".into()));
        assert_eq!(
            rows[0][1..],
            [
                Value::Integer(1),
                Value::Text("Ada".into()),
                Value::Real(9.5),
                Value::Blob(2),
                Value::Null
            ]
        );
    }
}

#[test]
fn firestore_passes_conformance() {
    use gridpnt::backend::firestore::{Access, Auth, Firestore};

    let server = gcp_mock::FakeGcp::start();
    let access = Access {
        tls: Default::default(),
        base_url: server.url.clone(),
        auth: Auth::Emulator(Some("Bearer owner")),
        trust_server_certificate: false,
    };
    let firestore = Firestore::new("firestore-conf".into(), access, "p", "(default)", &[]).unwrap();
    run_conformance(&mut FirestoreFixture {
        _server: server,
        firestore,
    });
}

// ---------------------------------------------------------------------------
// Apache Druid conformance (via loopback SQL API, DB-027)
// ---------------------------------------------------------------------------

struct DruidFixture {
    _server: druid_mock::FakeDruid,
    druid: gridpnt::backend::druid::Druid,
}

impl ConformanceFixture for DruidFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.druid
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["druid".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["druid".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["druid".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the SQL guard itself; Druid's SQL API only reads.
        true
    }
    fn has_binary_type(&self) -> bool {
        false
    }
}

#[test]
fn druid_passes_conformance() {
    use gridpnt::backend::druid::{Credentials, Druid};

    let server = druid_mock::FakeDruid::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(druid_mock::AUTH.into()),
        trust_server_certificate: false,
    };
    let druid = Druid::new("druid-conf".into(), creds, &[]);
    run_conformance(&mut DruidFixture { _server: server, druid });
}

// ---------------------------------------------------------------------------
// Apache Pinot conformance (via loopback Broker and Controller, DB-027)
// ---------------------------------------------------------------------------

struct PinotFixture {
    _server: pinot_mock::FakePinot,
    pinot: gridpnt::backend::pinot::Pinot,
}

impl ConformanceFixture for PinotFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.pinot
    }
    fn relation_parent(&self) -> Vec<String> {
        vec![]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the SQL guard itself; a Broker only reads.
        true
    }
}

#[test]
fn pinot_passes_conformance() {
    use gridpnt::backend::pinot::{Credentials, Pinot};

    let server = pinot_mock::FakePinot::start();
    let creds = Credentials {
        tls: Default::default(),
        broker_url: server.url(),
        controller_url: Some(server.url()),
        authorization: Some(pinot_mock::AUTH.into()),
        multistage: false,
        trust_server_certificate: false,
    };
    let pinot = Pinot::new("pinot-conf".into(), creds, &[]);
    run_conformance(&mut PinotFixture { _server: server, pinot });
}

// ---------------------------------------------------------------------------
// Dremio conformance (via loopback REST API, DB-028)
// ---------------------------------------------------------------------------

struct DremioFixture {
    _server: dremio_mock::FakeDremio,
    dremio: gridpnt::backend::dremio::Dremio,
}

impl ConformanceFixture for DremioFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.dremio
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["lake".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["lake".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["lake".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the SQL guard itself; a SELECT-only user is the server side.
        true
    }
}

#[test]
fn dremio_passes_conformance() {
    use gridpnt::backend::dremio::{Credentials, Dremio};

    let server = dremio_mock::FakeDremio::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        project_id: None,
        token: Some(dremio_mock::PAT.into()),
        login: None,
        trust_server_certificate: false,
    };
    let dremio = Dremio::new("dremio-conf".into(), creds, &[]);
    run_conformance(&mut DremioFixture {
        _server: server,
        dremio,
    });
}

// ---------------------------------------------------------------------------
// Teradata conformance (via loopback Query Service, DB-030)
// ---------------------------------------------------------------------------

struct TeradataFixture {
    _server: teradata_mock::FakeTeradata,
    td: gridpnt::backend::enterprise::EnterpriseBackend,
}

impl ConformanceFixture for TeradataFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.td
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["sales".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["sales".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["sales".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the SQL guard itself; a SELECT-only user is the server side.
        true
    }
}

#[test]
fn teradata_passes_conformance() {
    let server = teradata_mock::FakeTeradata::start();
    let td = gridpnt::backend::teradata::QueryService::new(&server.url(), teradata_mock::SYSTEM, teradata_mock::AUTH)
        .into_backend("td-conf".into(), vec![], false);
    run_conformance(&mut TeradataFixture { _server: server, td });
}

// ---------------------------------------------------------------------------
// Hive conformance (via loopback HiveServer2, SASL binary transport, DB-029)
// ---------------------------------------------------------------------------

struct HiveFixture {
    _server: hive_mock::FakeHive,
    hive: gridpnt::backend::hive::Hive,
}

impl ConformanceFixture for HiveFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.hive
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["sales".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["sales".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["sales".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the SQL guard itself; SELECT-only grants are the server side.
        true
    }
}

#[test]
fn hive_passes_conformance() {
    let server = hive_mock::FakeHive::start(hive_mock::Mode::Sasl);
    let hive = gridpnt::backend::hive::Hive::new("hive-conf".into(), server.endpoint(hive_mock::PASSWORD), None, &[]);
    run_conformance(&mut HiveFixture { _server: server, hive });
}

// ---------------------------------------------------------------------------
// Prometheus conformance (via loopback Prometheus HTTP API, DB-033). PromQL
// has no SQL shapes, so previews, typed rows and the health query differ.
// ---------------------------------------------------------------------------

struct PrometheusFixture {
    _server: prometheus_mock::FakePrometheus,
    prom: gridpnt::backend::prometheus::Prometheus,
}

impl ConformanceFixture for PrometheusFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.prom
    }
    fn relation_parent(&self) -> Vec<String> {
        vec![]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks PromQL itself, and PromQL cannot write.
        true
    }
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], Value::Text("typed_sample".into()));
        assert_eq!(rows[0][1], Value::Text("api".into()));
        assert_eq!(rows[0][3], Value::Real(9.5));
        assert_eq!(rows[1][3], Value::Text("NaN".into()));
    }
    fn health_query(&self) -> &'static str {
        "up"
    }
    fn preview_prefix(&self) -> &'static str {
        "{__name__="
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["we\\\"ird"]
    }
}

#[test]
fn prometheus_passes_conformance() {
    use gridpnt::backend::prometheus::{Credentials, Prometheus};

    let server = prometheus_mock::FakePrometheus::start();
    let creds = Credentials {
        tls: Default::default(),
        engine: "Prometheus",
        base_url: server.url(),
        authorization: Some(prometheus_mock::TOKEN.into()),
        managed: None,
        tenant: None,
        trust_server_certificate: false,
        series_limit: true,
    };
    let prom = Prometheus::new("prom-conf".into(), creds, &[]);
    run_conformance(&mut PrometheusFixture { _server: server, prom });
}

// ---------------------------------------------------------------------------
// Loki conformance (via loopback Loki HTTP API, DB-044). A relation is a
// stream selector under a label, so previews, typed rows and the health query
// are LogQL.
// ---------------------------------------------------------------------------

struct LokiFixture {
    _server: loki_mock::FakeLoki,
    loki: gridpnt::backend::loki::Loki,
}

impl ConformanceFixture for LokiFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.loki
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["job".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["job".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["job".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "{job=\"typed\"}"
    }
    fn many_rows_query(&self) -> &'static str {
        "{job=\"many\"}"
    }
    fn exact_five_query(&self) -> &'static str {
        "{job=\"five\"}"
    }
    fn slow_query(&self) -> &'static str {
        "{job=\"slow\"}"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks LogQL itself, and LogQL cannot write.
        true
    }
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        // timestamp, job, level, line; newest first.
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], Value::Text("2023-11-14T22:13:20.000000000Z".into()));
        assert_eq!(rows[0][2], Value::Text("warn".into()));
        assert_eq!(rows[0][3], Value::Text("world".into()));
        assert_eq!(rows[1][3], Value::Text("hello".into()));
    }
    fn health_query(&self) -> &'static str {
        "{job=\"people\"}"
    }
    fn preview_prefix(&self) -> &'static str {
        "{job="
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["we\\\"ird"]
    }
}

#[test]
fn loki_passes_conformance() {
    use gridpnt::backend::loki::{Credentials, Loki};

    let server = loki_mock::FakeLoki::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(loki_mock::TOKEN.into()),
        tenant: None,
        trust_server_certificate: false,
    };
    let loki = Loki::new("loki-conf".into(), creds, &[]);
    run_conformance(&mut LokiFixture { _server: server, loki });
}

// ---------------------------------------------------------------------------
// VictoriaLogs conformance (via loopback VictoriaLogs HTTP API, DB-044). A
// relation is a stream filter under a stream field.
// ---------------------------------------------------------------------------

struct VictoriaLogsFixture {
    _server: victorialogs_mock::FakeVictoriaLogs,
    vl: gridpnt::backend::victorialogs::VictoriaLogs,
}

impl ConformanceFixture for VictoriaLogsFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.vl
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["job".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["job".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["job".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "_stream:{job=\"typed\"}"
    }
    fn many_rows_query(&self) -> &'static str {
        "_stream:{job=\"many\"}"
    }
    fn exact_five_query(&self) -> &'static str {
        "_stream:{job=\"five\"}"
    }
    fn slow_query(&self) -> &'static str {
        "_stream:{job=\"slow\"}"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks LogsQL itself, and LogsQL cannot write.
        true
    }
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        // _time, _stream, job, level, _msg; newest first.
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], Value::Text("2023-11-14T22:13:20.123456789Z".into()));
        assert_eq!(rows[0][3], Value::Text("warn".into()));
        assert_eq!(rows[0][4], Value::Text("world".into()));
        assert_eq!(rows[1][4], Value::Text("hello".into()));
    }
    fn health_query(&self) -> &'static str {
        "_stream:{job=\"people\"}"
    }
    fn preview_prefix(&self) -> &'static str {
        "_stream:{job="
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["we\\\"ird"]
    }
}

#[test]
fn victorialogs_passes_conformance() {
    use gridpnt::backend::victorialogs::{Credentials, VictoriaLogs};

    let server = victorialogs_mock::FakeVictoriaLogs::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(victorialogs_mock::TOKEN.into()),
        tenant: None,
        trust_server_certificate: false,
    };
    let vl = VictoriaLogs::new("vl-conf".into(), creds, &[]);
    run_conformance(&mut VictoriaLogsFixture { _server: server, vl });
}

// ---------------------------------------------------------------------------
// CloudWatch Logs Insights conformance (via loopback CloudWatch Logs API,
// DB-045). Every query is refused once with the cost warning, so the backend
// under test is wrapped in a person who always runs the query again.
// ---------------------------------------------------------------------------

struct Confirming(gridpnt::backend::cloudwatchlogs::CloudWatchLogs);

impl Backend for Confirming {
    fn label(&self) -> String {
        self.0.label()
    }
    fn children(&mut self, path: &[String]) -> gridpnt::backend::Result<Vec<gridpnt::backend::CatalogNode>> {
        self.0.children(path)
    }
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        self.0.relation_sql(path)
    }
    fn preview_sql(&self, path: &[String]) -> Option<String> {
        self.0.preview_sql(path)
    }
    fn query(&mut self, text: &str, limits: &Limits) -> gridpnt::backend::Result<gridpnt::backend::ResultSet> {
        match self.0.query(text, limits) {
            Err(warning) if warning == gridpnt::backend::cloudwatchlogs::COST_WARNING => self.0.query(text, limits),
            other => other,
        }
    }
    fn query_language(&self) -> gridpnt::backend::QueryLanguage {
        self.0.query_language()
    }
    fn canceller(&self) -> gridpnt::backend::Cancel {
        self.0.canceller()
    }
}

struct CloudWatchFixture {
    _server: cloudwatchlogs_mock::FakeCloudWatch,
    cw: Confirming,
}

impl ConformanceFixture for CloudWatchFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.cw
    }
    fn relation_parent(&self) -> Vec<String> {
        vec![]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        // Log group names hold no quotes; `/ . #` are their odd characters.
        vec!["/aws/lambda/we.ird#1".into()]
    }
    fn typed_query(&self) -> &'static str {
        "-- log groups: people\nfields @timestamp, level, @message"
    }
    fn many_rows_query(&self) -> &'static str {
        "-- log groups: people\nfields @message | filter @message like /many/"
    }
    fn exact_five_query(&self) -> &'static str {
        "-- log groups: people\nfields @message | filter @message like /five/"
    }
    fn slow_query(&self) -> &'static str {
        "-- log groups: people\nfields @message | filter @message like /slow/"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the Logs Insights language itself, which cannot write.
        true
    }
    fn people_columns(&self) -> &[&str] {
        &["level"]
    }
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        // @timestamp, level, @message; as Logs Insights sorted them.
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], Value::Text("2023-11-14T22:13:20.000Z".into()));
        assert_eq!(rows[0][1], Value::Text("warn".into()));
        assert_eq!(rows[0][2], Value::Text("world".into()));
        assert_eq!(rows[1][2], Value::Text("hello".into()));
    }
    fn health_query(&self) -> &'static str {
        "-- log groups: people\nfields @message"
    }
    fn preview_prefix(&self) -> &'static str {
        "-- log groups: "
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["/aws/lambda/we.ird#1"]
    }
}

#[test]
fn cloudwatch_logs_passes_conformance() {
    use gridpnt::backend::cloudwatchlogs::{CloudWatchLogs, Credentials};

    let server = cloudwatchlogs_mock::FakeCloudWatch::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        region: "us-east-1".into(),
        aws: AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "not-a-real-secret".into(),
            session_token: None,
        },
        trust_server_certificate: false,
    };
    let cw = Confirming(CloudWatchLogs::new("cw-conf".into(), creds, &[], &[]));
    run_conformance(&mut CloudWatchFixture { _server: server, cw });
}

// ---------------------------------------------------------------------------
// Splunk conformance (via loopback Splunk REST API, DB-046). A relation is a
// source type in an index, so previews, typed rows and the health query are
// SPL searches.
// ---------------------------------------------------------------------------

struct SplunkFixture {
    _server: splunk_mock::FakeSplunk,
    splunk: gridpnt::backend::splunk::Splunk,
}

impl ConformanceFixture for SplunkFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.splunk
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["main".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["main".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["main".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "index=main typed"
    }
    fn many_rows_query(&self) -> &'static str {
        "index=main many"
    }
    fn exact_five_query(&self) -> &'static str {
        "index=main five"
    }
    fn slow_query(&self) -> &'static str {
        "index=main slow"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks SPL itself before any job starts.
        true
    }
    fn people_columns(&self) -> &[&str] {
        &["_time", "host", "_raw"]
    }
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        // _time, host, index, source, sourcetype, level, _raw; newest first.
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], Value::Text("2023-11-14T22:13:20.000Z".into()));
        assert_eq!(rows[0][5], Value::Text("warn".into()));
        assert_eq!(rows[0][6], Value::Text("world".into()));
        assert_eq!(rows[1][6], Value::Text("hello".into()));
    }
    fn health_query(&self) -> &'static str {
        "index=main people"
    }
    fn preview_prefix(&self) -> &'static str {
        "search index="
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["we\\\"ird"]
    }
}

#[test]
fn splunk_passes_conformance() {
    use gridpnt::backend::splunk::{Credentials, Splunk};

    let server = splunk_mock::FakeSplunk::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: splunk_mock::TOKEN.into(),
        trust_server_certificate: false,
    };
    let splunk = Splunk::new("splunk-conf".into(), creds, &[]);
    run_conformance(&mut SplunkFixture {
        _server: server,
        splunk,
    });
}

// ---------------------------------------------------------------------------
// QuestDB conformance (via loopback HTTP API, DB-032)
// ---------------------------------------------------------------------------

struct QuestDbFixture {
    _server: questdb_mock::FakeQuestDb,
    q: gridpnt::backend::questdb::QuestDb,
}

impl ConformanceFixture for QuestDbFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT wide_rows")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.q
    }
    fn relation_parent(&self) -> Vec<String> {
        vec![]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the SQL guard itself; a read-only server is the server side.
        true
    }
    fn has_binary_type(&self) -> bool {
        false
    }
}

#[test]
fn questdb_passes_conformance() {
    use gridpnt::backend::questdb::{Credentials, QuestDb};

    let server = questdb_mock::FakeQuestDb::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(questdb_mock::AUTH.into()),
        trust_server_certificate: false,
    };
    let q = QuestDb::new("questdb-conf".into(), creds, &[]);
    run_conformance(&mut QuestDbFixture { _server: server, q });
}

// ---------------------------------------------------------------------------
// InfluxDB conformance (InfluxQL, via loopback /query, DB-031)
// ---------------------------------------------------------------------------

struct InfluxFixture {
    _server: influxdb_mock::FakeInflux,
    influx: gridpnt::backend::influxdb::InfluxDb,
}

impl ConformanceFixture for InfluxFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.influx
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["telegraf".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["telegraf".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["telegraf".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT typed_sample"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT many_rows"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT exact_five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT slow_query"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks InfluxQL itself; a read-only user is the server side.
        true
    }
    fn has_binary_type(&self) -> bool {
        false
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["we\\\"ird"]
    }
}

#[test]
fn influxdb_passes_conformance() {
    use gridpnt::backend::influxdb::{Credentials, InfluxDb};

    let server = influxdb_mock::FakeInflux::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(influxdb_mock::AUTH.into()),
        trust_server_certificate: false,
    };
    let influx = InfluxDb::new("influx-conf".into(), creds, false, Some("telegraf".into()), &[]);
    run_conformance(&mut InfluxFixture {
        _server: server,
        influx,
    });
}

// ---------------------------------------------------------------------------
// SurrealDB, ArangoDB and CouchDB conformance (via loopback HTTP APIs, DB-035)
// ---------------------------------------------------------------------------

/// The queries one document store answers, in its own language.
struct DocQueries {
    /// Where `people` is: the path above it.
    parent: &'static [&'static str],
    typed: &'static str,
    many: &'static str,
    exact_five: &'static str,
    slow: &'static str,
    health: &'static str,
    preview_prefix: &'static str,
    awkward: &'static [&'static str],
    quoted_awkward: &'static [&'static str],
    people_columns: &'static [&'static str],
}

/// A backend whose rows are JSON documents: the document stores and Couchbase.
struct DocStoreFixture {
    _server: Box<dyn std::any::Any>,
    docs: Box<dyn Backend>,
    queries: DocQueries,
    /// CouchDB's `_find` cannot write, and Couchbase requests are read-only;
    /// the others rely on the user's rights.
    read_only_api: bool,
}

impl ConformanceFixture for DocStoreFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        self.docs.as_mut()
    }
    fn relation_parent(&self) -> Vec<String> {
        self.queries.parent.iter().map(|p| p.to_string()).collect()
    }
    fn people_path(&self) -> Vec<String> {
        let mut path = self.relation_parent();
        path.push("people".into());
        path
    }
    fn awkward_path(&self) -> Vec<String> {
        self.queries.awkward.iter().map(|p| p.to_string()).collect()
    }
    fn typed_query(&self) -> &'static str {
        self.queries.typed
    }
    fn many_rows_query(&self) -> &'static str {
        self.queries.many
    }
    fn exact_five_query(&self) -> &'static str {
        self.queries.exact_five
    }
    fn slow_query(&self) -> &'static str {
        self.queries.slow
    }
    fn enforces_engine_readonly(&self) -> bool {
        self.read_only_api
    }
    fn people_columns(&self) -> &[&str] {
        self.queries.people_columns
    }
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        // {"flag": true, "name": "Ada", "nested": {"a": [1, 2]}, "nothing": null, "score": 9.5}
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        for expected in [
            Value::Text("true".into()),
            Value::Text("Ada".into()),
            Value::Text("{\"a\":[1,2]}".into()),
            Value::Null,
        ] {
            assert!(row.contains(&expected), "{expected:?} in {row:?}");
        }
        // Columns are in name order after the identity keys, so `score` is last.
        assert_eq!(row.last(), Some(&Value::Real(9.5)));
    }
    fn health_query(&self) -> &'static str {
        self.queries.health
    }
    fn preview_prefix(&self) -> &'static str {
        self.queries.preview_prefix
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        self.queries.quoted_awkward
    }
    fn has_binary_type(&self) -> bool {
        false
    }
}

fn document_store(
    store: gridpnt::config::DocumentStore,
    url: String,
    auth: &str,
) -> gridpnt::backend::docstore::DocStore {
    use gridpnt::backend::docstore::{Credentials, DocStore};
    use gridpnt::config::{DocumentStore, SurrealAuthLevel};
    let creds = Credentials {
        tls: Default::default(),
        store,
        base_url: url,
        namespace: (store == DocumentStore::SurrealDb).then(|| "test".into()),
        database: match store {
            DocumentStore::SurrealDb => Some("test".into()),
            DocumentStore::ArangoDb => Some("_system".into()),
            DocumentStore::CouchDb => None,
        },
        auth_level: SurrealAuthLevel::Root,
        authorization: Some(auth.into()),
        trust_server_certificate: false,
    };
    DocStore::new("docs-conf".into(), creds, &[])
}

#[test]
fn surrealdb_passes_conformance() {
    let server = surrealdb_mock::FakeSurreal::start();
    let docs = document_store(
        gridpnt::config::DocumentStore::SurrealDb,
        server.url(),
        surrealdb_mock::AUTH,
    );
    run_conformance(&mut DocStoreFixture {
        _server: Box::new(server),
        docs: Box::new(docs),
        queries: DocQueries {
            parent: &[],
            typed: "SELECT * FROM typed_sample",
            many: "SELECT * FROM numbers",
            exact_five: "SELECT * FROM numbers LIMIT 5",
            slow: "SELECT * FROM slow",
            health: "INFO FOR DB",
            preview_prefix: "SELECT * FROM ",
            awkward: &["we\"ird"],
            quoted_awkward: &["`we\"ird`"],
            people_columns: &["id", "name"],
        },
        read_only_api: false,
    });
}

#[test]
fn arangodb_passes_conformance() {
    let server = arangodb_mock::FakeArango::start();
    let docs = document_store(
        gridpnt::config::DocumentStore::ArangoDb,
        server.url(),
        arangodb_mock::AUTH,
    );
    run_conformance(&mut DocStoreFixture {
        _server: Box::new(server),
        docs: Box::new(docs),
        queries: DocQueries {
            parent: &[],
            typed: "FOR t IN typed RETURN t",
            many: "FOR n IN numbers RETURN n",
            exact_five: "FOR n IN numbers LIMIT 5 RETURN n",
            slow: "FOR s IN slow RETURN s",
            health: "RETURN 1",
            preview_prefix: "FOR d IN ",
            awkward: &["we\"ird"],
            quoted_awkward: &["`we\"ird`"],
            people_columns: &["_key", "name"],
        },
        read_only_api: false,
    });
}

#[test]
fn couchdb_passes_conformance() {
    let server = couchdb_mock::FakeCouch::start();
    let docs = document_store(
        gridpnt::config::DocumentStore::CouchDb,
        server.url(),
        couchdb_mock::AUTH,
    );
    run_conformance(&mut DocStoreFixture {
        _server: Box::new(server),
        docs: Box::new(docs),
        queries: DocQueries {
            parent: &[],
            typed: r#"{"database": "typed", "selector": {}}"#,
            many: r#"{"database": "numbers", "selector": {}}"#,
            exact_five: r#"{"database": "numbers", "selector": {}, "limit": 5}"#,
            slow: r#"{"database": "slow", "selector": {}}"#,
            health: r#"{"database": "people", "selector": {}, "limit": 1}"#,
            preview_prefix: "{\"database\": ",
            awkward: &["we(ird)"],
            quoted_awkward: &["\"we(ird)\""],
            people_columns: &["_id", "name"],
        },
        read_only_api: true,
    });
}

#[test]
fn couchbase_passes_conformance() {
    use gridpnt::backend::couchbase::{Couchbase, Credentials};
    let server = couchbase_mock::FakeCouchbase::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(couchbase_mock::AUTH.into()),
        query_context: None,
        trust_server_certificate: false,
    };
    let docs = Couchbase::new("cb-conf".into(), creds, &[]);
    run_conformance(&mut DocStoreFixture {
        _server: Box::new(server),
        docs: Box::new(docs),
        queries: DocQueries {
            parent: &["people", "shop"],
            typed: "SELECT t.* FROM typed AS t",
            many: "SELECT * FROM numbers",
            exact_five: "SELECT * FROM numbers LIMIT 5",
            slow: "SELECT * FROM slow",
            health: "SELECT RAW 1",
            preview_prefix: "SELECT * FROM ",
            awkward: &["travel-sample", "inventory", "air-line"],
            quoted_awkward: &["`travel-sample`.`inventory`.`air-line`"],
            people_columns: &["age", "name"],
        },
        read_only_api: true,
    });
}

#[test]
fn neptune_passes_conformance() {
    use gridpnt::backend::neptune::{Credentials, Neptune};
    let server = neptune_mock::FakeNeptune::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        aws: None,
        trust_server_certificate: false,
    };
    let docs = Neptune::new("neptune-conf".into(), creds, &[]);
    run_conformance(&mut DocStoreFixture {
        _server: Box::new(server),
        docs: Box::new(docs),
        queries: DocQueries {
            parent: &["Node labels"],
            typed: "MATCH (t:typed) RETURN t.flag AS flag, t.name AS name, t.nested AS nested, t.nothing AS nothing, t.score AS score",
            many: "MATCH (n:numbers) RETURN n.n AS n",
            exact_five: "MATCH (n:numbers) RETURN n.n AS n LIMIT 5",
            slow: "MATCH (s:slow) RETURN s",
            health: "RETURN 1 AS one",
            preview_prefix: "MATCH (n:",
            awkward: &["Node labels", "we`ird"],
            quoted_awkward: &["we``ird"],
            people_columns: &["name"],
        },
        // An IAM policy or a reader endpoint is Neptune's read-only layer.
        read_only_api: false,
    });
}

#[test]
fn vector_stores_pass_conformance() {
    use gridpnt::backend::vector::{Credentials, VectorStore};
    use gridpnt::config::VectorEngine;
    let server = vector_mock::FakeVector::start();
    let creds = Credentials {
        tls: Default::default(),
        engine: VectorEngine::Qdrant,
        base_url: server.url(),
        key: Some(vector_mock::KEY.into()),
        database: None,
        tenant: None,
        collection: None,
        trust_server_certificate: false,
    };
    let docs = VectorStore::new("vector-conf".into(), creds, &[]);
    run_conformance(&mut DocStoreFixture {
        _server: Box::new(server),
        docs: Box::new(docs),
        queries: DocQueries {
            parent: &[],
            typed: r#"{"collection": "typed"}"#,
            many: r#"{"collection": "numbers"}"#,
            exact_five: r#"{"collection": "numbers", "limit": 5}"#,
            slow: r#"{"collection": "slow"}"#,
            health: r#"{"collection": "people", "limit": 1}"#,
            preview_prefix: "{\"collection\": ",
            awkward: &["we\"ird"],
            quoted_awkward: &["\"we\\\"ird\""],
            people_columns: &["id", "name"],
        },
        // Only read endpoints are ever called.
        read_only_api: true,
    });
}

// ---------------------------------------------------------------------------
// Apache Solr conformance (DB-047): SQL for the typed and capped queries, a
// JSON request for the slow one and the health check.
// ---------------------------------------------------------------------------

struct SolrFixture {
    _server: solr_mock::FakeSolr,
    solr: gridpnt::backend::solr::Solr,
}

impl ConformanceFixture for SolrFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT w FROM wide")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.solr
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT id, name, score, photo, nothing FROM people WHERE id = 1"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT n FROM numbers"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT n FROM numbers LIMIT 5"
    }
    fn slow_query(&self) -> &'static str {
        r#"{"collection": "slow"}"#
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks every query itself, and neither Solr's search
        // handler nor its SQL handler writes.
        true
    }
    fn has_binary_type(&self) -> bool {
        false
    }
    fn health_query(&self) -> &'static str {
        r#"{"collection": "people", "limit": 1}"#
    }
    fn preview_prefix(&self) -> &'static str {
        r#"{"collection": "#
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["we\\\"ird"]
    }
}

#[test]
fn solr_passes_conformance() {
    use gridpnt::backend::solr::{Credentials, Solr};

    let server = solr_mock::FakeSolr::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(solr_mock::TOKEN.into()),
        trust_server_certificate: false,
    };
    let solr = Solr::new("solr-test".into(), creds, Some("people".into()), &[]);
    run_conformance(&mut SolrFixture { _server: server, solr });
}

// ---------------------------------------------------------------------------
// Small REST stores (DB-052): etcd, Azure Table Storage, TDengine, rqlite and
// Meilisearch, each against its loopback mock.
// ---------------------------------------------------------------------------

/// etcd rows are keys, so its typed check is its own: a binary value by its
/// size, a text value, revisions and a lease.
struct EtcdFixture {
    _server: etcd_mock::FakeEtcd,
    etcd: gridpnt::backend::etcd::Etcd,
}

impl ConformanceFixture for EtcdFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.etcd
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        r#"{"prefix": "typed/"}"#
    }
    fn many_rows_query(&self) -> &'static str {
        r#"{"prefix": "numbers/"}"#
    }
    fn exact_five_query(&self) -> &'static str {
        r#"{"prefix": "five/"}"#
    }
    fn slow_query(&self) -> &'static str {
        r#"{"prefix": "slow/"}"#
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks every query itself and calls only the range read.
        true
    }
    fn people_columns(&self) -> &[&str] {
        &["key", "value", "mod_revision"]
    }
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        assert_eq!(
            rows,
            [
                vec![
                    Value::Text("typed/bin".into()),
                    Value::Blob(2),
                    Value::Integer(16),
                    Value::Integer(16),
                    Value::Integer(1),
                    Value::Null
                ],
                vec![
                    Value::Text("typed/text".into()),
                    Value::Text("Ada".into()),
                    Value::Integer(17),
                    Value::Integer(19),
                    Value::Integer(3),
                    Value::Integer(7)
                ],
            ]
        );
    }
    fn health_query(&self) -> &'static str {
        r#"{"key": "people"}"#
    }
    fn preview_prefix(&self) -> &'static str {
        r#"{"prefix": "#
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["we\\\"ird"]
    }
}

#[test]
fn etcd_passes_conformance() {
    let server = etcd_mock::FakeEtcd::start();
    let etcd = gridpnt::backend::etcd::Etcd::new("etcd-conf".into(), server.credentials(), &[]);
    run_conformance(&mut EtcdFixture { _server: server, etcd });
}

struct AzureTableFixture {
    _server: azuretable_mock::FakeTables,
    tables: gridpnt::backend::azuretable::AzureTable,
}

impl ConformanceFixture for AzureTableFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.tables
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        r#"{"table": "people", "filter": "RowKey eq '1'", "select": ["id", "name", "score", "photo", "nothing"]}"#
    }
    fn many_rows_query(&self) -> &'static str {
        r#"{"table": "numbers"}"#
    }
    fn exact_five_query(&self) -> &'static str {
        r#"{"table": "five"}"#
    }
    fn slow_query(&self) -> &'static str {
        r#"{"table": "slow"}"#
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks every query itself and sends only GETs.
        true
    }
    fn people_columns(&self) -> &[&str] {
        &["PartitionKey", "id"]
    }
    fn health_query(&self) -> &'static str {
        r#"{"table": "people", "top": 1}"#
    }
    fn preview_prefix(&self) -> &'static str {
        r#"{"table": "#
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["we\\\"ird"]
    }
}

#[test]
fn azure_table_passes_conformance() {
    let server = azuretable_mock::FakeTables::start();
    let tables = server.backend(None);
    run_conformance(&mut AzureTableFixture {
        _server: server,
        tables,
    });
}

struct TdengineFixture {
    _server: tdengine_mock::FakeTdengine,
    tdengine: gridpnt::backend::tdengine::Tdengine,
}

impl ConformanceFixture for TdengineFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT w FROM wide")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.tdengine
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["power".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["power".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["power".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT id, name, score, photo, nothing FROM people WHERE id = 1"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT n FROM numbers"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT n FROM numbers LIMIT 5"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT * FROM slow"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the SQL guard itself; a user granted only READ
        // is the server's side.
        true
    }
}

#[test]
fn tdengine_passes_conformance() {
    let server = tdengine_mock::FakeTdengine::start();
    let tdengine = server.backend(None);
    run_conformance(&mut TdengineFixture {
        _server: server,
        tdengine,
    });
}

struct RqliteFixture {
    _server: rqlite_mock::FakeRqlite,
    rqlite: gridpnt::backend::rqlite::Rqlite,
}

impl ConformanceFixture for RqliteFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT w FROM wide")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.rqlite
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT id, name, score, photo, NULL FROM people WHERE id = 1"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT n FROM numbers"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT n FROM numbers LIMIT 5"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT * FROM slow"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks the SQL guard itself, and rqlite's query
        // endpoint refuses writes on its own.
        true
    }
}

#[test]
fn rqlite_passes_conformance() {
    let server = rqlite_mock::FakeRqlite::start();
    let rqlite = server.backend();
    run_conformance(&mut RqliteFixture {
        _server: server,
        rqlite,
    });
}

#[test]
fn meilisearch_passes_conformance() {
    let server = meilisearch_mock::FakeMeili::start();
    let docs = server.backend(None);
    run_conformance(&mut DocStoreFixture {
        _server: Box::new(server),
        docs: Box::new(docs),
        queries: DocQueries {
            parent: &[],
            typed: r#"{"index": "typed"}"#,
            many: r#"{"index": "numbers"}"#,
            exact_five: r#"{"index": "numbers", "limit": 5}"#,
            slow: r#"{"index": "slow"}"#,
            health: r#"{"index": "people", "limit": 1}"#,
            preview_prefix: "{\"index\": ",
            awkward: &["we\"ird"],
            quoted_awkward: &["\"we\\\"ird\""],
            people_columns: &["id", "name"],
        },
        // A search only reads, and the backend sends nothing else.
        read_only_api: true,
    });
}

// ---------------------------------------------------------------------------
// Google Sheets and Excel Online conformance (DB-049): the same workbook on a
// loopback Sheets API and a loopback Microsoft Graph, read with A1 ranges.
// A relation is a sheet; its first row names the columns.
// ---------------------------------------------------------------------------

struct SpreadsheetFixture<B: Backend> {
    backend: B,
}

impl<B: Backend> ConformanceFixture for SpreadsheetFixture<B> {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.backend
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we'ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "people!A1:E2"
    }
    fn many_rows_query(&self) -> &'static str {
        "numbers"
    }
    fn exact_five_query(&self) -> &'static str {
        "five"
    }
    fn slow_query(&self) -> &'static str {
        "slow"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks every range itself, and both APIs are only read.
        true
    }
    fn has_binary_type(&self) -> bool {
        false
    }
    fn health_query(&self) -> &'static str {
        "people!A1:A2"
    }
    fn preview_prefix(&self) -> &'static str {
        "'"
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["'we''ird'"]
    }
}

#[test]
fn google_sheets_passes_conformance() {
    use gridpnt::backend::cloud_auth::GcpTokenSource;
    use gridpnt::backend::sheets::{Access, Auth, Sheets};

    let server = spreadsheet_mock::FakeSheets::start();
    let access = Access {
        tls: Default::default(),
        base_url: server.url(),
        auth: Auth::Google(GcpTokenSource::Bearer(spreadsheet_mock::TOKEN.into())),
        trust_server_certificate: false,
    };
    let sheets = Sheets::new("sheets-conf".into(), access, spreadsheet_mock::SPREADSHEET, true, &[]).unwrap();
    run_conformance(&mut SpreadsheetFixture { backend: sheets });
    drop(server);
}

#[test]
fn excel_online_passes_conformance() {
    use gridpnt::backend::excelonline::{Auth, Credentials, ExcelOnline};

    let server = spreadsheet_mock::FakeExcel::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        item: spreadsheet_mock::WORKBOOK.into(),
        auth: Auth::Token(spreadsheet_mock::TOKEN.into()),
        trust_server_certificate: false,
    };
    let excel = ExcelOnline::new("excel-conf".into(), creds, true, &[]);
    run_conformance(&mut SpreadsheetFixture { backend: excel });
    drop(server);
}

// ---------------------------------------------------------------------------
// Salesforce conformance (DB-049): SOQL against a loopback REST API. Object
// names cannot hold quotes or spaces, so the awkward name is a custom
// object's.
// ---------------------------------------------------------------------------

struct SalesforceFixture {
    _server: salesforce_mock::FakeSalesforce,
    sf: gridpnt::backend::salesforce::Salesforce,
}

impl ConformanceFixture for SalesforceFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.sf
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["We_Ird__c".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT id, name, score, photo, nothing FROM people WHERE id = 1"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT n FROM numbers"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT n FROM five"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT Id FROM slow"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks every query itself, and sends only GETs.
        true
    }
    fn has_binary_type(&self) -> bool {
        false
    }
    fn health_query(&self) -> &'static str {
        "SELECT Id FROM people LIMIT 1"
    }
    fn preview_prefix(&self) -> &'static str {
        "SELECT FIELDS(STANDARD) FROM "
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["We_Ird__c"]
    }
}

#[test]
fn salesforce_passes_conformance() {
    use gridpnt::backend::salesforce::{Credentials, DEFAULT_API_VERSION, Salesforce, TokenSource};

    let server = salesforce_mock::FakeSalesforce::start();
    let creds = Credentials {
        tls: Default::default(),
        instance_url: server.url(),
        api_version: DEFAULT_API_VERSION.into(),
        source: TokenSource::Fixed(salesforce_mock::TOKEN.into()),
        token: salesforce_mock::TOKEN.into(),
        trust_server_certificate: false,
    };
    let sf = Salesforce::new("sf-conf".into(), creds, &[]);
    run_conformance(&mut SalesforceFixture { _server: server, sf });
}

// ---------------------------------------------------------------------------
// Firebase Realtime Database conformance (DB-051): a node's children are
// rows, keyed by `$key`; a query is one JSON object naming a path.
// ---------------------------------------------------------------------------

struct FirebaseFixture {
    _server: firebase_mock::FakeFirebase,
    fb: gridpnt::backend::firebase::Firebase,
}

impl ConformanceFixture for FirebaseFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.fb
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        r#"{"path": "typed"}"#
    }
    fn many_rows_query(&self) -> &'static str {
        r#"{"path": "numbers"}"#
    }
    fn exact_five_query(&self) -> &'static str {
        r#"{"path": "five"}"#
    }
    fn slow_query(&self) -> &'static str {
        r#"{"path": "slow"}"#
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The backend checks every query itself, and sends only GETs.
        true
    }
    fn people_columns(&self) -> &[&str] {
        &["$key", "name"]
    }
    fn check_typed_rows(&self, rows: &[Vec<Value>]) {
        // A key is text; the database stores no nulls and no binary.
        assert_eq!(
            rows,
            [[Value::Text("1".into()), Value::Text("Ada".into()), Value::Real(9.5)]]
        );
    }
    fn health_query(&self) -> &'static str {
        r#"{"path": "people", "limitToFirst": 1}"#
    }
    fn preview_prefix(&self) -> &'static str {
        r#"{"path": "#
    }
    fn quoted_awkward(&self) -> &'static [&'static str] {
        &["we\\\"ird"]
    }
}

#[test]
fn firebase_realtime_database_passes_conformance() {
    use gridpnt::backend::cloud_auth::GcpTokenSource;
    use gridpnt::backend::firebase::{Auth, Credentials, Firebase};

    let server = firebase_mock::FakeFirebase::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        namespace: Some(firebase_mock::NAMESPACE.into()),
        auth: Auth::Google(GcpTokenSource::Bearer(firebase_mock::TOKEN.into())),
        trust_server_certificate: false,
    };
    let fb = Firebase::new("rtdb-conf".into(), creds, &[]);
    run_conformance(&mut FirebaseFixture { _server: server, fb });
}

// ---------------------------------------------------------------------------
// Lakehouse sources through DuckDB (DB-048): a DuckLake behaves as a DuckDB
// database; a Delta Sharing share reads its tables' files through DuckDB.
// ---------------------------------------------------------------------------

#[test]
fn ducklake_passes_conformance() {
    let Some(dir) = duckdb::workspace("conformance-ducklake") else {
        return;
    };
    if !duckdb::extension("ducklake") {
        return;
    }
    let catalog = dir.0.join("lake.ducklake");
    let files = format!("{}{}", dir.0.join("lake_files").display(), std::path::MAIN_SEPARATOR);
    duckdb::setup(
        &dir.0.join("scratch.duckdb"),
        &format!(
            "LOAD ducklake; ATTACH '{}' AS l (DATA_PATH '{}'); \
             CREATE TABLE l.people AS SELECT 1 AS id, 'Ada' AS name, 9.5::DOUBLE AS score, from_hex('dead') AS photo",
            format!("ducklake:{}", catalog.display()).replace('\'', "''"),
            files.replace('\'', "''")
        ),
    );
    let cfg = gridpnt::config::DuckLake {
        catalog: catalog.to_str().unwrap().into(),
        data_path: None,
        name: None,
    };
    run_conformance(&mut DuckDbFixture(DuckDb::open_ducklake(&cfg).unwrap()));
}

struct DeltaSharingFixture {
    _server: deltasharing_mock::FakeSharing,
    share: gridpnt::backend::deltasharing::DeltaSharing,
}

impl ConformanceFixture for DeltaSharingFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.share
    }
    fn relation_parent(&self) -> Vec<String> {
        vec!["default".into()]
    }
    fn people_path(&self) -> Vec<String> {
        vec!["default".into(), "people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["default".into(), "we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        // `people` is in two schemas of the share, so its view carries the schema.
        "SELECT id, name, score, photo, NULL FROM default_people"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT * FROM range(20)"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT * FROM range(5)"
    }
    fn slow_query(&self) -> &'static str {
        duckdb::SLOW
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The protocol cannot write, and DuckDB reads in safe mode.
        true
    }
}

#[test]
fn delta_sharing_passes_conformance() {
    use gridpnt::backend::deltasharing::{Credentials, DeltaSharing};

    let Some(dir) = duckdb::workspace("conformance-sharing") else {
        return;
    };
    if !duckdb::extension("httpfs") {
        return;
    }
    let file = dir.0.join("people.parquet");
    duckdb::setup(
        &dir.0.join("scratch.duckdb"),
        &format!(
            "COPY (SELECT 1 AS id, 'Ada' AS name, 9.5::DOUBLE AS score, from_hex('dead') AS photo) TO '{}' (FORMAT parquet)",
            file.display().to_string().replace('\'', "''")
        ),
    );
    let files = std::collections::HashMap::from([("people".to_string(), std::fs::read(&file).unwrap())]);
    let server = deltasharing_mock::FakeSharing::start(files);
    let creds = Credentials {
        tls: Default::default(),
        endpoint: server.endpoint(),
        authorization: format!("Bearer {}", deltasharing_mock::TOKEN),
        share: "sales".into(),
    };
    let share = DeltaSharing::new("shared".into(), creds);
    run_conformance(&mut DeltaSharingFixture { _server: server, share });
}

// ---------------------------------------------------------------------------
// Microsoft Access (DB-050), through stand-ins for the mdbtools programs.
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[path = "common/mdbtools_fake.rs"]
mod mdbtools_fake;

#[cfg(unix)]
struct AccessFixture {
    _dir: duckdb::Dir,
    access: gridpnt::backend::access::Access,
}

#[cfg(unix)]
impl ConformanceFixture for AccessFixture {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.access
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT id, name, score, NULL, missing FROM people WHERE id = 1"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT n FROM numbers"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT n FROM numbers LIMIT 5"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT * FROM slow"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // The tables live in a read-only in-memory SQLite database.
        true
    }
    fn has_binary_type(&self) -> bool {
        false
    }
}

#[cfg(unix)]
#[test]
fn access_passes_conformance() {
    let dir = duckdb::Dir::new("conformance-access");
    std::fs::create_dir_all(&dir.0).unwrap();
    let (bin, file) = mdbtools_fake::install(&dir.0);
    let access = gridpnt::backend::access::Access::open(&file, Some(&bin)).unwrap();
    run_conformance(&mut AccessFixture { _dir: dir, access });
}

// ---------------------------------------------------------------------------
// SPARQL 1.1 endpoints (DB-053).
// ---------------------------------------------------------------------------

struct SparqlFixture {
    _server: sparql_mock::FakeSparql,
    kg: gridpnt::backend::sparql::Sparql,
}

impl ConformanceFixture for SparqlFixture {
    fn wide_rows_query(&self) -> Option<&'static str> {
        Some("SELECT ?wide WHERE { ?s ?p ?wide }")
    }
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.kg
    }
    fn relation_parent(&self) -> Vec<String> {
        Vec::new()
    }
    fn people_path(&self) -> Vec<String> {
        vec!["people".into()]
    }
    fn awkward_path(&self) -> Vec<String> {
        vec!["we\"ird".into()]
    }
    fn typed_query(&self) -> &'static str {
        "SELECT ?id ?name ?score ?photo ?nothing WHERE { ?p ?x ?id }"
    }
    fn many_rows_query(&self) -> &'static str {
        "SELECT ?n WHERE { ?s ?x ?n }"
    }
    fn exact_five_query(&self) -> &'static str {
        "SELECT ?n WHERE { ?s ?x ?n } LIMIT 5"
    }
    fn slow_query(&self) -> &'static str {
        "SELECT ?slow WHERE { ?s ?p ?slow }"
    }
    fn enforces_engine_readonly(&self) -> bool {
        // Only the query operation is ever sent, never an update.
        true
    }
    fn has_binary_type(&self) -> bool {
        false
    }
    fn health_query(&self) -> &'static str {
        "ASK { ?s ?p ?o }"
    }
    fn preview_prefix(&self) -> &'static str {
        "SELECT ?s ?p ?o WHERE"
    }
}

#[test]
fn sparql_passes_conformance() {
    use gridpnt::backend::sparql::{Credentials, Sparql};

    let server = sparql_mock::FakeSparql::start();
    let creds = Credentials {
        tls: Default::default(),
        endpoint: server.endpoint(),
        authorization: Some(format!("Bearer {}", sparql_mock::TOKEN)),
        aws: None,
        trust_server_certificate: false,
    };
    let kg = Sparql::new("kg".into(), creds, &[]);
    run_conformance(&mut SparqlFixture { _server: server, kg });
}
