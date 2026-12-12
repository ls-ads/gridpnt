//! etcd against a loopback v3 JSON gateway. (DB-052)

#[path = "common/etcd_mock.rs"]
mod etcd_mock;
#[path = "common/http_mock.rs"]
mod http_mock;

use std::time::Duration;

use etcd_mock::{CELL_SECRET, FakeEtcd, PASSWORD, SERVER_SECRET, USER, decode};
use gridpnt::backend::etcd::{Credentials, Etcd};
use gridpnt::backend::{Backend, CatalogNode, Limits, NodeKind, Value};
use gridpnt::{config, exec};
use serde_json::json;

fn open(server: &FakeEtcd) -> Etcd {
    Etcd::new("cluster".into(), server.credentials(), &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn names(nodes: &[CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

fn ranges(server: &FakeEtcd) -> Vec<serde_json::Value> {
    server
        .requests()
        .into_iter()
        .filter(|r| r.path == "/v3/kv/range")
        .map(|r| r.json())
        .collect()
}

#[test]
fn the_catalog_lists_top_level_prefixes_reading_key_names_only() {
    let server = FakeEtcd::start();
    let mut etcd = open(&server);
    let prefixes = etcd.children(&[]).unwrap();
    assert_eq!(
        names(&prefixes),
        [
            "/app/", "/denied/", "/vault/", "bulk/", "five/", "numbers/", "people", "slow/", "typed/", "we\"ird"
        ]
    );
    assert!(prefixes.iter().all(|n| n.kind == NodeKind::Table && n.has_children));
    assert_eq!(prefixes[0].detail, "prefix");
    assert_eq!(prefixes[6].detail, "key");
    // The 600 keys under `bulk/` fill the first read; the second starts past them.
    let reads = ranges(&server);
    assert_eq!(reads.len(), 2, "{reads:?}");
    assert!(reads.iter().all(|r| r["keys_only"] == true && r["limit"] == 500));
    assert_eq!(decode(reads[0]["key"].as_str().unwrap()), [0]);
    assert_eq!(decode(reads[1]["key"].as_str().unwrap()), b"bulk0");
    let columns = etcd.children(&["/app/".into()]).unwrap();
    assert_eq!(
        names(&columns),
        ["key", "value", "create_revision", "mod_revision", "version", "lease"]
    );
    assert!(
        columns
            .iter()
            .all(|c| c.kind == NodeKind::Column && !c.detail.is_empty())
    );
    // Pins are listed as they are, with no request.
    let before = server.requests().len();
    let mut pinned = Etcd::new("cluster".into(), server.credentials(), &["/app/".into()]);
    assert_eq!(names(&pinned.children(&[]).unwrap()), ["/app/"]);
    assert_eq!(server.requests().len(), before);
    assert_eq!(etcd.preview_sql(&["/app/".into()]).unwrap(), r#"{"prefix": "/app/"}"#);
    assert_eq!(
        etcd.select_skeleton("\"/app/\"", &["\"key\"".into()]),
        r#"{"prefix": "/app/", "limit": 100}"#
    );
}

#[test]
fn keys_become_rows_one_past_the_cap() {
    let server = FakeEtcd::start();
    let mut etcd = open(&server);
    let rs = exec::run_within(&mut etcd, r#"{"prefix": "numbers/"}"#, &limits(5)).unwrap();
    assert_eq!(
        rs.columns,
        ["key", "value", "create_revision", "mod_revision", "version", "lease"]
    );
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    assert_eq!(
        rs.rows[0][..2],
        [Value::Text("numbers/00".into()), Value::Text("0".into())]
    );
    let sent = server.last_range();
    assert_eq!(sent["limit"], 6);
    assert_eq!(decode(sent["key"].as_str().unwrap()), b"numbers/");
    assert_eq!(decode(sent["range_end"].as_str().unwrap()), b"numbers0");
    // A lower limit of the user's own is kept, and is not a cut-off.
    let own = exec::run_within(&mut etcd, r#"{"prefix": "numbers/", "limit": 3}"#, &limits(5)).unwrap();
    assert_eq!((own.rows.len(), own.truncated), (3, false));
    assert_eq!(server.last_range()["limit"], 3);
    let five = exec::run_within(&mut etcd, r#"{"prefix": "five/"}"#, &limits(5)).unwrap();
    assert_eq!((five.rows.len(), five.truncated), (5, false));
    // Values are text when they are UTF-8, else their size; the lease shows when set.
    let typed = exec::run_within(&mut etcd, r#"{"prefix": "typed/"}"#, &limits(5)).unwrap();
    assert_eq!(typed.rows[0][..2], [Value::Text("typed/bin".into()), Value::Blob(2)]);
    assert_eq!(
        typed.rows[1],
        [
            Value::Text("typed/text".into()),
            Value::Text("Ada".into()),
            Value::Integer(17),
            Value::Integer(19),
            Value::Integer(3),
            Value::Integer(7)
        ]
    );
    assert_eq!(typed.rows[0][5], Value::Null);
    // One key: no range end.
    let one = exec::run_within(&mut etcd, r#"{"key": "people", "revision": 50}"#, &limits(5)).unwrap();
    assert_eq!(one.rows.len(), 1);
    let sent = server.last_range();
    assert!(sent.get("range_end").is_none(), "{sent}");
    assert_eq!(sent["revision"], 50);
    // Keys only: no values sent or shown.
    let keys = exec::run_within(&mut etcd, r#"{"prefix": "/app/", "keys_only": true}"#, &limits(5)).unwrap();
    assert_eq!(keys.rows.len(), 2);
    assert!(keys.rows.iter().all(|row| row[1] == Value::Null));
    assert_eq!(server.last_range()["keys_only"], true);
    // Every key: from the zero byte on.
    let all = exec::run_within(&mut etcd, r#"{"prefix": ""}"#, &limits(3)).unwrap();
    assert_eq!((all.rows.len(), all.truncated), (3, true));
    assert_eq!(decode(server.last_range()["range_end"].as_str().unwrap()), [0]);
}

#[test]
fn a_forgotten_token_is_replaced_once() {
    let server = FakeEtcd::start();
    let mut etcd = open(&server);
    exec::run_within(&mut etcd, r#"{"key": "people"}"#, &limits(5)).unwrap();
    server.expire_tokens();
    let rs = exec::run_within(&mut etcd, r#"{"key": "people"}"#, &limits(5)).unwrap();
    assert_eq!(rs.rows.len(), 1);
    let sign_ins = server
        .requests()
        .iter()
        .filter(|r| r.path == "/v3/auth/authenticate")
        .count();
    assert_eq!(sign_ins, 2);
    // The token is sent as it is, with no scheme; the second sign-in's.
    let last = server
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.path == "/v3/kv/range")
        .unwrap();
    assert_eq!(last.header("authorization"), Some("tok-3"));
}

#[test]
fn a_cluster_without_authentication_gets_no_sign_in() {
    let server = FakeEtcd::open();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        login: None,
        trust_server_certificate: false,
    };
    let mut etcd = Etcd::new("open".into(), creds, &[]);
    let rs = exec::run_within(&mut etcd, r#"{"prefix": "five/"}"#, &limits(10)).unwrap();
    assert_eq!(rs.rows.len(), 5);
    assert!(
        server
            .requests()
            .iter()
            .all(|r| r.path == "/v3/kv/range" && r.header("authorization").is_none())
    );
}

#[test]
fn errors_carry_a_fixed_prefix() {
    let server = FakeEtcd::start();
    let mut etcd = open(&server);
    let error = exec::run_within(&mut etcd, r#"{"key": "people", "revision": 1}"#, &limits(5)).unwrap_err();
    assert!(error.starts_with("[etcd OutOfRange] "), "{error}");
    let error = exec::run_within(&mut etcd, r#"{"prefix": "/denied/"}"#, &limits(5)).unwrap_err();
    assert!(error.starts_with("[etcd PermissionDenied] "), "{error}");
    let wrong = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        login: Some((USER.into(), format!("{PASSWORD}-wrong"))),
        trust_server_certificate: false,
    };
    let mut stranger = Etcd::new("x".into(), wrong, &[]);
    let error = exec::run_within(&mut stranger, r#"{"key": "people"}"#, &limits(5)).unwrap_err();
    assert!(error.starts_with("[etcd auth_failed] "), "{error}");
    assert!(!error.contains(PASSWORD), "{error}");
    let anonymous = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        login: None,
        trust_server_certificate: false,
    };
    let mut anonymous = Etcd::new("x".into(), anonymous, &[]);
    let error = exec::run_within(&mut anonymous, r#"{"key": "people"}"#, &limits(5)).unwrap_err();
    assert!(error.starts_with("[etcd InvalidArgument] "), "{error}");
}

#[test]
fn refused_queries_never_reach_the_server() {
    let server = FakeEtcd::start();
    let mut etcd = open(&server);
    for text in [
        r#"{"key": "a", "value": "b"}"#,
        r#"{"key": "a", "prev_kv": true}"#,
        r#"{"compare": [], "success": []}"#,
        r#"{"key": "a", "range_end": "Yg=="}"#,
        "DELETE FROM people",
    ] {
        let error = exec::run_within(&mut etcd, text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        let error = etcd.query(text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_one_of_the_allowed_ones() {
    let server = FakeEtcd::start();
    let mut etcd = open(&server);
    etcd.children(&[]).unwrap();
    etcd.children(&["/app/".into()]).unwrap();
    exec::run_within(&mut etcd, r#"{"prefix": "/app/"}"#, &limits(4)).unwrap();
    exec::run_within(&mut etcd, r#"{"key": "people", "keys_only": true}"#, &limits(4)).unwrap();
    for request in server.requests() {
        assert_eq!(request.method, "POST", "{}", request.path);
        assert!(
            request.path == "/v3/kv/range" || request.path == "/v3/auth/authenticate",
            "{}",
            request.path
        );
        if request.path == "/v3/kv/range" {
            assert!(request.header("authorization").is_some_and(|t| t.starts_with("tok-")));
        }
        for header in ["x-http-method-override", "x-method-override", "x-http-method"] {
            assert!(request.header(header).is_none());
        }
    }
}

#[test]
fn the_canary_in_a_value_is_only_in_its_cell() {
    let server = FakeEtcd::start();
    let mut etcd = open(&server);
    let rs = exec::run_within(&mut etcd, r#"{"prefix": "/vault/"}"#, &limits(10)).unwrap();
    assert!(rs.columns.iter().all(|c| !c.contains(CELL_SECRET)));
    assert!(rs.rows.iter().flatten().any(|v| *v == Value::Text(CELL_SECRET.into())));
    let error = exec::run_within(&mut etcd, r#"{"prefix": "/denied/"}"#, &limits(4)).unwrap_err();
    assert!(
        error.contains(SERVER_SECRET),
        "the raw message is kept outside privacy mode"
    );
    let sent = server.last_range();
    assert_eq!(
        sent["key"],
        json!(gridpnt::backend::cloud_auth::base64_encode(b"/denied/"))
    );
}

#[test]
fn connections_parse_and_refuse_secrets_writes_and_remote_plain_http() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[c]\ntype = etcd\nhost = etcd.example.com\npin = /app/, /registry/\n").unwrap();
    let config::Kind::Etcd(cfg) = &ok[0].kind else {
        panic!("not an etcd connection")
    };
    assert_eq!(cfg.pins, ["/app/", "/registry/"]);
    let creds = Credentials::from_config(cfg).unwrap();
    assert_eq!(creds.base_url, "https://etcd.example.com:2379");
    assert!(creds.login.is_none());
    let local = parse("[c]\ntype = etcd\nhost = localhost\n").unwrap();
    let config::Kind::Etcd(cfg) = &local[0].kind else {
        panic!("not an etcd connection")
    };
    assert_eq!(Credentials::from_config(cfg).unwrap().base_url, "http://localhost:2379");
    for (text, expected) in [
        ("[x]\ntype = etcd\nhost = h\npassword = p\n", "ETCD_PASSWORD"),
        ("[x]\ntype = etcd\nhost = h\ntoken = t\n", "ETCD_PASSWORD"),
        ("[x]\ntype = etcd\nhost = h\nwrite = on\n", "only reads from etcd"),
        ("[x]\ntype = etcd\n", "needs `host"),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let remote = parse("[x]\ntype = etcd\nhost = http://etcd.example.com:2379\n").unwrap();
    let config::Kind::Etcd(cfg) = &remote[0].kind else {
        panic!("not an etcd connection")
    };
    let error = Credentials::from_config(cfg).err().unwrap();
    assert!(error.contains("plain HTTP"), "{error}");
}
