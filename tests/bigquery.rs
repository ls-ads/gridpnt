//! End-to-end Google BigQuery REST API v2 tests against a loopback server.

#[path = "common/bigquery_mock.rs"]
mod bigquery_mock;

use std::io::Cursor;
use std::sync::atomic::Ordering;

use bigquery_mock::FakeBigQuery;
use gridpnt::audit::AuditLog;
use gridpnt::backend::bigquery::{BigQuery, Credentials, DEFAULT_WARN_BYTES};
use gridpnt::backend::cloud_auth::GcpTokenSource;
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
        base_url: url.to_string(),
        project: "demo-proj".into(),
        location: Some("US".into()),
        max_bytes_billed: Some(10 * 1024 * 1024 * 1024),
        warn_bytes: DEFAULT_WARN_BYTES,
        source: GcpTokenSource::Bearer("bq-test-token".into()),
    }
}

#[test]
fn catalog_pk_fk_dry_run_cost_warning_and_writes_work() {
    let server = FakeBigQuery::start();
    let mut bq = BigQuery::new("bq-dev".into(), creds(&server.url), &[]);
    assert_eq!(bq.cache_name().as_deref(), Some("bq-dev"));

    let ds = bq.children(&[]).unwrap();
    assert_eq!(
        ds.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [("analytics", NodeKind::Schema), ("raw", NodeKind::Schema)]
    );

    let tbls = bq.children(&["analytics".into()]).unwrap();
    assert_eq!(
        tbls.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [
            ("active_people", NodeKind::View),
            ("people", NodeKind::Table),
            ("we`ird", NodeKind::Table),
        ]
    );

    let cols = bq.children(&["analytics".into(), "people".into()]).unwrap();
    assert_eq!(cols[0].detail, "int64 pk not null");
    assert_eq!(cols[1].detail, "int64 not null fk -> orgs.id");
    assert_eq!(cols[3].detail, "array<string>");

    // Catalog browsing never submits a query job (zero query cost, SAFE-008).
    for r in server.requests.lock().unwrap().iter() {
        assert!(!r.path.ends_with("/jobs"), "catalog call created a job: {r:?}");
    }

    // Large scan triggers a one-time dryRun cost warning; running again proceeds!
    server.expensive_dry_run.store(true, Ordering::SeqCst);
    let warn = exec::run(&mut bq, "SELECT big_scan").unwrap_err();
    assert!(warn.contains("will scan 5.00 GiB on BigQuery"), "{warn}");
    let rs = exec::run(&mut bq, "SELECT big_scan").unwrap();
    assert_eq!(rs.rows, [vec![Value::Integer(1)]]);

    // Guarded writes refused unless enabled.
    assert!(bq.execute_write("INSERT INTO t VALUES (1)", &exec::LIMITS).is_err());
    let mut writable = BigQuery::new("bq-w".into(), creds(&server.url), &[]).with_write_enabled(true);
    assert!(exec::run_confirmed_write(&mut writable, "INSERT INTO t VALUES (1)").is_ok());
}

#[test]
fn mcp_privacy_scrubs_bigquery_errors_profiles_safely_and_lsp_completes() {
    let server = FakeBigQuery::start();
    let bq = BigQuery::new("bq-mcp".into(), creds(&server.url), &[]);
    let mut session = AgentSession::with_cache(
        Box::new(bq),
        "bq-mcp".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );

    let reqs = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT error_canary"}}}),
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
    assert!(!text.contains("BQ_CANARY_SECRET_77"), "privacy leak: {text}");
    let replies: Vec<Json> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(
        replies[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("INVALID_QUERY"),
        "{replies:?}"
    );
    let profile: Json = serde_json::from_str(replies[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let cols = profile["columns"].as_array().unwrap();
    let tags = cols.iter().find(|c| c["name"] == "tags").unwrap();
    let meta = cols.iter().find(|c| c["name"] == "meta").unwrap();
    assert!(tags["distinct_count"].is_null());
    assert!(meta["distinct_count"].is_null());

    // LSP completion works against BigQuery backend.
    let bq_lsp = BigQuery::new("bq-lsp".into(), creds(&server.url), &[]);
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
    LspServer::new(Some(Box::new(bq_lsp)), CatalogCache::default())
        .serve(Cursor::new(lsp_in), &mut lsp_out)
        .unwrap();
    let reply = lsp::read_message(&mut Cursor::new(lsp_out)).unwrap().unwrap();
    let labels: Vec<&str> = reply["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(labels.contains(&"id") && labels.contains(&"org_id"), "{labels:?}");
}
