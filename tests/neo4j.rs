//! Neo4j against a loopback server. (DB-009)

#[path = "common/neo4j_mock.rs"]
mod neo4j_mock;

use std::thread;
use std::time::Duration;

use gridpnt::backend::neo4j::{Credentials, Neo4j};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::exec;
use neo4j_mock::{FakeNeo4j, GOOD_AUTH, SERVER_SECRET};

fn open_with(server: &FakeNeo4j, authorization: Option<&str>, pins: &[String]) -> Neo4j {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        database: "neo4j".into(),
        authorization: authorization.map(str::to_string),
        trust_server_certificate: false,
    };
    Neo4j::new("graph".into(), creds, pins)
}

fn open(server: &FakeNeo4j) -> Neo4j {
    open_with(server, None, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

#[test]
fn catalog_lists_labels_types_and_sampled_property_types() {
    let server = FakeNeo4j::start();
    let mut neo = open(&server);
    let root: Vec<(String, NodeKind)> = neo
        .children(&[])
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.kind))
        .collect();
    assert_eq!(
        root,
        [
            ("Node labels".to_string(), NodeKind::Schema),
            ("Relationship types".to_string(), NodeKind::Schema)
        ]
    );
    let labels: Vec<String> = neo
        .children(&path(&["Node labels"]))
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(labels, ["Secret", "people", "we\"ird"]);
    let types = neo.children(&path(&["Relationship types"])).unwrap();
    assert_eq!((types[0].name.as_str(), types[0].kind), ("KNOWS", NodeKind::View));
    let props: Vec<(String, String)> = neo
        .children(&path(&["Node labels", "people"]))
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.detail))
        .collect();
    assert_eq!(
        props,
        [
            ("id".to_string(), "INTEGER".to_string()),
            ("name".to_string(), "STRING".to_string())
        ]
    );
    // Catalog reads run in read transactions too.
    assert!(
        server
            .requests()
            .iter()
            .all(|r| r.access_mode.as_deref() == Some("READ"))
    );
}

#[test]
fn pins_limit_the_labels_and_types_listed() {
    let server = FakeNeo4j::start();
    let mut neo = open_with(&server, None, &["people".to_string()]);
    let labels: Vec<String> = neo
        .children(&path(&["Node labels"]))
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(labels, ["people"]);
    assert!(neo.children(&path(&["Relationship types"])).unwrap().is_empty());
}

#[test]
fn queries_run_in_read_transactions_with_a_cancel_tag() {
    let server = FakeNeo4j::start();
    let mut neo = open(&server);
    let result = exec::run(&mut neo, "RETURN typed_sample").unwrap();
    assert_eq!(result.columns, ["id", "name", "score", "photo", "nothing"]);
    assert_eq!(
        result.rows,
        [vec![
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Blob(2),
            Value::Null
        ]]
    );
    let sent = server.requests().pop().unwrap();
    assert_eq!(sent.path, "/db/neo4j/query/v2");
    assert_eq!(sent.access_mode.as_deref(), Some("READ"));
    assert!(sent.statement.starts_with("/* gridpnt-"), "{}", sent.statement);
    assert!(
        sent.statement.ends_with("*/\nRETURN typed_sample"),
        "{}",
        sent.statement
    );
}

#[test]
fn nodes_are_shown_as_json() {
    let server = FakeNeo4j::start();
    let mut neo = open(&server);
    let preview = neo.preview_sql(&path(&["Node labels", "people"])).unwrap();
    assert_eq!(preview, "MATCH (n:`people`) RETURN n");
    let result = exec::run(&mut neo, &preview).unwrap();
    assert_eq!(
        result.rows[0][0],
        Value::Text(r#"{"elementId":"4:mock:0","labels":["people"],"properties":{"id":1,"name":"Ada"}}"#.into())
    );
}

#[test]
fn an_old_server_gets_the_transaction_api_found_once() {
    let server = FakeNeo4j::start();
    server.old_server();
    let mut neo = open(&server);
    let result = exec::run(&mut neo, "RETURN typed_sample").unwrap();
    // Plain JSON cannot tell bytes from a list of numbers.
    assert_eq!(
        result.rows[0][..3],
        [Value::Integer(1), Value::Text("Ada".into()), Value::Real(9.5)]
    );
    assert_eq!(result.rows[0][4], Value::Null);
    exec::run(&mut neo, "RETURN 1 AS ok").unwrap();
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(
        paths,
        [
            "/db/neo4j/query/v2",
            "/db/neo4j/tx/commit",
            // Remembered: the second query goes straight to the old API.
            "/db/neo4j/tx/commit",
        ]
    );
    let old: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("/tx/commit"))
        .collect();
    assert!(old.iter().all(|r| r.access_mode.as_deref() == Some("READ")));
    // No valueType() before Neo4j 5.13: property names without types.
    let props: Vec<(String, String)> = neo
        .children(&path(&["Node labels", "people"]))
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.detail))
        .collect();
    assert_eq!(
        props,
        [("id".to_string(), String::new()), ("name".to_string(), String::new())]
    );
}

#[test]
fn the_row_cap_is_exact() {
    let server = FakeNeo4j::start();
    let mut neo = open(&server);
    let capped = exec::run_within(&mut neo, "RETURN many_rows", &limits(5)).unwrap();
    assert_eq!(capped.rows.len(), 5);
    assert!(capped.truncated);
    let exact = exec::run_within(&mut neo, "RETURN exact_five", &limits(5)).unwrap();
    assert_eq!(exact.rows.len(), 5);
    assert!(!exact.truncated);
}

#[test]
fn errors_carry_the_neo4j_status_code() {
    let server = FakeNeo4j::start();
    let mut neo = open(&server);
    let error = exec::run(&mut neo, "RETURN server_error").unwrap_err();
    assert!(
        error.starts_with("[Neo4j Neo.ClientError.Statement.SyntaxError] "),
        "{error}"
    );
    let mut missing = Neo4j::new(
        "graph".into(),
        Credentials {
            tls: Default::default(),
            base_url: server.url.clone(),
            database: "nope".into(),
            authorization: None,
            trust_server_certificate: false,
        },
        &[],
    );
    let error = exec::run(&mut missing, "RETURN 1 AS ok").unwrap_err();
    assert!(
        error.starts_with("[Neo4j Neo.ClientError.Database.DatabaseNotFound]"),
        "{error}"
    );
}

#[test]
fn credentials_are_sent_and_a_wrong_one_is_refused() {
    let server = FakeNeo4j::start();
    server.require_auth();
    let mut good = open_with(&server, Some(GOOD_AUTH), &[]);
    assert!(exec::run(&mut good, "RETURN 1 AS ok").is_ok());
    let mut bad = open_with(&server, Some("Basic bm9wZTpub3Bl"), &[]);
    let error = exec::run(&mut bad, "RETURN 1 AS ok").unwrap_err();
    assert!(
        error.starts_with("[Neo4j Neo.ClientError.Security.Unauthorized]"),
        "{error}"
    );
    let mut none = open(&server);
    assert!(exec::run(&mut none, "RETURN 1 AS ok").is_err());
}

#[test]
fn cancel_terminates_the_transaction_on_the_server() {
    let server = FakeNeo4j::start();
    let mut neo = open(&server);
    let cancel = neo.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        cancel();
    });
    let error = exec::run(&mut neo, "RETURN slow_query").unwrap_err();
    killer.join().unwrap();
    assert_eq!(error, "cancelled");
    // The stop request runs on its own thread; give it a moment.
    for _ in 0..100 {
        if !server.terminated().is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(server.terminated(), ["neo4j-transaction-0"]);
    assert!(exec::run(&mut neo, "RETURN 1 AS ok").is_ok());
}

#[test]
fn a_timeout_stops_the_query_and_the_connection_stays_usable() {
    let server = FakeNeo4j::start();
    let mut neo = open(&server);
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(300),
    };
    let error = exec::run_within(&mut neo, "RETURN slow_query", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(exec::run(&mut neo, "RETURN 1 AS ok").is_ok());
}

#[test]
fn writes_never_reach_the_server() {
    let server = FakeNeo4j::start();
    let mut neo = open(&server);
    for text in [
        "CREATE (n:Person)",
        "MATCH (n) DETACH DELETE n",
        "LOAD CSV FROM 'file:///etc/passwd' AS row RETURN row",
        "CALL apoc.load.json('https://example.invalid')",
        "RETURN 1; CREATE (n)",
    ] {
        let error = exec::run(&mut neo, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        // A direct call skips exec, and is refused all the same.
        assert!(neo.query(text, &limits(10)).is_err(), "{text}");
    }
    assert!(server.requests().is_empty(), "{:?}", server.requests());
}

#[test]
fn errors_keep_the_servers_message_for_the_tui() {
    // The canary is only in the server's error text, never in a query.
    let server = FakeNeo4j::start();
    let mut neo = open(&server);
    let error = exec::run(&mut neo, "RETURN server_error").unwrap_err();
    assert!(
        error.contains(SERVER_SECRET),
        "the TUI shows the server's message: {error}"
    );
}

#[test]
fn settings_parse_and_refuse_secrets_and_writes() {
    use gridpnt::config;
    let parse = |body: &str| config::connections(&config::parse_ini(&format!("[g]\n{body}")));
    let parsed =
        parse("type = neo4j\nhost = localhost\nuser = reader\ndatabase = movies\npin = Person, KNOWS").unwrap();
    let config::Kind::Neo4j(neo) = &parsed[0].kind else {
        panic!("not a Neo4j connection: {:?}", parsed[0].kind);
    };
    assert_eq!(
        (
            neo.host.as_str(),
            neo.port,
            neo.user.as_deref(),
            neo.database.as_deref()
        ),
        ("localhost", None, Some("reader"), Some("movies"))
    );
    assert_eq!(neo.pins, ["Person", "KNOWS"]);
    for (body, needle) in [
        ("type = neo4j\nhost = h\npassword = x", "NEO4J_PASSWORD"),
        ("type = neo4j\nhost = h\ntoken = x", "NEO4J_TOKEN"),
        ("type = neo4j\nhost = h\nwrite = on", "only reads"),
        ("type = neo4j\nhost = h\nport = big", "invalid `port`"),
        ("type = neo4j", "needs `host"),
    ] {
        let error = parse(body).unwrap_err();
        assert!(error.contains(needle), "{body}: {error}");
    }
}

#[test]
fn addresses_follow_the_plain_http_and_port_rules() {
    use gridpnt::config;
    let creds = |host: &str, port: Option<u16>, sslmode: Option<config::SslMode>| {
        let cfg = config::Neo4j {
            tls: Default::default(),
            host: host.into(),
            port,
            user: None,
            database: None,
            sslmode,
            trust_server_certificate: false,
            pins: Vec::new(),
        };
        Credentials::from_config(&cfg).map(|c| (c.base_url, c.database))
    };
    assert_eq!(
        creds("localhost", None, None).unwrap(),
        ("http://localhost:7474".to_string(), "neo4j".to_string())
    );
    assert_eq!(
        creds("graph.example.com", None, None).unwrap().0,
        "https://graph.example.com:7473"
    );
    assert_eq!(
        creds("graph.example.com", Some(8443), None).unwrap().0,
        "https://graph.example.com:8443"
    );
    assert_eq!(
        creds("neo4j+s://abcd1234.databases.neo4j.io", None, None).unwrap().0,
        "https://abcd1234.databases.neo4j.io"
    );
    assert!(
        creds("http://graph.example.com", None, None).is_err(),
        "plain HTTP to another host"
    );
    assert!(
        creds("http://user:pw@localhost", None, None).is_err(),
        "credentials in the URL"
    );
    assert!(creds("bolt://localhost:7687", None, None).is_err());
    assert_eq!(
        creds("graph.internal", None, Some(config::SslMode::Disable)).unwrap().0,
        "http://graph.internal:7474"
    );
}

#[test]
fn cancel_on_an_old_servers_first_query_uses_the_old_api() {
    let server = FakeNeo4j::start();
    server.old_server();
    let mut neo = open(&server);
    let cancel = neo.canceller();
    // Cancel once the server has the query, not after a fixed wait, which
    // a loaded machine can outrun.
    thread::scope(|scope| {
        scope.spawn(|| {
            let started = std::time::Instant::now();
            while !server.requests().iter().any(|r| r.statement.contains("slow_query")) {
                assert!(started.elapsed() < Duration::from_secs(10), "the query never arrived");
                thread::sleep(Duration::from_millis(10));
            }
            thread::sleep(Duration::from_millis(50));
            cancel();
        });
        assert_eq!(exec::run(&mut neo, "RETURN slow_query").unwrap_err(), "cancelled");
    });
    for _ in 0..100 {
        if !server.terminated().is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(server.terminated(), ["neo4j-transaction-0"]);
    let stops: Vec<String> = server
        .requests()
        .into_iter()
        .filter(|r| r.statement.starts_with("TERMINATE"))
        .map(|r| format!("{} {}", r.path, r.access_mode.unwrap_or_default()))
        .collect();
    assert_eq!(stops, ["/db/neo4j/tx/commit READ"]);
}
