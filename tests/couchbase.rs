//! Couchbase against a loopback query service. (DB-034)

#[path = "common/couchbase_mock.rs"]
mod couchbase_mock;
#[path = "common/http_mock.rs"]
mod http_mock;

use std::thread;
use std::time::{Duration, Instant};

use couchbase_mock::{AUTH, FakeCouchbase, READER_AUTH};
use gridpnt::backend::couchbase::{Couchbase, Credentials};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;

fn open_with(server: &FakeCouchbase, auth: &str, context: Option<&str>, pins: &[&str]) -> Couchbase {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(auth.to_string()),
        query_context: context.map(str::to_string),
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    Couchbase::new("cb".into(), creds, &pins)
}

fn open(server: &FakeCouchbase) -> Couchbase {
    open_with(server, AUTH, None, &[])
}

fn limits(row_cap: usize, timeout: Duration) -> Limits {
    Limits { row_cap, timeout }
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

#[test]
fn the_catalog_is_buckets_scopes_collections_and_inferred_fields() {
    let server = FakeCouchbase::start();
    let mut cb = open(&server);
    let buckets = cb.children(&[]).unwrap();
    let names: Vec<(&str, NodeKind)> = buckets.iter().map(|b| (b.name.as_str(), b.kind)).collect();
    assert_eq!(
        names,
        [
            ("people", NodeKind::Catalog),
            ("travel-sample", NodeKind::Catalog),
            ("vault", NodeKind::Catalog)
        ]
    );
    let scopes = cb.children(&path(&["people"])).unwrap();
    assert_eq!(
        scopes.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["_default", "shop"]
    );
    assert!(scopes.iter().all(|s| s.kind == NodeKind::Schema));
    let scope_query = server.statements().pop().unwrap();
    assert_eq!(scope_query["$bucket"], "people");
    let statement = scope_query["statement"].as_str().unwrap();
    assert!(
        statement.contains("system:all_keyspaces") && statement.contains("!= \"_system\""),
        "{statement}"
    );
    let collections = cb.children(&path(&["people", "shop"])).unwrap();
    assert_eq!(
        collections.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["orders", "people"]
    );
    assert!(collections.iter().all(|c| c.kind == NodeKind::Table && c.has_children));
    // Fields from every INFER flavor, without Couchbase's own `~meta`.
    let fields = cb.children(&path(&["people", "shop", "people"])).unwrap();
    let details: Vec<(&str, &str)> = fields.iter().map(|f| (f.name.as_str(), f.detail.as_str())).collect();
    assert_eq!(
        details,
        [("age", "number"), ("name", "string | null"), ("tags", "array")]
    );
    let infer = server.statements().pop().unwrap();
    assert_eq!(
        infer["statement"],
        "INFER `people`.`shop`.`people` WITH {\"sample_size\": 50, \"num_sample_values\": 0}"
    );
    assert_eq!(
        open_with(&server, AUTH, None, &["vault"]).children(&[]).unwrap().len(),
        1
    );
}

#[test]
fn every_request_is_read_only_with_a_timeout_and_a_context_id() {
    let server = FakeCouchbase::start();
    let mut cb = open(&server);
    let rs = exec::run_within(&mut cb, "SELECT * FROM people", &limits(100, Duration::from_secs(10))).unwrap();
    // `SELECT *` wraps documents in the keyspace's name; they are unwrapped.
    assert_eq!(rs.columns, ["age", "name", "tags"]);
    assert_eq!(rs.rows[0][1], Value::Text("Ada".into()));
    let sent = server.statements().pop().unwrap();
    assert_eq!(sent["readonly"], true);
    assert_eq!(sent["pretty"], false);
    assert!(sent["client_context_id"].as_str().unwrap().starts_with("gridpnt-"));
    let millis: u64 = sent["timeout"]
        .as_str()
        .unwrap()
        .strip_suffix("ms")
        .unwrap()
        .parse()
        .unwrap();
    assert!((9000..=10_000).contains(&millis), "{millis}");
    assert!(sent.get("query_context").is_none());
    let names = exec::run(&mut cb, "SELECT RAW name FROM people").unwrap();
    assert_eq!(names.columns, ["value"]);
    // With a bucket and scope, names in queries resolve there.
    let mut scoped = open_with(&server, AUTH, Some("default:`people`.`shop`"), &[]);
    exec::run(&mut scoped, "SELECT RAW 1").unwrap();
    assert_eq!(
        server.statements().pop().unwrap()["query_context"],
        "default:`people`.`shop`"
    );
    assert!(server.statements().iter().all(|s| s["readonly"] == true));
}

#[test]
fn results_are_read_only_to_one_row_past_the_cap() {
    let server = FakeCouchbase::start();
    let mut cb = open(&server);
    let rs = exec::run_within(&mut cb, "SELECT * FROM numbers", &limits(5, Duration::from_secs(10))).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    assert_eq!(rs.columns, ["n"]);
    let rs = exec::run_within(
        &mut cb,
        "SELECT * FROM numbers LIMIT 5",
        &limits(5, Duration::from_secs(10)),
    )
    .unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, false));
}

#[test]
fn errors_carry_couchbases_code() {
    let server = FakeCouchbase::start();
    let mut cb = open(&server);
    let error = exec::run(&mut cb, "SELECT * FROM nosuch").unwrap_err();
    assert!(error.starts_with("[Couchbase 12003] Keyspace not found"), "{error}");
    let error = exec::run(&mut cb, "SELECT FROM people").unwrap_err();
    assert!(error.starts_with("[Couchbase 3000] syntax error"), "{error}");
    let error = exec::run(&mut open_with(&server, "Basic eDp5", None, &[]), "SELECT RAW 1").unwrap_err();
    assert!(error.starts_with("[Couchbase 2120]"), "{error}");
}

#[test]
fn cancel_stops_the_request_on_the_server_for_an_administrator() {
    let server = FakeCouchbase::start();
    let mut cb = open(&server);
    let cancel = cb.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(exec::run(&mut cb, "SELECT * FROM slow").unwrap_err(), "cancelled");
    killer.join().unwrap();
    assert!(
        http_mock::wait_until(|| server.stopped() == 1),
        "no DELETE /admin/active_requests"
    );
    assert!(exec::run(&mut cb, "SELECT RAW 1").is_ok());
    // A user who may not see running requests still gets cancelled at once.
    let mut reader = open_with(&server, READER_AUTH, None, &[]);
    let cancel = reader.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(exec::run(&mut reader, "SELECT * FROM slow").unwrap_err(), "cancelled");
    killer.join().unwrap();
}

#[test]
fn a_timeout_stops_the_request_on_the_server_too() {
    let server = FakeCouchbase::start();
    let mut cb = open_with(&server, READER_AUTH, None, &[]);
    let started = Instant::now();
    let error = exec::run_within(&mut cb, "SELECT * FROM slow", &limits(10, Duration::from_millis(400))).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let millis: u64 = server.statements().pop().unwrap()["timeout"]
        .as_str()
        .unwrap()
        .strip_suffix("ms")
        .unwrap()
        .parse()
        .unwrap();
    assert!(millis <= 400, "{millis}");
}

#[test]
fn writes_and_admin_statements_are_refused_before_anything_is_sent() {
    let server = FakeCouchbase::start();
    let mut cb = open(&server);
    for text in [
        "DELETE FROM people",
        "UPSERT INTO people (KEY, VALUE) VALUES (\"x\", {})",
        "EXECUTE FUNCTION wipe()",
        "INFER people",
        "SELECT NEXT VALUE FOR s",
        "SELECT * FROM people USE KEYS [\"a\", \"b\"]",
    ] {
        let error = exec::run(&mut cb, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        assert!(
            cb.query(text, &limits(5, Duration::from_secs(5)))
                .unwrap_err()
                .starts_with("refused (read-only)")
        );
    }
    assert!(server.requests().is_empty());
}

#[test]
fn connections_parse_and_refuse_secrets_writes_and_half_a_query_context() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok =
        parse("[t]\ntype = couchbase\nhost = cb.example.com\nbucket = travel-sample\nscope = inventory\nuser = r\n")
            .unwrap();
    let config::Kind::Couchbase(c) = &ok[0].kind else {
        panic!("not a Couchbase connection")
    };
    assert_eq!(
        c.query_context().as_deref(),
        Some("default:`travel-sample`.`inventory`")
    );
    let refused = |text: &str, expected: &str| {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    };
    refused("[t]\ntype = couchbase\nhost = h\npassword = p\n", "COUCHBASE_PASSWORD");
    refused(
        "[t]\ntype = couchbase\nhost = h\nbucket = b\n",
        "both `bucket` and `scope`",
    );
    refused("[t]\ntype = couchbase\nhost = h\nwrite = on\n", "only reads");
    // The query service listens on 8093, or 18093 over TLS.
    let url = |host: &str| {
        let ok = parse(&format!("[t]\ntype = couchbase\nhost = {host}\n")).unwrap();
        let config::Kind::Couchbase(c) = &ok[0].kind else {
            panic!("not a Couchbase connection")
        };
        Credentials::from_config(c).map(|c| c.base_url)
    };
    assert_eq!(url("127.0.0.1").unwrap(), "http://127.0.0.1:8093");
    assert_eq!(url("cb.example.com").unwrap(), "https://cb.example.com:18093");
    assert!(url("http://cb.example.com").unwrap_err().contains("sslmode"));
}

#[test]
fn columns_keep_the_order_couchbase_sent_them_in() {
    let server = FakeCouchbase::start();
    let mut cb = open(&server);
    // Profiling reads its counts by position, so `$10` must not come before `$2`.
    let rs = exec::run(&mut cb, "SELECT COUNT(*), COUNT(`age`) FROM people").unwrap();
    let expected: Vec<String> = (1..=11).map(|i| format!("${i}")).collect();
    assert_eq!(rs.columns, expected);
    assert_eq!(rs.rows[0][9], Value::Integer(10));
}
