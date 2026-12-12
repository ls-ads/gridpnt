//! Amazon DynamoDB against a loopback server. (DB-022)

#[path = "common/dynamodb_mock.rs"]
mod dynamodb_mock;

use std::thread;
use std::time::Duration;

use dynamodb_mock::{FakeDynamo, SERVER_SECRET};
use gridpnt::backend::cloud_auth::AwsCredentials;
use gridpnt::backend::dynamodb::{Credentials, DynamoDb, SCAN_WARNING};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;

fn open_pinned(server: &FakeDynamo, pins: &[String]) -> DynamoDb {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        region: "us-east-1".into(),
        aws: AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
        },
        trust_server_certificate: false,
    };
    DynamoDb::new("ddb".into(), creds, pins)
}

fn open(server: &FakeDynamo) -> DynamoDb {
    open_pinned(server, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn catalog_pages_through_tables_and_shows_keys_first() {
    let server = FakeDynamo::start();
    let mut ddb = open(&server);
    let tables: Vec<String> = ddb.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(tables, dynamodb_mock::tables().into_keys().collect::<Vec<_>>());
    let pinned: Vec<String> = open_pinned(&server, &["people".to_string()])
        .children(&[])
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(pinned, ["people"]);
    let columns: Vec<(String, NodeKind, String)> = ddb
        .children(&["people".into()])
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.kind, n.detail))
        .collect();
    let names: Vec<&str> = columns.iter().map(|(n, _, _)| n.as_str()).collect();
    assert_eq!(names, ["id", "since", "city", "big", "name", "tags"]);
    assert_eq!(columns[0].2, "S · partition key");
    assert_eq!(columns[1].2, "N · sort key");
    assert_eq!(columns[2].2, "S · key of index by_city");
    assert!(columns.iter().all(|(_, kind, _)| *kind == NodeKind::Column));
    // Every request is signed with SigV4.
    assert!(server.requests().iter().all(|r| r.signed));
}

#[test]
fn values_keep_their_types_and_exact_numbers() {
    let server = FakeDynamo::start();
    let mut ddb = open(&server);
    let result = exec::run(&mut ddb, "SELECT * FROM \"people\"").unwrap();
    assert_eq!(result.columns, ["id", "since", "big", "name", "tags", "city"]);
    assert_eq!(
        result.rows[0],
        [
            Value::Text("1".into()),
            Value::Integer(2020),
            Value::Decimal("12345678901234567890.5".into()),
            Value::Text("Ada".into()),
            Value::Text(r#"["x"]"#.into()),
            Value::Null,
        ]
    );
    assert_eq!(result.column_types[1], "N");
}

#[test]
fn pages_ask_for_only_the_rows_still_needed() {
    let server = FakeDynamo::start();
    let mut ddb = open(&server);
    let capped = exec::run_within(&mut ddb, "SELECT * FROM \"many_rows\"", &limits(5)).unwrap();
    assert_eq!(capped.rows.len(), 5);
    assert!(capped.truncated);
    let exact = exec::run_within(&mut ddb, "SELECT * FROM \"exact_five\"", &limits(5)).unwrap();
    assert_eq!(exact.rows.len(), 5);
    assert!(!exact.truncated);
    let limits_sent: Vec<u64> = server
        .statements()
        .iter()
        .filter(|b| {
            b["Statement"].as_str().unwrap().contains("rows\"") || b["Statement"].as_str().unwrap().contains("five")
        })
        .map(|b| b["Limit"].as_u64().unwrap())
        .collect();
    assert_eq!(limits_sent, [6, 6]);
    // A bigger cap pages through NextToken until the table ends.
    let all = exec::run_within(&mut ddb, "SELECT * FROM \"many_rows\"", &limits(7)).unwrap();
    assert_eq!((all.rows.len(), all.truncated), (7, true));
}

#[test]
fn a_filter_without_the_partition_key_is_refused_once() {
    let server = FakeDynamo::start();
    let mut ddb = open(&server);
    let scan = "SELECT * FROM \"people\" WHERE \"name\" = 'Ada'";
    assert_eq!(exec::run(&mut ddb, scan).unwrap_err(), SCAN_WARNING);
    let ran = server.statements().len();
    assert_eq!(ran, 0, "the warning comes before anything runs");
    assert!(exec::run(&mut ddb, scan).is_ok(), "running it again goes ahead");
    // A key condition, or no filter at all, never warns.
    for text in [
        "SELECT * FROM \"people\" WHERE \"id\" = '1'",
        "SELECT * FROM \"people\" WHERE id IN ['1', '2'] AND \"name\" = 'Ada'",
        "SELECT * FROM \"people\".\"by_city\" WHERE city = 'Paris'",
        "SELECT * FROM \"people\"",
    ] {
        assert!(exec::run(&mut ddb, text).is_ok(), "{text}");
    }
    // The index's own partition key is what counts there.
    let index_scan = "SELECT * FROM \"people\".\"by_city\" WHERE \"id\" = '1'";
    assert_eq!(exec::run(&mut ddb, index_scan).unwrap_err(), SCAN_WARNING);
}

#[test]
fn writes_never_reach_the_server() {
    let server = FakeDynamo::start();
    let mut ddb = open(&server);
    for text in [
        "INSERT INTO \"people\" VALUE {'id': 'x'}",
        "UPDATE \"people\" SET name = 'x' WHERE id = '1'",
        "DELETE FROM \"people\" WHERE id = '1'",
        "SELECT * FROM \"people\"; DELETE FROM \"people\" WHERE id = '1'",
    ] {
        let error = exec::run(&mut ddb, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        assert!(ddb.query(text, &limits(10)).is_err(), "{text}");
    }
    assert!(server.statements().is_empty());
}

#[test]
fn errors_carry_the_exception_name() {
    let server = FakeDynamo::start();
    let mut ddb = open(&server);
    let error = exec::run(&mut ddb, "SELECT * FROM \"nosuch\"").unwrap_err();
    assert!(error.starts_with("[DynamoDB ResourceNotFoundException] "), "{error}");
    let error = exec::run(&mut ddb, "SELECT * FROM \"server_error\"").unwrap_err();
    assert!(error.starts_with("[DynamoDB ValidationException] "), "{error}");
    assert!(error.contains(SERVER_SECRET), "the TUI shows the server's message");
}

#[test]
fn cancel_and_timeout_stop_waiting_and_the_connection_stays_usable() {
    let server = FakeDynamo::start();
    let mut ddb = open(&server);
    let cancel = ddb.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(
        exec::run(&mut ddb, "SELECT * FROM \"slow_query\"").unwrap_err(),
        "cancelled"
    );
    killer.join().unwrap();
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(200),
    };
    let error = exec::run_within(&mut ddb, "SELECT * FROM \"slow_query\"", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(exec::run(&mut ddb, "SELECT * FROM \"health\"").is_ok());
}

#[test]
fn settings_parse_and_refuse_secrets_and_writes() {
    let parse = |body: &str| config::connections(&config::parse_ini(&format!("[d]\n{body}")));
    let parsed = parse("type = dynamodb\nregion = eu-west-1\nprofile = reader\npin = orders").unwrap();
    let config::Kind::DynamoDb(ddb) = &parsed[0].kind else {
        panic!("not a DynamoDB connection: {:?}", parsed[0].kind);
    };
    assert_eq!(
        (ddb.region.as_deref(), ddb.profile.as_deref(), ddb.host.as_deref()),
        (Some("eu-west-1"), Some("reader"), None)
    );
    assert_eq!(ddb.pins, ["orders"]);
    for (body, needle) in [
        ("type = dynamodb\naws_secret_access_key = x", "AWS"),
        ("type = dynamodb\nsecret_access_key = x", "AWS"),
        ("type = dynamodb\nsession_token = x", "AWS"),
        ("type = dynamodb\nwrite = on", "only reads"),
    ] {
        let error = parse(body).unwrap_err();
        assert!(error.contains(needle), "{body}: {error}");
    }
}

#[test]
fn a_local_endpoint_works_without_aws_credentials_but_remote_plain_http_is_refused() {
    let cfg = |host: &str| config::DynamoDb {
        tls: Default::default(),
        region: Some("us-east-1".into()),
        profile: None,
        host: Some(host.into()),
        sslmode: None,
        trust_server_certificate: false,
        pins: Vec::new(),
    };
    let local = Credentials::from_config(&cfg("http://127.0.0.1:8000")).unwrap();
    assert_eq!(local.base_url, "http://127.0.0.1:8000");
    assert!(Credentials::from_config(&cfg("http://dynamo.example.com")).is_err());
}
