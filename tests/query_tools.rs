//! `query format`, `query check` and `erd show` on both faces (IFACE-002,
//! IFACE-003): the language server's formatting and checks and the ERD,
//! as MCP tools and as commands, asking the database nothing to format or
//! check.

mod common;

#[path = "common/dir.rs"]
mod dir;

#[path = "common/isolated.rs"]
mod isolated;

use std::fs;
use std::io::Cursor;
use std::process::Output;

use common::TempDb;
use dir::Dir;
use gridpnt::audit::AuditLog;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::lsp::dialect;
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use serde_json::{Value as Json, json};

fn agent(db: &TempDb, dir: &Dir) -> AgentSession {
    AgentSession::with_cache(
        Box::new(Sqlite::open(&db.path).unwrap()),
        "testdb".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(dir.0.join("audit.jsonl")),
    )
    .with_dialect(dialect::by_name("sqlite").unwrap(), false)
}

/// A tool's answer over MCP, after checking it is not an error.
fn answer(session: &mut AgentSession, name: &str, args: Json) -> Json {
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": args }
    });
    let mut out = Vec::new();
    mcp::serve(session, Cursor::new(format!("{request}\n")), &mut out).unwrap();
    let reply: Json = serde_json::from_slice(&out).unwrap();
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"));
    assert_eq!(reply["result"]["isError"], false, "{text}");
    serde_json::from_str(text).unwrap()
}

#[test]
fn an_agent_formats_and_checks_a_statement_without_a_power() {
    let dir = Dir::new("mcp-check");
    let db = TempDb::new(0);
    let mut session = agent(&db, &dir);

    let formatted = answer(
        &mut session,
        "format_query",
        json!({ "sql": "select id,name from people where id=1" }),
    );
    assert_eq!(formatted["dialect"], "sqlite");
    assert_eq!(formatted["sql"], "SELECT id, name\nFROM people\nWHERE id = 1");

    let clean = answer(&mut session, "check_query", json!({ "sql": "SELECT name FROM people" }));
    assert_eq!(
        clean,
        json!({ "dialect": "sqlite", "classification": "read", "read_only": true, "errors": 0 })
    );

    let broken = answer(&mut session, "check_query", json!({ "sql": "SELECT (id FROM people" }));
    assert_eq!(broken["errors"], 1);
    assert_eq!(broken["problems"][0]["code"], "syntax");
    assert_eq!(
        (
            broken["problems"][0]["line"].clone(),
            broken["problems"][0]["column"].clone()
        ),
        (json!(1), json!(12))
    );

    // Names are judged against the catalog: a local file is read for it.
    let unknown = answer(&mut session, "check_query", json!({ "sql": "SELECT nope FROM ghosts" }));
    assert_eq!(unknown["problems"][0]["message"], "unknown table or view `ghosts`");
    let column = answer(&mut session, "check_query", json!({ "sql": "SELECT nope FROM people" }));
    assert_eq!(column["problems"][0]["message"], "unknown column `nope`");

    // The guard's verdict comes from the classifier `query run` uses.
    let write = answer(&mut session, "check_query", json!({ "sql": "DELETE FROM people" }));
    assert_eq!(write["classification"], "write");
    assert_eq!(write["read_only"], false);
    assert_eq!(write["reason"], "DELETE changes data");

    // Nothing ran: the table is as it was.
    let conn = rusqlite::Connection::open(&db.path).unwrap();
    let count: i64 = conn.query_row("SELECT count(*) FROM people", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 3);
}

#[test]
fn an_agent_draws_an_erd_from_names_types_and_keys() {
    let dir = Dir::new("mcp-erd");
    let db = TempDb::new(0);
    let mut session = agent(&db, &dir);
    let erd = answer(&mut session, "show_erd", json!({ "tables": ["people"] }));
    assert_eq!(erd["tables"], 1);
    let mermaid = erd["mermaid"].as_str().unwrap();
    assert!(
        mermaid.starts_with("erDiagram\n") && mermaid.contains("integer id PK"),
        "{mermaid}"
    );
    assert!(
        erd.get("data_note").is_none(),
        "names, types and keys are not the person's material"
    );
}

/// Run gridpnt with its config, cache and state folders in `dir`.
fn gridpnt(dir: &Dir, args: &[&str]) -> Output {
    fs::create_dir_all(&dir.0).unwrap();
    let isolated = isolated::Isolated::new("query-tools");
    isolated
        .gridpnt()
        .args(args)
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("XDG_CACHE_HOME", &dir.0)
        .env("XDG_STATE_HOME", &dir.0)
        .env("APPDATA", &dir.0)
        .env("LOCALAPPDATA", &dir.0)
        .output()
        .expect("gridpnt runs")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn the_command_line_prints_what_it_makes_and_fails_on_errors() {
    let dir = Dir::new("cli");
    let db = TempDb::new(0);
    let file = db.path.to_str().unwrap();

    let formatted = gridpnt(&dir, &["query", "format", file, "select id from people"]);
    assert_eq!(formatted.status.code(), Some(0));
    assert_eq!(stdout(&formatted), "SELECT id\nFROM people\n");

    assert_eq!(
        gridpnt(&dir, &["query", "check", file, "SELECT id FROM people"])
            .status
            .code(),
        Some(0)
    );
    // Unknown names are warnings, as in an editor; syntax errors fail.
    assert_eq!(
        gridpnt(&dir, &["query", "check", file, "SELECT id FROM ghosts"])
            .status
            .code(),
        Some(0)
    );
    let broken = gridpnt(&dir, &["query", "check", file, "SELECT (id FROM people", "--json"]);
    assert_eq!(broken.status.code(), Some(1));
    let broken: Json = serde_json::from_str(&stdout(&broken)).unwrap();
    assert_eq!(broken["errors"], 1);

    let erd = gridpnt(&dir, &["erd", "show", file, "people"]);
    assert_eq!(erd.status.code(), Some(0));
    assert!(stdout(&erd).starts_with("erDiagram\n"), "{}", stdout(&erd));
    // `gridpnt erd TARGET` is its old form, kept working.
    assert_eq!(stdout(&gridpnt(&dir, &["erd", file, "people"])), stdout(&erd));
    let nouns = gridpnt(&dir, &["erd", "--help"]);
    assert_eq!(nouns.status.code(), Some(0));
    assert!(stdout(&nouns).contains("usage: gridpnt erd show TARGET"));
}
