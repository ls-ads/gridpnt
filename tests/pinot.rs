//! Apache Pinot against a loopback Broker and Controller. (DB-027)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/pinot_mock.rs"]
mod pinot_mock;

use std::thread;
use std::time::Duration;

use gridpnt::backend::pinot::{Credentials, Pinot};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use pinot_mock::{AUTH, FakePinot};

fn open_with(server: &FakePinot, controller: bool, multistage: bool, pins: &[&str]) -> Pinot {
    let creds = Credentials {
        tls: Default::default(),
        broker_url: server.url(),
        controller_url: controller.then(|| server.url()),
        authorization: Some(AUTH.to_string()),
        multistage,
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    Pinot::new("metrics".into(), creds, &pins)
}

fn open(server: &FakePinot) -> Pinot {
    open_with(server, true, false, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn tables_and_schemas_come_from_the_controller() {
    let server = FakePinot::start();
    let mut pinot = open(&server);
    let tables = pinot.children(&[]).unwrap();
    let names: Vec<&str> = tables.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["numbers", "people", "vault", "we\"ird"]);
    assert!(tables.iter().all(|n| n.kind == NodeKind::Table && n.has_children));
    let columns = pinot.children(&["people".into()]).unwrap();
    let details: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        details,
        [
            ("id", "int · dimension · primary key"),
            ("name", "string · dimension"),
            ("tags", "string[] · dimension"),
            ("score", "double · metric"),
            ("joined", "timestamp · date-time"),
        ]
    );
    let pinned = open_with(&server, true, false, &["people"]).children(&[]).unwrap();
    assert_eq!(pinned.len(), 1);
}

#[test]
fn without_a_controller_the_catalog_says_what_to_set() {
    let server = FakePinot::start();
    let mut pinot = open_with(&server, false, false, &[]);
    let error = pinot.children(&[]).unwrap_err();
    assert!(error.contains("controller = "), "{error}");
    // Queries still work against the Broker.
    assert!(exec::run(&mut pinot, "SELECT 1").is_ok());
}

#[test]
fn queries_carry_a_timeout_a_tag_and_the_engine() {
    let server = FakePinot::start();
    let mut pinot = open_with(&server, true, true, &[]);
    let typed = exec::run(&mut pinot, "SELECT typed_sample").unwrap();
    assert_eq!(typed.column_types, ["LONG", "STRING", "DOUBLE", "BYTES", "STRING"]);
    assert_eq!(typed.rows[0][0], Value::Integer(1));
    assert_eq!(typed.rows[0][3], Value::Blob(2));
    let options = server.queries().pop().unwrap()["queryOptions"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(options.starts_with("timeoutMs="), "{options}");
    assert!(options.contains(";clientQueryId=gridpnt-"), "{options}");
    assert!(options.ends_with(";useMultistageEngine=true"), "{options}");
}

#[test]
fn rows_past_the_cap_are_dropped_and_previews_ask_for_their_rows() {
    let server = FakePinot::start();
    let mut pinot = open(&server);
    let rs = exec::run_within(&mut pinot, "SELECT many_rows LIMIT 20", &limits(5)).unwrap();
    assert_eq!(rs.rows.len(), 5);
    assert!(rs.truncated);
    let preview = pinot.preview_sql(&["people".into()]).unwrap();
    assert_eq!(preview, "SELECT * FROM \"people\" LIMIT 100");
    assert_eq!(exec::run(&mut pinot, &preview).unwrap().rows.len(), 3);
}

#[test]
fn exceptions_are_errors_with_pinots_code_and_no_stack_trace() {
    let server = FakePinot::start();
    let mut pinot = open(&server);
    let error = exec::run(&mut pinot, "SELECT * FROM nosuch").unwrap_err();
    assert!(error.starts_with("[Pinot 190] TableDoesNotExistError"), "{error}");
    assert!(!error.contains("\tat "), "{error}");
    let error = exec::run(&mut pinot, "SELECT bad syntax here").unwrap_err();
    assert!(error.starts_with("[Pinot 150] SQLParsingError"), "{error}");
}

#[test]
fn cancel_asks_the_broker_to_stop_that_query() {
    let server = FakePinot::start();
    let mut pinot = open(&server);
    let cancel = pinot.canceller();
    // Cancel once the broker has the query, however slow the machine is.
    thread::scope(|scope| {
        scope.spawn(|| {
            while server.queries().is_empty() {
                thread::sleep(Duration::from_millis(5));
            }
            cancel();
        });
        assert_eq!(exec::run(&mut pinot, "SELECT slow_query").unwrap_err(), "cancelled");
    });
    let options = server.queries().pop().unwrap()["queryOptions"]
        .as_str()
        .unwrap()
        .to_string();
    let id = options
        .split("clientQueryId=")
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let stopped = (0..200).any(|_| {
        thread::sleep(Duration::from_millis(10));
        server
            .requests()
            .iter()
            .any(|r| r.method == "DELETE" && r.path == format!("/clientQuery/{id}"))
    });
    assert!(stopped, "no DELETE for {id}");
    assert!(exec::run(&mut pinot, "SELECT 1").is_ok());
}

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse(
        "[m]\ntype = pinot\nhost = https://broker.example.com\ncontroller = https://pinot.example.com\nmultistage = on\n",
    )
    .unwrap();
    let config::Kind::Pinot(p) = &ok[0].kind else {
        panic!("not a Pinot connection")
    };
    assert!(p.multistage);
    assert_eq!(p.controller.as_deref(), Some("https://pinot.example.com"));
    assert!(
        parse("[x]\ntype = pinot\nhost = h\ntoken = t\n")
            .unwrap_err()
            .contains("PINOT_TOKEN")
    );
    assert!(
        parse("[x]\ntype = pinot\nhost = h\nwrite = on\n")
            .unwrap_err()
            .contains("only reads")
    );
    assert!(parse("[x]\ntype = pinot\nhost = h\nmultistage = maybe\n").is_err());
}
