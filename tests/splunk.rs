//! Splunk against a loopback Splunk REST API. (DB-046)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/splunk_mock.rs"]
mod splunk_mock;

use std::thread;
use std::time::Duration;

use gridpnt::backend::splunk::{Credentials, Splunk};
use gridpnt::backend::{Backend, CatalogNode, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use splunk_mock::{FakeSplunk, SERVER_SECRET, TOKEN, params};

fn open_with(server: &FakeSplunk, authorization: &str, pins: &[&str]) -> Splunk {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: authorization.to_string(),
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    Splunk::new("siem".into(), creds, &pins)
}

fn open(server: &FakeSplunk) -> Splunk {
    open_with(server, TOKEN, &[])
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

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

#[test]
fn the_catalog_lists_indexes_their_source_types_and_the_fields_every_event_has() {
    let server = FakeSplunk::start();
    let mut splunk = open(&server);
    let indexes = splunk.children(&[]).unwrap();
    // A disabled index, and a name gridpnt could not write into a search, are left out.
    assert_eq!(names(&indexes), ["_internal", "main", "vault"]);
    assert!(indexes.iter().all(|i| i.kind == NodeKind::Schema && i.has_children));
    assert_eq!(indexes[1].detail, "23 events");
    let pinned = open_with(&server, TOKEN, &["main"]).children(&[]).unwrap();
    assert_eq!(names(&pinned), ["main"]);

    let sourcetypes = splunk.children(&path(&["main"])).unwrap();
    assert_eq!(names(&sourcetypes), ["people", "we\"ird", "access_combined"]);
    assert!(sourcetypes.iter().all(|s| s.kind == NodeKind::Table));
    assert_eq!(sourcetypes[0].detail, "3 events");
    // Source types come from a search over all time.
    assert_eq!(server.searches(), ["| metadata type=sourcetypes index=main"]);
    assert!(!server.has(0, "earliest_time"));

    let fields = splunk.children(&path(&["main", "people"])).unwrap();
    assert_eq!(names(&fields), ["_time", "host", "source", "sourcetype", "_raw"]);
    assert!(
        fields
            .iter()
            .all(|f| f.kind == NodeKind::Column && !f.detail.is_empty())
    );
    assert_eq!(
        splunk.preview_sql(&path(&["main", "people"])).unwrap(),
        "search index=main sourcetype=\"people\""
    );
    assert_eq!(
        splunk.preview_sql(&path(&["main", "we\"ird"])).unwrap(),
        "search index=main sourcetype=\"we\\\"ird\""
    );
    let relation = splunk.relation_sql(&path(&["main", "people"])).unwrap();
    assert_eq!(
        splunk.select_skeleton(&relation, &path(&["_time", "host"])),
        "search index=main sourcetype=\"people\"\n| table _time, host\n| head 100"
    );

    // An index name that is not plain never reaches a search.
    let before = server.requests().len();
    assert!(splunk.children(&path(&["main | delete"])).is_err());
    assert!(splunk.relation_sql(&path(&["bad name", "x"])).is_none());
    assert_eq!(server.requests().len(), before);
}

#[test]
fn searches_go_to_the_search_command_and_keep_one_result_past_the_cap() {
    let server = FakeSplunk::start();
    let mut splunk = open(&server);
    let capped = exec::run_within(&mut splunk, "index=main many", &limits(5)).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (5, true));
    assert_eq!(server.form(0, "search"), "search index=main many");
    assert_eq!(server.form(0, "exec_mode"), "normal");
    assert_eq!(server.form(0, "output_mode"), "json");
    assert_eq!(server.form(0, "max_count"), "6");
    assert_eq!(server.form(0, "max_time"), "10");
    assert_eq!(server.form(0, "timeout"), "120");
    // Without a range line, the last hour.
    assert_eq!(server.form(0, "earliest_time"), "-3600s");
    assert_eq!(server.form(0, "latest_time"), "now");
    let read = server
        .requests()
        .into_iter()
        .find(|r| r.path.starts_with("/services/search/v2/jobs/1700000000.0/results?"))
        .unwrap();
    let query = params(read.path.split_once('?').unwrap().1);
    assert!(query.contains(&("count".into(), "6".into())), "{query:?}");
    assert!(query.contains(&("output_mode".into(), "json".into())), "{query:?}");

    let exact = exec::run_within(&mut splunk, "index=main five", &limits(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));

    // A leading `|` or the `search` command is sent as written; a range
    // line sets the job's earliest time and is not sent.
    exec::run(&mut splunk, "| makeresults").unwrap();
    exec::run(&mut splunk, "search index=main people").unwrap();
    exec::run(&mut splunk, "# range 6h\nindex=main people").unwrap();
    let searches = server.searches();
    assert_eq!(
        searches[2..],
        ["| makeresults", "search index=main people", "search index=main people"]
    );
    assert_eq!(server.form(4, "earliest_time"), "-21600s");
}

#[test]
fn results_keep_splunks_order_with_the_time_first_and_the_event_last() {
    let server = FakeSplunk::start();
    let mut splunk = open(&server);
    let typed = exec::run(&mut splunk, "index=main typed").unwrap();
    // Splunk's bookkeeping fields (`_bkt`, `_cd`, `_si`) are left out.
    assert_eq!(
        typed.columns,
        ["_time", "host", "index", "source", "sourcetype", "level", "_raw"]
    );
    assert_eq!(typed.column_types[0], "timestamp");
    assert_eq!(typed.column_types[6], "text");
    // `_time` arrives in the user's zone and is shown in UTC.
    assert_eq!(typed.rows[0][0], Value::Text("2023-11-14T22:13:20.000Z".into()));
    assert_eq!(typed.rows[0][5], Value::Text("warn".into()));
    assert_eq!(typed.rows[0][6], Value::Text("world".into()));
    assert_eq!(typed.rows[1][6], Value::Text("hello".into()));
    // One the query names is shown, a multivalue field as a JSON list.
    let named = exec::run(&mut splunk, "index=main typed | fields _si, level").unwrap();
    let at = named.columns.iter().position(|c| c == "_si").unwrap();
    assert_eq!(named.rows[0][at], Value::Text("[\"splunk-1\",\"main\"]".into()));
    let stats = exec::run(&mut splunk, "index=main | stats count by host").unwrap();
    assert_eq!(stats.columns, ["host", "count"]);
    assert_eq!(stats.rows[0], [Value::Text("web-1".into()), Value::Text("3".into())]);
}

#[test]
fn a_job_that_is_not_ready_is_asked_about_again() {
    let server = FakeSplunk::start();
    let mut splunk = open(&server);
    let rs = exec::run(&mut splunk, "index=main twice").unwrap();
    assert_eq!(rs.rows.len(), 2);
    assert_eq!(server.polls(0), 2);
}

#[test]
fn failures_and_server_errors_carry_a_fixed_prefix() {
    let server = FakeSplunk::start();
    let mut splunk = open(&server);
    let error = exec::run(&mut splunk, "index=main jobfail").unwrap_err();
    assert!(error.starts_with("[Splunk FATAL] Error in 'eval' command"), "{error}");
    let error = exec::run(&mut splunk, "index=main syntax_error").unwrap_err();
    assert!(
        error.starts_with("[Splunk http_400] Error in 'search' command"),
        "{error}"
    );
    let mut stranger = open_with(&server, "Bearer wrong", &[]);
    let error = exec::run(&mut stranger, "index=main people").unwrap_err();
    assert!(error.starts_with("[Splunk http_401]"), "{error}");
    assert!(stranger.children(&[]).unwrap_err().starts_with("[Splunk http_401]"));

    // A job id that is not plain never reaches a path.
    let before = server.requests().len();
    let error = exec::run(&mut splunk, "index=main badsid").unwrap_err();
    assert!(error.starts_with("[Splunk bad_reply]"), "{error}");
    assert_eq!(server.requests().len(), before + 1, "only the job's creation");
}

#[test]
fn cancel_and_timeout_cancel_the_job_on_the_server() {
    let server = FakeSplunk::start();
    let mut splunk = open(&server);
    let cancel = splunk.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        cancel();
    });
    assert_eq!(exec::run(&mut splunk, "index=main slow").unwrap_err(), "cancelled");
    killer.join().unwrap();
    assert!(http_mock::wait_until(|| server.cancelled(0)), "cancel after cancel");
    let control = server
        .requests()
        .into_iter()
        .find(|r| r.path == "/services/search/v2/jobs/1700000000.0/control")
        .unwrap();
    assert_eq!(control.method, "POST");
    assert!(params(&String::from_utf8_lossy(&control.body)).contains(&("action".into(), "cancel".into())));

    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(700),
    };
    let error = exec::run_within(&mut splunk, "index=main slow", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(http_mock::wait_until(|| server.cancelled(1)), "cancel after timeout");
    // The connection still works.
    assert_eq!(exec::run(&mut splunk, "index=main people").unwrap().rows.len(), 3);
}

#[test]
fn only_spl_that_reads_reaches_the_server() {
    let server = FakeSplunk::start();
    let mut splunk = open(&server);
    for bad in [
        "DELETE FROM logs",
        "SELECT * FROM logs",
        "index=main | delete",
        "index=main | collect index=summary",
        "| outputlookup users.csv",
        "index=main [| rest /services/server/info]",
        "index=main `macro`",
        "index=main \\| delete",
        "| from savedsearch:nightly",
        "| inputlookup users.csv | outputlookup copy.csv",
        "# range 1h step 1m\nindex=main",
        "-- log groups: a\nindex=main",
    ] {
        let error = splunk.query(bad, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{bad}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_one_of_five_operations_with_the_credentials() {
    let server = FakeSplunk::start();
    let mut splunk = open(&server);
    splunk.children(&[]).unwrap();
    splunk.children(&path(&["main"])).unwrap();
    exec::run(&mut splunk, "index=main people").unwrap();
    let cancel = splunk.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        cancel();
    });
    let _ = exec::run(&mut splunk, "index=main slow");
    killer.join().unwrap();
    assert!(http_mock::wait_until(|| server.cancelled(2)));
    let jobs = "/services/search/v2/jobs";
    for request in server.requests() {
        let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
        let sid_and_rest = path.strip_prefix(&format!("{jobs}/"));
        let allowed = match (request.method.as_str(), sid_and_rest) {
            ("POST", None) => path == jobs,
            ("GET", None) => path == "/services/data/indexes",
            ("GET", Some(rest)) => {
                let (sid, action) = rest.split_once('/').unwrap_or((rest, ""));
                sid.starts_with("1700000000.") && matches!(action, "" | "results")
            }
            ("POST", Some(rest)) => rest.starts_with("1700000000.") && rest.ends_with("/control"),
            _ => false,
        };
        assert!(allowed, "{} {}", request.method, request.path);
        assert_eq!(request.header("authorization"), Some(TOKEN));
        assert_eq!(request.header("x-http-method-override"), None);
    }
}

#[test]
fn columns_named_by_the_data_are_found_for_privacy_mode() {
    let server = FakeSplunk::start();
    let mut splunk = open(&server);
    let rs = exec::run(&mut splunk, "index=vault").unwrap();
    let derived = format!("user_{SERVER_SECRET}");
    assert!(rs.columns.contains(&derived), "{:?}", rs.columns);
    // A field Splunk extracted from the text is data; so are chart's columns.
    assert!(splunk.column_names_from_values("index=vault", &rs.columns));
    let columns = path(&["host", "count"]);
    assert!(!splunk.column_names_from_values("index=vault | stats count by host", &columns));
    assert!(splunk.column_names_from_values("index=vault | chart count over host by secret", &columns));
}

#[test]
fn connections_parse_and_refuse_secrets_writes_and_remote_plain_http() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse(
        "[s]\ntype = splunk\nhost = splunk.example.com\nuser = analyst\ntrust_server_certificate = on\npin = main, web\n",
    )
    .unwrap();
    let config::Kind::Splunk(cfg) = &ok[0].kind else {
        panic!("not a Splunk connection")
    };
    assert_eq!(cfg.user.as_deref(), Some("analyst"));
    assert!(cfg.trust_server_certificate);
    assert_eq!(cfg.pins, ["main", "web"]);
    // The management port speaks HTTPS, on this machine too.
    let url = |host: &str, extra: &str| {
        let conns = parse(&format!("[s]\ntype = splunk\nhost = {host}\n{extra}")).unwrap();
        let config::Kind::Splunk(cfg) = &conns[0].kind else {
            panic!("not a Splunk connection")
        };
        Credentials::base_url(cfg)
    };
    assert_eq!(
        url("splunk.example.com", "").unwrap(),
        "https://splunk.example.com:8089"
    );
    assert_eq!(url("localhost", "").unwrap(), "https://localhost:8089");
    assert_eq!(
        url("https://acme.splunkcloud.com:8089", "").unwrap(),
        "https://acme.splunkcloud.com:8089"
    );
    assert_eq!(url("http://127.0.0.1:8089", "").unwrap(), "http://127.0.0.1:8089");
    assert_eq!(
        url("splunk.example.com", "sslmode = disable\n").unwrap(),
        "http://splunk.example.com:8089"
    );
    assert_eq!(
        url("splunk.example.com", "port = 9089\n").unwrap(),
        "https://splunk.example.com:9089"
    );
    let error = url("http://splunk.example.com", "").unwrap_err();
    assert!(error.contains("plain HTTP"), "{error}");
    for (text, expected) in [
        ("[x]\ntype = splunk\nhost = h\ntoken = t\n", "SPLUNK_TOKEN"),
        ("[x]\ntype = splunk\nhost = h\npassword = p\n", "SPLUNK_PASSWORD"),
        (
            "[x]\ntype = splunk\nhost = h\nsplunk_token = t\n",
            "must not store secrets",
        ),
        ("[x]\ntype = splunk\nhost = h\nwrite = on\n", "only reads from Splunk"),
        ("[x]\ntype = splunk\n", "needs `host"),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    // With no token or password in the environment, gridpnt says which to set.
    if std::env::var_os("SPLUNK_TOKEN").is_none() && std::env::var_os("SPLUNK_PASSWORD").is_none() {
        let conns = parse("[s]\ntype = splunk\nhost = splunk.example.com\n").unwrap();
        let config::Kind::Splunk(cfg) = &conns[0].kind else {
            panic!("not a Splunk connection")
        };
        let error = Credentials::from_config(cfg).err().unwrap();
        assert!(error.contains("SPLUNK_TOKEN"), "{error}");
    }
}
