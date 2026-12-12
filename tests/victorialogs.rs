//! VictoriaLogs against a loopback VictoriaLogs HTTP API. (DB-044)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/victorialogs_mock.rs"]
mod victorialogs_mock;

use std::time::Duration;

use gridpnt::backend::victorialogs::{Credentials, VictoriaLogs};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use victorialogs_mock::{FakeVictoriaLogs, TOKEN};

fn open_with(server: &FakeVictoriaLogs, auth: &str, tenant: Option<(u32, u32)>, pins: &[&str]) -> VictoriaLogs {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(auth.to_string()),
        tenant,
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    VictoriaLogs::new("logs".into(), creds, &pins)
}

fn open(server: &FakeVictoriaLogs) -> VictoriaLogs {
    open_with(server, TOKEN, None, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn get<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn names(nodes: &[gridpnt::backend::CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

#[test]
fn the_catalog_lists_stream_fields_their_values_and_the_fields_of_each_stream() {
    let server = FakeVictoriaLogs::start();
    let mut vl = open(&server);
    let fields = vl.children(&[]).unwrap();
    assert_eq!(names(&fields), ["job", "level"]);
    assert!(fields.iter().all(|f| f.kind == NodeKind::Schema));
    let params = server.last_params("/select/logsql/stream_field_names");
    assert_eq!(get(&params, "query"), Some("*"));
    let start: f64 = get(&params, "start").unwrap().parse().unwrap();
    let end: f64 = get(&params, "end").unwrap().parse().unwrap();
    assert!((end - start - 6.0 * 3600.0).abs() < 1.0);
    assert_eq!(
        names(&open_with(&server, TOKEN, None, &["level"]).children(&[]).unwrap()),
        ["level"]
    );

    let streams = vl.children(&["job".into()]).unwrap();
    assert!(streams.iter().any(|s| s.name == "people" && s.kind == NodeKind::Table));
    assert_eq!(
        get(&server.last_params("/select/logsql/stream_field_values"), "field"),
        Some("job")
    );

    let columns = vl.children(&["job".into(), "people".into()]).unwrap();
    assert_eq!(names(&columns), ["_time", "_stream", "id", "job", "_msg"]);
    assert_eq!(columns[0].detail, "time");
    assert_eq!(columns[2].detail, "field");
    assert_eq!(
        get(&server.last_params("/select/logsql/field_names"), "query"),
        Some("_stream:{job=\"people\"}")
    );
    assert_eq!(
        vl.preview_sql(&["job".into(), "people".into()]).unwrap(),
        "_stream:{job=\"people\"}"
    );
}

#[test]
fn queries_ask_for_one_log_past_the_cap_and_carry_a_timeout() {
    let server = FakeVictoriaLogs::start();
    let mut vl = open(&server);
    let capped = exec::run_within(&mut vl, "_stream:{job=\"many\"}", &limits(5)).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (5, true));
    let params = server.last_params("/select/logsql/query");
    assert_eq!(get(&params, "limit"), Some("6"));
    assert_eq!(get(&params, "timeout"), Some("10s"));
    // The query's own `_time` filter rules unless a range line is given.
    assert_eq!(get(&params, "start"), None);
    let exact = exec::run_within(&mut vl, "_stream:{job=\"five\"}", &limits(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));

    let typed = exec::run(&mut vl, "_stream:{job=\"typed\"} | fields _time, level, _msg").unwrap();
    assert_eq!(typed.columns, ["_time", "_stream", "job", "level", "_msg"]);
    assert_eq!(typed.rows[0][0], Value::Text("2023-11-14T22:13:20.123456789Z".into()));
    assert_eq!(typed.rows[1][0], Value::Text("2023-11-14T22:13:19.000000000Z".into()));
    assert_eq!(typed.rows[0][4], Value::Text("world".into()));

    exec::run(&mut vl, "# range 1h\n_stream:{job=\"people\"} error").unwrap();
    let params = server.last_params("/select/logsql/query");
    let start: f64 = get(&params, "start").unwrap().parse().unwrap();
    let end: f64 = get(&params, "end").unwrap().parse().unwrap();
    assert!((end - start - 3600.0).abs() < 1.0);
    assert_eq!(get(&params, "query"), Some("_stream:{job=\"people\"} error"));
}

#[test]
fn errors_carry_a_fixed_prefix() {
    let server = FakeVictoriaLogs::start();
    let mut vl = open(&server);
    let error = exec::run(&mut vl, "_stream:{job=\"error\"}").unwrap_err();
    assert!(
        error.starts_with("[VictoriaLogs http_400] cannot parse query"),
        "{error}"
    );
    let mut stranger = open_with(&server, "Bearer wrong", None, &[]);
    let error = exec::run(&mut stranger, "error").unwrap_err();
    assert!(error.starts_with("[VictoriaLogs http_401]"), "{error}");
}

#[test]
fn only_logsql_reaches_the_server() {
    let server = FakeVictoriaLogs::start();
    let mut vl = open(&server);
    for bad in [
        "DELETE FROM logs",
        "SELECT * FROM logs",
        "error; delete",
        "error | tail",
        "# range 1h step 1m\nerror",
    ] {
        let error = vl.query(bad, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{bad}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_a_get_under_select_with_the_tenant_and_credentials() {
    let server = FakeVictoriaLogs::start();
    let mut vl = open_with(&server, TOKEN, Some((12, 34)), &[]);
    vl.children(&[]).unwrap();
    vl.children(&["job".into()]).unwrap();
    vl.children(&["job".into(), "people".into()]).unwrap();
    exec::run(&mut vl, "error").unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    for request in &requests {
        assert_eq!(request.method, "GET");
        assert!(request.path.starts_with("/select/logsql/"), "{}", request.path);
        assert_eq!(request.header("accountid"), Some("12"));
        assert_eq!(request.header("projectid"), Some("34"));
        assert_eq!(request.header("authorization"), Some(TOKEN));
    }
}

#[test]
fn unpacked_field_names_are_flagged_for_privacy() {
    let server = FakeVictoriaLogs::start();
    let vl = open(&server);
    assert!(vl.column_names_from_values("error | unpack_json", &[]));
    assert!(!vl.column_names_from_values("error | unpack_json fields (level)", &[]));
    assert!(!vl.column_names_from_values("error | fields level", &[]));
}

#[test]
fn connections_parse_tenants_and_refuse_secrets_and_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[v]\ntype = victorialogs\nhost = logs.example.com\ntenant = 12:34\npin = app\n").unwrap();
    let config::Kind::VictoriaLogs(cfg) = &ok[0].kind else {
        panic!("not a VictoriaLogs connection")
    };
    assert_eq!(cfg.tenant, Some((12, 34)));
    assert_eq!(cfg.pins, ["app"]);
    let creds = Credentials::from_config(cfg).ok().unwrap();
    assert_eq!(creds.base_url, "https://logs.example.com:9428");
    let account_only = parse("[v]\ntype = victorialogs\nhost = h\ntenant = 7\n").unwrap();
    let config::Kind::VictoriaLogs(cfg) = &account_only[0].kind else {
        panic!("not a VictoriaLogs connection")
    };
    assert_eq!(cfg.tenant, Some((7, 0)));
    for (text, expected) in [
        (
            "[x]\ntype = victorialogs\nhost = h\ntenant = team-a\n",
            "invalid `tenant`",
        ),
        (
            "[x]\ntype = victorialogs\nhost = h\ntenant = 1:2:3\n",
            "invalid `tenant`",
        ),
        ("[x]\ntype = victorialogs\nhost = h\ntoken = t\n", "VICTORIALOGS_TOKEN"),
        (
            "[x]\ntype = victorialogs\nhost = h\nwrite = on\n",
            "only reads from VictoriaLogs",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
}
