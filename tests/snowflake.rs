//! End-to-end Snowflake SQL API v2 tests against a loopback mock server.

#[path = "common/dir.rs"]
mod dir;
#[path = "common/snowflake_mock.rs"]
mod snowflake_mock;

use std::io::Cursor;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use gridpnt::audit::AuditLog;
use gridpnt::backend::snowflake::Snowflake;
use gridpnt::backend::snowflake::auth::{Credentials, TokenSource, decode_pkcs8_pem, sign_keypair_jwt};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::exec;
use gridpnt::lsp::{self, LspServer};
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use serde_json::{Value as Json, json};
use snowflake_mock::FakeSnowflake;

fn creds(url: &str) -> Credentials {
    Credentials {
        tls: Default::default(),
        host: url.to_string(),
        source: TokenSource::Pat("pat-test-token".into()),
        warehouse: Some("COMPUTE_WH".into()),
        role: Some("ANALYST_RO".into()),
        database: Some("ANALYTICS".into()),
        schema: Some("PUBLIC".into()),
    }
}

#[test]
fn catalog_browsing_omits_warehouse_and_reports_pk_fk_and_pins() {
    let server = FakeSnowflake::start();
    let mut sf = Snowflake::new("sf-dev".into(), creds(&server.url), &[]);
    assert_eq!(sf.cache_name().as_deref(), Some("sf-dev"));

    let dbs = sf.children(&[]).unwrap();
    assert_eq!(
        dbs.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [
            ("ANALYTICS", NodeKind::Catalog),
            ("SNOWFLAKE_SAMPLE_DATA", NodeKind::Catalog)
        ]
    );

    let schemas = sf.children(&["ANALYTICS".into()]).unwrap();
    // INFORMATION_SCHEMA is hidden by default.
    assert_eq!(
        schemas.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
        ["PUBLIC", "SALES"]
    );

    let rels = sf.children(&["ANALYTICS".into(), "PUBLIC".into()]).unwrap();
    assert_eq!(
        rels.iter().map(|n| (n.name.as_str(), n.kind)).collect::<Vec<_>>(),
        [
            ("active_people", NodeKind::View),
            ("people", NodeKind::Table),
            ("we\"ird", NodeKind::Table),
        ]
    );

    let cols = sf
        .children(&["ANALYTICS".into(), "PUBLIC".into(), "people".into()])
        .unwrap();
    assert_eq!(cols[0].name, "id");
    assert_eq!(cols[0].detail, "number(38,0) pk not null");
    assert_eq!(cols[1].name, "org_id");
    assert_eq!(cols[1].detail, "number(38,0) not null fk -> orgs.id");
    // A column's comment follows its type (CAT-001).
    assert_eq!(cols[2].detail, "varchar(16777216) -- Legal name");

    // No metadata SHOW/DESCRIBE call may ever send a `warehouse` field! (SAFE-008)
    for req in server.requests.lock().unwrap().iter() {
        let wh = req.body.as_ref().and_then(|b| b.get("warehouse"));
        assert!(wh.is_none(), "catalog call unexpectedly included warehouse: {req:?}");
        assert_eq!(req.token_type.as_deref(), Some("PROGRAMMATIC_ACCESS_TOKEN"));
    }

    // Pins short-circuit root and schema listing without calling the server.
    let before = server.requests.lock().unwrap().len();
    let mut pinned = Snowflake::new(
        "sf-pin".into(),
        creds(&server.url),
        &["ANALYTICS.SALES".into(), "ANALYTICS.PUBLIC".into()],
    );
    assert_eq!(
        pinned
            .children(&[])
            .unwrap()
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["ANALYTICS"]
    );
    assert_eq!(
        pinned
            .children(&["ANALYTICS".into()])
            .unwrap()
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["PUBLIC", "SALES"]
    );
    assert_eq!(server.requests.lock().unwrap().len(), before);
}

/// The statements the mock ran on the warehouse, not metadata reads.
fn warehouse_statements(server: &FakeSnowflake) -> usize {
    let requests = server.requests.lock().unwrap();
    requests
        .iter()
        .filter_map(|r| r.body.as_ref())
        .filter(|b| b.get("warehouse").is_some())
        .count()
}

/// A confirmation resumes the warehouse once. When it has suspended itself
/// since, the next statement is warned about again rather than resuming it
/// unasked; while it runs, statements go without a warning. An agent
/// confirms each resume (SAFE-008, IFACE-015).
#[test]
fn a_warehouse_that_suspended_after_a_confirmation_is_announced_again() {
    let server = FakeSnowflake::start();
    server.suspended_warehouse.store(true, Ordering::SeqCst);
    let mut session = AgentSession::with_cache(
        Box::new(Snowflake::new("sf".into(), creds(&server.url), &[])),
        "sf".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    )
    .with_spend(true);

    let refused = session.run_query("SELECT 1").unwrap_err();
    assert!(refused.as_str().contains("confirm: true"), "{refused}");
    assert_eq!(warehouse_statements(&server), 0);
    session.set_confirm(true);
    session.run_query("SELECT 1").unwrap();
    assert_eq!(warehouse_statements(&server), 1);

    // Running: an unconfirmed statement goes without a new warning.
    session.set_confirm(false);
    session.run_query("SELECT 2").unwrap();
    assert_eq!(warehouse_statements(&server), 2);

    // It suspends itself: refused until confirmed again.
    server.suspended_warehouse.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        let refused = session.run_query("SELECT 3").unwrap_err();
        assert!(
            refused.as_str().contains("Nothing ran, since this costs money"),
            "{refused}"
        );
    }
    assert_eq!(warehouse_statements(&server), 2, "no unconfirmed statement resumed it");
    session.set_confirm(true);
    session.run_query("SELECT 3").unwrap();
    assert_eq!(warehouse_statements(&server), 3);

    // The person in the grid is warned again too.
    server.suspended_warehouse.store(true, Ordering::SeqCst);
    let mut sf = Snowflake::new("sf".into(), creds(&server.url), &[]);
    assert!(exec::run(&mut sf, "SELECT 4").unwrap_err().contains("is suspended"));
    exec::run(&mut sf, "SELECT 4").unwrap();
    exec::run(&mut sf, "SELECT 5").unwrap();
    server.suspended_warehouse.store(true, Ordering::SeqCst);
    assert!(exec::run(&mut sf, "SELECT 6").unwrap_err().contains("is suspended"));
}

#[test]
fn async_polling_gzip_partitions_caps_and_suspended_warehouse_warning() {
    let server = FakeSnowflake::start();
    server.suspended_warehouse.store(true, Ordering::SeqCst);
    let mut sf = Snowflake::new("sf-cost".into(), creds(&server.url), &[]);

    // First query on a suspended warehouse warns once (SAFE-008).
    assert!(!sf.start_announced());
    let err = exec::run(&mut sf, "SELECT async_multi_partition").unwrap_err();
    assert!(err.contains("is suspended. Running a query will start it"), "{err}");
    // The language server reads this and sends nothing more.
    assert!(sf.start_announced());

    // Second attempt runs, polls 202 -> 200, and decodes gzip partition 1!
    let rs = exec::run(&mut sf, "SELECT async_multi_partition").unwrap();
    assert!(!rs.truncated);
    assert_eq!(rs.rows, (1..=6).map(|n| vec![Value::Integer(n)]).collect::<Vec<_>>());

    // Row cap stops cleanly and marks truncated.
    let cap4 = Limits {
        row_cap: 4,
        timeout: Duration::from_secs(5),
    };
    let capped = exec::run_within(&mut sf, "SELECT async_multi_partition", &cap4).unwrap();
    assert!(capped.truncated);
    assert_eq!(capped.rows.len(), 4);

    // Verify MULTI_STATEMENT_COUNT = 1 and QUERY_TAG = gridpnt were sent.
    let post_body = server
        .requests
        .lock()
        .unwrap()
        .iter()
        .find_map(|r| {
            let stmt = r.body.as_ref()?.get("statement")?.as_str()?;
            stmt.contains("async_multi_partition").then(|| r.body.clone().unwrap())
        })
        .unwrap();
    assert_eq!(post_body["warehouse"], "COMPUTE_WH");
    assert_eq!(post_body["parameters"]["MULTI_STATEMENT_COUNT"], "1");
    assert_eq!(post_body["parameters"]["QUERY_TAG"], "gridpnt");
}

#[test]
fn cancel_timeout_and_write_mode_work_cleanly() {
    let server = FakeSnowflake::start();
    let mut sf = Snowflake::new("sf-cancel".into(), creds(&server.url), &[]);

    // Guarded write is refused unless explicitly enabled.
    assert!(sf.execute_write("INSERT INTO t VALUES (1)", &exec::LIMITS).is_err());
    let mut writable = Snowflake::new("sf-write".into(), creds(&server.url), &[]).with_write_enabled(true);
    assert!(exec::run_confirmed_write(&mut writable, "INSERT INTO t VALUES (1)").is_ok());

    // Engine-level MULTI_STATEMENT_COUNT = 1 refuses multi-statement SQL even if guard bypassed.
    assert!(sf.query("SELECT 1; DROP TABLE t", &exec::LIMITS).is_err());

    // Cancel fires POST /cancel on server.
    let cancel = sf.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        cancel();
    });
    assert_eq!(exec::run(&mut sf, "SELECT slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    assert!(!server.cancelled.lock().unwrap().is_empty());

    // Timeout also cancels on server.
    let prev_cancels = server.cancelled.lock().unwrap().len();
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(120),
    };
    let err = exec::run_within(&mut sf, "SELECT slow_query", &short).unwrap_err();
    assert!(err.starts_with("timed out"), "{err}");
    assert!(server.cancelled.lock().unwrap().len() > prev_cancels);
}

#[test]
fn mcp_privacy_scrubs_snowflake_errors_and_profiles_safely_and_lsp_completes() {
    let server = FakeSnowflake::start();
    let sf = Snowflake::new("sf-mcp".into(), creds(&server.url), &[]);
    let mut session = AgentSession::with_cache(
        Box::new(sf),
        "sf-mcp".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );

    let reqs = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT cast_error_canary"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["ANALYTICS","PUBLIC","people"]}}}),
    ];
    let mut input = String::new();
    for r in &reqs {
        input.push_str(&r.to_string());
        input.push('\n');
    }
    let mut out = Vec::new();
    mcp::serve(&mut session, Cursor::new(input), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(!text.contains("CANARY_SF_SECRET_991"), "privacy leak: {text}");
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
    // VARIANT (`payload`) and VECTOR (`embedding`) skip COUNT(DISTINCT).
    let payload_col = cols.iter().find(|c| c["name"] == "payload").unwrap();
    let embed_col = cols.iter().find(|c| c["name"] == "embedding").unwrap();
    assert!(payload_col["distinct_count"].is_null());
    assert!(embed_col["distinct_count"].is_null());

    // LSP completion works against Snowflake backend.
    let sf_lsp = Snowflake::new("sf-lsp".into(), creds(&server.url), &[]);
    let mut lsp_in = Vec::new();
    lsp::write_message(
        &mut lsp_in,
        &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///q.sql","text":"SELECT p. FROM ANALYTICS.PUBLIC.people p"}}}),
    )
    .unwrap();
    lsp::write_message(
        &mut lsp_in,
        &json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///q.sql"},"position":{"line":0,"character":9}}}),
    )
    .unwrap();
    let mut lsp_out = Vec::new();
    LspServer::new(Some(Box::new(sf_lsp)), CatalogCache::default())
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

/// Generate a fresh RSA-2048 key with `openssl` (when available) and verify
/// that `sign_keypair_jwt` produces:
/// 1. the exact SHA-256 SPKI public-key fingerprint computed by OpenSSL;
/// 2. a valid RS256 signature verifiable with `ring::signature::UnparsedPublicKey`;
/// 3. automatic 401 refresh retry over the loopback server.
#[test]
fn keypair_jwt_matches_openssl_fingerprint_and_refreshes_on_401() {
    let dir = dir::Dir::new("sf-jwt");
    std::fs::create_dir_all(&dir.0).unwrap();
    let key_path = dir.0.join("rsa.p8");
    let pub_der_path = dir.0.join("pub.der");
    let generated = std::process::Command::new("openssl")
        .args([
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
            "-out",
            key_path.to_str().unwrap(),
        ])
        .output();
    let Ok(out) = generated else {
        return; // Skip only if openssl CLI is absent on the test host.
    };
    if !out.status.success() {
        return;
    }
    let pub_out = std::process::Command::new("openssl")
        .args([
            "pkey",
            "-in",
            key_path.to_str().unwrap(),
            "-pubout",
            "-outform",
            "DER",
            "-out",
            pub_der_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(pub_out.status.success());

    // Compute ground-truth SHA-256 over OpenSSL's SPKI DER.
    let spki_der = std::fs::read(&pub_der_path).unwrap();
    let fp_out = std::process::Command::new("openssl")
        .args(["dgst", "-sha256", "-binary", pub_der_path.to_str().unwrap()])
        .output()
        .unwrap();
    let b64_out = std::process::Command::new("openssl")
        .args(["base64", "-A"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.take().unwrap().write_all(&fp_out.stdout)?;
            child.wait_with_output()
        })
        .unwrap();
    let expected_fp = String::from_utf8(b64_out.stdout).unwrap().trim().to_string();

    let pem = std::fs::read_to_string(&key_path).unwrap();
    let der = decode_pkcs8_pem(&pem).unwrap();
    let jwt = sign_keypair_jwt("MYORG-ACCT", "ALICE", &der, 1_700_000_000).unwrap();
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);

    // Decode payload and check exact `iss` fingerprint & `sub`.
    let payload_bytes = base64url_decode(parts[1]);
    let payload: Json = serde_json::from_slice(&payload_bytes).unwrap();
    assert_eq!(payload["sub"], "MYORG-ACCT.ALICE");
    assert_eq!(payload["iss"], format!("MYORG-ACCT.ALICE.SHA256:{expected_fp}"));

    // Verify RS256 signature using ring's UnparsedPublicKey over the raw PKCS#1 key inside SPKI.
    let kp = ring::signature::RsaKeyPair::from_pkcs8(&der).unwrap();
    let sig_bytes = base64url_decode(parts[2]);
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    ring::signature::UnparsedPublicKey::new(&ring::signature::RSA_PKCS1_2048_8192_SHA256, kp.public().as_ref())
        .verify(signing_input.as_bytes(), &sig_bytes)
        .expect("JWT RS256 signature must verify");
    assert!(!spki_der.is_empty());

    // Verify KEYPAIR_JWT header and 401 refresh retry against loopback server.
    let server = FakeSnowflake::start();
    server.fail_first_auth.store(true, Ordering::SeqCst);
    let kp_creds = Credentials {
        tls: Default::default(),
        host: server.url.clone(),
        source: TokenSource::KeyPair {
            jwt_account: "MYORG-ACCT".into(),
            user: "ALICE".into(),
            key_file: key_path,
        },
        warehouse: None,
        role: None,
        database: None,
        schema: None,
    };
    let mut sf = Snowflake::new("sf-kp".into(), kp_creds, &[]);
    assert_eq!(exec::run(&mut sf, "SELECT 1").unwrap().rows, [vec![Value::Integer(1)]]);
    let reqs = server.requests.lock().unwrap();
    // With no warehouse named, the session's default is found and checked
    // first: the first call is refused (401), sent again after the JWT
    // refresh, then SHOW WAREHOUSES and the statement.
    let statements: Vec<_> = reqs
        .iter()
        .filter_map(|r| r.body.as_ref()?.get("statement")?.as_str())
        .collect();
    assert_eq!(
        statements,
        [
            "SELECT CURRENT_WAREHOUSE()",
            "SELECT CURRENT_WAREHOUSE()",
            "SHOW WAREHOUSES LIKE 'COMPUTE_WH'",
            "SELECT 1"
        ]
    );
    assert!(reqs.iter().all(|r| r.token_type.as_deref() == Some("KEYPAIR_JWT")));
    drop(reqs);

    // Persistent 401 must stop after one refresh retry — never loop forever.
    // The warehouse check fails first, which is warned about; the statement
    // sent next is refused by the server.
    server.always_401.store(true, Ordering::SeqCst);
    let before = server.requests.lock().unwrap().len();
    let err = exec::run(&mut sf, "SELECT 1").unwrap_err();
    assert!(err.contains("costs credits"), "{err}");
    assert_eq!(server.requests.lock().unwrap().len() - before, 2);
    let before = server.requests.lock().unwrap().len();
    let err = exec::run(&mut sf, "SELECT 1").unwrap_err();
    assert!(err.contains("[Snowflake 390144]"), "{err}");
    assert_eq!(server.requests.lock().unwrap().len() - before, 2);
}

#[test]
fn hostile_http_faults_ragged_rows_partition_boundaries_and_skeleton_quoting() {
    let server = FakeSnowflake::start();
    let mut sf = Snowflake::new("sf-fault".into(), creds(&server.url), &[]);

    // 429, 500 empty, 502 HTML proxy page, 503 plain text: clean errors, no panic.
    let e429 = exec::run(&mut sf, "SELECT fault_429").unwrap_err();
    assert!(e429.contains("429") && e429.contains("Rate limit"), "{e429}");
    let e500 = exec::run(&mut sf, "SELECT fault_500_empty").unwrap_err();
    assert!(e500.contains("500"), "{e500}");
    let e502 = exec::run(&mut sf, "SELECT fault_502_html").unwrap_err();
    assert!(e502.contains("502") && !e502.contains("CANARY_HTML_SECRET"), "{e502}");
    let e503 = exec::run(&mut sf, "SELECT fault_503_text").unwrap_err();
    assert!(e503.contains("503"), "{e503}");

    // 202 without statementHandle fails immediately instead of looping.
    let e202 = exec::run(&mut sf, "SELECT fault_202_no_handle").unwrap_err();
    assert!(e202.contains("statementHandle"), "{e202}");

    // Corrupt gzip payload on partition 1 fails cleanly without panic.
    let egzip = exec::run(&mut sf, "SELECT fault_corrupt_gzip").unwrap_err();
    assert!(egzip.contains("could not read the reply from Snowflake"), "{egzip}");

    // Ragged rows: short row padded with NULL, extra cells preserved as Text.
    let ragged = exec::run(&mut sf, "SELECT fault_ragged_rows").unwrap();
    assert_eq!(ragged.rows.len(), 2);
    assert_eq!(ragged.rows[0], vec![Value::Integer(1), Value::Null, Value::Null]);
    assert_eq!(
        ragged.rows[1],
        vec![
            Value::Integer(2),
            Value::Text("ok".into()),
            Value::Text("third".into()),
            Value::Text("extra".into()),
        ]
    );

    // Exact row_cap across multiple partitions: trailing 0-row partition is NOT truncated,
    // trailing non-empty partition IS truncated without fetching the extra partition.
    let cap5 = Limits {
        row_cap: 5,
        timeout: Duration::from_secs(5),
    };
    let exact_ok = exec::run_within(&mut sf, "SELECT exact_two_parts_trailing_empty", &cap5).unwrap();
    assert_eq!(exact_ok.rows.len(), 5);
    assert!(!exact_ok.truncated);

    let before_reqs = server.requests.lock().unwrap().len();
    let exact_cut = exec::run_within(&mut sf, "SELECT exact_two_parts_trailing_nonempty", &cap5).unwrap();
    assert_eq!(exact_cut.rows.len(), 5);
    assert!(exact_cut.truncated);
    // Partition 2 must NOT be fetched once row_cap is reached.
    assert!(
        server.requests.lock().unwrap()[before_reqs..]
            .iter()
            .all(|r| !r.path.contains("partition=2"))
    );

    // Cross-DB and case-distinct cross-schema foreign keys + SELECT skeleton quoting.
    let path = vec!["ANALYTICS".into(), "PUBLIC".into(), "cross_fk".into()];
    let cols = sf.children(&path).unwrap();
    assert_eq!(cols[1].detail, "number(38,0) not null fk -> OTHER_DB.SALES.orgs.id");
    assert_eq!(cols[2].detail, "number(38,0) fk -> public.tenants.id");

    // Snowflake folds unquoted identifiers to UPPERCASE, so `ID` stays unquoted
    // while lowercase `org_id` / `tenant_id` are double-quoted in SELECT skeletons.
    let skeleton = gridpnt::worker::select_skeleton(&mut sf, None, &path).unwrap();
    assert_eq!(
        skeleton,
        "SELECT\n    ID,\n    \"org_id\",\n    \"tenant_id\"\nFROM \"ANALYTICS\".\"PUBLIC\".\"cross_fk\"\nLIMIT 100"
    );
}

fn base64url_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => continue,
        };
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    out
}

/// The statements the mock ran that were not a warehouse check or a
/// catalog read: the ones that resume a warehouse.
fn resuming_statements(server: &FakeSnowflake) -> Vec<String> {
    let requests = server.requests.lock().unwrap();
    requests
        .iter()
        .filter_map(|r| r.body.as_ref()?.get("statement")?.as_str().map(str::to_string))
        .filter(|sql| !(sql.starts_with("SHOW") || sql.starts_with("DESCRIBE") || sql == "SELECT CURRENT_WAREHOUSE()"))
        .collect()
}

/// Whether a warehouse is running cannot always be told: the definition
/// may name none (the session's default then resumes), the check may
/// fail, or list nothing for a role that may not see it. Not knowing is
/// warned about as a suspended warehouse is, money and all; the statement
/// sent next goes ahead. (SAFE-008, IFACE-015)
#[test]
fn a_warehouse_whose_state_cannot_be_told_is_warned_about() {
    let no_warehouse = |url: &str| Credentials {
        warehouse: None,
        ..creds(url)
    };
    let warned = |sf: &mut Snowflake| {
        let err = exec::run(sf, "SELECT 1").unwrap_err();
        assert!(err.contains("costs credits"), "{err}");
    };

    // No warehouse in the definition: the session's default is found and
    // checked, and a suspended one is warned about by name.
    let server = FakeSnowflake::start();
    server.suspended_warehouse.store(true, Ordering::SeqCst);
    let mut sf = Snowflake::new("sf".into(), no_warehouse(&server.url), &[]);
    let err = exec::run(&mut sf, "SELECT 1").unwrap_err();
    assert!(err.contains("COMPUTE_WH is suspended"), "{err}");
    assert!(resuming_statements(&server).is_empty(), "nothing resumed it");
    exec::run(&mut sf, "SELECT 1").unwrap();
    assert_eq!(resuming_statements(&server), ["SELECT 1"]);
    // Running now: no warning.
    exec::run(&mut sf, "SELECT 2").unwrap();

    // No default warehouse either: nothing can start, nothing to warn of.
    let server = FakeSnowflake::start();
    *server.warehouse.current_warehouse.lock().unwrap() = None;
    let mut sf = Snowflake::new("sf".into(), no_warehouse(&server.url), &[]);
    exec::run(&mut sf, "SELECT 1").unwrap();

    // SHOW WAREHOUSES fails, or lists nothing: unknown, so warned.
    for (fail, hidden) in [(true, false), (false, true)] {
        for named in [true, false] {
            let server = FakeSnowflake::start();
            server.warehouse.warehouses_fail.store(fail, Ordering::SeqCst);
            server.warehouse.warehouses_hidden.store(hidden, Ordering::SeqCst);
            let creds = if named {
                creds(&server.url)
            } else {
                no_warehouse(&server.url)
            };
            let mut sf = Snowflake::new("sf".into(), creds, &[]);
            warned(&mut sf);
            assert!(resuming_statements(&server).is_empty());
            exec::run(&mut sf, "SELECT 1").unwrap();
            // Still unknown: warned again before the next.
            warned(&mut sf);
        }
    }

    // An agent needs the spend power and confirmation for it.
    let server = FakeSnowflake::start();
    server.warehouse.warehouses_hidden.store(true, Ordering::SeqCst);
    let mut session = AgentSession::with_cache(
        Box::new(Snowflake::new("sf".into(), creds(&server.url), &[])),
        "sf".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );
    let refused = session.run_query("SELECT 1").unwrap_err();
    assert!(refused.as_str().contains("needs the spend power"), "{refused}");
    assert!(resuming_statements(&server).is_empty());
}
