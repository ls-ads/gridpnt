//! Apache Druid against a loopback SQL API. (DB-027)

#[path = "common/druid_mock.rs"]
mod druid_mock;
#[path = "common/http_mock.rs"]
mod http_mock;

use std::thread;
use std::time::Duration;

use druid_mock::{AUTH, FakeDruid};
use gridpnt::backend::druid::{Credentials, Druid};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;

fn open_with(server: &FakeDruid, auth: &str, pins: &[&str]) -> Druid {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(auth.to_string()),
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    Druid::new("events".into(), creds, &pins)
}

fn open(server: &FakeDruid) -> Druid {
    open_with(server, AUTH, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn the_catalog_comes_from_information_schema_with_bound_names() {
    let server = FakeDruid::start();
    let mut druid = open(&server);
    let schemas = druid.children(&[]).unwrap();
    let names: Vec<&str> = schemas.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["druid", "lookup", "sys"]);
    assert!(schemas.iter().all(|n| n.kind == NodeKind::Schema));
    let tables = druid.children(&["druid".into()]).unwrap();
    let adults = tables.iter().find(|n| n.name == "adults").unwrap();
    assert_eq!(adults.kind, NodeKind::View);
    let columns = druid.children(&["druid".into(), "people".into()]).unwrap();
    let details: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        details,
        [
            ("__time", "timestamp not null"),
            ("id", "bigint not null"),
            ("name", "varchar")
        ]
    );
    // Names travel as bound parameters, never inside the SQL text.
    let last = server.queries().pop().unwrap();
    assert_eq!(
        last["parameters"][0],
        serde_json::json!({"type": "VARCHAR", "value": "druid"})
    );
    assert_eq!(last["parameters"][1]["value"], "people");
    assert!(!last["query"].as_str().unwrap().contains("people"));
}

#[test]
fn pins_limit_schemas_and_tables() {
    let server = FakeDruid::start();
    let mut druid = open_with(&server, AUTH, &["druid.people"]);
    let schemas = druid.children(&[]).unwrap();
    assert_eq!(schemas.len(), 1);
    let tables = druid.children(&["druid".into()]).unwrap();
    let names: Vec<&str> = tables.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["people"]);
}

#[test]
fn queries_ask_druid_to_stop_one_row_past_the_cap() {
    let server = FakeDruid::start();
    let mut druid = open(&server);
    let rs = exec::run_within(&mut druid, "SELECT many_rows", &limits(5)).unwrap();
    assert_eq!(rs.rows.len(), 5);
    assert!(rs.truncated);
    let body = server.queries().pop().unwrap();
    assert_eq!(body["resultFormat"], "arrayLines");
    assert_eq!(body["header"], true);
    assert_eq!(body["sqlTypesHeader"], true);
    assert_eq!(body["context"]["sqlOuterLimit"], 6);
    assert!(body["context"]["timeout"].as_u64().unwrap() <= 10_000);
    assert!(body["context"]["sqlQueryId"].as_str().unwrap().starts_with("gridpnt-"));
    let typed = exec::run(&mut druid, "SELECT typed_sample").unwrap();
    assert_eq!(
        typed.column_types,
        ["BIGINT", "VARCHAR", "DOUBLE", "VARCHAR", "VARCHAR"]
    );
    assert_eq!(typed.rows[0][0], Value::Integer(1));
    assert_eq!(typed.rows[0][2], Value::Real(9.5));
}

#[test]
fn a_reply_cut_short_is_an_error_not_a_short_result() {
    let server = FakeDruid::start();
    let mut druid = open(&server);
    let error = exec::run(&mut druid, "SELECT cut_short").unwrap_err();
    assert!(error.starts_with("[Druid truncated]"), "{error}");
}

#[test]
fn errors_carry_druids_category_and_authentication_gets_a_hint() {
    let server = FakeDruid::start();
    let mut druid = open(&server);
    let error = exec::run(&mut druid, "SELECT * FROM nosuch").unwrap_err();
    assert!(
        error.starts_with("[Druid INVALID_INPUT] Object 'nosuch' not found"),
        "{error}"
    );
    let mut stranger = open_with(&server, "Basic d3Jvbmc6d3Jvbmc=", &[]);
    let error = exec::run(&mut stranger, "SELECT 1").unwrap_err();
    assert!(error.starts_with("[Druid UNAUTHORIZED]"), "{error}");
    assert!(error.contains("DRUID_PASSWORD"), "{error}");
}

#[test]
fn cancel_asks_druid_to_stop_that_query() {
    let server = FakeDruid::start();
    let mut druid = open(&server);
    let cancel = druid.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        cancel();
    });
    assert_eq!(exec::run(&mut druid, "SELECT slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    let id = server.queries().pop().unwrap()["context"]["sqlQueryId"]
        .as_str()
        .unwrap()
        .to_string();
    let stopped = (0..200).any(|_| {
        thread::sleep(Duration::from_millis(10));
        server
            .requests()
            .iter()
            .any(|r| r.method == "DELETE" && r.path == format!("/druid/v2/sql/{id}"))
    });
    assert!(stopped, "no DELETE for {id}");
    assert!(exec::run(&mut druid, "SELECT 1").is_ok());
}

#[test]
fn writes_are_refused_before_druid_sees_them() {
    let server = FakeDruid::start();
    let mut druid = open(&server);
    for bad in [
        "INSERT INTO people SELECT 1",
        "REPLACE INTO people OVERWRITE ALL SELECT 1",
    ] {
        let error = druid.query(bad, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{bad}: {error}");
    }
    assert!(server.queries().is_empty());
    assert!(!druid.supports_sql_profiling());
}

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[events]\ntype = druid\nhost = https://druid.example.com\nuser = analyst\npin = druid\n").unwrap();
    let config::Kind::Druid(d) = &ok[0].kind else {
        panic!("not a Druid connection")
    };
    assert_eq!(d.user.as_deref(), Some("analyst"));
    assert_eq!(d.pins, ["druid"]);
    assert!(
        parse("[x]\ntype = druid\nhost = h\npassword = p\n")
            .unwrap_err()
            .contains("DRUID_PASSWORD")
    );
    assert!(
        parse("[x]\ntype = druid\nhost = h\nwrite = on\n")
            .unwrap_err()
            .contains("only reads")
    );
    assert!(parse("[x]\ntype = druid\n").unwrap_err().contains("host"));
    // Plain HTTP goes only to this machine unless sslmode = disable.
    let remote = parse("[x]\ntype = druid\nhost = http://druid.example.com\n").unwrap();
    let config::Kind::Druid(d) = &remote[0].kind else {
        panic!()
    };
    assert!(Credentials::from_config(d).is_err());
}
