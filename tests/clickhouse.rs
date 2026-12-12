//! End-to-end ClickHouse HTTP backend tests against a loopback server.

#[path = "common/clickhouse_mock.rs"]
mod clickhouse_mock;

use std::io::Cursor;
use std::sync::atomic::Ordering;

use clickhouse_mock::FakeClickHouse;
use gridpnt::audit::AuditLog;
use gridpnt::backend::clickhouse::{ClickHouse, Credentials};
use gridpnt::backend::{Backend, NodeKind, Value};
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::exec;
use gridpnt::lsp::{self, LspServer};
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use serde_json::{Value as Json, json};

fn creds(url: &str) -> Credentials {
    Credentials {
        tls: Default::default(),
        base_url: url.to_string(),
        user: "analyst".into(),
        password: Some("ch-test-key".into()),
        database: Some("analytics".into()),
        trust_server_certificate: false,
    }
}

#[test]
fn catalog_pins_readonly_fallback_and_guarded_writes_work() {
    let server = FakeClickHouse::start();
    let mut ch = ClickHouse::new("ch-dev".into(), creds(&server.url), &[]);
    assert_eq!(ch.cache_name().as_deref(), Some("ch-dev"));

    let dbs = ch.children(&[]).unwrap();
    assert_eq!(
        dbs.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [("analytics", NodeKind::Catalog), ("default", NodeKind::Catalog)]
    );

    let rels = ch.children(&["analytics".into()]).unwrap();
    assert_eq!(
        rels.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [
            ("active_people", NodeKind::View),
            ("people", NodeKind::Table),
            ("we`ird", NodeKind::Table),
        ]
    );

    let cols = ch.children(&["analytics".into(), "people".into()]).unwrap();
    assert_eq!(cols[0].name, "id");
    assert_eq!(cols[0].detail, "UInt64 pk not null");
    assert_eq!(cols[1].name, "name");
    // A column's comment follows its type (CAT-001).
    assert_eq!(cols[1].detail, "Nullable(String) -- Nickname if set");

    // Credentials travel via X-ClickHouse-User / X-ClickHouse-Key headers, never in URLs.
    for req in server.requests.lock().unwrap().iter() {
        assert_eq!(req.user.as_deref(), Some("analyst"));
        assert_eq!(req.key.as_deref(), Some("ch-test-key"));
        assert!(!req.target.contains("ch-test-key"));
    }

    // Pins restrict databases without hitting the server.
    let before = server.requests.lock().unwrap().len();
    let mut pinned = ClickHouse::new("ch-pin".into(), creds(&server.url), &["analytics.people".into()]);
    assert_eq!(pinned.children(&[]).unwrap()[0].name, "analytics");
    assert_eq!(server.requests.lock().unwrap().len(), before);
    let pinned_rels = pinned.children(&["analytics".into()]).unwrap();
    assert_eq!(pinned_rels.len(), 1);
    assert_eq!(pinned_rels[0].name, "people");

    // Server profile locked to `readonly=1` (code 164 on setting overrides) retries cleanly.
    server.locked_readonly_1.store(true, Ordering::SeqCst);
    let rs = exec::run(&mut ch, "SELECT 1").unwrap();
    assert_eq!(rs.rows, [vec![Value::Integer(1)]]);
    server.locked_readonly_1.store(false, Ordering::SeqCst);

    // Guarded writes refused unless enabled; succeed when write = on.
    assert!(
        ch.execute_write("INSERT INTO people VALUES (1)", &exec::LIMITS)
            .is_err()
    );
    let mut writable = ClickHouse::new("ch-w".into(), creds(&server.url), &[]).with_write_enabled(true);
    assert!(exec::run_confirmed_write(&mut writable, "INSERT INTO people VALUES (1)").is_ok());
}

#[test]
fn mcp_privacy_scrubs_clickhouse_errors_profiles_safely_and_lsp_completes() {
    let server = FakeClickHouse::start();
    let ch = ClickHouse::new("ch-mcp".into(), creds(&server.url), &[]);
    let mut session = AgentSession::with_cache(
        Box::new(ch),
        "ch-mcp".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );

    let reqs = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT cast_error_canary"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["analytics","people"]}}}),
    ];
    let mut input = String::new();
    for r in &reqs {
        input.push_str(&r.to_string());
        input.push('\n');
    }
    let mut out = Vec::new();
    mcp::serve(&mut session, Cursor::new(input), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(!text.contains("CANARY_CH_SECRET_404"), "privacy leak: {text}");
    let replies: Vec<Json> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(
        replies[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("CAST_INVALID_INPUT"),
        "{replies:?}"
    );
    let profile: Json = serde_json::from_str(replies[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let cols = profile["columns"].as_array().unwrap();
    let tags = cols.iter().find(|c| c["name"] == "tags").unwrap();
    let attrs = cols.iter().find(|c| c["name"] == "attrs").unwrap();
    assert!(tags["distinct_count"].is_null());
    assert!(attrs["distinct_count"].is_null());

    // LSP completion works against ClickHouse backend.
    let ch_lsp = ClickHouse::new("ch-lsp".into(), creds(&server.url), &[]);
    let mut lsp_in = Vec::new();
    lsp::write_message(
        &mut lsp_in,
        &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///q.sql","text":"SELECT p. FROM analytics.people p"}}}),
    )
    .unwrap();
    lsp::write_message(
        &mut lsp_in,
        &json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///q.sql"},"position":{"line":0,"character":9}}}),
    )
    .unwrap();
    let mut lsp_out = Vec::new();
    LspServer::new(Some(Box::new(ch_lsp)), CatalogCache::default())
        .serve(Cursor::new(lsp_in), &mut lsp_out)
        .unwrap();
    let reply = lsp::read_message(&mut Cursor::new(lsp_out)).unwrap().unwrap();
    let labels: Vec<&str> = reply["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(labels.contains(&"id") && labels.contains(&"name"), "{labels:?}");
}

/// The `query_id` the backend gave the most recent slow query.
fn slow_query_id(server: &FakeClickHouse, before: usize) -> String {
    let reqs = server.requests.lock().unwrap();
    let req = reqs[before..]
        .iter()
        .rev()
        .find(|r| r.sql.contains("slow_query"))
        .expect("slow query reached the server");
    let qs = req.target.split_once('?').map(|(_, q)| q).unwrap_or("");
    qs.split('&')
        .find_map(|kv| kv.strip_prefix("query_id="))
        .expect("slow query carries a query_id")
        .to_string()
}

// DB-011, SAFE-005: cancel and timeout both send KILL QUERY for the running
// query's own id, not just stop waiting for it.
#[test]
fn cancel_and_timeout_send_kill_query_for_the_running_id() {
    use gridpnt::backend::Limits;
    use std::time::Duration;

    let server = FakeClickHouse::start();
    let mut ch = ClickHouse::new("ch-kill".into(), creds(&server.url), &[]);

    // Cancel once the slow query has reached the server.
    let cancel = ch.canceller();
    let seen = std::sync::Arc::clone(&server.requests);
    let killer = std::thread::spawn(move || {
        while !seen.lock().unwrap().iter().any(|r| r.sql.contains("slow_query")) {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        cancel();
    });
    let err = exec::run(&mut ch, "SELECT slow_query").unwrap_err();
    killer.join().unwrap();
    assert_eq!(err, "cancelled");
    let cancelled_id = slow_query_id(&server, 0);
    assert!(
        server.killed_ids.lock().unwrap().contains(&cancelled_id),
        "cancel must KILL QUERY {cancelled_id}"
    );

    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(600),
    };
    let before = server.requests.lock().unwrap().len();
    let err = exec::run_within(&mut ch, "SELECT slow_query", &short).unwrap_err();
    assert!(err.starts_with("timed out"), "{err}");
    let timed_out_id = slow_query_id(&server, before);
    assert_ne!(timed_out_id, cancelled_id, "each query gets its own id");
    // The kill is sent before the error returns, but give the mock a moment
    // to record it.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !server.killed_ids.lock().unwrap().contains(&timed_out_id) {
        assert!(
            std::time::Instant::now() < deadline,
            "timeout must KILL QUERY {timed_out_id}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
