//! End-to-end libSQL / Turso Hrana HTTP backend tests against a loopback server.

#[path = "common/libsql_mock.rs"]
mod libsql_mock;

use std::io::Cursor;

use gridpnt::audit::AuditLog;
use gridpnt::backend::libsql::{Credentials, LibSql};
use gridpnt::backend::{Backend, NodeKind, Value};
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::exec;
use gridpnt::lsp::{self, LspServer};
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use libsql_mock::FakeLibSql;
use serde_json::{Value as Json, json};

fn creds(url: &str) -> Credentials {
    Credentials {
        tls: Default::default(),
        base_url: url.to_string(),
        auth_token: Some("turso-test-jwt".into()),
        trust_server_certificate: false,
    }
}

#[test]
fn catalog_fk_pins_readonly_and_guarded_writes_work() {
    let server = FakeLibSql::start();
    let mut ls = LibSql::new("turso-dev".into(), creds(&server.url), &[]);
    assert_eq!(ls.cache_name().as_deref(), Some("turso-dev"));

    let rels = ls.children(&[]).unwrap();
    assert_eq!(
        rels.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [
            ("active_people", NodeKind::View),
            ("people", NodeKind::Table),
            ("we\"ird", NodeKind::Table),
        ]
    );

    let cols = ls.children(&["people".into()]).unwrap();
    assert_eq!(cols[0].name, "id");
    assert_eq!(cols[0].detail, "integer pk not null");
    assert_eq!(cols[1].name, "name");
    assert_eq!(cols[1].detail, "text");
    assert_eq!(cols[2].name, "org_id");
    assert_eq!(cols[2].detail, "integer not null fk -> orgs.id");

    // Bearer auth header travels on every /v2/pipeline request, wrapped in BEGIN READONLY .. ROLLBACK.
    for req in server.requests.lock().unwrap().iter() {
        assert_eq!(req.path, "/v2/pipeline");
        assert_eq!(req.auth.as_deref(), Some("Bearer turso-test-jwt"));
        assert_eq!(req.sqls.first().map(String::as_str), Some("BEGIN READONLY"));
        assert_eq!(req.sqls.last().map(String::as_str), Some("ROLLBACK"));
    }

    // Pins filter tables cleanly.
    let mut pinned = LibSql::new("turso-pin".into(), creds(&server.url), &["people".into()]);
    let pinned_rels = pinned.children(&[]).unwrap();
    assert_eq!(pinned_rels.len(), 1);
    assert_eq!(pinned_rels[0].name, "people");

    // Engine-level read-only rejects direct writes even bypassing exec::run guard.
    let err = ls
        .query("DELETE FROM people", &exec::LIMITS)
        .expect_err("PRAGMA query_only = ON must refuse writes");
    assert!(err.contains("SQLITE_READONLY"), "{err}");

    // Guarded writes refused unless write = on; succeed when enabled.
    assert!(
        ls.execute_write("INSERT INTO people VALUES (1, 'Ada', 1)", &exec::LIMITS)
            .is_err()
    );
    let mut writable = LibSql::new("turso-w".into(), creds(&server.url), &[]).with_write_enabled(true);
    let res = exec::run_confirmed_write(&mut writable, "INSERT INTO people VALUES (1, 'Ada', 1)").unwrap();
    assert_eq!(res.rows, [vec![Value::Integer(1)]]);
}

#[test]
fn mcp_privacy_scrubs_libsql_errors_profiles_safely_and_lsp_completes() {
    let server = FakeLibSql::start();
    let ls = LibSql::new("turso-mcp".into(), creds(&server.url), &[]);
    let mut session = AgentSession::with_cache(
        Box::new(ls),
        "turso-mcp".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );

    let reqs = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT error_canary"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["people"]}}}),
    ];
    let mut input = String::new();
    for r in &reqs {
        input.push_str(&r.to_string());
        input.push('\n');
    }
    let mut out = Vec::new();
    mcp::serve(&mut session, Cursor::new(input), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(!text.contains("CANARY_LIBSQL_SECRET_777"), "privacy leak: {text}");
    let replies: Vec<Json> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(
        replies[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("TABLE_OR_VIEW_NOT_FOUND"),
        "{replies:?}"
    );
    let profile: Json = serde_json::from_str(replies[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(profile["row_count"], 10);

    // LSP completion works against libSQL backend.
    let ls_lsp = LibSql::new("turso-lsp".into(), creds(&server.url), &[]);
    let mut lsp_in = Vec::new();
    lsp::write_message(
        &mut lsp_in,
        &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///q.sql","text":"SELECT p. FROM people p"}}}),
    )
    .unwrap();
    lsp::write_message(
        &mut lsp_in,
        &json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///q.sql"},"position":{"line":0,"character":9}}}),
    )
    .unwrap();
    let mut lsp_out = Vec::new();
    LspServer::new(Some(Box::new(ls_lsp)), CatalogCache::default())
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
