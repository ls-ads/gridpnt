//! Google Cloud Firestore against a loopback REST server. (DB-025)

#[path = "common/gcp_mock.rs"]
mod gcp_mock;

use std::thread;
use std::time::Duration;

use gcp_mock::{FakeGcp, SERVER_SECRET};
use gridpnt::backend::firestore::{Access, Auth, Firestore};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;

fn open_pinned(server: &FakeGcp, pins: &[String]) -> Firestore {
    let access = Access {
        tls: Default::default(),
        base_url: server.url.clone(),
        auth: Auth::Emulator(Some("Bearer owner")),
        trust_server_certificate: false,
    };
    Firestore::new("app".into(), access, "p", "(default)", pins).unwrap()
}

fn open(server: &FakeGcp) -> Firestore {
    open_pinned(server, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn catalog_pages_through_collections_and_samples_fields() {
    let server = FakeGcp::start();
    let mut fs = open(&server);
    let collections: Vec<String> = fs.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(collections, ["exact", "many", "people", "secrets", "slow", "typed"]);
    let pinned = open_pinned(&server, &["people".to_string()]).children(&[]).unwrap();
    assert_eq!(pinned.len(), 1);
    let fields: Vec<(String, NodeKind)> = fs
        .children(&["people".into()])
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.kind))
        .collect();
    let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
    assert!(
        names.contains(&"name") && names.contains(&"age") && names.contains(&"tags"),
        "{names:?}"
    );
    assert!(
        server
            .requests()
            .iter()
            .all(|r| r.authorization.as_deref() == Some("Bearer owner"))
    );
}

#[test]
fn documents_become_rows_with_their_ids_first() {
    let server = FakeGcp::start();
    let mut fs = open(&server);
    let typed = exec::run(&mut fs, r#"{"collection": "typed"}"#).unwrap();
    assert_eq!(typed.columns[0], "__name__");
    assert_eq!(
        typed.rows[0],
        [
            Value::Text("1".into()),
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Blob(2),
            Value::Null
        ]
    );
    let pets = exec::run(&mut fs, r#"{"parent": "people/ada", "collection": "pets"}"#).unwrap();
    assert_eq!(pets.rows[0][0], Value::Text("rex".into()));
    let sent = server.requests().last().unwrap().path.clone();
    assert!(sent.ends_with("/documents/people/ada:runQuery"), "{sent}");
}

#[test]
fn the_query_asks_for_one_document_past_the_cap() {
    let server = FakeGcp::start();
    let mut fs = open(&server);
    let capped = exec::run_within(&mut fs, r#"{"collection": "many"}"#, &limits(5)).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (5, true));
    let sent = server.requests().last().unwrap().body.clone();
    assert_eq!(sent["structuredQuery"]["limit"], 6);
    let exact = exec::run_within(&mut fs, r#"{"collection": "exact"}"#, &limits(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));
    // A smaller limit of the query's own wins.
    let small = exec::run_within(&mut fs, r#"{"collection": "many", "limit": 2}"#, &limits(5)).unwrap();
    assert_eq!((small.rows.len(), small.truncated), (2, false));
}

#[test]
fn errors_carry_googles_status() {
    let server = FakeGcp::start();
    let mut fs = open(&server);
    let error = exec::run(&mut fs, r#"{"collection": "server_error"}"#).unwrap_err();
    assert!(error.starts_with("[Firestore FAILED_PRECONDITION] "), "{error}");
    assert!(error.contains(SERVER_SECRET));
}

#[test]
fn anything_but_a_plain_query_never_reaches_the_server() {
    let server = FakeGcp::start();
    let mut fs = open(&server);
    for text in [
        r#"{"collection": "people", "delete": true}"#,
        r#"{"collection": "../people"}"#,
        r#"{"collection": "people"} {"collection": "people"}"#,
        r#"db.people.find({})"#,
        "SELECT * FROM people",
    ] {
        let error = exec::run(&mut fs, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        assert!(fs.query(text, &limits(10)).is_err(), "{text}");
    }
    assert!(server.requests().iter().all(|r| !r.path.ends_with(":runQuery")));
}

#[test]
fn cancel_and_timeout_stop_reading() {
    let server = FakeGcp::start();
    let mut fs = open(&server);
    let cancel = fs.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        cancel();
    });
    assert_eq!(
        exec::run(&mut fs, r#"{"collection": "slow"}"#).unwrap_err(),
        "cancelled"
    );
    killer.join().unwrap();
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(300),
    };
    let error = exec::run_within(&mut fs, r#"{"collection": "slow"}"#, &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(exec::run(&mut fs, r#"{"collection": "people"}"#).is_ok());
}

#[test]
fn settings_parse_and_refuse_secrets_and_writes() {
    let parse = |body: &str| config::connections(&config::parse_ini(&format!("[f]\n{body}")));
    let parsed = parse("type = firestore\nproject = p\npin = users").unwrap();
    let config::Kind::Firestore(f) = &parsed[0].kind else {
        panic!("not a Firestore connection: {:?}", parsed[0].kind);
    };
    assert_eq!((f.project.as_deref(), f.database.as_str()), (Some("p"), "(default)"));
    for (body, needle) in [
        ("type = firestore\ntoken = x", "GOOGLE_APPLICATION_CREDENTIALS"),
        ("type = firestore\nwrite = on", "only reads"),
    ] {
        let error = parse(body).unwrap_err();
        assert!(error.contains(needle), "{body}: {error}");
    }
}
