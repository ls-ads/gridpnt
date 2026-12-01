//! Microsoft Access files through stand-ins for the mdbtools programs.
//! (DB-050)
#![cfg(unix)]

#[path = "common/dir.rs"]
mod dir;
#[path = "common/mdbtools_fake.rs"]
mod mdbtools_fake;

use std::fs;
use std::thread;
use std::time::Duration;

use dir::Dir;
use gridpnt::backend::access::{Access, recognizes};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use mdbtools_fake::{SERVER_SECRET, exports, install};

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn open(dir: &Dir) -> Access {
    fs::create_dir_all(&dir.0).unwrap();
    let (bin, file) = install(&dir.0);
    Access::open(&file, Some(&bin)).unwrap()
}

#[test]
fn the_catalog_lists_tables_and_their_columns() {
    let dir = Dir::new("access-catalog");
    let mut access = open(&dir);
    let tables = access.children(&[]).unwrap();
    let names: Vec<&str> = tables.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        ["people", "numbers", "Order Details", "slow", "notes", "we\"ird"]
    );
    assert!(tables.iter().all(|t| t.kind == NodeKind::Table));
    let columns = access.children(&["people".into()]).unwrap();
    let details: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        details,
        [
            ("id", "integer"),
            ("name", "varchar"),
            ("score", "real"),
            ("photo", "blob"),
            ("missing", "varchar")
        ]
    );
    assert_eq!(
        access.relation_sql(&["Order Details".into()]).unwrap(),
        "\"Order Details\""
    );
    assert!(recognizes(std::path::Path::new("Northwind.ACCDB")));
    assert!(!recognizes(std::path::Path::new("shop.db")));
}

#[test]
fn queries_load_only_the_tables_they_name_with_types_from_the_quoting() {
    let dir = Dir::new("access-query");
    let mut access = open(&dir);
    let rs = exec::run_within(
        &mut access,
        "SELECT id, name, score, photo, missing FROM people ORDER BY id",
        &limits(10),
    )
    .unwrap();
    assert_eq!(
        rs.rows[1],
        [
            Value::Integer(2),
            Value::Text("Lin \"the\" Lee".into()),
            Value::Real(7.25),
            Value::Text("DEAD".into()),
            Value::Null
        ]
    );
    assert_eq!(exports(&dir.0), ["people"]);
    // Full SQL: a join, a table name with a space, text over two lines.
    let rs = exec::run_within(
        &mut access,
        "SELECT p.name, d.Qty FROM people p JOIN [Order Details] d ON d.OrderID = p.id ORDER BY p.id",
        &limits(10),
    )
    .unwrap();
    assert_eq!(rs.rows[0], [Value::Text("Ada".into()), Value::Integer(5)]);
    let rs = exec::run_within(&mut access, "SELECT notes FROM notes", &limits(10)).unwrap();
    assert_eq!(rs.rows, [[Value::Text("line one\nline two".into())]]);
    // One past the cap shows the cut.
    let rs = exec::run_within(&mut access, "SELECT n FROM numbers", &limits(5)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    // A query that names no table loads none.
    let before = exports(&dir.0).len();
    exec::run_within(&mut access, "SELECT 1", &limits(5)).unwrap();
    assert_eq!(exports(&dir.0).len(), before);
}

#[test]
fn writes_and_attachments_are_refused() {
    let dir = Dir::new("access-refuse");
    let mut access = open(&dir);
    for sql in [
        "DELETE FROM people",
        "INSERT INTO people VALUES (9, 'x', 0, NULL, NULL)",
        "ATTACH DATABASE '/tmp/x.db' AS x",
        "SELECT 1; DROP TABLE people",
    ] {
        let error = exec::run_within(&mut access, sql, &limits(5)).unwrap_err();
        assert!(error.starts_with("refused"), "{sql}: {error}");
        assert!(access.query(sql, &limits(5)).is_err(), "{sql}");
    }
}

#[test]
fn cancel_and_timeout_stop_a_slow_export() {
    let dir = Dir::new("access-slow");
    let mut access = open(&dir);
    let cancel = access.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        cancel();
    });
    let started = std::time::Instant::now();
    let error = exec::run_within(&mut access, "SELECT * FROM slow", &limits(5)).unwrap_err();
    killer.join().unwrap();
    assert_eq!(error, "cancelled");
    assert!(started.elapsed() < Duration::from_secs(10));
    let short = Limits {
        row_cap: 5,
        timeout: Duration::from_millis(300),
    };
    let error = exec::run_within(&mut access, "SELECT * FROM slow", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    // Healthy afterwards.
    assert!(exec::run_within(&mut access, "SELECT count(*) FROM people", &limits(5)).is_ok());
}

#[test]
fn errors_name_mdbtools_and_a_missing_install_says_how_to_get_it() {
    let dir = Dir::new("access-errors");
    let mut access = open(&dir);
    // A table mdbtools does not know (listed by the stand-in, refused on export).
    let error = exec::run_within(&mut access, "SELECT * FROM \"we\"\"ird\"", &limits(5)).unwrap_err();
    assert!(error.starts_with("[Access mdbtools] "), "{error}");
    let empty = dir.0.join("empty-bin");
    fs::create_dir_all(&empty).unwrap();
    let error = Access::open(&dir.0.join("shop.mdb"), Some(&empty)).err().unwrap();
    assert!(error.contains("mdbtools") && error.contains("apt install"), "{error}");
    assert!(!error.contains(SERVER_SECRET));
}

#[test]
fn connections_parse_and_refuse_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[a]\ntype = access\npath = /data/shop.accdb\nmdbtools = /opt/mdbtools/bin\n").unwrap();
    let config::Kind::Access { path, tools } = &ok[0].kind else {
        panic!("not an Access connection")
    };
    assert_eq!(path.to_str(), Some("/data/shop.accdb"));
    assert_eq!(tools.as_deref().and_then(|t| t.to_str()), Some("/opt/mdbtools/bin"));
    let error = parse("[a]\ntype = access\npath = /data/shop.accdb\nwrite = on\n").unwrap_err();
    assert!(error.contains("only reads Access"), "{error}");
}
