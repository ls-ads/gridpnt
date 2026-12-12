//! Proposals on every face (IFACE-002, IFACE-017, IFACE-037): an agent adds,
//! lists and shows its proposals and reads back each one's status, never a
//! result; only the person applies or rejects one, at a terminal, and those
//! two are no MCP tool.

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
use gridpnt::config::{AgentPolicy, Powers};
use gridpnt::mcp;
use gridpnt::privacy::{AgentSession, DATA_NOTE};
use gridpnt::proposal_cli;
use gridpnt::review::ReviewStore;
use serde_json::{Value as Json, json};

fn session(db: &TempDb, dir: &Dir, powers: Powers) -> AgentSession {
    AgentSession::with_cache(
        Box::new(Sqlite::open(&db.path).unwrap()),
        "testdb".into(),
        None,
        AgentPolicy::granted(&powers),
        CatalogCache::default(),
        AuditLog::at(dir.0.join("audit.jsonl")),
    )
    .with_review(ReviewStore::in_dir(dir.0.clone()))
}

fn content() -> Powers {
    Powers {
        content: true,
        ..Powers::default()
    }
}

/// One `tools/call` over the MCP server: the reply's result, or its error.
fn call(session: &mut AgentSession, name: &str, args: Json) -> Json {
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": args }
    });
    let mut out = Vec::new();
    mcp::serve(session, Cursor::new(format!("{request}\n")), &mut out).unwrap();
    serde_json::from_slice(&out).unwrap()
}

/// A tool's answer, parsed, after checking it is not an error.
fn answer(reply: &Json) -> Json {
    let result = &reply["result"];
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"));
    assert_eq!(result["isError"], false, "{text}");
    serde_json::from_str(text).unwrap()
}

fn propose(session: &mut AgentSession, sql: &str) -> String {
    let receipt = answer(&call(session, "add_proposal", json!({ "sql": sql, "reason": "tidy" })));
    assert_eq!(receipt["status"], "pending");
    receipt["proposal_id"].as_str().unwrap().to_string()
}

#[test]
fn an_agent_reads_back_its_proposals_status_never_a_result() {
    let dir = Dir::new("read-back");
    let db = TempDb::new(0);
    let mut agent = session(&db, &dir, Powers::default());
    let first = propose(&mut agent, "SELECT name FROM people");
    let second = propose(&mut agent, "DELETE FROM people WHERE id = 1");

    // Without the content power: ids, statuses and classes, no text.
    let page = answer(&call(&mut agent, "list_proposals", json!({})));
    assert_eq!(page["total"], 2);
    let items = page["items"].as_array().unwrap();
    assert_eq!(items[0]["proposal_id"], second.as_str(), "newest first");
    assert_eq!(items[0]["classification"], "write");
    assert_eq!(items[1]["status"], "pending");
    assert!(
        items
            .iter()
            .all(|item| item.get("statement").is_none() && item.get("reason").is_none())
    );
    assert!(page.get("data_note").is_none(), "{page}");
    assert_eq!(page["next_cursor"], Json::Null);

    // With it, the text comes with the data note.
    let mut reader = session(&db, &dir, content());
    let shown = answer(&call(&mut reader, "show_proposal", json!({ "id": first })));
    assert_eq!(shown["statement"], "SELECT name FROM people");
    assert_eq!(shown["reason"], "tidy");
    assert_eq!(shown["data_note"], DATA_NOTE);

    // Paging: a cursor carries on, and one from a list that has changed
    // since is refused rather than answered with the wrong page.
    let one = answer(&call(&mut reader, "list_proposals", json!({ "limit": 1 })));
    let cursor = one["next_cursor"].as_str().unwrap().to_string();
    let next = answer(&call(
        &mut reader,
        "list_proposals",
        json!({ "limit": 1, "cursor": cursor }),
    ));
    assert_eq!(next["items"][0]["proposal_id"], first.as_str());
    assert_eq!(next["next_cursor"], Json::Null);
    proposal_cli::reject(&mut reader, &second, true).unwrap();
    let stale = call(&mut reader, "list_proposals", json!({ "limit": 1, "cursor": cursor }));
    assert_eq!(stale["result"]["isError"], true, "{stale}");

    // The agent sees the person's verdict, and never what running gave.
    let shown = answer(&call(&mut agent, "show_proposal", json!({ "id": second })));
    assert_eq!(shown["status"], "rejected");
    let unknown = call(&mut agent, "show_proposal", json!({ "id": "nope" }));
    assert_eq!(unknown["result"]["isError"], true);
}

#[test]
fn applying_and_rejecting_are_not_mcp_tools() {
    let dir = Dir::new("not-tools");
    let db = TempDb::new(0);
    let mut agent = session(&db, &dir, content());
    let id = propose(&mut agent, "SELECT 1");
    let listed: Vec<String> = mcp::tools(false)
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();
    for name in ["apply_proposal", "reject_proposal"] {
        assert!(!listed.contains(&name.to_string()), "{name} is listed");
        let reply = call(&mut agent, name, json!({ "id": id }));
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        assert_eq!(reply["error"]["message"], format!("there is no tool `{name}`"));
    }
    let shown = answer(&call(&mut agent, "show_proposal", json!({ "id": id })));
    assert_eq!(shown["status"], "pending");
}

#[test]
fn the_person_applies_a_read_and_rejects_at_a_terminal_only() {
    let dir = Dir::new("apply-read");
    let db = TempDb::new(0);
    let mut agent = session(&db, &dir, Powers::default());
    let read = propose(&mut agent, "SELECT name FROM people WHERE id = 1");
    let other = propose(&mut agent, "SELECT 2");
    let mut person = session(&db, &dir, Powers::default()).as_the_person();
    let mut never = |_: &str| -> Result<(), String> { panic!("a read is never written") };

    let away = proposal_cli::apply(
        &mut person,
        &read,
        &mut Cursor::new(""),
        &mut Vec::new(),
        false,
        &mut never,
    );
    assert!(away.unwrap_err().contains("needs a terminal"));
    assert!(
        proposal_cli::reject(&mut person, &other, false)
            .unwrap_err()
            .contains("needs a terminal")
    );

    let applied = proposal_cli::apply(
        &mut person,
        &read,
        &mut Cursor::new(""),
        &mut Vec::new(),
        true,
        &mut never,
    )
    .unwrap();
    assert_eq!(applied["status"], "executed");
    assert_eq!(applied["result"]["rows"][0][0], "Ada", "{applied}");
    let again = proposal_cli::apply(
        &mut person,
        &read,
        &mut Cursor::new(""),
        &mut Vec::new(),
        true,
        &mut never,
    );
    assert_eq!(again.unwrap_err(), format!("proposal `{read}` is already executed"));

    assert_eq!(
        proposal_cli::reject(&mut person, &other, true).unwrap()["status"],
        "rejected"
    );
    let shown = answer(&call(&mut agent, "show_proposal", json!({ "id": read })));
    assert_eq!(shown["status"], "executed");
    assert!(shown.get("result").is_none(), "{shown}");
}

#[test]
fn a_proposed_write_needs_the_connections_name_typed() {
    let dir = Dir::new("apply-write");
    let db = TempDb::new(0);
    let mut agent = session(&db, &dir, Powers::default());
    let id = propose(&mut agent, "DELETE FROM people WHERE id = 1");
    let mut person = session(&db, &dir, Powers::default()).as_the_person();
    let mut written = Vec::new();
    let mut write = |sql: &str| {
        written.push(sql.to_string());
        Ok(())
    };

    let mut asked = Vec::new();
    let wrong = proposal_cli::apply(
        &mut person,
        &id,
        &mut Cursor::new("yes\n"),
        &mut asked,
        true,
        &mut write,
    );
    assert_eq!(wrong.unwrap_err(), "nothing was applied: the name typed was not testdb");
    let asked = String::from_utf8(asked).unwrap();
    assert!(asked.contains("DELETE FROM people WHERE id = 1") && asked.contains("Type the connection's name"));

    let applied = proposal_cli::apply(
        &mut person,
        &id,
        &mut Cursor::new("testdb\n"),
        &mut Vec::new(),
        true,
        &mut write,
    )
    .unwrap();
    assert_eq!(applied["status"], "executed");
    assert_eq!(written, ["DELETE FROM people WHERE id = 1"]);
}

/// Run gridpnt with its config, cache and state folders in `dir`.
fn gridpnt(dir: &Dir, args: &[&str]) -> Output {
    fs::create_dir_all(&dir.0).unwrap();
    let isolated = isolated::Isolated::new("proposals");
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

#[test]
fn the_command_line_adds_lists_shows_and_refuses_to_settle_away_from_a_terminal() {
    let dir = Dir::new("cli");
    let db = TempDb::new(0);
    let file = db.path.to_str().unwrap();
    let added = gridpnt(&dir, &["proposal", "add", file, "SELECT 1", "--json"]);
    assert_eq!(
        added.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let receipt: Json = serde_json::from_slice(&added.stdout).unwrap();
    let id = receipt["proposal_id"].as_str().unwrap();

    let listed: Json = serde_json::from_slice(&gridpnt(&dir, &["proposal", "list", file, "--json"]).stdout).unwrap();
    assert_eq!(
        listed["items"][0]["statement"], "SELECT 1",
        "the person holds the content power"
    );
    let shown: Json = serde_json::from_slice(&gridpnt(&dir, &["proposal", "show", file, id, "--json"]).stdout).unwrap();
    assert_eq!(shown["status"], "pending");

    for verb in ["apply", "reject"] {
        let out = gridpnt(&dir, &["proposal", verb, file, id]);
        assert_eq!(out.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("needs a terminal"), "{stderr}");
    }
    let tools = String::from_utf8(gridpnt(&dir, &["tools"]).stdout).unwrap();
    assert!(
        tools.contains("Command line only: applying a proposal is the person's act."),
        "{tools}"
    );
}
