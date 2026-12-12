//! End-to-end Amazon Athena AWS SigV4 tests against a loopback server.

#[path = "common/athena_mock.rs"]
mod athena_mock;

use std::io::Cursor;

use athena_mock::FakeAthena;
use gridpnt::audit::AuditLog;
use gridpnt::backend::athena::{Athena, Credentials};
use gridpnt::backend::cloud_auth::AwsCredentials;
use gridpnt::backend::{Backend, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::lsp::{self, LspServer};
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use serde_json::{Value as Json, json};

fn creds(url: &str) -> Credentials {
    let host_header = url.trim_start_matches("http://").to_string();
    Credentials {
        tls: Default::default(),
        base_url: url.to_string(),
        host_header,
        region: "us-east-1".into(),
        aws: AwsCredentials {
            access_key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            session_token: Some("sess-tok-123".into()),
        },
        catalog: Some("AwsDataCatalog".into()),
        database: Some("analytics".into()),
        workgroup: Some("primary".into()),
        output_location: Some("s3://my-results/athena/".into()),
    }
}

#[test]
fn glue_catalog_browsing_is_sigv4_signed_and_zero_query_cost() {
    let server = FakeAthena::start();
    let mut athena = Athena::new("athena-dev".into(), creds(&server.url), &[]);

    let cats = athena.children(&[]).unwrap();
    assert_eq!(cats[0].name, "AwsDataCatalog");
    let dbs = athena.children(&["AwsDataCatalog".into()]).unwrap();
    assert_eq!(
        dbs.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
        ["analytics", "raw"]
    );
    let tbls = athena.children(&["AwsDataCatalog".into(), "analytics".into()]).unwrap();
    assert_eq!(
        tbls.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [
            ("active_people", NodeKind::View),
            ("people", NodeKind::Table),
            ("we\"ird", NodeKind::Table),
        ]
    );
    let cols = athena
        .children(&["AwsDataCatalog".into(), "analytics".into(), "people".into()])
        .unwrap();
    assert_eq!(cols.len(), 4);
    assert_eq!(cols[3].name, "dt");
    assert_eq!(cols[3].detail, "string partition");

    // Every metadata call is SigV4-signed and never calls StartQueryExecution!
    for r in server.requests.lock().unwrap().iter() {
        assert_ne!(r.target.as_deref(), Some("AmazonAthena.StartQueryExecution"));
        let auth = r.authorization.as_deref().unwrap_or("");
        assert!(
            auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/"),
            "{auth}"
        );
        assert!(auth.contains("/us-east-1/athena/aws4_request"), "{auth}");
        assert!(r.amz_date.is_some());
    }
}

#[test]
fn mcp_privacy_scrubs_athena_errors_profiles_safely_and_lsp_completes() {
    let server = FakeAthena::start();
    let athena = Athena::new("athena-mcp".into(), creds(&server.url), &[]);
    let mut session = AgentSession::with_cache(
        Box::new(athena),
        "athena-mcp".into(),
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
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["AwsDataCatalog","analytics","people"],"confirm":true}}}),
    ];
    let mut input = String::new();
    for r in &reqs {
        input.push_str(&r.to_string());
        input.push('\n');
    }
    let mut out = Vec::new();
    mcp::serve(&mut session, Cursor::new(input), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(!text.contains("ATHENA_CANARY_88"), "privacy leak: {text}");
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

    // LSP completion works against Athena backend.
    let at_lsp = Athena::new("athena-lsp".into(), creds(&server.url), &[]);
    let mut lsp_in = Vec::new();
    lsp::write_message(
        &mut lsp_in,
        &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///q.sql","text":"SELECT p. FROM AwsDataCatalog.analytics.people p"}}}),
    )
    .unwrap();
    lsp::write_message(
        &mut lsp_in,
        &json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///q.sql"},"position":{"line":0,"character":9}}}),
    )
    .unwrap();
    let mut lsp_out = Vec::new();
    LspServer::new(Some(Box::new(at_lsp)), CatalogCache::default())
        .serve(Cursor::new(lsp_in), &mut lsp_out)
        .unwrap();
    let reply = lsp::read_message(&mut Cursor::new(lsp_out)).unwrap().unwrap();
    let labels: Vec<&str> = reply["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(labels.contains(&"id") && labels.contains(&"dt"), "{labels:?}");
}

/// The execution id the backend last polled: the running slow query.
fn last_polled_execution(server: &FakeAthena) -> String {
    let reqs = server.requests.lock().unwrap();
    reqs.iter()
        .rev()
        .filter(|r| r.target.as_deref().is_some_and(|t| t.ends_with("GetQueryExecution")))
        .find_map(|r| r.body.as_ref()?.get("QueryExecutionId")?.as_str().map(str::to_string))
        .expect("the running execution was polled")
}

/// Waits briefly for a signed StopQueryExecution naming `id`.
fn assert_stopped(server: &FakeAthena, id: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !server.stopped.lock().unwrap().iter().any(|s| s == id) {
        assert!(
            std::time::Instant::now() < deadline,
            "StopQueryExecution for {id} never reached the server"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let reqs = server.requests.lock().unwrap();
    let stop = reqs
        .iter()
        .find(|r| {
            r.target.as_deref().is_some_and(|t| t.ends_with("StopQueryExecution"))
                && r.body.as_ref().and_then(|b| b.get("QueryExecutionId")?.as_str()) == Some(id)
        })
        .unwrap();
    assert!(
        stop.authorization
            .as_deref()
            .is_some_and(|a| a.starts_with("AWS4-HMAC-SHA256")),
        "StopQueryExecution must be SigV4-signed"
    );
}

// DB-014, SAFE-005: cancel and timeout both send StopQueryExecution for the
// running execution id.
#[test]
fn cancel_and_timeout_stop_the_running_execution() {
    use gridpnt::backend::Limits;
    use gridpnt::exec;
    use std::time::Duration;

    let server = FakeAthena::start();
    let mut athena = Athena::new("athena-stop".into(), creds(&server.url), &[]);

    let cancel = athena.canceller();
    // Cancel once the job is running and being polled.
    let seen = std::sync::Arc::clone(&server.requests);
    let killer = std::thread::spawn(move || {
        while !seen
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.target.as_deref().is_some_and(|t| t.ends_with("GetQueryExecution")))
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        cancel();
    });
    let err = exec::run(&mut athena, "SELECT slow_query").unwrap_err();
    killer.join().unwrap();
    assert_eq!(err, "cancelled");
    let cancelled = last_polled_execution(&server);
    assert_stopped(&server, &cancelled);

    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(600),
    };
    let err = exec::run_within(&mut athena, "SELECT slow_query", &short).unwrap_err();
    assert!(err.starts_with("timed out"), "{err}");
    let timed_out = last_polled_execution(&server);
    assert_ne!(timed_out, cancelled);
    assert_stopped(&server, &timed_out);
}
