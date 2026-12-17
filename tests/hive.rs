//! Hive, Spark and Impala against a loopback HiveServer2. (DB-029)

#[path = "common/hive_mock.rs"]
mod hive_mock;
#[path = "common/http_mock.rs"]
mod http_mock;

use std::thread;
use std::time::Duration;

use gridpnt::backend::hive::{Hive, TransportKind};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config::{self, HiveFlavor, HiveTransport};
use gridpnt::exec;
use hive_mock::{FakeHive, Mode, PASSWORD};

fn open(server: &FakeHive) -> Hive {
    Hive::new("warehouse".into(), server.endpoint(PASSWORD), Some("sales".into()), &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn the_catalog_comes_from_the_metadata_operations() {
    let server = FakeHive::start(Mode::Sasl);
    let mut hive = open(&server);
    let schemas = hive.children(&[]).unwrap();
    let names: Vec<&str> = schemas.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["default", "sales"]);
    let tables = hive.children(&["sales".into()]).unwrap();
    let kinds: Vec<(&str, NodeKind)> = tables.iter().map(|n| (n.name.as_str(), n.kind)).collect();
    assert_eq!(
        kinds,
        [
            ("adults", NodeKind::View),
            ("people", NodeKind::Table),
            ("vault", NodeKind::Table),
            ("we\"ird", NodeKind::Table)
        ]
    );
    let columns = hive.children(&["sales".into(), "people".into()]).unwrap();
    let details: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        details,
        [
            ("id", "int pk not null"),
            // Declared foreign keys, informational in Hive (CAT-004): in
            // another schema named in full, in the same one by table.
            ("name", "string fk -> default.names.name"),
            ("amount", "decimal(10,2) fk -> vault.secret")
        ]
    );
    // The session started in the configured database.
    assert_eq!(server.opened()[0], ("analyst".to_string(), Some("sales".to_string())));
}

#[test]
fn results_are_fetched_in_pages_to_one_row_past_the_cap() {
    let server = FakeHive::start(Mode::Sasl);
    let mut hive = open(&server);
    let rs = exec::run_within(&mut hive, "SELECT many_rows", &limits(1200)).unwrap();
    assert_eq!(rs.rows.len(), 1200);
    assert!(rs.truncated);
    assert_eq!(rs.rows[1199][0], Value::Integer(1200));
    let exact = exec::run_within(&mut hive, "SELECT exact_five", &limits(5)).unwrap();
    assert_eq!(exact.rows.len(), 5);
    assert!(!exact.truncated);
    let typed = exec::run(&mut hive, "SELECT amount, ok FROM typed").unwrap();
    assert_eq!(typed.column_types, ["DECIMAL", "BOOLEAN"]);
    assert_eq!(
        typed.rows[0],
        [Value::Decimal("12.50".into()), Value::Text("true".into())]
    );
    assert_eq!(typed.rows[1][0], Value::Null);
}

#[test]
fn every_transport_reaches_the_server() {
    for mode in [Mode::Sasl, Mode::NoSasl, Mode::Http] {
        let server = FakeHive::start(mode);
        let mut hive = open(&server);
        let rs = exec::run(&mut hive, "SELECT typed_sample").unwrap_or_else(|e| panic!("{mode:?}: {e}"));
        assert_eq!(rs.rows[0][1], Value::Text("Ada".into()), "{mode:?}");
        assert_eq!(rs.rows[0][3], Value::Blob(2), "{mode:?}");
    }
}

#[test]
fn a_wrong_password_fails_the_login_with_a_fixed_prefix() {
    for mode in [Mode::Sasl, Mode::Http] {
        let server = FakeHive::start(mode);
        let mut hive = Hive::new("w".into(), server.endpoint("nope"), None, &[]);
        let error = exec::run(&mut hive, "SELECT 1").unwrap_err();
        let expected = if mode == Mode::Sasl {
            "[Hive auth]"
        } else {
            "[Hive http_401]"
        };
        assert!(error.starts_with(expected), "{mode:?}: {error}");
    }
}

#[test]
fn errors_carry_the_sqlstate_without_the_stack_trace() {
    let server = FakeHive::start(Mode::Sasl);
    let mut hive = open(&server);
    let error = exec::run(&mut hive, "SELECT * FROM nosuch").unwrap_err();
    assert!(
        error.starts_with("[Hive 42S02] Error while compiling statement"),
        "{error}"
    );
    assert!(!error.contains("\tat "), "{error}");
}

#[test]
fn a_forgotten_session_is_opened_again_once() {
    let server = FakeHive::start(Mode::Sasl);
    let mut hive = open(&server);
    exec::run(&mut hive, "SELECT 1").unwrap();
    server.expire_sessions();
    exec::run(&mut hive, "SELECT 1").unwrap();
    assert_eq!(server.opened().len(), 2);
}

#[test]
fn cancel_cancels_the_operation_on_the_server() {
    let server = FakeHive::start(Mode::Sasl);
    let mut hive = open(&server);
    let cancel = hive.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(exec::run(&mut hive, "SELECT slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    let cancelled = (0..200).any(|_| {
        thread::sleep(Duration::from_millis(10));
        server.cancelled() > 0
    });
    assert!(cancelled, "no CancelOperation");
    assert!(exec::run(&mut hive, "SELECT 1").is_ok());
    // A timeout cancels too.
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(300),
    };
    let error = exec::run_within(&mut hive, "SELECT slow_query", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    let cancelled = (0..200).any(|_| {
        thread::sleep(Duration::from_millis(10));
        server.cancelled() > 1
    });
    assert!(cancelled, "no CancelOperation after the timeout");
}

#[test]
fn writes_are_refused_before_the_server_sees_them() {
    let server = FakeHive::start(Mode::Sasl);
    let mut hive = open(&server);
    for bad in [
        "INSERT INTO people VALUES (1)",
        "DROP TABLE people",
        "SELECT 1; DROP TABLE people",
    ] {
        let error = hive.query(bad, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{bad}: {error}");
    }
    assert!(server.statements().is_empty());
}

#[test]
fn connections_pick_ports_transports_and_logins_per_engine() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let hive = |text: &str| match parse(text).unwrap().remove(0).kind {
        config::Kind::Hive(h) => h,
        _ => panic!("not a HiveServer2 connection"),
    };
    let h = hive("[w]\ntype = hive\nhost = hive.example.com\nuser = analyst\ndatabase = sales\n");
    assert_eq!(
        (h.flavor, h.transport.clone()),
        (HiveFlavor::Hive, HiveTransport::Binary { sasl: true })
    );
    let i = hive("[w]\ntype = impala\nhost = impala.example.com\n");
    assert_eq!(i.transport, HiveTransport::Binary { sasl: false });
    assert_eq!(i.flavor.default_port(false), 21050);
    let s = hive("[w]\ntype = spark\nhost = https://spark.example.com:10001\n");
    assert_eq!(
        s.transport,
        HiveTransport::Http {
            path: "cliservice".into()
        }
    );
    // The HTTP URL gets the path unless it has one.
    let backend = Hive::from_config("s".into(), &s);
    assert!(backend.is_ok());
    assert!(parse("[w]\ntype = hive\nhost = https://h\ntransport = binary\n").is_err());
    assert!(
        parse("[w]\ntype = hive\nhost = h\npassword = p\n")
            .unwrap_err()
            .contains("HIVE_PASSWORD")
    );
    assert!(
        parse("[w]\ntype = hive\nhost = h\nwrite = on\n")
            .unwrap_err()
            .contains("only reads")
    );
    assert!(parse("[w]\ntype = hive\nhost = h\ndatabase = a;b\n").is_err());
    assert!(parse("[w]\ntype = hive\nhost = h\ntransport = carrier-pigeon\n").is_err());
    // Plain HTTP goes only to this machine.
    let remote = hive("[w]\ntype = hive\nhost = http://hive.example.com\n");
    assert!(Hive::from_config("r".into(), &remote).is_err());
    let _ = TransportKind::Binary { sasl: true };
}
