//! Teradata Vantage against a loopback Query Service. (DB-030)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/teradata_mock.rs"]
mod teradata_mock;

use std::thread;
use std::time::Duration;

use gridpnt::backend::enterprise::EnterpriseBackend;
use gridpnt::backend::teradata::QueryService;
use gridpnt::backend::{Backend, Limits, NodeKind, RowLimit, Value};
use gridpnt::config;
use gridpnt::{exec, guard, worker};
use teradata_mock::{ACCEPT, AUTH, FakeTeradata, SYSTEM};

fn open_with(server: &FakeTeradata, pins: &[&str], write: bool) -> EnterpriseBackend {
    let pins = pins.iter().map(|p| p.to_string()).collect();
    QueryService::new(&server.url(), SYSTEM, AUTH).into_backend("td".into(), pins, write)
}

fn open(server: &FakeTeradata) -> EnterpriseBackend {
    open_with(server, &[], false)
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn the_catalog_comes_from_the_dbc_views() {
    let server = FakeTeradata::start();
    let mut td = open(&server);
    let databases = td.children(&[]).unwrap();
    let names: Vec<&str> = databases.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["hr", "sales"]);
    let tables = td.children(&["sales".into()]).unwrap();
    let adults = tables.iter().find(|n| n.name == "adults").unwrap();
    assert_eq!(adults.kind, NodeKind::View);
    let columns = td.children(&["sales".into(), "people".into()]).unwrap();
    let details: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        details,
        [
            ("id", "integer pk not null"),
            ("name", "varchar(100)"),
            ("team_id", "integer fk -> sales.teams.id")
        ]
    );
}

/// Teradata has no `LIMIT`: the `Y` key's query reads the first rows with
/// `TOP`, and passes the read-only check.
#[test]
fn the_y_key_skeleton_reads_the_first_rows_with_top() {
    let server = FakeTeradata::start();
    let mut td = open(&server);
    assert_eq!(td.row_limit(), RowLimit::Top);
    let sql = worker::select_skeleton(&mut td, None, &["sales".into(), "people".into()]).unwrap();
    assert_eq!(
        sql,
        "SELECT TOP 100\n    \"id\",\n    \"name\",\n    \"team_id\"\nFROM \"sales\".\"people\""
    );
    assert!(guard::classify(&sql).allowed_read_only(), "{sql}");
}

#[test]
fn queries_ask_for_one_row_past_the_cap_with_a_timeout_and_a_tag() {
    let server = FakeTeradata::start();
    let mut td = open(&server);
    let rs = exec::run_within(&mut td, "SELECT many_rows", &limits(5)).unwrap();
    assert_eq!(rs.rows.len(), 5);
    assert!(rs.truncated);
    let body = server.queries().pop().unwrap();
    assert_eq!(body["format"], "array");
    assert_eq!(body["include_columns"], true);
    assert_eq!(body["row_limit"], 6);
    assert_eq!(body["query_timeout"], 10);
    assert!(body["client_id"].as_str().unwrap().starts_with("gridpnt-"));
    assert_eq!(body["query_bands"]["ApplicationName"], "gridpnt");
    let request = server.requests().pop().unwrap();
    assert_eq!(request.header("accept"), Some(ACCEPT));
    assert_eq!(request.path, format!("/systems/{SYSTEM}/queries"));
    let typed = exec::run(&mut td, "SELECT typed_sample").unwrap();
    assert_eq!(typed.column_types[3], "VARBYTE");
    assert_eq!(typed.rows[0][3], Value::Blob(2));
    let exact = exec::run_within(&mut td, "SELECT exact_five", &limits(5)).unwrap();
    assert!(!exact.truncated);
}

#[test]
fn errors_carry_teradatas_code_even_from_its_trailing_comma_json() {
    let server = FakeTeradata::start();
    let mut td = open(&server);
    let error = exec::run(&mut td, "SELECT * FROM nosuch").unwrap_err();
    assert!(
        error.starts_with("[Teradata 3807] Object 'nosuch' does not exist."),
        "{error}"
    );
    let mut stranger = QueryService::new(&server.url(), SYSTEM, "Basic eDp5").into_backend("x".into(), vec![], false);
    let error = exec::run(&mut stranger, "SELECT 1").unwrap_err();
    assert!(error.starts_with("[Teradata http_401]"), "{error}");
}

#[test]
fn cancel_finds_the_query_by_its_tag_and_aborts_it() {
    let server = FakeTeradata::start();
    let mut td = open(&server);
    let cancel = td.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(exec::run(&mut td, "SELECT slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    let aborted = (0..200).any(|_| {
        thread::sleep(Duration::from_millis(10));
        !server.aborted().is_empty()
    });
    assert!(aborted, "the query was not aborted");
    assert!(exec::run(&mut td, "SELECT 1").is_ok());
}

#[test]
fn guarded_writes_run_only_with_write_on() {
    let server = FakeTeradata::start();
    let update = "UPDATE people SET name = 'x' WHERE id = 1";
    let mut read_only = open(&server);
    assert!(
        read_only
            .query(update, &limits(10))
            .unwrap_err()
            .starts_with("refused (read-only)")
    );
    assert!(read_only.execute_write(update, &limits(10)).is_err());
    let mut writer = open_with(&server, &[], true);
    let rs = writer.execute_write(update, &limits(10)).unwrap();
    assert_eq!(rs.rows[0][0], Value::Integer(1));
}

#[test]
fn connections_parse_with_a_system_and_refuse_secrets() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok =
        parse("[td]\ntype = teradata\nhost = qs.example.com\nsystem = tdprod\nuser = dbc\nlog_mech = ldap\n").unwrap();
    let config::Kind::Teradata(t) = &ok[0].kind else {
        panic!("not a Teradata connection")
    };
    let config::Teradata::QueryService { url, system, log_mech } = &t.transport;
    assert_eq!(url, "https://qs.example.com:1443");
    assert_eq!(system, "tdprod");
    assert_eq!(log_mech.as_deref(), Some("LDAP"));
    assert!(
        parse("[x]\ntype = teradata\nhost = h\n")
            .unwrap_err()
            .contains("system")
    );
    assert!(
        parse("[x]\ntype = teradata\nhost = h\nsystem = a/b\n")
            .unwrap_err()
            .contains("system")
    );
    // The refusal lists every mechanism accepted, TD1 among them.
    let refused = parse("[x]\ntype = teradata\nhost = h\nsystem = s\nlog_mech = magic\n").unwrap_err();
    assert!(
        refused.contains("log_mech must be DEFAULT, TD1, TD2, LDAP, KRB5 or JWT"),
        "{refused}"
    );
    assert!(parse("[x]\ntype = teradata\nhost = h\nsystem = s\nlog_mech = td1\n").is_ok());
    assert!(parse("[x]\ntype = teradata\nhost = h\nsystem = s\npassword = p\n").is_err());
    assert!(parse("[x]\ntype = teradata\nhost = http://qs.example.com\nsystem = s\n").is_err());
}
