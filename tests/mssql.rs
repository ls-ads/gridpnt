//! SQL Server TDS 7.4 backend tests against an in-process loopback server
//! (no external database required for CI). (DB-003, D-026)

#[path = "common/mssql_mock.rs"]
mod mssql_mock;

use std::io::Cursor;
use std::sync::atomic::Ordering;
use std::time::Duration;

use gridpnt::audit::AuditLog;
use gridpnt::backend::mssql::Mssql;
use gridpnt::backend::{Backend, Limits, NodeKind, RowLimit, Value};
use gridpnt::cache::CatalogCache;
use gridpnt::config::{AgentPolicy, Mssql as MssqlConfig, MssqlAuth, SslMode};
use gridpnt::privacy::AgentSession;
use gridpnt::{exec, guard, mcp, worker};
use mssql_mock::FakeMssql;
use serde_json::{Value as Json, json};

fn connect_mock(port: u16, password: &str, sslmode: Option<SslMode>, pins: Vec<String>) -> Result<Mssql, String> {
    let cfg = MssqlConfig {
        host: "127.0.0.1".into(),
        port,
        database: "app".into(),
        user: Some("readonly".into()),
        auth: MssqlAuth::Sql,
        spn: None,
        sslmode,
        trust_server_certificate: false,
        tls: Default::default(),
        pins,
        entra_resource: None,
    };
    Mssql::connect_with_password("mstest".into(), &cfg, password.into())
}

#[test]
fn login_sets_readonly_intent_verifies_password_and_follows_routing_redirect() {
    let server = FakeMssql::start("good-pw");
    let ms = connect_mock(server.port, "good-pw", Some(SslMode::Prefer), Vec::new()).unwrap();
    assert_eq!(ms.label(), "mstest");
    assert!(server.saw_readonly_intent.load(Ordering::SeqCst));

    // Wrong password reports [MSSQL 18456] cleanly.
    let err = connect_mock(server.port, "wrong-pw", Some(SslMode::Disable), Vec::new())
        .err()
        .expect("wrong password must fail");
    assert!(err.contains("[MSSQL 18456]"), "{err}");

    // Azure SQL / AG read-only routing (`ENVCHANGE` type 20) redirects transparently.
    let gateway = FakeMssql::start_redirecting("good-pw", server.port);
    let mut routed = connect_mock(gateway.port, "good-pw", Some(SslMode::Disable), Vec::new()).unwrap();
    let res = exec::run(&mut routed, "SELECT 1").unwrap();
    assert_eq!(res.rows, [[Value::Integer(1)]]);
}

#[test]
fn sslmode_require_and_disable_enforce_tls_policy() {
    let plain = FakeMssql::start("pw");
    let err = connect_mock(plain.port, "pw", Some(SslMode::Require), Vec::new())
        .err()
        .expect("sslmode = require must reject plaintext server");
    assert!(err.contains("does not support TLS"), "{err}");

    let tls_only = FakeMssql::start_requiring_tls("pw");
    let err = connect_mock(tls_only.port, "pw", Some(SslMode::Disable), Vec::new())
        .err()
        .expect("sslmode = disable must reject TLS-required server");
    assert!(err.contains("requires TLS"), "{err}");
}

/// T-SQL has `TOP`, not `LIMIT`: the `Y` key's query reads the first rows
/// with it, for SQL Server and its family alike, and passes the read-only
/// check.
#[test]
fn the_y_key_skeleton_reads_the_first_rows_with_top() {
    let server = FakeMssql::start("pw");
    let mut ms = connect_mock(server.port, "pw", Some(SslMode::Disable), Vec::new()).unwrap();
    assert_eq!(ms.row_limit(), RowLimit::Top);
    let sql = worker::select_skeleton(&mut ms, None, &["dbo".into(), "people".into()]).unwrap();
    assert_eq!(
        sql,
        "SELECT TOP 100\n    id,\n    name,\n    score,\n    payload,\n    notes\nFROM \"dbo\".\"people\""
    );
    assert!(guard::classify(&sql).allowed_read_only(), "{sql}");
}

#[test]
fn catalog_browsing_pk_fk_pins_and_quoting() {
    let server = FakeMssql::start("pw");
    let mut ms = connect_mock(server.port, "pw", Some(SslMode::Disable), Vec::new()).unwrap();

    let schemas = ms.children(&[]).unwrap();
    assert_eq!(schemas.len(), 1);
    assert_eq!(schemas[0].name, "dbo");
    assert_eq!(schemas[0].kind, NodeKind::Schema);

    let tables = ms.children(&["dbo".into()]).unwrap();
    let names: Vec<(&str, NodeKind)> = tables.iter().map(|n| (n.name.as_str(), n.kind)).collect();
    assert_eq!(
        names,
        [
            ("adults", NodeKind::View),
            ("numbers", NodeKind::Table),
            ("people", NodeKind::Table),
        ]
    );

    let cols = ms.children(&["dbo".into(), "people".into()]).unwrap();
    let described: Vec<(&str, &str)> = cols.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        described,
        [
            ("id", "int pk not null"),
            // A column's comment follows its type, on one line (CAT-001).
            ("name", "nvarchar(100) not null -- As printed on the badge"),
            ("score", "float"),
            ("payload", "xml"),
            ("notes", "nvarchar(max)"),
        ]
    );

    // Same-schema and cross-schema FKs are annotated on columns. (CAT-004)
    let order_cols = ms.children(&["dbo".into(), "orders".into()]).unwrap();
    let order_desc: Vec<(&str, &str)> = order_cols
        .iter()
        .map(|c| (c.name.as_str(), c.detail.as_str()))
        .collect();
    assert_eq!(
        order_desc,
        [
            ("id", "bigint pk not null"),
            ("person_id", "int not null fk -> people.id"),
            ("account_id", "int fk -> billing.accounts.id"),
        ]
    );

    // Double-quoted identifiers work with `SET QUOTED_IDENTIFIER ON`.
    let preview = ms.preview_sql(&["my schema".into(), "we\"ird".into()]).unwrap();
    assert_eq!(preview, "SELECT * FROM \"my schema\".\"we\"\"ird\"");

    // Pinned schemas short-circuit root listing with zero server queries.
    let server2 = FakeMssql::start("pw");
    let mut pinned = connect_mock(server2.port, "pw", Some(SslMode::Disable), vec!["dbo.people".into()]).unwrap();
    let root = pinned.children(&[]).unwrap();
    assert_eq!(root.len(), 1);
    assert_eq!(root[0].name, "dbo");
    assert!(server2.queries.lock().unwrap().is_empty());

    let filtered = pinned.children(&["dbo".into()]).unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].name, "people");
}

#[test]
fn errors_rollback_cleanly_and_mcp_scrubs_mssql_error_numbers() {
    let server = FakeMssql::start("pw");
    let mut ms = connect_mock(server.port, "pw", Some(SslMode::Disable), Vec::new()).unwrap();

    let err = exec::run(&mut ms, "SELECT * FROM no_such_table").unwrap_err();
    assert!(err.contains("[MSSQL 208]"), "{err}");
    assert!(server.rollbacks.load(Ordering::SeqCst) >= 1);
    assert_eq!(exec::run(&mut ms, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);

    let mut session = AgentSession::with_cache(
        Box::new(ms),
        "mstest".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );
    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT trigger_cast_err"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT trigger_perm_err"}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["dbo","people"]}}}),
    ];
    let raw_in = requests.iter().map(Json::to_string).collect::<Vec<_>>().join("\n") + "\n";
    let mut raw_out = Vec::new();
    mcp::serve(&mut session, Cursor::new(raw_in), &mut raw_out).unwrap();
    let out_str = String::from_utf8(raw_out).unwrap();
    assert!(!out_str.contains("SECRET_MSSQL_CANARY_99"), "PRIVACY LEAK:\n{out_str}");

    let replies: Vec<Json> = out_str.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(
        replies[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("CAST_INVALID_INPUT")
    );
    assert!(
        replies[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PERMISSION_DENIED")
    );
    let prof: Json = serde_json::from_str(replies[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    // `payload` (`xml`) skips distinct_count, while `notes` (`nvarchar(max)`) is profiled.
    assert!(prof["columns"][3]["distinct_count"].is_null());
    assert!(!prof["columns"][4]["distinct_count"].is_null());
}

#[test]
fn mssql_attention_cancel_and_timeout_leave_connection_healthy() {
    let server = FakeMssql::start("pw");
    let mut ms = connect_mock(server.port, "pw", Some(SslMode::Disable), Vec::new()).unwrap();

    let cancel = ms.canceller();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(90));
        cancel();
    });
    let err = exec::run(&mut ms, "SELECT slow_query").unwrap_err();
    t.join().unwrap();
    assert_eq!(err, "cancelled");
    assert!(server.saw_attention.load(Ordering::SeqCst));
    assert!(exec::run(&mut ms, "SELECT 1").is_ok());

    server.saw_attention.store(false, Ordering::SeqCst);
    let limits = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(120),
    };
    let err = exec::run_within(&mut ms, "SELECT slow_query", &limits).unwrap_err();
    assert!(err.starts_with("timed out"), "{err}");
    assert!(server.saw_attention.load(Ordering::SeqCst));
    assert!(exec::run(&mut ms, "SELECT 1").is_ok());
}

#[test]
fn ntlm_and_entra_fedauth_handshakes_authenticate_and_query() {
    // 1. NTLMv2 (`LOGIN7` Type 1 -> `0xED` Type 2 -> `0x11` Type 3 -> `LOGINACK`)
    let ntlm_server = FakeMssql::start_ntlm("CORP", "alice");
    let ntlm_cfg = MssqlConfig {
        host: "127.0.0.1".into(),
        port: ntlm_server.port,
        database: "app".into(),
        user: Some("CORP\\alice".into()),
        auth: MssqlAuth::Ntlm,
        spn: None,
        sslmode: Some(SslMode::Disable),
        trust_server_certificate: false,
        tls: Default::default(),
        pins: Vec::new(),
        entra_resource: None,
    };
    let mut ntlm_conn = Mssql::connect_with_password("ms-ntlm".into(), &ntlm_cfg, "S3cret!".into()).unwrap();
    let rs = exec::run(&mut ntlm_conn, "SELECT 1").unwrap();
    assert_eq!(rs.rows, [[Value::Integer(1)]]);

    // Wrong domain/user fails cleanly.
    let bad_ntlm_cfg = MssqlConfig {
        user: Some("OTHER\\bob".into()),
        ..ntlm_cfg.clone()
    };
    let err = Mssql::connect_with_password("ms-ntlm".into(), &bad_ntlm_cfg, "S3cret!".into())
        .err()
        .expect("mismatched NTLM domain/user must fail");
    assert!(err.contains("[MSSQL 18452]"), "{err}");

    // 2. Microsoft Entra ID `FEDAUTH` (`PRELOGIN 0x06` + `LOGIN7 FeatureExt 0x02`)
    let entra_server = FakeMssql::start_entra("eyJhbGciOiJSUzI1NiJ9.payload.sig");
    let entra_cfg = MssqlConfig {
        host: "127.0.0.1".into(),
        port: entra_server.port,
        database: "app".into(),
        user: None,
        auth: MssqlAuth::Entra,
        spn: None,
        sslmode: Some(SslMode::Disable),
        trust_server_certificate: false,
        tls: Default::default(),
        pins: Vec::new(),
        entra_resource: None,
    };
    let mut entra_conn =
        Mssql::connect_with_password("ms-entra".into(), &entra_cfg, "eyJhbGciOiJSUzI1NiJ9.payload.sig".into()).unwrap();
    let rs = exec::run(&mut entra_conn, "SELECT 1").unwrap();
    assert_eq!(rs.rows, [[Value::Integer(1)]]);

    let bad_entra = Mssql::connect_with_password("ms-entra".into(), &entra_cfg, "bad.jwt".into())
        .err()
        .expect("wrong Entra token must fail");
    assert!(bad_entra.contains("[MSSQL 18456]"), "{bad_entra}");
}

/// Dataverse's TDS endpoint: SQL Server's protocol on port 5558, signed in
/// with an Entra token for the environment itself. (DB-049)
#[test]
fn dataverse_connections_use_the_tds_endpoint_with_entra_only() {
    use gridpnt::config::{self, MssqlAuth};
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[d]\ntype = dataverse\nhost = contoso.crm4.dynamics.com\n").unwrap();
    let config::Kind::Mssql(cfg) = &ok[0].kind else {
        panic!("not a SQL Server connection")
    };
    assert_eq!(
        (cfg.port, cfg.database.as_str(), cfg.auth),
        (5558, "contoso", MssqlAuth::Entra)
    );
    assert_eq!(
        cfg.entra_resource.as_deref(),
        Some("https://contoso.crm4.dynamics.com/")
    );
    for (text, expected) in [
        ("[x]\ntype = dataverse\nhost = evil.example.com\n", "environment's name"),
        ("[x]\ntype = dataverse\nhost = dynamics.com\n", "environment's name"),
        (
            "[x]\ntype = dataverse\nhost = contoso.crm.dynamics.com\nauth = sql\n",
            "Entra ID only",
        ),
        (
            "[x]\ntype = dataverse\nhost = contoso.crm.dynamics.com\nwrite = on\n",
            "only reads from Dataverse",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
}

// DB-015: `type = fabric` and `type = synapse` reach SQL Server's protocol
// against a server shaped like Fabric's SQL analytics endpoint or a Synapse
// serverless pool, which has no `sys.extended_properties` or `sys.indexes`:
// browsing falls back without them, and queries run read-only as usual.
#[test]
fn fabric_and_synapse_browse_and_query_without_extended_properties() {
    for ty in ["fabric", "synapse"] {
        let server = FakeMssql::start_fabric("ms-secret");
        let parsed = gridpnt::config::connections(&gridpnt::config::parse_ini(&format!(
            "[w]\ntype = {ty}\nhost = 127.0.0.1\nport = {}\ndatabase = app\nuser = readonly\nsslmode = disable\n",
            server.port
        )))
        .unwrap();
        let gridpnt::config::Kind::Mssql(cfg) = &parsed[0].kind else {
            panic!("{ty} is not a SQL Server connection")
        };
        let mut ms = Mssql::connect_with_password(ty.into(), cfg, "ms-secret".into()).unwrap();
        assert!(server.saw_readonly_intent.load(Ordering::SeqCst), "{ty}");
        let schemas = ms.children(&[]).unwrap();
        assert_eq!(
            schemas.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["dbo"],
            "{ty}"
        );
        let relations = ms.children(&["dbo".into()]).unwrap();
        assert!(
            relations
                .iter()
                .any(|n| n.name == "people" && n.kind == NodeKind::Table),
            "{ty}: {relations:?}"
        );
        let columns = ms.children(&["dbo".into(), "people".into()]).unwrap();
        assert!(!columns.is_empty(), "{ty}");
        assert_eq!(exec::run(&mut ms, "SELECT 1").unwrap().rows.len(), 1, "{ty}");
        assert!(
            exec::run(&mut ms, "DELETE FROM people")
                .unwrap_err()
                .starts_with("refused"),
            "{ty}"
        );
        let asked = server.queries.lock().unwrap().clone();
        assert!(
            asked.iter().any(|q| q.contains("sys.extended_properties")),
            "{ty}: the comment-bearing query is tried first"
        );
    }
}
