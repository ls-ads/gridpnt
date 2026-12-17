//! Google Cloud Spanner against a loopback REST server. (DB-025)

#[path = "common/gcp_mock.rs"]
mod gcp_mock;

use std::thread;
use std::time::Duration;

use gcp_mock::{FakeGcp, SERVER_SECRET};
use gridpnt::backend::spanner::{Access, Auth, Database, Spanner};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;

fn open_pinned(server: &FakeGcp, pins: &[String]) -> Spanner {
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
    Spanner::new("ledger".into(), access, database, pins).unwrap()
}

fn open(server: &FakeGcp) -> Spanner {
    open_pinned(server, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn catalog_lists_tables_views_and_keyed_columns() {
    let server = FakeGcp::start();
    let mut spanner = open(&server);
    let relations: Vec<(String, NodeKind)> = spanner
        .children(&[])
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.kind))
        .collect();
    assert_eq!(
        relations,
        [
            ("Select".to_string(), NodeKind::Table),
            ("adults".to_string(), NodeKind::View),
            ("people".to_string(), NodeKind::Table)
        ]
    );
    let columns: Vec<(String, String)> = spanner
        .children(&["people".into()])
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.detail))
        .collect();
    assert_eq!(columns[0].0, "id");
    assert!(columns[0].1.contains("pk"), "{columns:?}");
    assert_eq!(columns[1], ("name".to_string(), "string(max)".to_string()));
    // A declared foreign key shows on its column, pointing at the key it
    // references (CAT-004).
    let keyed: Vec<(String, String)> = spanner
        .children(&["Select".into()])
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.detail))
        .collect();
    assert_eq!(
        keyed,
        [("id".to_string(), "int64 pk not null fk -> people.id".to_string())]
    );
    // Reserved words are quoted the GoogleSQL way, with backticks.
    assert_eq!(
        spanner.preview_sql(&["Select".into()]).unwrap(),
        "SELECT * FROM `Select`"
    );
    // Every statement runs in a single-use read-only transaction.
    assert!(
        server
            .statements()
            .iter()
            .all(|b| b["transaction"] == serde_json::json!({"singleUse": {"readOnly": {"strong": true}}}))
    );
}

#[test]
fn values_keep_their_types_and_streamed_chunks_join() {
    let server = FakeGcp::start();
    let mut spanner = open(&server);
    let typed = exec::run(&mut spanner, "SELECT typed_sample").unwrap();
    assert_eq!(
        typed.rows,
        [vec![
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Blob(2),
            Value::Null
        ]]
    );
    let chunked = exec::run(&mut spanner, "SELECT chunked").unwrap();
    assert_eq!(chunked.rows, [vec![Value::Text("Hello".into()), Value::Integer(2)]]);
}

#[test]
fn the_emulators_framing_reads_the_same() {
    let server = FakeGcp::start();
    server.emulator_framing();
    let mut spanner = open(&server);
    let typed = exec::run(&mut spanner, "SELECT typed_sample").unwrap();
    assert_eq!(typed.rows[0][1], Value::Text("Ada".into()));
    let capped = exec::run_within(&mut spanner, "SELECT many_rows", &limits(5)).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (5, true));
}

#[test]
fn the_row_cap_is_exact() {
    let server = FakeGcp::start();
    let mut spanner = open(&server);
    let capped = exec::run_within(&mut spanner, "SELECT many_rows", &limits(5)).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (5, true));
    let exact = exec::run_within(&mut spanner, "SELECT exact_five", &limits(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));
}

#[test]
fn an_expired_session_is_replaced_once() {
    let server = FakeGcp::start();
    let mut spanner = open(&server);
    assert!(exec::run(&mut spanner, "SELECT 1").is_ok());
    server.expire_sessions();
    assert!(exec::run(&mut spanner, "SELECT 1").is_ok());
}

#[test]
fn errors_carry_googles_status() {
    let server = FakeGcp::start();
    let mut spanner = open(&server);
    let error = exec::run(&mut spanner, "SELECT server_error").unwrap_err();
    assert!(error.starts_with("[Spanner INVALID_ARGUMENT] "), "{error}");
    assert!(error.contains(SERVER_SECRET), "the TUI shows the server's message");
}

#[test]
fn writes_never_reach_the_server() {
    let server = FakeGcp::start();
    let mut spanner = open(&server);
    for text in [
        "DELETE FROM people WHERE true",
        "INSERT INTO people (id) VALUES (1)",
        "UPDATE people SET name = 'x' WHERE true",
        "INSERT OR UPDATE INTO people (id) VALUES (1)",
        "ALTER DATABASE d SET OPTIONS (version_retention_period = '7d')",
        "SELECT 1; DELETE FROM people WHERE true",
    ] {
        let error = exec::run(&mut spanner, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        assert!(spanner.query(text, &limits(10)).is_err(), "{text}");
    }
    assert!(server.statements().is_empty());
}

#[test]
fn cancel_deletes_the_session_and_the_next_query_works() {
    let server = FakeGcp::start();
    let mut spanner = open(&server);
    let cancel = spanner.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        cancel();
    });
    assert_eq!(exec::run(&mut spanner, "SELECT slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    for _ in 0..100 {
        if !server.deleted_sessions().is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !server.deleted_sessions().is_empty(),
        "cancel ends the session on the server"
    );
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(300),
    };
    let error = exec::run_within(&mut spanner, "SELECT slow_query", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(exec::run(&mut spanner, "SELECT 1").is_ok());
}

#[test]
fn settings_parse_and_refuse_secrets_and_writes() {
    let parse = |body: &str| config::connections(&config::parse_ini(&format!("[s]\n{body}")));
    let parsed = parse("type = spanner\nproject = p\ninstance = i\ndatabase = d\npin = people").unwrap();
    let config::Kind::Spanner(s) = &parsed[0].kind else {
        panic!("not a Spanner connection: {:?}", parsed[0].kind);
    };
    assert_eq!(
        (s.project.as_deref(), s.instance.as_str(), s.database.as_str()),
        (Some("p"), "i", "d")
    );
    for (body, needle) in [
        (
            "type = spanner\ninstance = i\ndatabase = d\nprivate_key = x",
            "GOOGLE_APPLICATION_CREDENTIALS",
        ),
        ("type = spanner\ninstance = i\ndatabase = d\nwrite = on", "only reads"),
        ("type = spanner\ndatabase = d", "needs `instance"),
        ("type = spanner\ninstance = i", "needs `database"),
    ] {
        let error = parse(body).unwrap_err();
        assert!(error.contains(needle), "{body}: {error}");
    }
}
