//! Grafana Loki against a loopback Loki HTTP API. (DB-044)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/loki_mock.rs"]
mod loki_mock;

use std::time::Duration;

use gridpnt::backend::loki::{Credentials, Loki};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use loki_mock::{FakeLoki, TOKEN};

fn open_with(server: &FakeLoki, auth: &str, tenant: Option<&str>, pins: &[&str]) -> Loki {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(auth.to_string()),
        tenant: tenant.map(str::to_string),
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    Loki::new("logs".into(), creds, &pins)
}

fn open(server: &FakeLoki) -> Loki {
    open_with(server, TOKEN, None, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn get<'a>(params: &'a [(String, String)], key: &str) -> &'a str {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .unwrap_or_else(|| panic!("no `{key}` in {params:?}"))
}

fn names(nodes: &[gridpnt::backend::CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

#[test]
fn the_catalog_lists_labels_their_values_and_the_labels_of_each_stream() {
    let server = FakeLoki::start();
    let mut loki = open(&server);
    let labels = loki.children(&[]).unwrap();
    // Loki's own labels and names LogQL cannot write bare are left out.
    assert_eq!(names(&labels), ["id", "job", "level", "secret"]);
    assert!(labels.iter().all(|l| l.kind == NodeKind::Schema && l.has_children));
    let params = server.last_params("/loki/api/v1/labels");
    let (start, end): (i128, i128) = (
        get(&params, "start").parse().unwrap(),
        get(&params, "end").parse().unwrap(),
    );
    assert_eq!(end - start, 6 * 3600 * 1_000_000_000);
    let pinned = open_with(&server, TOKEN, None, &["job"]).children(&[]).unwrap();
    assert_eq!(names(&pinned), ["job"]);

    let streams = loki.children(&["job".into()]).unwrap();
    let people = streams.iter().find(|s| s.name == "people").unwrap();
    assert_eq!(people.kind, NodeKind::Table);
    let columns = loki.children(&["job".into(), "people".into()]).unwrap();
    assert_eq!(names(&columns), ["timestamp", "id", "job", "line"]);
    assert_eq!(columns[1].detail, "label");
    let params = server.last_params("/loki/api/v1/series");
    assert_eq!(get(&params, "match[]"), "{job=\"people\"}");
    assert_eq!(
        loki.preview_sql(&["job".into(), "people".into()]).unwrap(),
        "{job=\"people\"}"
    );

    // A label name that is not plain never reaches a request path.
    let before = server.requests().len();
    assert!(loki.children(&["../../ingester/shutdown".into()]).is_err());
    assert_eq!(server.requests().len(), before);
    assert!(loki.relation_sql(&["a.b".into(), "x".into()]).is_none());
}

#[test]
fn log_queries_ask_for_one_entry_past_the_cap_newest_first() {
    let server = FakeLoki::start();
    let mut loki = open(&server);
    let capped = exec::run_within(&mut loki, "{job=\"many\"}", &limits(5)).unwrap();
    assert_eq!(capped.rows.len(), 5);
    assert!(capped.truncated);
    let params = server.last_params("/loki/api/v1/query_range");
    assert_eq!(get(&params, "limit"), "6");
    assert_eq!(get(&params, "direction"), "backward");
    let (start, end): (i128, i128) = (
        get(&params, "start").parse().unwrap(),
        get(&params, "end").parse().unwrap(),
    );
    assert_eq!(end - start, 3600 * 1_000_000_000);
    let exact = exec::run_within(&mut loki, "{job=\"five\"}", &limits(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));

    let typed = exec::run(&mut loki, "{job=\"typed\"} |= \"o\"").unwrap();
    assert_eq!(typed.columns, ["timestamp", "job", "level", "line"]);
    assert_eq!(typed.column_types, ["timestamp", "label", "label", "text"]);
    // Newest first across both streams.
    assert_eq!(typed.rows[0][0], Value::Text("2023-11-14T22:13:20.000000000Z".into()));
    assert_eq!(typed.rows[0][2], Value::Text("warn".into()));
    assert_eq!(typed.rows[0][3], Value::Text("world".into()));
    assert_eq!(typed.rows[1][3], Value::Text("hello".into()));
    assert_eq!(
        get(&server.last_params("/loki/api/v1/query_range"), "query"),
        "{job=\"typed\"} |= \"o\""
    );
}

#[test]
fn a_log_query_never_asks_for_more_than_lokis_own_maximum() {
    let server = FakeLoki::start();
    let mut loki = open(&server);
    // The default cap is 10,000, but Loki refuses more than 5,000 entries.
    let rs = exec::run(&mut loki, "{job=\"lots\"}").unwrap();
    assert_eq!(get(&server.last_params("/loki/api/v1/query_range"), "limit"), "5000");
    assert_eq!(rs.rows.len(), 5000);
    assert!(rs.truncated, "a full reply of 5,000 may hide more");
}

#[test]
fn metric_queries_run_at_an_instant_or_over_a_range() {
    let server = FakeLoki::start();
    let mut loki = open(&server);
    let instant = exec::run(&mut loki, "count_over_time({job=\"many\"}[5m])").unwrap();
    assert_eq!(instant.columns, ["job", "timestamp", "value"]);
    assert_eq!(instant.rows[0][2], Value::Real(20.0));
    let params = server.last_params("/loki/api/v1/query");
    assert!(params.iter().any(|(k, _)| k == "time"), "{params:?}");

    let range = exec::run(&mut loki, "# range 1h\ncount_over_time({job=\"many\"}[5m])").unwrap();
    assert_eq!(range.rows.len(), 3);
    let params = server.last_params("/loki/api/v1/query_range");
    assert_eq!(get(&params, "step"), "14.400");
    assert_eq!(get(&params, "query"), "count_over_time({job=\"many\"}[5m])");
    exec::run(
        &mut loki,
        "# range 1h step 1m\nsum(count_over_time({job=\"many\"}[1m]))",
    )
    .unwrap();
    assert_eq!(get(&server.last_params("/loki/api/v1/query_range"), "step"), "60.000");

    // A range line widens a log query, and is not sent.
    exec::run(&mut loki, "# range 30m\n{job=\"people\"}").unwrap();
    let params = server.last_params("/loki/api/v1/query_range");
    let (start, end): (i128, i128) = (
        get(&params, "start").parse().unwrap(),
        get(&params, "end").parse().unwrap(),
    );
    assert_eq!(end - start, 1800 * 1_000_000_000);
    assert_eq!(get(&params, "query"), "{job=\"people\"}");
}

#[test]
fn errors_carry_a_fixed_prefix() {
    let server = FakeLoki::start();
    let mut loki = open(&server);
    let error = exec::run(&mut loki, "{job=\"error\"}").unwrap_err();
    assert!(error.starts_with("[Loki http_400] parse error"), "{error}");
    let mut stranger = open_with(&server, "Bearer wrong", None, &[]);
    let error = exec::run(&mut stranger, "{job=\"people\"}").unwrap_err();
    assert!(error.starts_with("[Loki http_401]"), "{error}");
}

#[test]
fn only_logql_reaches_the_server() {
    let server = FakeLoki::start();
    let mut loki = open(&server);
    for bad in [
        "DELETE FROM logs",
        "SELECT * FROM logs",
        "{job=\"a\"}; {job=\"b\"}",
        "# range banana\n{job=\"a\"}",
        "-- log groups: a\n{job=\"a\"}",
    ] {
        let error = loki.query(bad, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{bad}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_a_get_of_a_read_endpoint_with_the_tenant_and_credentials() {
    let server = FakeLoki::start();
    let mut loki = open_with(&server, TOKEN, Some("team-a"), &[]);
    loki.children(&[]).unwrap();
    loki.children(&["job".into()]).unwrap();
    loki.children(&["job".into(), "people".into()]).unwrap();
    exec::run(&mut loki, "{job=\"people\"}").unwrap();
    exec::run(&mut loki, "count_over_time({job=\"people\"}[1m])").unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 5);
    let allowed = [
        "/loki/api/v1/query_range?",
        "/loki/api/v1/query?",
        "/loki/api/v1/labels?",
        "/loki/api/v1/label/job/values?",
        "/loki/api/v1/series?",
    ];
    for request in &requests {
        assert_eq!(request.method, "GET");
        assert!(allowed.iter().any(|a| request.path.starts_with(a)), "{}", request.path);
        assert_eq!(request.header("x-scope-orgid"), Some("team-a"));
        assert_eq!(request.header("authorization"), Some(TOKEN));
    }
}

#[test]
fn a_parsed_label_named_like_gridpnts_own_columns_is_renamed() {
    let server = FakeLoki::start();
    let mut loki = open(&server);
    let rs = exec::run(&mut loki, "{job=\"json\"} | json").unwrap();
    assert_eq!(
        rs.columns,
        ["timestamp", "job", "timestamp_extracted", "user_alice", "line"]
    );
    // Names a parser takes from the lines are data; privacy mode hides them.
    assert!(loki.column_names_from_values("{job=\"json\"} | json", &rs.columns));
    assert!(!loki.column_names_from_values("{job=\"json\"} | json level=\"lvl\"", &rs.columns));
    assert!(!loki.column_names_from_values("{job=\"json\"}", &rs.columns));
}

#[test]
fn connections_parse_and_refuse_secrets_writes_and_remote_plain_http() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[l]\ntype = loki\nhost = logs.example.com\ntenant = team-a\npin = app, namespace\n").unwrap();
    let config::Kind::Loki(cfg) = &ok[0].kind else {
        panic!("not a Loki connection")
    };
    assert_eq!(cfg.tenant.as_deref(), Some("team-a"));
    assert_eq!(cfg.pins, ["app", "namespace"]);
    let creds = Credentials::from_config(cfg).unwrap();
    assert_eq!(creds.base_url, "https://logs.example.com:3100");
    assert_eq!(creds.tenant.as_deref(), Some("team-a"));
    for (text, expected) in [
        ("[x]\ntype = loki\nhost = h\ntoken = t\n", "LOKI_TOKEN"),
        ("[x]\ntype = loki\nhost = h\npassword = p\n", "LOKI_PASSWORD"),
        ("[x]\ntype = loki\nhost = h\nwrite = on\n", "only reads from Loki"),
        ("[x]\ntype = loki\n", "needs `host"),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let remote = parse("[x]\ntype = loki\nhost = http://logs.example.com\n").unwrap();
    let config::Kind::Loki(cfg) = &remote[0].kind else {
        panic!("not a Loki connection")
    };
    let error = Credentials::from_config(cfg).err().unwrap();
    assert!(error.contains("plain HTTP"), "{error}");
}
