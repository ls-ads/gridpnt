//! Elasticsearch and OpenSearch against a loopback server. (DB-019)

#[path = "common/search_mock.rs"]
mod search_mock;

use std::thread;
use std::time::Duration;

use gridpnt::backend::search::{Auth, Credentials, Search};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config::{self, SearchEngine};
use gridpnt::exec;
use search_mock::{FakeSearch, SERVER_SECRET};

fn open(server: &FakeSearch, engine: SearchEngine, auth: Auth, pins: &[String]) -> Search {
    let creds = Credentials {
        tls: Default::default(),
        engine,
        base_url: server.url.clone(),
        auth,
        trust_server_certificate: false,
    };
    Search::new("search".into(), creds, pins)
}

fn es(server: &FakeSearch) -> Search {
    open(server, SearchEngine::Elasticsearch, Auth::None, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn catalog_lists_indices_streams_and_aliases_but_not_cluster_internals() {
    let server = FakeSearch::start();
    let mut search = es(&server);
    let root = search.children(&[]).unwrap();
    let names: Vec<(&str, NodeKind, &str)> = root
        .iter()
        .map(|n| (n.name.as_str(), n.kind, n.detail.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("logs", NodeKind::Table, "data stream"),
            ("people", NodeKind::Table, "index"),
            ("staff", NodeKind::View, "alias of people"),
            ("we\"ird", NodeKind::Table, "index"),
        ]
    );
    let columns = search.children(&["people".into()]).unwrap();
    let columns: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        columns,
        [
            ("id", "long"),
            ("name", "text"),
            ("name.keyword", "keyword"),
            ("user.first", "keyword")
        ]
    );
    assert!(search.children(&["people".into(), "id".into()]).unwrap().is_empty());
    assert!(
        server.requests()[0]
            .target
            .starts_with("/_resolve/index/%2A?expand_wildcards=open"),
        "{:?}",
        server.requests()[0]
    );
}

#[test]
fn pins_name_what_to_list_and_may_show_dotted_names() {
    let server = FakeSearch::start();
    let pins = ["only-people".to_string(), "logs-*".to_string()];
    let mut search = open(&server, SearchEngine::Elasticsearch, Auth::None, &pins);
    let root = search.children(&[]).unwrap();
    assert_eq!(root.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["people"]);
    assert!(
        server.requests()[0]
            .target
            .starts_with("/_resolve/index/only-people%2Clogs-%2A?")
    );
}

#[test]
fn esql_gets_its_limit_on_a_new_line_and_previews_use_esql() {
    let server = FakeSearch::start();
    let mut search = es(&server);
    let result = exec::run_within(&mut search, "FROM many_rows // comment", &limits(3)).unwrap();
    assert_eq!((result.rows.len(), result.truncated), (3, true));
    let sent: serde_json::Value = serde_json::from_str(&server.requests()[0].body).unwrap();
    assert_eq!(sent["query"], "FROM many_rows // comment\n| LIMIT 4");
    assert!(server.requests()[0].target.starts_with("/_query?format=json"));
    assert_eq!(search.preview_sql(&["people".into()]).unwrap(), "FROM people");
    assert_eq!(
        search.select_skeleton("people", &["id".into(), "`first name`".into()]),
        "FROM people\n| KEEP id, `first name`\n| LIMIT 100"
    );
    assert!(search.relation_sql(&[]).is_none());
}

#[test]
fn a_full_server_page_is_reported_as_possibly_cut_off() {
    let server = FakeSearch::start();
    let mut search = es(&server);
    // Elasticsearch stops at 10,000 rows and says nothing, so 10,000 rows
    // under a 10,000-row cap may not be everything.
    let result = exec::run_within(&mut search, "FROM big", &limits(10_000)).unwrap();
    assert_eq!(result.rows.len(), 10_000);
    assert!(result.truncated);
}

#[test]
fn partial_results_and_server_errors_are_errors() {
    let server = FakeSearch::start();
    let mut search = es(&server);
    server.set_partial(true);
    let error = exec::run(&mut search, "ROW ok = 1").unwrap_err();
    assert!(error.starts_with("[Elasticsearch partial_result]"), "{error}");
    server.set_partial(false);
    let error = exec::run(&mut search, "FROM nope").unwrap_err();
    assert_eq!(
        error,
        format!("[Elasticsearch verification_exception] Unknown column [{SERVER_SECRET}] in [FROM nope]")
    );
}

#[test]
fn cancel_stops_the_root_task_of_this_query() {
    let server = FakeSearch::start();
    let mut search = es(&server);
    let cancel = search.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(exec::run(&mut search, "FROM slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    // The stop runs on its own thread; give it a moment to reach the server.
    for _ in 0..100 {
        if !server.cancelled().is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let cancelled = server.cancelled();
    assert_eq!(cancelled.len(), 1, "{cancelled:?}");
    assert!(
        !cancelled[0].ends_with("-child"),
        "cancelling a child returns an empty result: {cancelled:?}"
    );
    let tag = server.requests()[0].opaque_id.clone().unwrap();
    assert!(tag.starts_with("gridpnt-"), "{tag}");
}

#[test]
fn credentials_travel_only_in_the_authorization_header() {
    let server = FakeSearch::start();
    for (auth, expected) in [
        (Auth::Header("ApiKey abc==".into()), "ApiKey abc=="),
        (Auth::Header("Bearer t0k".into()), "Bearer t0k"),
        (Auth::Header("Basic ZWxhc3RpYzpwdw==".into()), "Basic ZWxhc3RpYzpwdw=="),
    ] {
        let mut search = open(&server, SearchEngine::Elasticsearch, auth, &[]);
        exec::run(&mut search, "ROW ok = 1").unwrap();
        let sent = server.requests().pop().unwrap();
        assert_eq!(sent.authorization.as_deref(), Some(expected));
        assert!(!sent.target.contains("t0k") && !sent.body.contains("t0k"));
    }
}

#[test]
fn opensearch_closes_a_cursor_it_does_not_follow() {
    let server = FakeSearch::start();
    let mut search = open(&server, SearchEngine::OpenSearch, Auth::None, &[]);
    let result = exec::run(&mut search, "SELECT paged").unwrap();
    assert_eq!((result.rows.len(), result.truncated), (3, true));
    assert_eq!(server.closed_cursors(), ["cursor-123"]);
    let typed = exec::run(&mut search, "SELECT typed_sample").unwrap();
    assert_eq!(typed.rows[0][3], Value::Blob(2));
    assert_eq!(
        search.preview_sql(&["logs-2024".into()]).unwrap(),
        "SELECT * FROM `logs-2024`"
    );
    let error = exec::run(&mut search, "SELECT nope").unwrap_err();
    assert_eq!(
        error,
        format!(
            "[OpenSearch SemanticCheckException] Invalid SQL query: can't resolve SELECT nope near {SERVER_SECRET}"
        )
    );
}

#[test]
fn the_backend_checks_queries_itself_and_never_sends_refused_ones() {
    let server = FakeSearch::start();
    let mut search = es(&server);
    for refused in [
        r#"FROM people | COMPLETION x = name WITH { "inference_id": "m" }"#,
        "DELETE FROM people",
        "FROM people; FROM people",
    ] {
        let error = search.query(refused, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{refused}: {error}");
    }
    let mut opensearch = open(&server, SearchEngine::OpenSearch, Auth::None, &[]);
    assert!(
        opensearch
            .query("DELETE FROM people WHERE id = 1", &limits(10))
            .unwrap_err()
            .starts_with("refused (read-only)")
    );
    assert!(server.requests().is_empty(), "{:?}", server.requests());
}

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |body: &str| config::connections(&config::parse_ini(&format!("[s]\n{body}")));
    let connections =
        parse("type = elasticsearch\nhost = https://search.example.com\nuser = reader\npin = logs-*, orders").unwrap();
    let config::Kind::Search(search) = &connections[0].kind else {
        panic!("not a search connection: {:?}", connections[0].kind);
    };
    assert_eq!(search.engine, SearchEngine::Elasticsearch);
    assert_eq!(search.pins, ["logs-*", "orders"]);
    assert_eq!(search.auth, config::SearchAuth::Auto);
    let aws =
        parse("type = opensearch\nhost = https://x.aoss.amazonaws.com\nauth = aws\nservice = aoss\nregion = eu-west-1")
            .unwrap();
    let config::Kind::Search(aws) = &aws[0].kind else {
        panic!()
    };
    assert_eq!(
        (aws.engine, aws.auth, aws.aws_service.as_str()),
        (SearchEngine::OpenSearch, config::SearchAuth::Aws, "aoss")
    );
    for (body, needle) in [
        ("type = elasticsearch\nhost = h\npassword = x", "ELASTIC_PASSWORD"),
        ("type = opensearch\nhost = h\napi_key = x", "OPENSEARCH_API_KEY"),
        ("type = elasticsearch\nhost = h\napikey = x", "secrets"),
        ("type = elasticsearch\nhost = h\nwrite = on", "only reads"),
        ("type = elasticsearch\nhost = h\nauth = kerberos", "invalid `auth`"),
        // AWS's managed service has no ES|QL, so signing for it cannot work.
        (
            "type = elasticsearch\nhost = https://search-x.us-east-1.es.amazonaws.com\nauth = aws",
            "no ES|QL",
        ),
        (
            "type = elasticsearch\nhost = h\nauth = sigv4",
            "use `type = opensearch` with `auth = aws`",
        ),
        ("type = opensearch\nhost = h\nservice = s3", "invalid `service`"),
        ("type = elasticsearch", "needs `host"),
    ] {
        let error = parse(body).unwrap_err();
        assert!(error.contains(needle), "{body}: {error}");
    }
}

/// AWS signatures go only to Amazon OpenSearch Service and OpenSearch
/// Serverless over HTTPS (or a test server on this machine), and the host is
/// checked before any credential is read: the profile named here exists
/// nowhere, so reading credentials first would fail differently. (SAFE-009)
#[test]
fn aws_signing_goes_only_to_amazon_hosts_checked_before_credentials() {
    let credentials = |host: &str, extra: &str| {
        let text = format!(
            "[s]\ntype = opensearch\nhost = {host}\nauth = aws\nregion = eu-west-1\nprofile = gridpnt-test-no-such-profile\n{extra}"
        );
        let parsed = config::connections(&config::parse_ini(&text)).unwrap();
        let config::Kind::Search(cfg) = &parsed[0].kind else {
            panic!("not a search connection: {:?}", parsed[0].kind)
        };
        Credentials::from_config(cfg).map(|_| ())
    };
    for (host, extra) in [
        ("https://search.example.com", ""),
        ("https://search-x.us-east-1.es.amazonaws.com.evil.example", ""),
        ("https://evilamazonaws.com", ""),
        ("http://search-x.us-east-1.es.amazonaws.com", "sslmode = disable\n"),
    ] {
        let error = credentials(host, extra).unwrap_err();
        assert!(
            error.starts_with("refusing to sign requests for") && error.contains("amazonaws.com"),
            "{host}: {error}"
        );
    }
}

#[test]
fn plain_http_is_refused_for_remote_clusters() {
    let parse = |body: &str| config::connections(&config::parse_ini(&format!("[s]\n{body}"))).unwrap();
    let remote = parse("type = elasticsearch\nhost = http://search.example.com:9200");
    let config::Kind::Search(remote) = &remote[0].kind else {
        panic!()
    };
    let error = Credentials::from_config(remote).map(|_| ()).unwrap_err();
    assert!(error.contains("refusing plain HTTP"), "{error}");
}
