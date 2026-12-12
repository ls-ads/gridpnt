//! Azure Data Explorer / Fabric Eventhouse against a loopback server. (DB-024)

#[path = "common/kusto_mock.rs"]
mod kusto_mock;

use std::thread;
use std::time::Duration;

use gridpnt::backend::kusto::{Auth, Credentials, Kusto};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::exec;
use kusto_mock::{DATABASE, FakeKusto, GOOD_TOKEN, SERVER_SECRET};

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

fn names(nodes: &[gridpnt::backend::CatalogNode]) -> Vec<(String, NodeKind, String)> {
    nodes
        .iter()
        .map(|n| (n.name.clone(), n.kind, n.detail.clone()))
        .collect()
}

/// Wait for the server to record a cancel, which runs on its own thread.
fn wait_for_cancel(server: &FakeKusto) -> Vec<String> {
    for _ in 0..200 {
        if !server.cancelled().is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    server.cancelled()
}

#[test]
fn catalog_lists_databases_tables_views_and_typed_columns() {
    let server = FakeKusto::start();
    let mut kusto = server.backend();
    let databases: Vec<String> = kusto.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(databases, [DATABASE, "Other", "Secret"]);
    assert_eq!(
        names(&kusto.children(&path(&[DATABASE])).unwrap()),
        [
            ("people".to_string(), NodeKind::Table, "People we know".to_string()),
            ("we\"ird".to_string(), NodeKind::Table, String::new()),
            ("people_mv".to_string(), NodeKind::View, "A view".to_string()),
        ]
    );
    let columns = kusto.children(&path(&[DATABASE, "people"])).unwrap();
    assert_eq!(
        names(&columns)[..2],
        [
            ("id".to_string(), NodeKind::Column, "long".to_string()),
            ("name".to_string(), NodeKind::Column, "string".to_string()),
        ]
    );
    let tables = kusto.children(&path(&["Other"])).unwrap();
    assert_eq!(names(&tables), [("events".to_string(), NodeKind::Table, String::new())]);
    let other = kusto.children(&path(&["Other", "events"])).unwrap();
    assert_eq!(
        names(&other),
        [("at".to_string(), NodeKind::Column, "datetime".to_string())]
    );
    // Every catalog request runs read-only, commands on the management endpoint.
    let requests = server.requests();
    assert!(requests.iter().all(|r| r.readonly_header.as_deref() == Some("true")));
    assert!(requests.iter().all(|r| r.options["request_readonly"] == true));
    let show: Vec<(&str, &str)> = requests
        .iter()
        .filter(|r| r.csl.starts_with(".show"))
        .map(|r| (r.path.as_str(), r.database.as_str()))
        .collect();
    assert!(show.iter().all(|(p, _)| *p == "/v1/rest/mgmt"), "{show:?}");
    assert!(show.contains(&("/v1/rest/mgmt", "Other")), "{show:?}");
    let schema = requests.iter().find(|r| r.csl.contains("getschema")).unwrap();
    assert_eq!(schema.path, "/v2/rest/query");
    assert_eq!(schema.csl, "['people'] | getschema | project ColumnName, ColumnType");
}

#[test]
fn pins_limit_the_databases_and_tables_listed() {
    let server = FakeKusto::start();
    let pins = ["Other".to_string(), format!("{DATABASE}.people")];
    let mut kusto = Kusto::new("kusto".into(), server.credentials(Auth::None), &pins);
    let databases: Vec<String> = kusto.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(databases, [DATABASE, "Other"]);
    let tables: Vec<String> = kusto
        .children(&path(&[DATABASE]))
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(tables, ["people"]);
    let events: Vec<String> = kusto
        .children(&path(&["Other"]))
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(events, ["events"]);
}

#[test]
fn queries_run_read_only_with_a_request_id_and_server_limits() {
    let server = FakeKusto::start();
    let mut kusto = server.backend();
    let result = exec::run(&mut kusto, "print ok = 1").unwrap();
    assert_eq!(result.columns, ["ok"]);
    assert_eq!(result.column_types, ["int"]);
    assert_eq!(result.rows, [[Value::Integer(1)]]);
    let sent = server.requests().pop().unwrap();
    assert_eq!(
        (sent.path.as_str(), sent.database.as_str()),
        ("/v2/rest/query", DATABASE)
    );
    assert_eq!(sent.csl, "print ok = 1");
    assert_eq!(sent.readonly_header.as_deref(), Some("true"));
    assert!(sent.request_id.as_deref().unwrap_or("").starts_with("gridpnt;"));
    assert!(sent.authorization.is_none(), "no token over plain HTTP");
    let options = &sent.options;
    for key in [
        "request_readonly",
        "request_readonly_hardline",
        "request_callout_disabled",
        "request_external_data_disabled",
        "request_remote_entities_disabled",
        "request_sandboxed_execution_disabled",
        "request_impersonation_disabled",
    ] {
        assert_eq!(options[key], true, "{key} in {options}");
    }
    assert_eq!(options["query_take_max_records"], exec::ROW_CAP + 1);
    assert_eq!(options["servertimeout"], "00:10:00");
    assert_eq!(options["query_language"], "csl");
}

#[test]
fn kusto_types_become_cells() {
    let server = FakeKusto::start();
    let mut kusto = server.backend();
    let result = exec::run(&mut kusto, "typed_sample").unwrap();
    assert_eq!(
        result.column_types,
        [
            "long", "real", "decimal", "bool", "datetime", "timespan", "guid", "dynamic"
        ]
    );
    assert_eq!(
        result.rows[0],
        [
            Value::Integer(9_007_199_254_740_993),
            Value::Real(f64::INFINITY),
            Value::Decimal("1.10".into()),
            Value::Text("true".into()),
            Value::Text("2024-02-29T10:00:00Z".into()),
            Value::Text("01:02:03".into()),
            Value::Text("74be27de-1e4e-49d9-b579-fe0b331d3642".into()),
            Value::Text(r#"{"k":[1,"v"]}"#.into()),
        ]
    );
}

#[test]
fn a_preview_runs_in_the_tables_own_database() {
    let server = FakeKusto::start();
    let mut kusto = server.backend();
    let result = exec::preview(&mut kusto, &path(&["Other", "events"])).unwrap();
    assert_eq!(result.rows, [[Value::Text("2024-02-29T10:00:00Z".into())]]);
    let sent = server.requests().pop().unwrap();
    assert_eq!(
        (sent.database.as_str(), sent.csl.as_str()),
        ("Other", "['events'] | take 1001")
    );
    assert_eq!(sent.options["query_take_max_records"], exec::PREVIEW_ROWS + 1);
    let people = exec::preview(&mut kusto, &path(&[DATABASE, "people"])).unwrap();
    assert_eq!(people.rows.len(), 2);
    assert!(!people.truncated);
}

#[test]
fn show_commands_go_to_the_management_endpoint() {
    let server = FakeKusto::start();
    let mut kusto = server.backend();
    let result = exec::run(&mut kusto, ".show tables").unwrap();
    assert_eq!(result.columns, ["TableName", "DatabaseName", "Folder", "DocString"]);
    assert_eq!(result.rows[0][0], Value::Text("people".into()));
    let schema = exec::run(&mut kusto, ".show table people cslschema").unwrap();
    assert_eq!(schema.rows.len(), 1);
    let sent = server.requests();
    assert!(
        sent.iter()
            .all(|r| r.path == "/v1/rest/mgmt" && r.readonly_header.as_deref() == Some("true"))
    );
    assert!(sent.iter().all(|r| r.options["request_readonly"] == true));
}

#[test]
fn the_row_cap_is_exact() {
    let server = FakeKusto::start();
    let mut kusto = server.backend();
    let capped = exec::run_within(&mut kusto, "range x from 1 to 20 step 1", &limits(5)).unwrap();
    assert_eq!(capped.rows.len(), 5);
    assert!(capped.truncated);
    // The server was asked for one row past the cap.
    assert_eq!(server.requests().pop().unwrap().options["query_take_max_records"], 6);
    let exact = exec::run_within(&mut kusto, "range x from 1 to 5 step 1", &limits(5)).unwrap();
    assert_eq!(exact.rows.len(), 5);
    assert!(!exact.truncated);
}

#[test]
fn errors_carry_the_kusto_code_wherever_they_arrive() {
    let server = FakeKusto::start();
    let mut kusto = server.backend();
    for (text, prefix) in [
        ("server_error", "[Kusto SEM0100] "),
        ("no_such_query", "[Kusto SYN0002] "),
        ("in_data_error", "[Kusto LimitsExceeded] "),
        ("failing_at_the_end", "[Kusto LowMemoryCondition] "),
        ("forbidden_query", "[Kusto Forbidden] "),
    ] {
        let error = exec::run(&mut kusto, text).unwrap_err();
        assert!(error.starts_with(prefix), "{text}: {error}");
        // The TUI shows the server's own message.
        assert!(error.contains(SERVER_SECRET), "{text}: {error}");
    }
    let error = exec::run(&mut kusto, "two_results").unwrap_err();
    assert!(error.contains("more than one result"), "{error}");
    let mut missing = Kusto::new(
        "kusto".into(),
        Credentials {
            database: "Nope".into(),
            ..server.credentials(Auth::None)
        },
        &[],
    );
    let error = exec::run(&mut missing, "print ok = 1").unwrap_err();
    assert!(error.starts_with("[Kusto BadRequest_DatabaseNotExist]"), "{error}");
}

#[test]
fn a_token_is_sent_and_a_wrong_one_is_refused() {
    let server = FakeKusto::start();
    server.require_token();
    let open = |auth: Auth| Kusto::new("kusto".into(), server.credentials(auth), &[]);
    let mut good = open(Auth::Token(GOOD_TOKEN.into()));
    assert!(exec::run(&mut good, "print ok = 1").is_ok());
    assert_eq!(
        server.requests().pop().unwrap().authorization.as_deref(),
        Some("Bearer good-token")
    );
    let mut bad = open(Auth::Token("expired".into()));
    let error = exec::run(&mut bad, "print ok = 1").unwrap_err();
    assert!(error.starts_with("[Kusto http_401]"), "{error}");
    let mut none = open(Auth::None);
    assert!(exec::run(&mut none, "print ok = 1").is_err());
}

#[test]
fn cancel_stops_the_query_on_the_server() {
    let server = FakeKusto::start();
    let mut kusto = server.backend();
    let cancel = kusto.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        cancel();
    });
    let error = exec::run(&mut kusto, "slow_query").unwrap_err();
    killer.join().unwrap();
    assert_eq!(error, "cancelled");
    let cancelled = wait_for_cancel(&server);
    let slow = server.requests().into_iter().find(|r| r.csl == "slow_query").unwrap();
    assert_eq!(cancelled, [slow.request_id.unwrap()]);
    // The cancel went to the management endpoint, without read-only flags.
    let stop = server
        .requests()
        .into_iter()
        .find(|r| r.csl.starts_with(".cancel query"))
        .unwrap();
    assert_eq!(stop.path, "/v1/rest/mgmt");
    assert!(stop.readonly_header.is_none());
    assert!(exec::run(&mut kusto, "print ok = 1").is_ok());
}

#[test]
fn a_timeout_stops_the_query_on_the_server_too() {
    let server = FakeKusto::start();
    let mut kusto = server.backend();
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(300),
    };
    let error = exec::run_within(&mut kusto, "slow_query", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert_eq!(wait_for_cancel(&server).len(), 1);
    assert!(exec::run(&mut kusto, "print ok = 1").is_ok());
}

#[test]
fn refused_text_never_reaches_the_server() {
    let server = FakeKusto::start();
    let mut kusto = server.backend();
    for text in [
        ".drop table people",
        ".set-or-append people <| print 1",
        "set notruncation; people",
        "people | evaluate python(typeof(*), 'result = df')",
        "evaluate http_request('https://example.invalid/')",
        "externaldata (a:string) ['https://example.invalid/x.csv']",
        "cluster('https://other.kusto.windows.net').database('db').T",
        "people | take 1; people | take 2",
        "DELETE FROM people",
        "--\nSELECT * FROM people",
    ] {
        let error = exec::run(&mut kusto, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        // A direct call skips exec, and is refused all the same.
        assert!(kusto.query(text, &limits(10)).is_err(), "{text}");
    }
    assert!(server.requests().is_empty(), "{:?}", server.requests());
}

#[test]
fn settings_parse_and_refuse_secrets_and_writes() {
    use gridpnt::config;
    let parse = |body: &str| config::connections(&config::parse_ini(&format!("[k]\n{body}")));
    for kind in ["kusto", "adx", "eventhouse"] {
        let parsed = parse(&format!(
            "type = {kind}\nhost = https://help.kusto.windows.net\ndatabase = Samples\npin = Samples, Other.T"
        ))
        .unwrap();
        let config::Kind::Kusto(settings) = &parsed[0].kind else {
            panic!("not a Kusto connection: {:?}", parsed[0].kind);
        };
        assert_eq!(settings.database, "Samples");
        assert_eq!(settings.pins, ["Samples", "Other.T"]);
    }
    for (body, needle) in [
        ("type = kusto\nhost = h\ndatabase = d\ntoken = x", "KUSTO_TOKEN"),
        ("type = kusto\nhost = h\ndatabase = d\npassword = x", "KUSTO_TOKEN"),
        ("type = kusto\nhost = h\ndatabase = d\nclient_secret = x", "KUSTO_TOKEN"),
        ("type = kusto\nhost = h\ndatabase = d\nwrite = on", "only reads"),
        ("type = kusto\nhost = h", "needs `database"),
        ("type = kusto\ndatabase = d", "needs `host"),
        ("type = kusto\nhost = h\ndatabase = d\nport = big", "invalid `port`"),
    ] {
        let error = parse(body).unwrap_err();
        assert!(error.contains(needle), "{body}: {error}");
    }
}

#[test]
fn addresses_follow_the_plain_http_rules() {
    use gridpnt::config;
    let settings = |host: &str, resource: Option<&str>| config::Kusto {
        tls: Default::default(),
        host: host.into(),
        port: None,
        database: "Samples".into(),
        sslmode: None,
        trust_server_certificate: false,
        resource: resource.map(str::to_string),
        pins: Vec::new(),
    };
    let local = Credentials::from_config(&settings("localhost", None)).unwrap();
    assert_eq!(local.base_url, "http://localhost:8080");
    assert_eq!(local.auth, Auth::None);
    assert!(Credentials::from_config(&settings("http://help.kusto.windows.net", None)).is_err());
    let remote =
        Credentials::from_config(&settings("https://help.kusto.windows.net/", Some("https://custom"))).unwrap();
    assert_eq!(remote.base_url, "https://help.kusto.windows.net");
    // KUSTO_TOKEN wins when it is set; otherwise the Azure CLI is asked.
    match remote.auth {
        Auth::Token(_) => assert!(std::env::var("KUSTO_TOKEN").is_ok()),
        Auth::AzureCli { resource } => assert_eq!(resource, "https://custom"),
        Auth::None => panic!("a token must be sent over HTTPS"),
    }
}
