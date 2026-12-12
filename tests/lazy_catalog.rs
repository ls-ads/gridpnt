//! The catalog is read one level at a time, only where the person or an
//! agent opened it: never a crawl of the whole information schema.
//! (PERF-005)

#[path = "common/bigquery_mock.rs"]
mod bigquery_mock;
#[path = "common/clickhouse_mock.rs"]
mod clickhouse_mock;
#[path = "common/pg_mock.rs"]
mod pg_mock;
#[path = "common/snowflake_mock.rs"]
mod snowflake_mock;
#[path = "common/trino_mock.rs"]
mod trino_mock;

use std::io::Cursor;
use std::sync::{Arc, Mutex};

use gridpnt::audit::AuditLog;
use gridpnt::backend::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet};
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::lsp::{self, LspServer};
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use serde_json::{Value as Json, json};

/// Whether `name` appears in `text` as a whole name: not inside a longer
/// one, so `people` is not found in `active_people`.
fn names(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        !before.is_some_and(word) && !after.is_some_and(word)
    })
}

/// Open the catalog one level at a time, first entry with children each
/// time, down to a table's columns, and check what each listing sent: a
/// few requests, naming none of the entries it returned (it did not go on
/// to list them) and none of the opened entry's siblings (it did not list
/// the levels beside it).
fn opens_one_level_at_a_time(what: &str, backend: &mut dyn Backend, sent: &dyn Fn() -> Vec<String>) {
    let mut path: Vec<String> = Vec::new();
    let mut siblings: Vec<String> = Vec::new();
    let mut levels = 0;
    loop {
        let before = sent().len();
        let nodes = backend.children(&path).unwrap();
        let these = sent()[before..].to_vec();
        assert!(
            !these.is_empty() && these.len() <= 3,
            "{what}: listing {path:?} sent {these:#?}"
        );
        for text in &these {
            for node in nodes.iter().filter(|n| n.kind != NodeKind::Column) {
                assert!(
                    !names(text, &node.name),
                    "{what}: listing {path:?} went on into {}: {text}",
                    node.name
                );
            }
            for other in &siblings {
                assert!(
                    !names(text, other),
                    "{what}: listing {path:?} also read {other}: {text}"
                );
            }
        }
        levels += 1;
        let Some(next) = nodes.iter().find(|n| n.has_children) else {
            break;
        };
        siblings = nodes
            .iter()
            .filter(|n| n.name != next.name)
            .map(|n| n.name.clone())
            .collect();
        path.push(next.name.clone());
    }
    assert!(
        nothing_more_sent(sent),
        "{what}: {levels} levels opened, but more was sent"
    );
    assert!(levels >= 3, "{what}: only {levels} levels were opened");
}

/// Nothing is sent once the listings have answered: no listing goes on
/// reading in the background.
fn nothing_more_sent(sent: &dyn Fn() -> Vec<String>) -> bool {
    let now = sent().len();
    std::thread::sleep(std::time::Duration::from_millis(50));
    sent().len() == now
}

#[test]
fn clickhouse_lists_one_level_per_opened_level() {
    use gridpnt::backend::clickhouse::{ClickHouse, Credentials};
    let server = clickhouse_mock::FakeClickHouse::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        user: "analyst".into(),
        password: Some("ch-test-key".into()),
        database: Some("analytics".into()),
        trust_server_certificate: false,
    };
    let mut backend = ClickHouse::new("ch".into(), creds, &[]);
    let log = Arc::clone(&server.requests);
    opens_one_level_at_a_time("ClickHouse", &mut backend, &|| {
        log.lock().unwrap().iter().map(|r| r.sql.clone()).collect()
    });
}

#[test]
fn trino_lists_one_level_per_opened_level() {
    use gridpnt::backend::trino::{Auth, Credentials, HeaderDialect, Trino};
    let server = trino_mock::FakeTrino::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        user: "analyst".into(),
        auth: Auth::None,
        catalog: Some("iceberg".into()),
        schema: Some("public".into()),
        role: None,
        dialect: HeaderDialect::Trino,
        trust_server_certificate: false,
    };
    let mut backend = Trino::new("tr".into(), creds, &[]);
    let log = Arc::clone(&server.requests);
    // Each statement is posted, then its result fetched: the posts are
    // what asks the server for something.
    opens_one_level_at_a_time("Trino", &mut backend, &|| {
        log.lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == "POST")
            .map(|r| r.sql.clone())
            .collect()
    });
}

#[test]
fn snowflake_lists_one_level_per_opened_level() {
    use gridpnt::backend::snowflake::Snowflake;
    use gridpnt::backend::snowflake::auth::{Credentials, TokenSource};
    let server = snowflake_mock::FakeSnowflake::start();
    let creds = Credentials {
        tls: Default::default(),
        host: server.url.clone(),
        source: TokenSource::Pat("pat-test-token".into()),
        warehouse: Some("COMPUTE_WH".into()),
        role: Some("ANALYST_RO".into()),
        database: Some("ANALYTICS".into()),
        schema: Some("PUBLIC".into()),
    };
    let mut backend = Snowflake::new("sf".into(), creds, &[]);
    let log = Arc::clone(&server.requests);
    opens_one_level_at_a_time("Snowflake", &mut backend, &|| {
        log.lock()
            .unwrap()
            .iter()
            .filter_map(|r| r.body.as_ref()?.get("statement")?.as_str().map(str::to_string))
            .collect()
    });
}

#[test]
fn bigquery_lists_one_level_per_opened_level() {
    use gridpnt::backend::bigquery::{BigQuery, Credentials, DEFAULT_WARN_BYTES};
    use gridpnt::backend::cloud_auth::GcpTokenSource;
    let server = bigquery_mock::FakeBigQuery::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        project: "demo-proj".into(),
        location: Some("US".into()),
        max_bytes_billed: Some(10 * 1024 * 1024 * 1024),
        warn_bytes: DEFAULT_WARN_BYTES,
        source: GcpTokenSource::Bearer("bq-test-token".into()),
    };
    let mut backend = BigQuery::new("bq".into(), creds, &[]);
    let log = Arc::clone(&server.requests);
    opens_one_level_at_a_time("BigQuery", &mut backend, &|| {
        log.lock()
            .unwrap()
            .iter()
            .map(|r| format!("{} {}", r.method, r.path))
            .collect()
    });
}

#[test]
fn postgres_lists_one_level_per_opened_level() {
    use gridpnt::config::{Postgres as PgConfig, PostgresAuth, SslMode};
    let server = pg_mock::FakePg::start(pg_mock::AuthMode::Trust, "");
    let cfg = PgConfig {
        host: "127.0.0.1".into(),
        port: server.port,
        database: "app".into(),
        user: Some("alice".into()),
        sslmode: Some(SslMode::Disable),
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls: Default::default(),
        auth: PostgresAuth::Standard,
        spn: None,
        pins: Vec::new(),
    };
    let mut backend = gridpnt::backend::postgres::Postgres::connect("pg".into(), &cfg).unwrap();
    let log = Arc::clone(&server.queries);
    // PostgreSQL scopes its listings with parameters, so the statements
    // name no schema or table at all; that each level sends its own few
    // statements is what shows here.
    opens_one_level_at_a_time("PostgreSQL", &mut backend, &|| log.lock().unwrap().clone());
}

/// A catalog of two databases, each with two schemas of two tables, that
/// records every listing asked of it.
struct Recording {
    asked: Arc<Mutex<Vec<Vec<String>>>>,
}

fn node(name: &str, kind: NodeKind) -> CatalogNode {
    CatalogNode {
        name: name.into(),
        kind,
        detail: if kind == NodeKind::Column {
            "int".into()
        } else {
            String::new()
        },
        has_children: kind != NodeKind::Column,
    }
}

impl Backend for Recording {
    fn label(&self) -> String {
        "recording".into()
    }
    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        self.asked.lock().unwrap().push(path.to_vec());
        Ok(match path.len() {
            0 => vec![node("main", NodeKind::Catalog), node("other", NodeKind::Catalog)],
            1 => vec![node("sales", NodeKind::Schema), node("hr", NodeKind::Schema)],
            2 => vec![node("orders", NodeKind::Table), node("staff", NodeKind::Table)],
            3 => vec![node("id", NodeKind::Column), node("total", NodeKind::Column)],
            _ => Vec::new(),
        })
    }
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        (path.len() == 3).then(|| path.join("."))
    }
    fn query(&mut self, _: &str, _: &Limits) -> Result<ResultSet> {
        Err("not used".into())
    }
    fn canceller(&self) -> Cancel {
        Box::new(|| {})
    }
}

fn recording() -> (Recording, Arc<Mutex<Vec<Vec<String>>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    (
        Recording {
            asked: Arc::clone(&asked),
        },
        asked,
    )
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

/// An agent's search, `status` and `check_query` read only what is cached,
/// asking the database nothing; listing a level not cached asks for that
/// level alone.
#[test]
fn an_agents_search_status_and_check_never_crawl() {
    let (backend, asked) = recording();
    let mut cache = CatalogCache::default();
    // What the person opened before: the top, one database and one schema.
    cache.put(
        &[],
        &[node("main", NodeKind::Catalog), node("other", NodeKind::Catalog)],
    );
    cache.put(
        &path(&["main"]),
        &[node("sales", NodeKind::Schema), node("hr", NodeKind::Schema)],
    );
    cache.put(
        &path(&["main", "sales"]),
        &[node("orders", NodeKind::Table), node("staff", NodeKind::Table)],
    );
    let policy = AgentPolicy {
        privacy: true,
        comments: false,
        queries: true,
    };
    let mut session = AgentSession::with_cache(
        Box::new(backend),
        "lake".into(),
        None,
        policy,
        cache,
        AuditLog::disabled(),
    )
    .with_network(true);
    let mut call = |name: &str, args: Json| -> Json {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                             "params": { "name": name, "arguments": args }});
        let mut out = Vec::new();
        mcp::serve(&mut session, Cursor::new(format!("{request}\n")), &mut out).unwrap();
        let reply: Json = serde_json::from_slice(&out).unwrap();
        assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };

    let found = call("search_catalog", json!({ "pattern": "ord" }));
    assert_eq!(found["items"][0]["path"], json!(["main", "sales", "orders"]), "{found}");
    // A name only an uncached level holds is not found, rather than fetched.
    let missing = call("search_catalog", json!({ "pattern": "total" }));
    assert_eq!(missing["items"], json!([]), "{missing}");
    call("status", json!({}));
    call("check_query", json!({ "sql": "SELECT nope FROM main.sales.orders" }));
    call("list_catalog", json!({ "path": ["main"] }));
    assert_eq!(
        *asked.lock().unwrap(),
        Vec::<Vec<String>>::new(),
        "the database was asked"
    );

    // Opening a level that is not cached lists that level alone.
    call("list_catalog", json!({ "path": ["main", "hr"] }));
    assert_eq!(*asked.lock().unwrap(), vec![path(&["main", "hr"])]);
}

/// The language server lists only the top of the catalog and the levels a
/// document names, for its diagnostics, completion and hover: never the
/// other databases, schemas or tables.
#[test]
fn the_language_server_lists_only_what_a_document_names() {
    let (backend, asked) = recording();
    let text = "SELECT o. FROM main.sales.orders o";
    let mut input = Vec::new();
    let messages = [
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"capabilities": {}}}),
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen",
               "params": {"textDocument": {"uri": "file:///q.sql", "languageId": "sql", "version": 1, "text": text}}}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "textDocument/completion",
               "params": {"textDocument": {"uri": "file:///q.sql"}, "position": {"line": 0, "character": 9}}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/hover",
               "params": {"textDocument": {"uri": "file:///q.sql"}, "position": {"line": 0, "character": 28}}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/completion",
               "params": {"textDocument": {"uri": "file:///q.sql"}, "position": {"line": 0, "character": 15}}}),
    ];
    for message in &messages {
        lsp::write_message(&mut input, message).unwrap();
    }
    let mut output = Vec::new();
    LspServer::new(Some(Box::new(backend)), CatalogCache::default())
        .serve(Cursor::new(input), &mut output)
        .unwrap();

    // The columns were offered, so the named table was read.
    let mut replies = Cursor::new(output);
    let mut offered = Vec::new();
    while let Some(reply) = lsp::read_message(&mut replies).unwrap() {
        if reply["id"] == 1 {
            offered = reply["result"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|i| i["label"].as_str().map(str::to_string))
                .collect();
        }
    }
    assert!(offered.contains(&"total".to_string()), "{offered:?}");

    let named = path(&["main", "sales", "orders"]);
    let asked = asked.lock().unwrap().clone();
    for listed in &asked {
        assert!(
            named.starts_with(listed),
            "{listed:?} was listed, though the document names only {named:?}: {asked:?}"
        );
    }
}
