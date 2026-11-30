//! End-to-end Trino & Presto `/v1/statement` tests against a loopback server.

#[path = "common/trino_mock.rs"]
mod trino_mock;

use std::io::Cursor;

use gridpnt::audit::AuditLog;
use gridpnt::backend::trino::{Auth, Credentials, HeaderDialect, Trino};
use gridpnt::backend::{Backend, NodeKind, Value};
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::exec;
use gridpnt::lsp::{self, LspServer};
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use serde_json::{Value as Json, json};
use trino_mock::FakeTrino;

fn creds(url: &str, dialect: HeaderDialect) -> Credentials {
    Credentials {
        base_url: url.to_string(),
        user: "analyst".into(),
        auth: Auth::None,
        catalog: Some("iceberg".into()),
        schema: Some("public".into()),
        role: None,
        dialect,
        trust_server_certificate: false,
    }
}

#[test]
fn catalog_pins_presto_headers_and_same_origin_redirect_protection_work() {
    let server = FakeTrino::start();
    let mut tr = Trino::new("tr-dev".into(), creds(&server.url, HeaderDialect::Trino), &[]);

    let cats = tr.children(&[]).unwrap();
    assert_eq!(
        cats.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [("iceberg", NodeKind::Catalog), ("tpch", NodeKind::Catalog)]
    );
    let schemas = tr.children(&["iceberg".into()]).unwrap();
    assert_eq!(
        schemas.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
        ["public", "sales"]
    );
    let rels = tr.children(&["iceberg".into(), "public".into()]).unwrap();
    assert_eq!(
        rels.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [
            ("active_people", NodeKind::View),
            ("people", NodeKind::Table),
            ("we\"ird", NodeKind::Table),
        ]
    );

    // Cross-origin nextUri redirect must be refused to protect credentials!
    let err = exec::run(&mut tr, "SELECT cross_origin_redirect").unwrap_err();
    assert!(err.contains("different host"), "{err}");

    // Legacy PrestoDB header dialect sends X-Presto-User instead of X-Trino-User.
    let before = server.requests.lock().unwrap().len();
    let mut presto = Trino::new("presto-dev".into(), creds(&server.url, HeaderDialect::Presto), &[]);
    assert_eq!(
        exec::run(&mut presto, "SELECT 1").unwrap().rows,
        [vec![Value::Integer(1)]]
    );
    let reqs = &server.requests.lock().unwrap()[before..];
    assert!(reqs.iter().all(|r| r.presto_user_header.as_deref() == Some("analyst")));
    assert!(reqs.iter().all(|r| r.user_header.is_none()));
}

#[test]
fn mcp_privacy_scrubs_trino_errors_profiles_safely_and_lsp_completes() {
    let server = FakeTrino::start();
    let tr = Trino::new("tr-mcp".into(), creds(&server.url, HeaderDialect::Trino), &[]);
    let mut session = AgentSession::with_cache(
        Box::new(tr),
        "tr-mcp".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );

    let reqs = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT error_canary"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["iceberg","public","people"]}}}),
    ];
    let mut input = String::new();
    for r in &reqs {
        input.push_str(&r.to_string());
        input.push('\n');
    }
    let mut out = Vec::new();
    mcp::serve(&mut session, Cursor::new(input), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(!text.contains("TRINO_CANARY_555"), "privacy leak: {text}");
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
    assert!(cols.iter().find(|c| c["name"] == "tags").unwrap()["distinct_count"].is_null());
    assert!(cols.iter().find(|c| c["name"] == "attrs").unwrap()["distinct_count"].is_null());

    // LSP completion works against Trino backend.
    let tr_lsp = Trino::new("tr-lsp".into(), creds(&server.url, HeaderDialect::Trino), &[]);
    let mut lsp_in = Vec::new();
    lsp::write_message(
        &mut lsp_in,
        &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///q.sql","text":"SELECT p. FROM iceberg.public.people p"}}}),
    )
    .unwrap();
    lsp::write_message(
        &mut lsp_in,
        &json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///q.sql"},"position":{"line":0,"character":9}}}),
    )
    .unwrap();
    let mut lsp_out = Vec::new();
    LspServer::new(Some(Box::new(tr_lsp)), CatalogCache::default())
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
