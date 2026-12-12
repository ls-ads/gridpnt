//! The SQLite backend against a real database file.

mod common;

use common::TempDb;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::backend::{Backend, NodeKind, Value};
use gridpnt::exec;

fn row_count(db: &TempDb, table: &str) -> i64 {
    let conn = rusqlite::Connection::open(&db.path).unwrap();
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn opening_a_missing_file_fails_and_does_not_create_it() {
    let path = std::env::temp_dir().join("gridpnt-test-does-not-exist.db");
    assert!(Sqlite::open(&path).is_err());
    assert!(!path.exists());
}

#[test]
fn opening_a_file_that_is_not_a_database_fails() {
    let path = std::env::temp_dir().join(format!("gridpnt-test-not-a-db-{}.txt", std::process::id()));
    std::fs::write(&path, "this is not a database, just some text that is long enough").unwrap();
    let outcome = Sqlite::open(&path);
    std::fs::remove_file(&path).unwrap();
    assert!(outcome.is_err());
}

#[test]
fn catalog_lists_tables_views_and_columns() {
    let db = TempDb::new(0);
    let mut sqlite = Sqlite::open(&db.path).unwrap();

    let top = sqlite.children(&[]).unwrap();
    let names: Vec<(&str, NodeKind)> = top.iter().map(|n| (n.name.as_str(), n.kind)).collect();
    assert_eq!(
        names,
        [
            ("adults", NodeKind::View),
            ("numbers", NodeKind::Table),
            ("people", NodeKind::Table)
        ]
    );

    let columns = sqlite.children(&["people".to_string()]).unwrap();
    let described: Vec<(&str, &str)> = columns.iter().map(|n| (n.name.as_str(), n.detail.as_str())).collect();
    assert_eq!(
        described,
        [
            ("id", "integer pk"),
            ("name", "text not null"),
            ("age", "integer"),
            ("score", "real"),
            ("photo", "blob")
        ]
    );
}

#[test]
fn query_returns_typed_values() {
    let db = TempDb::new(0);
    let mut sqlite = Sqlite::open(&db.path).unwrap();

    let result = exec::run(&mut sqlite, "SELECT id, name, score, photo FROM people ORDER BY id").unwrap();
    assert_eq!(result.columns, ["id", "name", "score", "photo"]);
    assert!(!result.truncated);
    assert_eq!(
        result.rows[0],
        [
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Blob(2)
        ]
    );
    assert_eq!(result.rows[1][2], Value::Null);
}

#[test]
fn preview_quotes_awkward_names() {
    let db = TempDb::new(0);
    let sqlite = Sqlite::open(&db.path).unwrap();
    let sql = sqlite.preview_sql(&["we\"ird; DROP TABLE people".to_string()]).unwrap();
    assert_eq!(sql, "SELECT * FROM \"we\"\"ird; DROP TABLE people\"");
}

#[test]
fn results_are_capped_and_say_so() {
    let db = TempDb::new(exec::ROW_CAP + 5);
    let mut sqlite = Sqlite::open(&db.path).unwrap();

    let capped = exec::run(&mut sqlite, "SELECT n FROM numbers").unwrap();
    assert_eq!(capped.rows.len(), exec::ROW_CAP);
    assert!(capped.truncated);

    // Exactly at the cap is not truncation.
    let exact = exec::run(&mut sqlite, &format!("SELECT n FROM numbers LIMIT {}", exec::ROW_CAP)).unwrap();
    assert_eq!(exact.rows.len(), exec::ROW_CAP);
    assert!(!exact.truncated);
}

/// Wide rows stop at the byte budget long before the row cap, so memory
/// depends on the budget, not on how big the result is (PERF-003).
#[test]
fn wide_results_stop_at_the_byte_budget() {
    let db = TempDb::new(exec::ROW_CAP);
    let mut sqlite = Sqlite::open(&db.path).unwrap();
    let wide = exec::run(&mut sqlite, "SELECT n, printf('%.*c', 1048576, 'x') FROM numbers").unwrap();
    let budget = gridpnt::backend::RESULT_BYTE_BUDGET / (1 << 20);
    assert!(wide.truncated);
    assert!(wide.rows.len() <= budget, "{} rows kept", wide.rows.len());
    assert!(wide.rows.len() >= budget - 1, "{} rows kept", wide.rows.len());
}

#[test]
fn the_guard_refuses_writes_before_they_reach_sqlite() {
    let db = TempDb::new(0);
    let mut sqlite = Sqlite::open(&db.path).unwrap();

    for sql in [
        "DELETE FROM people",
        "DROP TABLE people",
        "SELECT 1; DELETE FROM people",
        "PRAGMA query_only = OFF",
        "WITH x AS (SELECT 1) DELETE FROM people",
    ] {
        let error = exec::run(&mut sqlite, sql).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{sql}: {error}");
    }
    assert_eq!(row_count(&db, "people"), 3);
}

/// If the guard were ever wrong, SQLite's own read-only checks must still
/// hold. This calls the backend directly, skipping the guard on purpose.
#[test]
fn sqlite_itself_refuses_writes_without_the_guard() {
    let db = TempDb::new(0);
    let mut sqlite = Sqlite::open(&db.path).unwrap();

    for sql in [
        "DELETE FROM people",
        "INSERT INTO people (name) VALUES ('x')",
        "DROP TABLE people",
        "CREATE TABLE extra (a)",
        "PRAGMA query_only = OFF",
        "PRAGMA journal_mode = DELETE",
        "VACUUM",
        "ATTACH DATABASE ':memory:' AS other",
    ] {
        assert!(sqlite.query(sql, &exec::LIMITS).is_err(), "sqlite ran: {sql}");
    }

    // Turning query_only off must not have worked either.
    assert!(sqlite.query("DELETE FROM people", &exec::LIMITS).is_err());
    assert_eq!(row_count(&db, "people"), 3);
}

#[test]
fn a_running_query_can_be_cancelled() {
    let db = TempDb::new(0);
    let mut sqlite = Sqlite::open(&db.path).unwrap();
    let cancel = sqlite.canceller();

    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cancel();
    });
    // Counts forever unless interrupted.
    let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n";
    let outcome = exec::run(&mut sqlite, endless);
    canceller.join().unwrap();

    assert_eq!(outcome.unwrap_err(), "cancelled");
    // The connection is still usable afterwards.
    assert!(exec::run(&mut sqlite, "SELECT 1").is_ok());
}

#[test]
fn a_query_that_runs_too_long_is_stopped() {
    let db = TempDb::new(0);
    let mut sqlite = Sqlite::open(&db.path).unwrap();
    let limits = gridpnt::backend::Limits {
        row_cap: 10,
        timeout: std::time::Duration::from_millis(200),
    };
    let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n";
    let error = exec::run_within(&mut sqlite, endless, &limits).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(exec::run(&mut sqlite, "SELECT 1").is_ok());
}

#[test]
fn utf8_bom_prefixed_read_runs_cleanly() {
    let db = TempDb::new(0);
    let mut sqlite = Sqlite::open(&db.path).unwrap();
    let result = exec::run(&mut sqlite, "\u{feff}SELECT count(*) FROM people").unwrap();
    assert_eq!(result.rows, [[Value::Integer(3)]]);
}

#[test]
fn named_sqlite_connection_uses_configured_label() {
    let db = TempDb::new(0);
    let sqlite = Sqlite::open(&db.path).unwrap().with_label("work".into());
    assert_eq!(sqlite.label(), "work");
}

#[cfg(unix)]
#[test]
fn wal_database_in_read_only_directory_opens_cleanly_unless_wal_is_uncheckpointed() {
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!("gridpnt-wal-ro-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("wal.db");

    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute("CREATE TABLE items (x INTEGER)", []).unwrap();
        conn.execute("INSERT INTO items VALUES (42)", []).unwrap();
    } // Clean close checkpoints and removes `-wal` / `-shm`.

    std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let mut sqlite = Sqlite::open(&db_path).expect("clean WAL db in 0555 dir should open");
    let res = exec::run(&mut sqlite, "SELECT x FROM items").unwrap();
    assert_eq!(res.rows, [[Value::Integer(42)]]);
    drop(sqlite);

    // If a non-empty `-wal` sibling sits in a read-only directory, refuse
    // explicitly rather than silently hiding uncheckpointed frames.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let wal_path = dir.join("wal.db-wal");
    std::fs::write(&wal_path, b"dummy uncheckpointed wal bytes").unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let err = Sqlite::open(&db_path)
        .err()
        .expect("uncheckpointed WAL in 0555 dir must fail clearly");
    assert!(err.contains("uncheckpointed"), "{err}");

    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn catalog_reports_primary_and_foreign_key_constraints() {
    let path = std::env::temp_dir().join(format!("gridpnt-fk-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL);
             CREATE TABLE regions (code TEXT PRIMARY KEY);
             CREATE TABLE orders (
                 id INTEGER PRIMARY KEY,
                 customer_id INTEGER NOT NULL REFERENCES customers(id),
                 region_code TEXT REFERENCES regions,
                 amount REAL
             );
             CREATE VIEW recent_orders AS SELECT id, customer_id FROM orders;",
        )
        .unwrap();
    }

    let mut sqlite = Sqlite::open(&path).unwrap();
    let cols = sqlite.children(&["orders".to_string()]).unwrap();
    let described: Vec<(&str, &str)> = cols.iter().map(|n| (n.name.as_str(), n.detail.as_str())).collect();
    assert_eq!(
        described,
        [
            ("id", "integer pk"),
            ("customer_id", "integer not null fk -> customers.id"),
            ("region_code", "text fk -> regions"),
            ("amount", "real"),
        ]
    );

    // Views have no foreign keys and still list columns cleanly.
    let view_cols = sqlite.children(&["recent_orders".to_string()]).unwrap();
    let view_names: Vec<&str> = view_cols.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(view_names, ["id", "customer_id"]);

    drop(sqlite);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn writable_sqlite_keeps_query_read_only_and_commits_confirmed_writes() {
    let db = TempDb::new(0);
    let mut sqlite = Sqlite::open_writable(&db.path).unwrap();

    // Even on a write-enabled connection, normal `query()` stays engine-level read-only.
    assert!(sqlite.query("DELETE FROM people", &exec::LIMITS).is_err());
    assert_eq!(row_count(&db, "people"), 3);

    // Confirmed single-statement write commits cleanly and returns rows_affected.
    let res = exec::run_confirmed_write(&mut sqlite, "UPDATE people SET age = 40 WHERE name = 'Ada'").unwrap();
    assert_eq!(res.columns, ["status", "rows_affected"]);
    assert_eq!(res.rows, [[Value::Text("ok".into()), Value::Integer(1)]]);

    // `RETURNING *` returns the inserted/updated rows.
    let ret = exec::run_confirmed_write(
        &mut sqlite,
        "INSERT INTO people (id, name, age) VALUES (4, 'Alan', 41) RETURNING id, name",
    )
    .unwrap();
    assert_eq!(ret.columns, ["id", "name"]);
    assert_eq!(ret.rows, [[Value::Integer(4), Value::Text("Alan".into())]]);
    assert_eq!(row_count(&db, "people"), 4);

    // Read-only protection is unconditionally restored right after `execute_write`.
    assert!(sqlite.query("DELETE FROM people", &exec::LIMITS).is_err());

    // Multi-statement writes remain refused even through `run_confirmed_write`.
    let multi =
        exec::run_confirmed_write(&mut sqlite, "DELETE FROM people WHERE id = 4; DROP TABLE people").unwrap_err();
    assert!(multi.starts_with("refused:"), "{multi}");
    assert_eq!(row_count(&db, "people"), 4);
}
