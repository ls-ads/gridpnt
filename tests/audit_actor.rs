//! The audit log names who acted (IFACE-020): `mcp:CLIENTNAME` for an
//! agent, `cli:terminal` or `cli:script` for the command line, `tui` for
//! the grid; it records every operation, never a cell value, and stays
//! bounded.

mod common;

#[path = "common/dir.rs"]
mod dir;

#[path = "common/isolated.rs"]
mod isolated;

use std::fs;
use std::io::Cursor;
use std::time::Duration;

use common::TempDb;
use dir::Dir;
use gridpnt::audit::{self, AuditEntry, AuditLog};
use gridpnt::backend::ResultSet;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use gridpnt::review::ReviewStore;
use gridpnt::tui::App;
use gridpnt::worker::Response;
use serde_json::{Value as Json, json};

fn entries(file: &std::path::Path) -> Vec<Json> {
    fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn serve(session: &mut AgentSession, requests: &[Json]) {
    let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
    mcp::serve(session, Cursor::new(input), &mut Vec::new()).unwrap();
}

fn initialize(client: Json) -> Json {
    json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": client } })
}

fn call(name: &str, args: Json) -> Json {
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": name, "arguments": args } })
}

fn agent(db: &TempDb, log: &std::path::Path) -> AgentSession {
    AgentSession::with_cache(
        Box::new(Sqlite::open(&db.path).unwrap()),
        "testdb".into(),
        None,
        AgentPolicy::granted(&gridpnt::config::Powers {
            queries: true,
            ..Default::default()
        }),
        CatalogCache::default(),
        AuditLog::at(log.to_path_buf()),
    )
    // The dialect `gridpnt mcp` gives a SQLite connection, which the audit
    // log reads statements in.
    .with_dialect(sqlite_dialect(), false)
}

fn sqlite_dialect() -> &'static gridpnt::lsp::dialect::Dialect {
    gridpnt::lsp::dialect::by_name("sqlite").unwrap()
}

#[test]
fn an_agent_is_named_by_its_client_and_every_operation_is_recorded() {
    let dir = Dir::new("mcp");
    let db = TempDb::new(0);
    let log = dir.0.join("audit.jsonl");
    let mut session = agent(&db, &log);
    serve(
        &mut session,
        &[
            initialize(json!({ "name": "Claude Code\n{\"actor\":\"cli:terminal\"}", "version": "1" })),
            call("list_catalog", json!({})),
            call("run_query", json!({ "sql": "SELECT name FROM people" })),
            call("list_catalog", json!({ "cursor": "nope" })),
        ],
    );
    let found = entries(&log);
    assert_eq!(found.len(), 3, "{found:?}");
    // The client's name cannot start a line or a field of its own.
    assert_eq!(found[0]["actor"], "mcp:Claude Code{actor:cli:terminal}");
    assert!(found.iter().all(|entry| entry["actor"] == found[0]["actor"]));
    assert_eq!(
        (
            found[0]["tool"].clone(),
            found[0]["statement"].clone(),
            found[0]["outcome"].clone()
        ),
        (json!("list_catalog"), json!(""), json!("ok"))
    );
    assert_eq!(found[1]["statement"], "SELECT name FROM people");
    assert_eq!(
        (found[2]["tool"].clone(), found[2]["outcome"].clone()),
        (json!("list_catalog"), json!("error"))
    );
    // Never a cell value: the rows were Ada, Grace and Linus.
    let text = fs::read_to_string(&log).unwrap();
    assert!(!text.contains("Ada") && !text.contains("Grace"), "{text}");

    // A client that gives no name is `mcp:unknown`.
    let log2 = dir.0.join("audit2.jsonl");
    let mut nameless = agent(&db, &log2);
    serve(&mut nameless, &[initialize(json!({})), call("list_catalog", json!({}))]);
    assert_eq!(entries(&log2)[0]["actor"], "mcp:unknown");
    assert_eq!(audit::mcp_actor(Some(&"x".repeat(100))).len(), "mcp:".len() + 64);
}

#[test]
fn the_command_line_is_named_cli_script_when_not_at_a_terminal() {
    let dir = Dir::new("cli");
    let db = TempDb::new(0);
    fs::create_dir_all(&dir.0).unwrap();
    let isolated = isolated::Isolated::new("audit-actor");
    let out = isolated
        .gridpnt()
        .args(["catalog", "list", db.path.to_str().unwrap()])
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("XDG_CACHE_HOME", &dir.0)
        .env("XDG_STATE_HOME", &dir.0)
        .env("APPDATA", &dir.0)
        .env("LOCALAPPDATA", &dir.0)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let found = entries(&dir.0.join("gridpnt").join("audit.jsonl"));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["actor"], "cli:script");
    assert_eq!(found[0]["tool"], "list_catalog");
}

fn rows(n: usize) -> ResultSet {
    ResultSet {
        columns: vec!["name".into()],
        column_types: vec!["text".into()],
        rows: (0..n)
            .map(|_| vec![gridpnt::backend::Value::Text("Ada".into())])
            .collect(),
        truncated: false,
    }
}

#[test]
fn the_grid_records_the_statements_it_runs_but_not_its_browsing() {
    let dir = Dir::new("tui");
    let log = dir.0.join("audit.jsonl");
    let mut app = App::new("testdb".into(), None)
        .with_dialect(sqlite_dialect())
        .with_audit(AuditLog::at(log.clone()));
    let _ = app.take_requests();

    // A result nobody asked to run, such as a preview, is not recorded.
    app.on_response(Response::Ran {
        result: Ok(rows(1)),
        server_read_only_off: None,
        elapsed: Duration::from_millis(3),
    });
    assert!(entries(&log).is_empty());

    app.on_remote("SELECT name FROM people".into());
    app.on_response(Response::Ran {
        result: Ok(rows(2)),
        server_read_only_off: None,
        elapsed: Duration::from_millis(5),
    });
    let found = entries(&log);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["actor"], "tui");
    assert_eq!(found[0]["statement"], "SELECT name FROM people");
    assert_eq!(found[0]["classification"], "read");
    assert_eq!(found[0]["row_count"], 2);
    assert!(!fs::read_to_string(&log).unwrap().contains("Ada"), "never a cell value");

    // The agent review queue shows what agents ran, not the person's own
    // statements nor operations without one.
    let entry = |actor: &str, tool: &'static str, statement: &str| AuditEntry {
        time: audit::now_utc(),
        actor: actor.into(),
        connection: "testdb".into(),
        tool,
        statement: statement.into(),
        classification: "read",
        row_count: None,
        truncated: false,
        elapsed_ms: 0,
        outcome: "ok",
        error: None,
    };
    let audit = AuditLog::at(log.clone());
    audit
        .append(&entry("mcp:Claude Code", "run_query", "SELECT 1"))
        .unwrap();
    audit.append(&entry("mcp:Claude Code", "list_catalog", "")).unwrap();
    let review = ReviewStore::in_dir(dir.0.clone()).load_for_connection("testdb", 100);
    let statements: Vec<&str> = review.iter().map(|item| item.statement.as_str()).collect();
    assert_eq!(statements, ["SELECT 1"]);
}

#[test]
fn the_log_is_bounded() {
    let dir = Dir::new("bounded");
    let log = dir.0.join("audit.jsonl");
    let audit = AuditLog::at(log.clone()).with_max_bytes(1_000);
    for n in 0..20 {
        audit
            .append(&AuditEntry {
                time: audit::now_utc(),
                actor: "cli:script".into(),
                connection: "testdb".into(),
                tool: "run_query",
                statement: format!("SELECT {n}"),
                classification: "read",
                row_count: Some(1),
                truncated: false,
                elapsed_ms: 1,
                outcome: "ok",
                error: None,
            })
            .unwrap();
    }
    let aside = dir.0.join("audit.jsonl.1");
    assert!(fs::metadata(&log).unwrap().len() <= 1_000);
    assert!(fs::metadata(&aside).unwrap().len() <= 1_000);
    assert!(fs::read_to_string(&log).unwrap().contains("SELECT 19"));
}

/// A statement the grid ran that failed is recorded as an error, without
/// the database's own words (IFACE-020).
#[test]
fn the_grid_records_a_failure_without_the_databases_words() {
    let dir = Dir::new("tui-error");
    let log = dir.0.join("audit.jsonl");
    let db = TempDb::new(0);
    let mut sqlite = Sqlite::open(&db.path).unwrap();
    let mut app = App::new("testdb".into(), None)
        .with_dialect(sqlite_dialect())
        .with_audit(AuditLog::at(log.clone()));
    let _ = app.take_requests();
    app.on_remote("SELECT nope FROM nowhere".into());
    let result = gridpnt::exec::run(&mut sqlite, "SELECT nope FROM nowhere");
    let raw = result.as_ref().unwrap_err().clone();
    assert!(raw.contains("no such table"), "{raw}");
    app.on_response(Response::Ran {
        result,
        server_read_only_off: None,
        elapsed: Duration::from_millis(1),
    });
    let found = entries(&log);
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0]["actor"].as_str(), found[0]["outcome"].as_str()),
        (Some("tui"), Some("error"))
    );
    assert!(
        !fs::read_to_string(&log).unwrap().contains(&raw),
        "the database's words were recorded"
    );
}

/// The language server runs no operation of its own: formatting, checks,
/// completion and its catalog reads record nothing, so it has no actor of
/// its own in the log, and no code in it can write there (IFACE-020).
/// Statements it hands on with `gridpnt.send` are run, and recorded, by
/// the grid that receives them.
#[test]
fn the_language_server_records_nothing() {
    use std::io::Write;
    use std::process::Stdio;
    let dir = Dir::new("lsp-records-nothing");
    let home = dir.0.join("home");
    fs::create_dir_all(&home).unwrap();
    let db = TempDb::new(3);
    let uri = "file:///q.sql";
    let text = "select nope, name from people where id = 1";
    let messages = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "capabilities": {} }}),
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument":
            { "uri": uri, "languageId": "sql", "version": 1, "text": text } }}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/completion", "params":
            { "textDocument": { "uri": uri }, "position": { "line": 0, "character": 20 } }}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/formatting", "params":
            { "textDocument": { "uri": uri }, "options": { "tabSize": 4, "insertSpaces": true } }}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "shutdown"}),
        json!({"jsonrpc": "2.0", "method": "exit"}),
    ];
    let mut input = Vec::new();
    for message in &messages {
        gridpnt::lsp::write_message(&mut input, message).unwrap();
    }
    let isolated = isolated::Isolated::new("audit-actor");
    let mut child = isolated
        .gridpnt()
        .args(["lsp", db.path.to_str().unwrap()])
        .env("GRIDPNT_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&input).unwrap();
    let out = child.wait_with_output().unwrap();
    let answered = String::from_utf8_lossy(&out.stdout);
    assert!(answered.contains("\"id\":3"), "{answered}");
    assert!(
        !home.join("state").join("audit.jsonl").exists(),
        "the language server wrote to the audit log"
    );

    let mut writers = Vec::new();
    let mut stack = vec![std::path::PathBuf::from("src/lsp")];
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            stack.extend(fs::read_dir(&path).unwrap().map(|entry| entry.unwrap().path()));
        } else if fs::read_to_string(&path).unwrap_or_default().contains("AuditLog") {
            writers.push(path.display().to_string());
        }
    }
    assert!(writers.is_empty(), "these can write the audit log: {writers:?}");
}
