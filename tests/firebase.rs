//! Firebase Realtime Database against a loopback REST API. (DB-051)

#[path = "common/firebase_mock.rs"]
mod firebase_mock;
#[path = "common/http_mock.rs"]
mod http_mock;

use std::time::Duration;

use firebase_mock::{FIELD_SECRET, FakeFirebase, KEY_SECRET, NAMESPACE, SERVER_SECRET, TOKEN, split_query};
use gridpnt::backend::cloud_auth::GcpTokenSource;
use gridpnt::backend::firebase::{Auth, Credentials, Firebase};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;

fn credentials(server: &FakeFirebase, token: &str) -> Credentials {
    Credentials {
        tls: Default::default(),
        base_url: server.url(),
        namespace: Some(NAMESPACE.into()),
        auth: Auth::Google(GcpTokenSource::Bearer(token.into())),
        trust_server_certificate: false,
    }
}

fn open(server: &FakeFirebase) -> Firebase {
    Firebase::new("app".into(), credentials(server, TOKEN), &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn names(nodes: &[gridpnt::backend::CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

/// The last request's decoded parameters.
fn last_params(server: &FakeFirebase) -> Vec<(String, String)> {
    split_query(&server.requests().pop().unwrap().path).1
}

fn texts(rows: &[Vec<Value>], column: usize) -> Vec<String> {
    rows.iter()
        .map(|row| match &row[column] {
            Value::Text(s) => s.clone(),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn the_catalog_lists_the_roots_keys_with_a_shallow_read() {
    let server = FakeFirebase::start();
    let mut fb = open(&server);
    let nodes = fb.children(&[]).unwrap();
    assert!(names(&nodes).contains(&"people") && names(&nodes).contains(&"we\"ird"));
    assert!(nodes.iter().all(|n| n.kind == NodeKind::Table && n.has_children));
    let request = server.requests().pop().unwrap();
    assert_eq!(request.path, format!("/.json?shallow=true&ns={NAMESPACE}"));
    // A node's columns come from a sample of its children.
    let columns = fb.children(&["people".into()]).unwrap();
    assert_eq!(names(&columns), ["$key", "id", "name", "score"]);
    assert_eq!(columns[0].detail, "key");
    assert_eq!(columns[1].detail, "integer");
    let params = last_params(&server);
    assert!(params.contains(&("orderBy".into(), "\"$key\"".into())), "{params:?}");
    assert!(params.contains(&("limitToFirst".into(), "20".into())), "{params:?}");
    let plain = fb.children(&["five".into()]).unwrap();
    assert_eq!(names(&plain), ["$key", "$value"]);
    // Pins are paths, listed without a request.
    let before = server.requests().len();
    let mut pinned = Firebase::new(
        "app".into(),
        credentials(&server, TOKEN),
        &["people".into(), "a/b".into()],
    );
    assert_eq!(names(&pinned.children(&[]).unwrap()), ["people", "a/b"]);
    assert_eq!(server.requests().len(), before);
    assert_eq!(fb.cache_name(), None);
}

#[test]
fn children_become_rows_sorted_and_cut_one_past_the_cap() {
    let server = FakeFirebase::start();
    let mut fb = open(&server);
    let rs = exec::run_within(&mut fb, r#"{"path": "people"}"#, &limits(10)).unwrap();
    assert_eq!(rs.columns, ["$key", "id", "name", "score"]);
    assert_eq!(
        rs.rows[0],
        [
            Value::Text("1".into()),
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5)
        ]
    );
    assert!(!rs.truncated);
    let params = last_params(&server);
    for expected in [
        ("orderBy", "\"$key\""),
        ("limitToFirst", "11"),
        ("timeout", "10000ms"),
        ("ns", NAMESPACE),
    ] {
        assert!(params.contains(&(expected.0.into(), expected.1.into())), "{params:?}");
    }
    let rs = exec::run_within(&mut fb, r#"{"path": "numbers"}"#, &limits(5)).unwrap();
    assert_eq!(rs.columns, ["$key", "$value"]);
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    assert_eq!(texts(&rs.rows, 0), ["n00", "n01", "n02", "n03", "n04"]);
    assert!(last_params(&server).contains(&("limitToFirst".into(), "6".into())));
    let exact = exec::run_within(&mut fb, r#"{"path": "five"}"#, &limits(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));
    // A query's own lower limit is kept; a higher one is lowered.
    exec::run_within(&mut fb, r#"{"path": "numbers", "limitToFirst": 2}"#, &limits(5)).unwrap();
    assert!(last_params(&server).contains(&("limitToFirst".into(), "2".into())));
    exec::run_within(&mut fb, r#"{"path": "numbers", "limitToFirst": 999}"#, &limits(5)).unwrap();
    assert!(last_params(&server).contains(&("limitToFirst".into(), "6".into())));
}

#[test]
fn orders_and_filters_reach_the_server_and_rows_come_back_in_order() {
    let server = FakeFirebase::start();
    let mut fb = open(&server);
    let rs = exec::run_within(
        &mut fb,
        r#"{"path": "scores", "orderBy": "$value", "startAt": 15}"#,
        &limits(10),
    )
    .unwrap();
    assert_eq!(texts(&rs.rows, 0), ["cy", "ada", "di"]);
    let params = last_params(&server);
    assert!(params.contains(&("orderBy".into(), "\"$value\"".into())), "{params:?}");
    assert!(params.contains(&("startAt".into(), "15".into())), "{params:?}");
    // The last children, shown in order; one past the cap is cut off.
    let rs = exec::run_within(
        &mut fb,
        r#"{"path": "scores", "orderBy": "$value", "limitToLast": 3}"#,
        &limits(2),
    )
    .unwrap();
    assert_eq!(texts(&rs.rows, 0), ["ada", "di"]);
    assert!(rs.truncated);
    assert!(last_params(&server).contains(&("limitToLast".into(), "3".into())));
    let rs = exec::run_within(
        &mut fb,
        r#"{"path": "people", "orderBy": "name", "equalTo": "Lin"}"#,
        &limits(10),
    )
    .unwrap();
    assert_eq!(texts(&rs.rows, 0), ["2"]);
    assert!(last_params(&server).contains(&("equalTo".into(), "\"Lin\"".into())));
    // A node stored as a list, and a plain value.
    let list = exec::run_within(&mut fb, r#"{"path": "list"}"#, &limits(10)).unwrap();
    assert_eq!(texts(&list.rows, 0), ["0", "2"]);
    let count = exec::run_within(&mut fb, r#"{"path": "count"}"#, &limits(10)).unwrap();
    assert_eq!(count.rows, [[Value::Text("count".into()), Value::Integer(5)]]);
    let nothing = exec::run_within(&mut fb, r#"{"path": "nosuch"}"#, &limits(10)).unwrap();
    assert!(nothing.rows.is_empty());
}

#[test]
fn only_get_and_the_documented_parameters_are_ever_sent() {
    let server = FakeFirebase::start();
    let mut fb = open(&server);
    fb.children(&[]).unwrap();
    fb.children(&["people".into()]).unwrap();
    exec::run_within(
        &mut fb,
        r#"{"path": "people", "orderBy": "id", "startAt": 1, "endAt": 2}"#,
        &limits(5),
    )
    .unwrap();
    for request in server.requests() {
        assert_eq!(request.method, "GET");
        let (path, params) = split_query(&request.path);
        assert!(path.ends_with(".json"), "{path}");
        for (name, value) in &params {
            assert!(
                [
                    "shallow",
                    "orderBy",
                    "startAt",
                    "endAt",
                    "equalTo",
                    "limitToFirst",
                    "limitToLast",
                    "timeout",
                    "ns"
                ]
                .contains(&name.as_str()),
                "{name}"
            );
            assert!(!(name == "print" || value == "silent"));
        }
        assert_eq!(request.header("authorization"), Some(&*format!("Bearer {TOKEN}")));
        for header in ["x-http-method-override", "x-method-override"] {
            assert!(request.header(header).is_none());
        }
    }
    for text in [
        r#"{"path": "people", "print": "silent"}"#,
        r#"{"path": "people", "x-http-method-override": "DELETE"}"#,
        r#"{"path": "people.json"}"#,
        r#"{"path": "../people"}"#,
        "SELECT * FROM people",
    ] {
        let before = server.requests().len();
        let error = fb.query(text, &limits(5)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        assert_eq!(server.requests().len(), before, "{text}");
    }
}

#[test]
fn errors_are_named_by_a_fixed_word() {
    let server = FakeFirebase::start();
    let mut fb = open(&server);
    let error = exec::run_within(&mut fb, r#"{"path": "locked"}"#, &limits(5)).unwrap_err();
    assert!(error.starts_with("[Firebase permission_denied] "), "{error}");
    let error = exec::run_within(&mut fb, r#"{"path": "people", "orderBy": "unindexed"}"#, &limits(5)).unwrap_err();
    assert!(error.starts_with("[Firebase index_not_defined] "), "{error}");
    let mut stranger = Firebase::new("x".into(), credentials(&server, "wrong"), &[]);
    let error = stranger.children(&[]).unwrap_err();
    assert!(error.starts_with("[Firebase http_401] "), "{error}");
    let mut elsewhere = Firebase::new(
        "x".into(),
        Credentials {
            namespace: Some("other-db".into()),
            ..credentials(&server, TOKEN)
        },
        &[],
    );
    let error = elsewhere.children(&[]).unwrap_err();
    assert!(error.starts_with("[Firebase http_404] "), "{error}");
}

#[test]
fn stored_keys_are_rows_and_field_names_may_be_data() {
    let server = FakeFirebase::start();
    let mut fb = open(&server);
    let rs = exec::run_within(&mut fb, r#"{"path": "vault"}"#, &limits(10)).unwrap();
    assert_eq!(rs.columns, ["$key", FIELD_SECRET]);
    assert_eq!(rs.rows[0][0], Value::Text(KEY_SECRET.into()));
    assert_eq!(rs.rows[0][1], Value::Text(SERVER_SECRET.into()));
    // Field names may be stored keys, so privacy mode must see them as values;
    // `$key` and `$value` are the database's own names.
    assert!(fb.column_names_from_values("", &rs.columns));
    assert!(!fb.column_names_from_values("", &["$key".into(), "$value".into()]));
    assert_eq!(fb.own_column_names(), ["$key", "$value"]);
    assert!(fb.catalog_names_from_values(&["vault".into()]));
    assert!(!fb.catalog_names_from_values(&[]));
}

#[test]
fn connections_find_the_database_and_refuse_secrets_writes_and_other_hosts() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok =
        parse("[a]\ntype = firebase\ndatabase = my-db\nregion = europe-west1\npin = users, chats/public\n").unwrap();
    let config::Kind::Firebase(cfg) = &ok[0].kind else {
        panic!("not a Firebase connection")
    };
    assert_eq!(cfg.pins, ["users", "chats/public"]);
    let creds = Credentials::resolve(cfg, None, Some("t".into())).unwrap();
    assert_eq!(creds.base_url, "https://my-db.europe-west1.firebasedatabase.app");
    for (text, expected) in [
        (
            "[x]\ntype = firebase\ndatabase = d\nsecret = s\n",
            "must not store secrets",
        ),
        (
            "[x]\ntype = firebase\ndatabase = d\nauth = s\n",
            "must not store secrets",
        ),
        (
            "[x]\ntype = rtdb\ndatabase = d\nwrite = on\n",
            "only reads from the Firebase Realtime Database",
        ),
        ("[x]\ntype = firebase\n", "needs `database"),
        ("[x]\ntype = firebase\ndatabase = My_DB\n", "not a database name"),
        (
            "[x]\ntype = firebase\ndatabase = d\nregion = eu/west\n",
            "not a region name",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let elsewhere = parse("[x]\ntype = firebase\nhost = https://my-db.firebaseio.com.evil.example\n").unwrap();
    let config::Kind::Firebase(cfg) = &elsewhere[0].kind else {
        panic!("not a Firebase connection")
    };
    let error = Credentials::resolve(cfg, None, Some("t".into())).err().unwrap();
    assert!(error.contains("refusing to send a Google token"), "{error}");
}
