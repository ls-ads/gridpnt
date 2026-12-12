//! QuestDB against a loopback HTTP API. (DB-032)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/questdb_mock.rs"]
mod questdb_mock;

use std::thread;
use std::time::Duration;

use gridpnt::backend::questdb::{Credentials, QuestDb};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use questdb_mock::{AUTH, FakeQuestDb};

fn open_with(server: &FakeQuestDb, auth: &str, pins: &[&str]) -> QuestDb {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(auth.to_string()),
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    QuestDb::new("ticks".into(), creds, &pins)
}

fn open(server: &FakeQuestDb) -> QuestDb {
    open_with(server, AUTH, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn the_catalog_comes_from_tables_and_table_columns() {
    let server = FakeQuestDb::start();
    let mut q = open(&server);
    let tables = q.children(&[]).unwrap();
    let kinds: Vec<(&str, NodeKind)> = tables.iter().map(|t| (t.name.as_str(), t.kind)).collect();
    assert_eq!(
        kinds,
        [
            ("daily", NodeKind::View),
            ("people", NodeKind::Table),
            ("vault", NodeKind::Table),
            ("we\"ird", NodeKind::Table)
        ]
    );
    let columns = q.children(&["people".into()]).unwrap();
    let details: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        details,
        [
            ("id", "long"),
            ("name", "string"),
            ("tag", "symbol indexed"),
            ("ts", "timestamp designated timestamp")
        ]
    );
    assert_eq!(open_with(&server, AUTH, &["people"]).children(&[]).unwrap().len(), 1);
}

#[test]
fn queries_ask_for_one_row_past_the_cap_with_a_timeout_and_a_tag() {
    let server = FakeQuestDb::start();
    let mut q = open(&server);
    let rs = exec::run_within(&mut q, "SELECT many_rows", &limits(5)).unwrap();
    assert_eq!(rs.rows.len(), 5);
    assert!(rs.truncated);
    let request = server.requests().pop().unwrap();
    assert!(request.path.starts_with("/api/v1/sql/execute?"), "{}", request.path);
    let millis: u64 = request.header("statement-timeout").unwrap().parse().unwrap();
    assert!((9000..=10_000).contains(&millis), "{millis}");
    let params = server.queries().pop().unwrap();
    assert_eq!(params["limit"], "6");
    assert_eq!(params["count"], "true");
    assert!(params["query"].starts_with("/* gridpnt:"), "{}", params["query"]);
    let typed = exec::run(&mut q, "SELECT typed_sample").unwrap();
    assert_eq!(typed.column_types, ["LONG", "STRING", "DOUBLE", "VARCHAR", "VARCHAR"]);
    assert_eq!(typed.rows[0][0], Value::Integer(1));
}

#[test]
fn an_older_questdb_is_reached_through_exec() {
    let server = FakeQuestDb::legacy();
    let mut q = open(&server);
    exec::run(&mut q, "SELECT 1").unwrap();
    exec::run(&mut q, "SELECT 1").unwrap();
    let paths: Vec<String> = server
        .requests()
        .iter()
        .map(|r| r.path.split('?').next().unwrap().to_string())
        .collect();
    assert_eq!(paths, ["/api/v1/sql/execute", "/exec", "/exec"]);
}

#[test]
fn errors_are_named_by_kind_with_the_position() {
    let server = FakeQuestDb::start();
    let mut q = open(&server);
    let error = exec::run(&mut q, "SELECT * FROM nosuch").unwrap_err();
    assert!(error.starts_with("[QuestDB NOT_FOUND] table does not exist"), "{error}");
    assert!(error.ends_with("(at character 14)"), "{error}");
    let error = exec::run(&mut q, "SELECT nosuch FROM people").unwrap_err();
    assert!(error.starts_with("[QuestDB COLUMN] Invalid column"), "{error}");
    let error = exec::run(&mut open_with(&server, "Basic eDp5", &[]), "SELECT 1").unwrap_err();
    assert!(error.starts_with("[QuestDB http_401]"), "{error}");
}

#[test]
fn cancel_finds_the_tagged_query_and_cancels_it() {
    let server = FakeQuestDb::start();
    let mut q = open(&server);
    let cancel = q.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(exec::run(&mut q, "SELECT slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    let cancelled = (0..200).any(|_| {
        thread::sleep(Duration::from_millis(10));
        server.cancelled() > 0
    });
    assert!(cancelled, "no CANCEL QUERY");
    assert!(exec::run(&mut q, "SELECT 1").is_ok());
}

#[test]
fn profiling_skips_types_questdb_cannot_count_distinctly() {
    let server = FakeQuestDb::start();
    let q = open(&server);
    for detail in ["double", "float", "decimal(10,2)", "boolean", "binary", "double[]"] {
        assert!(!q.is_comparable_type(detail), "{detail}");
    }
    for detail in ["long", "symbol indexed", "string", "timestamp designated timestamp"] {
        assert!(q.is_comparable_type(detail), "{detail}");
    }
}

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[t]\ntype = questdb\nhost = localhost\nuser = admin\n").unwrap();
    let config::Kind::QuestDb(q) = &ok[0].kind else {
        panic!("not a QuestDB connection")
    };
    assert_eq!(q.user.as_deref(), Some("admin"));
    assert!(
        parse("[x]\ntype = questdb\nhost = h\npassword = p\n")
            .unwrap_err()
            .contains("QUESTDB_PASSWORD")
    );
    assert!(
        parse("[x]\ntype = questdb\nhost = h\nwrite = on\n")
            .unwrap_err()
            .contains("only reads")
    );
}
