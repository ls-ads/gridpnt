//! `gridpnt status` and the MCP tool `status`: where a connection stands,
//! from gridpnt's own files, never asking the database (IFACE-024).

mod common;

#[path = "common/dir.rs"]
mod dir;

use std::fs;
use std::io::Cursor;
use std::process::Command;
use std::time::{Duration, Instant};

use common::TempDb;
use dir::Dir;
use gridpnt::audit::AuditLog;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use serde_json::{Value as Json, json};

fn gridpnt(dir: &Dir, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_gridpnt"))
        .args(args)
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("XDG_CACHE_HOME", &dir.0)
        .env("XDG_STATE_HOME", &dir.0)
        .env("APPDATA", &dir.0)
        .env("LOCALAPPDATA", &dir.0)
        .output()
        .unwrap()
}

#[test]
fn status_never_opens_the_connection() {
    let dir = Dir::new("status-cli");
    let config = dir.0.join("gridpnt");
    fs::create_dir_all(&config).unwrap();
    // 192.0.2.1 is reserved for documentation: nothing there answers, so
    // opening this connection would hang until it timed out.
    fs::write(
        config.join("connections.ini"),
        "[warehouse]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\nenv = prod\nwrite = on\n",
    )
    .unwrap();

    let started = Instant::now();
    let out = gridpnt(&dir, &["status", "warehouse", "--json"]);
    assert!(started.elapsed() < Duration::from_secs(5), "status must not connect");
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let status: Json = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status["connection"], "warehouse");
    assert_eq!(status["env"], "prod");
    assert_eq!(
        (status["network"].clone(), status["writes"].clone()),
        (json!(true), json!(true))
    );
    assert_eq!(
        status["proposals"],
        json!({ "pending": 0, "executed": 0, "rejected": 0 })
    );

    // Without a target, every connection.
    let all = gridpnt(&dir, &["status", "--json"]);
    let all: Json = serde_json::from_slice(&all.stdout).unwrap();
    assert_eq!(all["connections"][0]["connection"], "warehouse");
}

#[test]
fn an_agent_starts_with_status_and_sees_its_own_powers() {
    let dir = Dir::new("status-mcp");
    let db = TempDb::new(0);
    let mut session = AgentSession::with_cache(
        Box::new(Sqlite::open(&db.path).unwrap()),
        "testdb".into(),
        None,
        AgentPolicy::granted(&gridpnt::config::Powers::default()),
        CatalogCache::default(),
        AuditLog::at(dir.0.join("audit.jsonl")),
    );
    let input = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
               "params": { "protocolVersion": "2025-06-18", "capabilities": {} }}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
               "params": { "name": "status", "arguments": {} }}),
    ]
    .iter()
    .map(|r| format!("{r}\n"))
    .collect::<String>();
    let mut out = Vec::new();
    mcp::serve(&mut session, Cursor::new(input), &mut out).unwrap();
    let replies: Vec<Json> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        replies[0]["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Start with status")
    );
    let status: Json = serde_json::from_str(replies[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(status["connection"], "testdb");
    assert_eq!(status["network"], false);
    assert_eq!(
        status["powers"],
        json!({ "content": false, "queries": false, "spend": false })
    );
}

/// When a query found that the server refused gridpnt's read-only mode,
/// `status` says so without connecting (SAFE-004).
#[test]
fn status_says_when_the_server_refused_read_only() {
    let dir = Dir::new("status-read-only-off");
    let config = dir.0.join("gridpnt");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("connections.ini"),
        "[lake]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\n",
    )
    .unwrap();
    let out = gridpnt(&dir, &["status", "lake", "--json"]);
    let status: Json = serde_json::from_slice(&out.stdout).unwrap();
    assert!(status.get("server_read_only").is_none(), "{status}");

    CatalogCache::unread(config.join("catalog-lake.json"))
        .record_server_read_only_off(Some("the server refused START TRANSACTION READ ONLY"));
    let out = gridpnt(&dir, &["status", "lake", "--json"]);
    let status: Json = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        status["server_read_only"],
        json!({ "in_force": false, "reason": "the server refused START TRANSACTION READ ONLY" })
    );
}

/// status says how a network connection is protected: off (plain text, or
/// TLS not required on this machine), unverified (trust_server_certificate)
/// or verified (DIST-003).
#[test]
fn status_says_whether_certificates_are_checked() {
    let dir = Dir::new("status-tls");
    let config = dir.0.join("gridpnt");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("connections.ini"),
        "[lake]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\n\
         [test]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\ntrust_server_certificate = on\n\
         [plain]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\nsslmode = disable\n\
         [local]\ntype = postgres\nhost = localhost\ndatabase = app\n\
         [ch]\ntype = clickhouse\nhost = http://192.0.2.1:8123\nsslmode = disable\n",
    )
    .unwrap();
    let status =
        |name: &str| -> Json { serde_json::from_slice(&gridpnt(&dir, &["status", name, "--json"]).stdout).unwrap() };
    assert_eq!(status("lake")["tls"], json!("verified"));
    assert_eq!(status("test")["tls"], json!("unverified"));
    // Plain text, or TLS not required, is reported as such: never verified.
    assert_eq!(status("plain")["tls"], json!("off"));
    assert_eq!(status("local")["tls"], json!("off"));
    assert_eq!(status("ch")["tls"], json!("off"));
}
