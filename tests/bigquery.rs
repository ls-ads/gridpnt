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
        tls: Default::default(),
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
    // A column's description follows its type (CAT-001).
    assert_eq!(cols[2].detail, "string -- Shown on badges");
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
    )
    // Each statement is billed, so the agent holds the spend power and
    // confirms its calls (tests/spend_gate.rs).
    .with_spend(true);

    let reqs = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT error_canary","confirm":true}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["analytics","people"],"confirm":true}}}),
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

/// A statement whose dry run bills more than the person's `--budget` does
/// not run, even confirmed and with the spend power; within the budget it
/// runs once confirmed, and BigQuery is told the budget as its own cap
/// (IFACE-015).
#[test]
fn a_statement_over_the_budget_never_runs() {
    let server = FakeBigQuery::start();
    server.expensive_dry_run.store(true, Ordering::SeqCst);
    let session = |budget: u64| {
        let bq = BigQuery::new("bq-budget".into(), creds(&server.url), &[]);
        AgentSession::with_cache(
            Box::new(bq),
            "bq-budget".into(),
            None,
            AgentPolicy::default(),
            CatalogCache::default(),
            AuditLog::disabled(),
        )
        .as_the_person()
        .with_budget(Some(budget))
    };

    let mut tight = session(gridpnt::privacy::parse_size("1GiB").unwrap());
    tight.set_confirm(true);
    let refused = tight.run_query("SELECT big_scan").unwrap_err();
    assert!(
        refused
            .as_str()
            .contains("would bill 5.00 GiB, over the budget of 1.00 GiB"),
        "{refused}"
    );
    let jobs = |server: &FakeBigQuery| {
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.path.ends_with("/jobs"))
            .filter_map(|r| r.body.clone())
            .filter(|b| b["configuration"]["dryRun"] != json!(true))
            .count()
    };
    assert_eq!(jobs(&server), 0, "nothing but dry runs reached BigQuery");

    let mut roomy = session(gridpnt::privacy::parse_size("6GiB").unwrap());
    roomy.set_confirm(true);
    roomy.run_query("SELECT big_scan").unwrap();
    let sent = server.requests.lock().unwrap().clone();
    let job = sent
        .iter()
        .filter_map(|r| r.body.as_ref())
        .find(|b| b["configuration"]["dryRun"] != json!(true) && b["configuration"]["query"].is_object())
        .expect("the job ran");
    assert_eq!(
        job["configuration"]["query"]["maximumBytesBilled"],
        json!((6u64 << 30).to_string()),
        "the lower of max_bytes_billed and the budget"
    );
}

#[test]
fn budgets_are_read_in_bytes_and_both_unit_families() {
    use gridpnt::privacy::parse_size;
    assert_eq!(parse_size("1500").unwrap(), 1500);
    assert_eq!(parse_size("10GB").unwrap(), 10_000_000_000);
    assert_eq!(parse_size("2 GiB").unwrap(), 2 << 30);
    assert_eq!(parse_size("0.5tb").unwrap(), 500_000_000_000);
    assert!(parse_size("ten").unwrap_err().contains("not a size"));
    assert!(parse_size("5 parsecs").is_err());
}

/// What gridpnt writes to disk while it works (the catalog cache, the audit
/// log and the review queue) never holds the credential it was given
/// (SAFE-009).
#[test]
fn no_file_gridpnt_writes_holds_the_credential() {
    let server = FakeBigQuery::start();
    let dir = std::env::temp_dir().join(format!("gridpnt-no-secret-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bq = BigQuery::new("bq-files".into(), creds(&server.url), &[]);
    let mut session = AgentSession::with_cache(
        Box::new(bq),
        "bq-files".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::at(dir.join("catalog.json")),
        AuditLog::at(dir.join("audit.jsonl")),
    )
    .with_review(gridpnt::review::ReviewStore::in_dir(dir.join("state")))
    .as_the_person();
    // BigQuery bills its listings, so the person says yes to each first
    // listing, as `--yes` does on the command line (SAFE-008).
    let calls = [
        ("list_catalog", json!({ "confirm": true })),
        ("list_catalog", json!({ "path": ["analytics"], "confirm": true })),
        (
            "show_table",
            json!({ "path": ["analytics", "people"], "confirm": true }),
        ),
        ("run_query", json!({ "sql": "SELECT 1" })),
        ("add_proposal", json!({ "sql": "SELECT 2", "reason": "check" })),
    ];
    let mut input = String::new();
    for (i, (name, args)) in calls.iter().enumerate() {
        let request = json!({"jsonrpc": "2.0", "id": i, "method": "tools/call",
                             "params": { "name": name, "arguments": args }});
        input.push_str(&request.to_string());
        input.push('\n');
    }
    mcp::serve(&mut session, Cursor::new(input), &mut Vec::new()).unwrap();

    let mut written = Vec::new();
    let mut pending = vec![dir.clone()];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                written.push(path);
            }
        }
    }
    assert!(
        written.len() >= 3,
        "the cache, the log and the queue were written: {written:?}"
    );
    for file in &written {
        let text = String::from_utf8_lossy(&std::fs::read(file).unwrap()).to_string();
        assert!(
            !text.contains("bq-test-token"),
            "{} holds the credential",
            file.display()
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The job id the backend last polled: the running slow query.
fn last_polled_job(server: &FakeBigQuery) -> String {
    let reqs = server.requests.lock().unwrap();
    let req = reqs
        .iter()
        .rev()
        .find(|r| r.method == "GET" && r.path.contains("/queries/"))
        .expect("the running job was polled");
    let path = req.path.split('?').next().unwrap_or("");
    path.rsplit('/').next().unwrap_or("").to_string()
}

/// Waits briefly for the mock to record a cancel of `id`.
fn assert_cancelled(server: &FakeBigQuery, id: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !server.cancelled.lock().unwrap().iter().any(|c| c == id) {
        assert!(
            std::time::Instant::now() < deadline,
            "jobs/{id}/cancel never reached the server: {:?}",
            server.cancelled.lock().unwrap()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

// DB-012, SAFE-005: cancel and timeout both POST jobs/{id}/cancel for the
// running job, so BigQuery stops scanning (and billing) for it.
#[test]
fn cancel_and_timeout_post_jobs_cancel_for_the_running_job() {
    use gridpnt::backend::Limits;
    use std::time::Duration;

    let server = FakeBigQuery::start();
    let mut bq = BigQuery::new("bq-cancel".into(), creds(&server.url), &[]);

    let cancel = bq.canceller();
    // Cancel once the job is running and being polled.
    let seen = std::sync::Arc::clone(&server.requests);
    let killer = std::thread::spawn(move || {
        while !seen
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.method == "GET" && r.path.contains("/queries/"))
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        cancel();
    });
    let err = exec::run(&mut bq, "SELECT slow_query").unwrap_err();
    killer.join().unwrap();
    assert_eq!(err, "cancelled");
    let cancelled_job = last_polled_job(&server);
    assert_cancelled(&server, &cancelled_job);

    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(600),
    };
    let err = exec::run_within(&mut bq, "SELECT slow_query", &short).unwrap_err();
    assert!(err.starts_with("timed out"), "{err}");
    let timed_out_job = last_polled_job(&server);
    assert_ne!(timed_out_job, cancelled_job);
    assert_cancelled(&server, &timed_out_job);
}
