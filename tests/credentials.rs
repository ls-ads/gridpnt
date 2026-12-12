//! A credential is named, never held (IFACE-023): gridpnt signs in only
//! through each database's own sources, refuses secrets in
//! connections.ini (tests/config.rs, tests/config_cli.rs), never returns a
//! credential, path or remote address over MCP, and gives a child process
//! nothing of another connection's (tests/oracle.rs).

mod common;

#[path = "common/dir.rs"]
mod dir;

use std::io::Cursor;

use common::TempDb;
use dir::Dir;
use gridpnt::audit::AuditLog;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::cache::CatalogCache;
use gridpnt::config::{AgentPolicy, Powers};
use gridpnt::mcp;
use serde_json::json;

/// Every tool, called as an agent with every power, answers without the
/// database file's path: machine-setup detail is not an agent's.
#[test]
fn no_mcp_result_carries_a_path() {
    let dir = Dir::new("credentials-mcp");
    let db = TempDb::new(3);
    let mut session = gridpnt::privacy::AgentSession::with_cache(
        Box::new(Sqlite::open(&db.path).unwrap()),
        "testdb".into(),
        None,
        AgentPolicy::granted(&Powers {
            content: true,
            queries: true,
            spend: true,
        }),
        CatalogCache::default(),
        AuditLog::at(dir.0.join("audit.jsonl")),
    );
    let calls = [
        ("status", json!({})),
        ("list_catalog", json!({})),
        ("search_catalog", json!({ "pattern": "e" })),
        ("show_table", json!({ "path": ["people"] })),
        ("profile_table", json!({ "path": ["people"] })),
        ("run_query", json!({ "sql": "SELECT * FROM people" })),
        ("run_query", json!({ "sql": "SELECT * FROM nowhere" })),
        ("check_query", json!({ "sql": "SELECT nope FROM nowhere" })),
        ("show_erd", json!({})),
        ("list_proposals", json!({})),
    ];
    let mut input = String::new();
    for (i, (name, args)) in calls.iter().enumerate() {
        input.push_str(&format!(
            "{}\n",
            json!({ "jsonrpc": "2.0", "id": i, "method": "tools/call",
                    "params": { "name": name, "arguments": args } })
        ));
    }
    let mut out = Vec::new();
    mcp::serve(&mut session, Cursor::new(input), &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.lines().count(), calls.len());
    let folder = db.path.parent().unwrap().display().to_string();
    let file = db.path.file_name().unwrap().to_string_lossy().to_string();
    for needle in [folder.as_str(), file.as_str(), &folder.replace('\\', "\\\\")] {
        assert!(!out.contains(needle), "an MCP result holds `{needle}`:\n{out}");
    }
}

/// gridpnt hands no child process an environment value of its own: a child
/// inherits the person's environment, and a credential gridpnt resolved
/// reaches it only on its standard input, from its own connection.
#[test]
fn gridpnt_sets_no_environment_value_for_a_child() {
    let mut found = Vec::new();
    let mut stack = vec![std::path::PathBuf::from("src/backend")];
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            stack.extend(std::fs::read_dir(&path).unwrap().map(|entry| entry.unwrap().path()));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            if text.contains(".env(") || text.contains(".envs(") {
                found.push(path.display().to_string());
            }
        }
    }
    assert!(found.is_empty(), "these give a child an environment value: {found:?}");
}

/// With every power, a database that cannot be reached is reported without
/// its address: the error a network client gives names the host and port,
/// and those are machine-setup detail too.
#[test]
fn no_mcp_error_carries_a_remote_address() {
    use gridpnt::backend::cloud_auth::GcpTokenSource;
    use gridpnt::backend::firebase::{Auth, Credentials, Firebase};
    let dir = Dir::new("credentials-remote");
    let creds = Credentials {
        tls: Default::default(),
        base_url: "http://127.0.0.1:9".into(),
        namespace: Some("unreachable-ns".into()),
        auth: Auth::Google(GcpTokenSource::Bearer("unused".into())),
        trust_server_certificate: false,
    };
    let mut session = gridpnt::privacy::AgentSession::with_cache(
        Box::new(Firebase::new("app".into(), creds, &[])),
        "app".into(),
        None,
        AgentPolicy::granted(&Powers {
            content: true,
            queries: true,
            spend: true,
        }),
        CatalogCache::default(),
        AuditLog::at(dir.0.join("audit.jsonl")),
    );
    let calls = [
        ("list_catalog", json!({})),
        ("show_table", json!({ "path": ["vault"] })),
        ("run_query", json!({ "sql": "{\"path\": \"vault\"}" })),
        ("status", json!({})),
    ];
    let out = serve_every_power(&mut session, &calls);
    for needle in ["127.0.0.1", ":9", "unreachable-ns"] {
        assert!(!out.contains(needle), "an MCP result holds `{needle}`:\n{out}");
    }

    // A client whose own error names the server's address (ClickHouse
    // says where it could not reach) is reported without it.
    use gridpnt::backend::clickhouse::{ClickHouse, Credentials as ClickHouseCredentials};
    let creds = ClickHouseCredentials {
        tls: Default::default(),
        base_url: "http://127.0.0.1:9".into(),
        user: "default".into(),
        password: None,
        database: None,
        trust_server_certificate: false,
    };
    let mut session = gridpnt::privacy::AgentSession::with_cache(
        Box::new(ClickHouse::new("ch".into(), creds, &[])),
        "ch".into(),
        None,
        AgentPolicy::granted(&Powers {
            content: true,
            queries: true,
            spend: true,
        }),
        CatalogCache::default(),
        AuditLog::at(dir.0.join("audit.jsonl")),
    );
    let calls = [("list_catalog", json!({})), ("run_query", json!({ "sql": "SELECT 1" }))];
    let out = serve_every_power(&mut session, &calls);
    assert!(out.contains("cannot reach"), "{out}");
    for needle in ["127.0.0.1", ":9"] {
        assert!(!out.contains(needle), "an MCP result holds `{needle}`:\n{out}");
    }
}

fn serve_every_power(session: &mut gridpnt::privacy::AgentSession, calls: &[(&str, serde_json::Value)]) -> String {
    let mut input = String::new();
    for (i, (name, args)) in calls.iter().enumerate() {
        input.push_str(&format!(
            "{}\n",
            json!({ "jsonrpc": "2.0", "id": i, "method": "tools/call",
                    "params": { "name": name, "arguments": args } })
        ));
    }
    let mut out = Vec::new();
    mcp::serve(session, Cursor::new(input), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}
