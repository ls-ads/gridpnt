//! End-to-end Trino & Presto `/v1/statement` tests against a loopback server.

#[path = "common/trino_mock.rs"]
mod trino_mock;
#[path = "common/untrusted_tls.rs"]
mod untrusted_tls;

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
use trino_mock::{FakeTrino, RecordedRequest};

fn creds(url: &str, dialect: HeaderDialect) -> Credentials {
    Credentials {
        tls: Default::default(),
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

/// The requests sent since `before`.
fn requests_since(server: &FakeTrino, before: usize) -> Vec<RecordedRequest> {
    server.requests.lock().unwrap()[before..].to_vec()
}

/// A read runs inside START TRANSACTION READ ONLY with the started id on
/// every request, and ROLLBACK follows. (SAFE-004)
fn assert_read_runs_in_read_only_transaction(dialect: HeaderDialect) {
    let server = FakeTrino::start();
    let mut tr = Trino::new("tr-ro".into(), creds(&server.url, dialect), &[]);
    let rows = tr.query("SELECT exact_five", &exec::LIMITS).unwrap();
    assert_eq!(rows.rows.len(), 5);
    assert_eq!(tr.server_read_only_off(), None);

    let reqs = requests_since(&server, 0);
    let posts: Vec<&RecordedRequest> = reqs.iter().filter(|r| r.method == "POST").collect();
    assert_eq!(
        posts.iter().map(|r| r.sql.as_str()).collect::<Vec<_>>(),
        ["START TRANSACTION READ ONLY", "SELECT exact_five", "ROLLBACK"]
    );
    assert_eq!(posts[0].transaction_header.as_deref(), Some("NONE"));

    // Every request after START, the query's GETs included, carries the started id.
    let start_get = reqs.iter().position(|r| r.method == "GET").unwrap();
    let started = reqs[start_get + 1..].to_vec();
    let id = started[0]
        .transaction_header
        .clone()
        .expect("query carries the transaction id");
    assert!(id.starts_with("tx-"), "{id}");
    assert!(
        started
            .iter()
            .all(|r| r.transaction_header.as_deref() == Some(id.as_str())),
        "{started:?}"
    );
    assert!(started.iter().any(|r| r.method == "GET"));
    assert_eq!(started.last().unwrap().method, "GET", "ROLLBACK is followed to the end");

    // The dialect's user header goes on every request.
    for r in &reqs {
        match dialect {
            HeaderDialect::Trino => assert_eq!(r.user_header.as_deref(), Some("analyst")),
            HeaderDialect::Presto => assert_eq!(r.presto_user_header.as_deref(), Some("analyst")),
        }
    }
}

#[test]
fn trino_reads_run_in_a_read_only_transaction() {
    assert_read_runs_in_read_only_transaction(HeaderDialect::Trino);
}

#[test]
fn presto_reads_run_in_a_read_only_transaction() {
    assert_read_runs_in_read_only_transaction(HeaderDialect::Presto);
}

/// When the server refuses START TRANSACTION, reads run in autocommit and
/// the connection says why; later reads skip the transaction. (SAFE-004)
fn assert_refused_transaction_falls_back(dialect: HeaderDialect) {
    let server = FakeTrino::start();
    server.refuse_transactions();
    let mut tr = Trino::new("tr-ro-off".into(), creds(&server.url, dialect), &[]);

    let rows = tr.query("SELECT exact_five", &exec::LIMITS).unwrap();
    assert_eq!(rows.rows.len(), 5);
    let reason = tr.server_read_only_off().expect("read-only is off");
    assert!(
        reason.starts_with("Trino refused START TRANSACTION READ ONLY"),
        "{reason}"
    );
    // The error's name only: the server's message never reaches `status`.
    assert_eq!(reason, "Trino refused START TRANSACTION READ ONLY (NOT_SUPPORTED)");
    let first = requests_since(&server, 0);
    let posts: Vec<&str> = first
        .iter()
        .filter(|r| r.method == "POST")
        .map(|r| r.sql.as_str())
        .collect();
    assert_eq!(posts, ["START TRANSACTION READ ONLY", "SELECT exact_five"]);
    let query_requests = first.iter().skip_while(|r| r.sql != "SELECT exact_five");
    assert!(query_requests.clone().all(|r| r.transaction_header.is_none()));

    let before = server.requests.lock().unwrap().len();
    assert_eq!(
        tr.query("SELECT 1", &exec::LIMITS).unwrap().rows,
        [vec![Value::Integer(1)]]
    );
    let later = requests_since(&server, before);
    assert_eq!(later[0].sql, "SELECT 1");
    assert!(later.iter().all(|r| r.transaction_header.is_none()), "{later:?}");
}

#[test]
fn trino_refused_transaction_falls_back_to_autocommit() {
    assert_refused_transaction_falls_back(HeaderDialect::Trino);
}

#[test]
fn presto_refused_transaction_falls_back_to_autocommit() {
    assert_refused_transaction_falls_back(HeaderDialect::Presto);
}

#[test]
fn sql_error_inside_read_only_transaction_is_returned_and_rolled_back() {
    // SAFE-004: an ordinary SQL error is the query's own; no fallback.
    let server = FakeTrino::start();
    let mut tr = Trino::new("tr-ro-err".into(), creds(&server.url, HeaderDialect::Trino), &[]);
    let err = tr.query("SELECT error_canary", &exec::LIMITS).unwrap_err();
    assert!(err.starts_with("[Trino INVALID_CAST_ARGUMENT]"), "{err}");
    assert_eq!(tr.server_read_only_off(), None);
    let posts: Vec<String> = requests_since(&server, 0)
        .into_iter()
        .filter(|r| r.method == "POST")
        .map(|r| r.sql)
        .collect();
    assert_eq!(
        posts,
        ["START TRANSACTION READ ONLY", "SELECT error_canary", "ROLLBACK"]
    );
}

/// The SQL of every POST since `before`.
fn posts_since(server: &FakeTrino, before: usize) -> Vec<String> {
    requests_since(server, before)
        .into_iter()
        .filter(|r| r.method == "POST")
        .map(|r| r.sql)
        .collect()
}

/// A statement's own error inside a working read-only transaction is only
/// that statement's error: read-only stays on and nothing runs again in
/// autocommit, whatever the error says. (SAFE-004)
fn assert_statement_error_keeps_read_only(sql: &str, error_name: &str) {
    let server = FakeTrino::start();
    let mut tr = Trino::new("tr-ro-own".into(), creds(&server.url, HeaderDialect::Trino), &[]);
    let err = tr.query(sql, &exec::LIMITS).unwrap_err();
    assert!(err.starts_with(&format!("[Trino {error_name}]")), "{err}");
    assert_eq!(tr.server_read_only_off(), None);
    assert_eq!(
        posts_since(&server, 0),
        ["START TRANSACTION READ ONLY", sql, "ROLLBACK"]
    );
    let reqs = requests_since(&server, 0);
    let user_sql: Vec<&RecordedRequest> = reqs.iter().filter(|r| r.sql == sql).collect();
    assert!(
        user_sql
            .iter()
            .all(|r| r.transaction_header.as_deref().is_some_and(|id| id.starts_with("tx-"))),
        "{user_sql:?}"
    );

    // The next statement still runs read-only.
    let before = server.requests.lock().unwrap().len();
    tr.query("SELECT exact_five", &exec::LIMITS).unwrap();
    assert_eq!(
        posts_since(&server, before),
        ["START TRANSACTION READ ONLY", "SELECT exact_five", "ROLLBACK"]
    );
    assert_eq!(tr.server_read_only_off(), None);
}

#[test]
fn not_supported_statement_error_does_not_turn_read_only_off() {
    assert_statement_error_keeps_read_only("SELECT not_supported_canary", "NOT_SUPPORTED");
}

#[test]
fn statement_error_naming_transactions_does_not_turn_read_only_off() {
    assert_statement_error_keeps_read_only("SELECT transaction_canary", "GENERIC_INTERNAL_ERROR");
}

#[test]
fn one_failed_start_is_retried_and_the_read_stays_read_only() {
    // SAFE-004: a single HTTP 5xx is transient, not a refusal.
    let server = FakeTrino::start();
    server.fail_starts(1);
    let mut tr = Trino::new("tr-ro-retry".into(), creds(&server.url, HeaderDialect::Trino), &[]);
    let rows = tr.query("SELECT exact_five", &exec::LIMITS).unwrap();
    assert_eq!(rows.rows.len(), 5);
    assert_eq!(tr.server_read_only_off(), None);
    assert_eq!(
        posts_since(&server, 0),
        [
            "START TRANSACTION READ ONLY",
            "START TRANSACTION READ ONLY",
            "SELECT exact_five",
            "ROLLBACK"
        ]
    );
    let reqs = requests_since(&server, 0);
    let read = reqs.iter().find(|r| r.sql == "SELECT exact_five").unwrap();
    assert!(
        read.transaction_header
            .as_deref()
            .is_some_and(|id| id.starts_with("tx-"))
    );
}

#[test]
fn start_that_keeps_failing_refuses_the_statement() {
    // SAFE-004: never a fallback to autocommit on a transient failure.
    let server = FakeTrino::start();
    server.fail_starts(usize::MAX);
    let mut tr = Trino::new("tr-ro-down".into(), creds(&server.url, HeaderDialect::Trino), &[]);
    let err = tr.query("SELECT exact_five", &exec::LIMITS).unwrap_err();
    assert!(err.contains("HTTP 503"), "{err}");
    assert_eq!(tr.server_read_only_off(), None);
    let posts = posts_since(&server, 0);
    assert!(posts.len() > 1, "retried: {posts:?}");
    assert!(
        posts.iter().all(|sql| sql == "START TRANSACTION READ ONLY"),
        "{posts:?}"
    );

    // Once the server recovers, reads run read-only again.
    server.fail_starts(0);
    let before = server.requests.lock().unwrap().len();
    tr.query("SELECT exact_five", &exec::LIMITS).unwrap();
    assert_eq!(
        posts_since(&server, before),
        ["START TRANSACTION READ ONLY", "SELECT exact_five", "ROLLBACK"]
    );
    assert_eq!(tr.server_read_only_off(), None);
}

#[test]
fn refusal_after_read_only_worked_refuses_the_statement() {
    // SAFE-004: decided once; a later refusal of START is an error, not a fallback.
    let server = FakeTrino::start();
    let mut tr = Trino::new("tr-ro-later".into(), creds(&server.url, HeaderDialect::Trino), &[]);
    tr.query("SELECT exact_five", &exec::LIMITS).unwrap();
    server.refuse_transactions();
    let before = server.requests.lock().unwrap().len();
    let err = tr.query("SELECT exact_five", &exec::LIMITS).unwrap_err();
    assert!(err.contains("NOT_SUPPORTED"), "{err}");
    assert!(!err.contains("autocommit"), "server text stays out: {err}");
    assert_eq!(tr.server_read_only_off(), None);
    assert_eq!(posts_since(&server, before), ["START TRANSACTION READ ONLY"]);
}

/// Only the server saying START itself is not supported turns read-only
/// off. A coordinator that is busy (HTTP 429, or a 200 carrying a
/// queue-full or out-of-resources error) is transient: retried, then the
/// statement is refused; any other answer refuses it. Neither falls back to
/// autocommit. (SAFE-004)
#[test]
fn only_a_not_supported_start_turns_read_only_off() {
    let busy = [
        (429, json!({})),
        (
            429,
            json!({ "error": { "errorName": "NOT_SUPPORTED", "message": "slow down" } }),
        ),
        (
            200,
            json!({ "error": { "errorName": "QUERY_QUEUE_FULL", "message": "Too many queued queries" } }),
        ),
        (
            200,
            json!({ "error": { "errorName": "CLUSTER_OUT_OF_MEMORY", "errorType": "INSUFFICIENT_RESOURCES",
                               "message": "out of memory" } }),
        ),
        (
            200,
            json!({ "error": { "errorName": "SOME_NEW_LIMIT", "errorType": "INSUFFICIENT_RESOURCES",
                               "message": "busy" } }),
        ),
    ];
    for (status, body) in busy {
        // Once, it is retried and the read stays read-only.
        let server = FakeTrino::start();
        server.answer_starts(1, status, body.clone());
        let mut tr = Trino::new("tr".into(), creds(&server.url, HeaderDialect::Trino), &[]);
        tr.query("SELECT exact_five", &exec::LIMITS)
            .unwrap_or_else(|e| panic!("{status} {body}: {e}"));
        assert_eq!(tr.server_read_only_off(), None, "{status} {body}");
        assert_eq!(
            posts_since(&server, 0),
            [
                "START TRANSACTION READ ONLY",
                "START TRANSACTION READ ONLY",
                "SELECT exact_five",
                "ROLLBACK"
            ],
            "{status} {body}"
        );

        // Lasting, the statement is refused and never sent.
        let server = FakeTrino::start();
        server.answer_starts(usize::MAX, status, body.clone());
        let mut tr = Trino::new("tr".into(), creds(&server.url, HeaderDialect::Trino), &[]);
        tr.query("SELECT exact_five", &exec::LIMITS).unwrap_err();
        assert_eq!(tr.server_read_only_off(), None, "{status} {body}");
        let posts = posts_since(&server, 0);
        assert!(posts.len() > 1, "retried: {posts:?}");
        assert!(
            posts.iter().all(|sql| sql == "START TRANSACTION READ ONLY"),
            "{posts:?}"
        );
    }

    // Any other answer to START refuses the statement and decides nothing.
    for (status, body) in [
        (
            400,
            json!({ "error": { "errorName": "SYNTAX_ERROR", "message": "nope" } }),
        ),
        (401, json!({})),
        (
            200,
            json!({ "error": { "errorName": "GENERIC_INTERNAL_ERROR", "message": "odd" } }),
        ),
    ] {
        let server = FakeTrino::start();
        server.answer_starts(1, status, body.clone());
        let mut tr = Trino::new("tr".into(), creds(&server.url, HeaderDialect::Trino), &[]);
        tr.query("SELECT exact_five", &exec::LIMITS).unwrap_err();
        assert_eq!(tr.server_read_only_off(), None, "{status} {body}");
        assert_eq!(
            posts_since(&server, 0),
            ["START TRANSACTION READ ONLY"],
            "{status} {body}"
        );
        // The next read tries again, and runs read-only.
        tr.query("SELECT exact_five", &exec::LIMITS).unwrap();
        assert_eq!(tr.server_read_only_off(), None);
    }
}

#[test]
fn a_refused_certificate_is_reported_as_one_and_never_retried() {
    // SAFE-004, DIST-003: a server whose certificate the trust store does
    // not know is refused. That is no transient failure to retry, and the
    // person is told it was the certificate, not that the server is down.
    let server = untrusted_tls::UntrustedTls::start();
    let mut tr = Trino::new("tr-untrusted".into(), creds(&server.url, HeaderDialect::Trino), &[]);
    let err = tr.query("SELECT 1", &exec::LIMITS).unwrap_err();
    assert!(err.contains("certificate"), "{err}");
    assert!(!err.contains("cannot reach"), "{err}");
    assert_eq!(server.handshakes(), 1, "retried: {err}");
    assert_eq!(tr.server_read_only_off(), None);
    let safe = gridpnt::privacy::SafeError::from_backend(&err, true);
    assert!(safe.as_str().contains("certificate"), "{}", safe.as_str());
}

/// The id of the slow query: the first nextUri touched after its POST.
fn slow_query_id(server: &FakeTrino, before: usize) -> String {
    let reqs = requests_since(server, before);
    let post = reqs
        .iter()
        .position(|r| r.method == "POST" && r.sql.contains("slow_query"))
        .unwrap_or_else(|| panic!("the slow query was posted: {reqs:?}"));
    let next = reqs[post + 1..]
        .iter()
        .find(|r| r.path.starts_with("/v1/statement/executing/"))
        .expect("the slow query's nextUri was touched");
    next.path.split('/').nth(4).unwrap_or("").to_string()
}

/// Waits briefly for a DELETE of the given query's nextUri, and returns it.
fn delete_for(server: &FakeTrino, before: usize, id: &str) -> RecordedRequest {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let found = requests_since(server, before)
            .into_iter()
            .find(|r| r.method == "DELETE" && r.path.starts_with(&format!("/v1/statement/executing/{id}/")));
        if let Some(r) = found {
            return r;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "DELETE of {id}'s nextUri never reached the server: {:?}",
            requests_since(server, before)
                .iter()
                .map(|r| (&r.method, &r.path, &r.sql))
                .collect::<Vec<_>>()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Cancel and timeout both DELETE the running query's nextUri, speaking
/// the connection's own header dialect. (DB-013, SAFE-005)
fn assert_cancel_and_timeout_delete_next_uri(dialect: HeaderDialect) {
    use gridpnt::backend::Limits;
    use std::time::Duration;

    let server = FakeTrino::start();
    let mut tr = Trino::new("tr-cancel".into(), creds(&server.url, dialect), &[]);
    let user_of = |r: &RecordedRequest| match dialect {
        HeaderDialect::Trino => r.user_header.clone(),
        HeaderDialect::Presto => r.presto_user_header.clone(),
    };

    let before = server.requests.lock().unwrap().len();
    // Cancel once the slow query itself is running, not while the read-only
    // transaction is still starting.
    let cancel = tr.canceller();
    let seen = std::sync::Arc::clone(&server.requests);
    let killer = std::thread::spawn(move || {
        while !seen.lock().unwrap()[before..]
            .iter()
            .any(|r| r.method == "POST" && r.sql.contains("slow_query"))
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        cancel();
    });
    let err = exec::run(&mut tr, "SELECT slow_query").unwrap_err();
    killer.join().unwrap();
    assert_eq!(err, "cancelled");
    let cancelled = slow_query_id(&server, before);
    let delete = delete_for(&server, before, &cancelled);
    assert_eq!(user_of(&delete).as_deref(), Some("analyst"));

    let before = server.requests.lock().unwrap().len();
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(1000),
    };
    let err = exec::run_within(&mut tr, "SELECT slow_query", &short).unwrap_err();
    assert!(err.starts_with("timed out"), "{err}");
    let timed_out = slow_query_id(&server, before);
    assert_ne!(timed_out, cancelled);
    let delete = delete_for(&server, before, &timed_out);
    assert_eq!(user_of(&delete).as_deref(), Some("analyst"));
}

#[test]
fn trino_cancel_and_timeout_delete_the_next_uri() {
    assert_cancel_and_timeout_delete_next_uri(HeaderDialect::Trino);
}

#[test]
fn presto_cancel_and_timeout_delete_the_next_uri() {
    assert_cancel_and_timeout_delete_next_uri(HeaderDialect::Presto);
}
