//! End-to-end Amazon Redshift Data API tests against a loopback SigV4 server.

#[path = "common/redshift_mock.rs"]
mod redshift_mock;

use std::io::Cursor;

use gridpnt::audit::AuditLog;
use gridpnt::backend::cloud_auth::AwsCredentials;
use gridpnt::backend::redshift::{Credentials, Redshift};
use gridpnt::backend::{Backend, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::exec;
use gridpnt::lsp::{self, LspServer};
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use redshift_mock::FakeRedshift;
use serde_json::{Value as Json, json};

fn serverless_creds(url: &str) -> Credentials {
    Credentials {
        tls: Default::default(),
        base_url: url.to_string(),
        host_header: url.trim_start_matches("http://").to_string(),
        region: "us-east-1".into(),
        aws: AwsCredentials {
            access_key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            session_token: Some("session-tok".into()),
        },
        database: "analytics_db".into(),
        workgroup: Some("prod-wg".into()),
        cluster: None,
        db_user: None,
        secret_arn: None,
    }
}

#[test]
fn catalog_sigv4_pins_provisioned_and_guarded_writes_work() {
    let server = FakeRedshift::start();
    let mut rs = Redshift::new("rs-dev".into(), serverless_creds(&server.url), &[]);
    assert_eq!(rs.cache_name().as_deref(), Some("rs-dev"));

    // ListSchemas paginates and hides pg_catalog / pg_internal / information_schema.
    let schemas = rs.children(&[]).unwrap();
    assert_eq!(
        schemas.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [("analytics", NodeKind::Schema), ("public", NodeKind::Schema)]
    );

    // ListTables filters exact schema client-side (excludes analytics_staging) and classifies LATE BINDING VIEW.
    let rels = rs.children(&["analytics".into()]).unwrap();
    assert_eq!(
        rels.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [
            ("active_people", NodeKind::View),
            ("people", NodeKind::Table),
            ("we\"ird", NodeKind::Table),
        ]
    );

    // DescribeTable formats types, precision/scale, lengths, and nullability.
    let cols = rs.children(&["analytics".into(), "people".into()]).unwrap();
    assert_eq!(cols[0].name, "id");
    assert_eq!(cols[0].detail, "int8 not null");
    assert_eq!(cols[1].name, "name");
    assert_eq!(cols[1].detail, "varchar(128)");
    assert_eq!(cols[2].name, "amount");
    assert_eq!(cols[2].detail, "numeric(18,2)");

    // Every request carried SigV4 Authorization for redshift-data + WorkgroupName + Database.
    for req in server.requests.lock().unwrap().iter() {
        let auth = req.authorization.as_deref().unwrap_or("");
        assert!(auth.starts_with("AWS4-HMAC-SHA256 "), "{auth}");
        assert!(auth.contains("/us-east-1/redshift-data/aws4_request"), "{auth}");
        assert!(req.amz_date.is_some());
        assert_eq!(req.body["WorkgroupName"], "prod-wg");
        assert_eq!(req.body["Database"], "analytics_db");
    }

    // Pins avoid hitting ListSchemas altogether and filter ListTables.
    let before = server.requests.lock().unwrap().len();
    let mut pinned = Redshift::new(
        "rs-pin".into(),
        serverless_creds(&server.url),
        &["analytics.people".into()],
    );
    assert_eq!(pinned.children(&[]).unwrap()[0].name, "analytics");
    assert_eq!(server.requests.lock().unwrap().len(), before);
    let pinned_rels = pinned.children(&["analytics".into()]).unwrap();
    assert_eq!(pinned_rels.len(), 1);
    assert_eq!(pinned_rels[0].name, "people");

    // Provisioned cluster with ClusterIdentifier + DbUser + SecretArn also works.
    let mut prov_creds = serverless_creds(&server.url);
    prov_creds.workgroup = None;
    prov_creds.cluster = Some("prod-cluster-1".into());
    prov_creds.db_user = Some("analyst".into());
    prov_creds.secret_arn = Some("arn:aws:secretsmanager:us-east-1:123456789012:secret:rs".into());
    let mut prov = Redshift::new("rs-prov".into(), prov_creds, &[]).with_write_enabled(true);
    assert!(exec::run(&mut prov, "SELECT 1").is_ok());
    let last_exec = server
        .requests
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|r| r.target == "RedshiftData.BatchExecuteStatement")
        .cloned()
        .unwrap();
    assert_eq!(last_exec.body["ClusterIdentifier"], "prod-cluster-1");
    assert_eq!(last_exec.body["DbUser"], "analyst");
    assert_eq!(
        last_exec.body["SecretArn"],
        "arn:aws:secretsmanager:us-east-1:123456789012:secret:rs"
    );

    // Guarded writes refused unless write = on; succeed when enabled.
    assert!(
        rs.execute_write("INSERT INTO analytics.people VALUES (1, 'Ada', 10.0)", &exec::LIMITS)
            .is_err()
    );
    assert!(exec::run_confirmed_write(&mut prov, "INSERT INTO analytics.people VALUES (1, 'Ada', 10.0)").is_ok());
}

#[test]
fn mcp_privacy_scrubs_redshift_errors_profiles_safely_and_lsp_completes() {
    let server = FakeRedshift::start();
    let rs = Redshift::new("rs-mcp".into(), serverless_creds(&server.url), &[]);
    let mut session = AgentSession::with_cache(
        Box::new(rs),
        "rs-mcp".into(),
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
    assert!(!text.contains("CANARY_REDSHIFT_SECRET_882"), "privacy leak: {text}");
    let replies: Vec<Json> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(
        replies[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("CAST_INVALID_INPUT"),
        "{replies:?}"
    );
    let profile: Json = serde_json::from_str(replies[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(profile["row_count"], 10);
    let cols = profile["columns"].as_array().unwrap();
    let payload = cols.iter().find(|c| c["name"] == "payload").unwrap();
    assert!(payload["distinct_count"].is_null());

    // LSP completion works against Redshift Data API backend.
    let rs_lsp = Redshift::new("rs-lsp".into(), serverless_creds(&server.url), &[]);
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
    LspServer::new(Some(Box::new(rs_lsp)), CatalogCache::default())
        .serve(Cursor::new(lsp_in), &mut lsp_out)
        .unwrap();
    let reply = lsp::read_message(&mut Cursor::new(lsp_out)).unwrap().unwrap();
    let labels: Vec<&str> = reply["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(labels.contains(&"id") && labels.contains(&"amount"), "{labels:?}");
}

/// The targets of the requests sent since `before`, without the `RedshiftData.` prefix.
fn actions_since(server: &FakeRedshift, before: usize) -> Vec<String> {
    server.requests.lock().unwrap()[before..]
        .iter()
        .map(|r| r.target.trim_start_matches("RedshiftData.").to_string())
        .collect()
}

#[test]
fn reads_run_inside_begin_read_only_and_rows_come_from_sub_statement_two() {
    // SAFE-004: a read goes as one batch, BEGIN READ ONLY / the read / END.
    let server = FakeRedshift::start();
    let mut rs = Redshift::new("rs-ro".into(), serverless_creds(&server.url), &[]);
    let rows = rs.query("SELECT exact_five", &exec::LIMITS).unwrap();
    assert_eq!(rows.rows.len(), 5);
    assert_eq!(rs.server_read_only_off(), None);

    let requests = server.requests.lock().unwrap();
    assert!(!requests.iter().any(|r| r.target == "RedshiftData.ExecuteStatement"));
    let batch = requests
        .iter()
        .find(|r| r.target == "RedshiftData.BatchExecuteStatement")
        .unwrap();
    assert_eq!(
        batch.body["Sqls"],
        json!(["BEGIN READ ONLY", "SELECT exact_five", "END"])
    );
    assert_eq!(batch.body["WorkgroupName"], "prod-wg");
    let fetch = requests
        .iter()
        .find(|r| r.target == "RedshiftData.GetStatementResult")
        .unwrap();
    let batch_id = requests
        .iter()
        .find(|r| r.target == "RedshiftData.DescribeStatement")
        .unwrap()
        .body["Id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(fetch.body["Id"], format!("{batch_id}:2"));
}

#[test]
fn refused_begin_read_only_falls_back_and_is_remembered() {
    // SAFE-004: when the server will not run BEGIN READ ONLY, reads run as
    // before and the connection says why.
    let server = FakeRedshift::start();
    server.refuse_read_only();
    let mut rs = Redshift::new("rs-ro-off".into(), serverless_creds(&server.url), &[]);

    let rows = rs.query("SELECT exact_five", &exec::LIMITS).unwrap();
    assert_eq!(rows.rows.len(), 5);
    let reason = rs.server_read_only_off().expect("read-only is off");
    // The category only: the server's text never reaches `status`.
    assert_eq!(reason, "Redshift refused BEGIN READ ONLY");
    let first = actions_since(&server, 0);
    assert_eq!(first[0], "BatchExecuteStatement");
    assert!(first.contains(&"ExecuteStatement".to_string()), "{first:?}");

    // The next read goes straight to ExecuteStatement.
    let before = server.requests.lock().unwrap().len();
    assert_eq!(rs.query("SELECT 1", &exec::LIMITS).unwrap().rows.len(), 1);
    let next = actions_since(&server, before);
    assert_eq!(next[0], "ExecuteStatement");
    assert!(!next.contains(&"BatchExecuteStatement".to_string()), "{next:?}");
    assert!(rs.server_read_only_off().is_some());
}

#[test]
fn sql_error_inside_read_only_batch_is_returned_without_fallback() {
    // SAFE-004: only a refused BEGIN falls back; the read's own error does not.
    let server = FakeRedshift::start();
    let mut rs = Redshift::new("rs-ro-err".into(), serverless_creds(&server.url), &[]);
    let err = rs.query("SELECT error_canary", &exec::LIMITS).unwrap_err();
    assert!(err.starts_with("[Redshift CAST_INVALID_INPUT]"), "{err}");
    assert_eq!(rs.server_read_only_off(), None);
    assert!(!actions_since(&server, 0).contains(&"ExecuteStatement".to_string()));

    let before = server.requests.lock().unwrap().len();
    assert_eq!(rs.query("SELECT 1", &exec::LIMITS).unwrap().rows.len(), 1);
    assert_eq!(actions_since(&server, before)[0], "BatchExecuteStatement");
}
