//! Cloudflare D1 against a loopback API server. (DB-026)

#[path = "common/d1_mock.rs"]
mod d1_mock;

use std::thread;
use std::time::Duration;

use d1_mock::{FakeD1, SERVER_SECRET, TOKEN};
use gridpnt::backend::d1::{Credentials, D1};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;

fn open_with(server: &FakeD1, token: &str, pins: &[String]) -> D1 {
    let creds = Credentials {
        tls: Default::default(),
        database_url: server.database_url(),
        authorization: Some(format!("Bearer {token}")),
        trust_server_certificate: false,
    };
    D1::new("edge".into(), creds, pins)
}

fn open(server: &FakeD1) -> D1 {
    open_with(server, TOKEN, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn catalog_lists_tables_views_and_columns_with_keys() {
    let server = FakeD1::start();
    let mut d1 = open(&server);
    let relations: Vec<(String, NodeKind)> = d1
        .children(&[])
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.kind))
        .collect();
    assert_eq!(
        relations,
        [
            ("adults".to_string(), NodeKind::View),
            ("people".to_string(), NodeKind::Table),
            ("we\"ird".to_string(), NodeKind::Table)
        ]
    );
    let columns: Vec<(String, String)> = d1
        .children(&["people".into()])
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.detail))
        .collect();
    assert_eq!(
        columns,
        [
            ("id".to_string(), "integer pk".to_string()),
            ("name".to_string(), "text not null".to_string()),
            ("team_id".to_string(), "integer fk -> teams.id".to_string()),
        ]
    );
    let pinned = open_with(&server, TOKEN, &["people".to_string()])
        .children(&[])
        .unwrap();
    assert_eq!(pinned.len(), 1);
    // Every request carries the token and goes to the database's /raw.
    assert!(
        server
            .requests()
            .iter()
            .all(|r| r.authorization.as_deref() == Some("Bearer test-token"))
    );
    assert!(
        server
            .requests()
            .iter()
            .all(|r| r.path.ends_with("/d1/database/0000-db/raw"))
    );
}

#[test]
fn values_keep_their_types_and_the_cap_is_exact() {
    let server = FakeD1::start();
    let mut d1 = open(&server);
    let typed = exec::run(&mut d1, "SELECT typed_sample").unwrap();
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
    let capped = exec::run_within(&mut d1, "SELECT many_rows", &limits(5)).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (5, true));
    let exact = exec::run_within(&mut d1, "SELECT exact_five", &limits(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));
}

#[test]
fn errors_carry_cloudflare_codes() {
    let server = FakeD1::start();
    let mut d1 = open(&server);
    let error = exec::run(&mut d1, "SELECT * FROM nosuch").unwrap_err();
    assert!(error.starts_with("[D1 7500] "), "{error}");
    assert!(error.contains(SERVER_SECRET), "the TUI shows the server's message");
    let mut wrong = open_with(&server, "nope", &[]);
    let error = exec::run(&mut wrong, "SELECT 1").unwrap_err();
    assert!(error.starts_with("[D1 10000] "), "{error}");
}

#[test]
fn writes_never_reach_the_server() {
    let server = FakeD1::start();
    let mut d1 = open(&server);
    for text in [
        "INSERT INTO people VALUES (1)",
        "UPDATE people SET name = 'x'",
        "DELETE FROM people",
        "DROP TABLE people",
        "SELECT 1; DELETE FROM people",
        "PRAGMA foreign_keys = OFF",
        "ATTACH DATABASE 'x' AS y",
    ] {
        let error = exec::run(&mut d1, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        assert!(d1.query(text, &limits(10)).is_err(), "{text}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn cancel_and_timeout_stop_waiting_and_the_connection_stays_usable() {
    let server = FakeD1::start();
    let mut d1 = open(&server);
    let cancel = d1.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(exec::run(&mut d1, "SELECT slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(200),
    };
    let error = exec::run_within(&mut d1, "SELECT slow_query", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(exec::run(&mut d1, "SELECT 1").is_ok());
}

#[test]
fn settings_parse_and_refuse_secrets_writes_and_odd_ids() {
    let parse = |body: &str| config::connections(&config::parse_ini(&format!("[e]\n{body}")));
    let parsed = parse("type = d1\naccount_id = abc123\ndatabase_id = 0123-abcd\npin = users").unwrap();
    let config::Kind::D1(d1) = &parsed[0].kind else {
        panic!("not a D1 connection: {:?}", parsed[0].kind);
    };
    assert_eq!(
        (d1.account_id.as_str(), d1.database_id.as_str()),
        ("abc123", "0123-abcd")
    );
    assert_eq!(d1.pins, ["users"]);
    assert!(matches!(
        &parse("type = cloudflare-d1\naccount_id = a\ndatabase_id = b").unwrap()[0].kind,
        config::Kind::D1(_)
    ));
    for (body, needle) in [
        (
            "type = d1\naccount_id = a\ndatabase_id = b\napi_token = x",
            "CLOUDFLARE_API_TOKEN",
        ),
        ("type = d1\naccount_id = a\ndatabase_id = b\nwrite = on", "only reads"),
        ("type = d1\ndatabase_id = b", "needs `account_id"),
        ("type = d1\naccount_id = a", "needs `database_id"),
        (
            "type = d1\naccount_id = a/../x\ndatabase_id = b",
            "invalid `account_id`",
        ),
        (
            "type = d1\naccount_id = a\ndatabase_id = b?x=1",
            "invalid `database_id`",
        ),
    ] {
        let error = parse(body).unwrap_err();
        assert!(error.contains(needle), "{body}: {error}");
    }
}
