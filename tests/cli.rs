//! The command line's contract (IFACE-006, IFACE-007): every command takes
//! `--help` and answers on standard output with exit 0, usage errors exit 2,
//! bare `gridpnt` prints its usage on standard error and exits 2, command
//! words cannot be connection names, and `gridpnt view` opens any target.

mod common;

#[path = "common/dir.rs"]
mod dir;

use std::fs;
use std::process::{Command, Output};

use common::TempDb;
use dir::Dir;
use gridpnt::mcp;
use gridpnt::operations::OPERATIONS;
use serde_json::{Value as Json, json};

/// Run gridpnt with its config, cache and state folders in `dir`.
fn gridpnt(dir: &Dir, args: &[&str]) -> Output {
    fs::create_dir_all(&dir.0).unwrap();
    Command::new(env!("CARGO_BIN_EXE_gridpnt"))
        .args(args)
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("XDG_CACHE_HOME", &dir.0)
        .env("XDG_STATE_HOME", &dir.0)
        .env("APPDATA", &dir.0)
        .env("LOCALAPPDATA", &dir.0)
        .output()
        .expect("gridpnt runs")
}

/// Standard output as JSON, after checking gridpnt succeeded.
fn json_out(out: &Output) -> Json {
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(&out.stdout)))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn every_command_answers_help_on_standard_output() {
    let dir = Dir::new("cli-help");
    for command in [
        vec!["--help"],
        vec!["-h"],
        vec!["help"],
        vec!["view", "--help"],
        vec!["mcp", "--help"],
        vec!["lsp", "--help"],
        vec!["send", "-h"],
        vec!["run", "--help"],
        vec!["erd", "--help"],
        vec!["config", "--help"],
        vec!["config", "add", "--help"],
        vec!["config", "show", "-h"],
        // Help after a target or flags is still help.
        vec!["mcp", "somewhere", "--help"],
        vec!["mcp", "somewhere", "--allow-queries", "-h"],
        vec!["erd", "somewhere", "--help"],
        vec!["send", "--to", "somewhere", "--help"],
    ] {
        let out = gridpnt(&dir, &command);
        assert_eq!(out.status.code(), Some(0), "gridpnt {command:?}: {}", text(&out.stderr));
        // Each command's own usage, not just any text saying usage.
        let own = match command[0] {
            "--help" | "-h" | "help" => "usage:\n  gridpnt <connection>".to_string(),
            "run" => "usage: gridpnt send".to_string(),
            word => format!("usage: gridpnt {word}"),
        };
        let listed = own.replacen("usage: ", "usage:\n  ", 1);
        let stdout = text(&out.stdout);
        assert!(
            stdout.contains(&own) || stdout.contains(&listed),
            "gridpnt {command:?}: {stdout}"
        );
        assert!(out.stderr.is_empty(), "gridpnt {command:?}: {}", text(&out.stderr));
    }
    let mcp = text(&gridpnt(&dir, &["mcp", "--help"]).stdout);
    for flag in ["--allow-content", "--allow-queries", "--allow-spend"] {
        assert!(mcp.contains(flag), "{mcp}");
    }
}

#[test]
fn usage_errors_exit_2_and_say_where_the_help_is() {
    let dir = Dir::new("cli-usage");
    let bare = gridpnt(&dir, &[]);
    assert_eq!(bare.status.code(), Some(2));
    assert!(bare.stdout.is_empty(), "bare gridpnt writes nothing on standard output");
    assert!(text(&bare.stderr).contains("usage:"), "{}", text(&bare.stderr));

    for command in [
        vec!["mcp"],
        vec!["view"],
        vec!["view", "a", "b"],
        vec!["send", "--bogus"],
        vec!["send", "--to"],
        vec!["send", "a.sql", "b.sql"],
        vec!["erd"],
        vec!["config", "bogus"],
        vec!["config", "show"],
        vec!["config", "add", "x", "--no-such-flag", "1"],
        vec!["a", "b"],
        vec!["--bogus"],
    ] {
        let out = gridpnt(&dir, &command);
        assert_eq!(out.status.code(), Some(2), "gridpnt {command:?}: {}", text(&out.stderr));
        assert!(
            text(&out.stderr).starts_with("gridpnt: "),
            "gridpnt {command:?}: {}",
            text(&out.stderr)
        );
    }

    // A failure that is not about the arguments still exits 1.
    let missing = gridpnt(&dir, &["view", "no-such-connection-or-file.db"]);
    assert_eq!(missing.status.code(), Some(1), "{}", text(&missing.stderr));
}

#[test]
fn flags_take_a_value_either_way() {
    let dir = Dir::new("cli-flag-forms");
    // Both forms reach the same check: there is no gridpnt running to send to.
    for command in [
        &["send", "--to", "nobody"][..],
        &["send", "--to=nobody"],
        &["run", "--to=nobody"],
    ] {
        let out = gridpnt(&dir, command);
        assert_eq!(out.status.code(), Some(1), "gridpnt {command:?}: {}", text(&out.stderr));
    }
}

#[test]
fn command_words_cannot_be_connection_names() {
    let dir = Dir::new("cli-reserved");
    let add = gridpnt(&dir, &["config", "add", "status", "--type", "sqlite", "--path", "x.db"]);
    assert_eq!(add.status.code(), Some(1), "{}", text(&add.stderr));
    assert!(text(&add.stderr).contains("command word"), "{}", text(&add.stderr));

    // A hand-written section with such a name is refused when read, with the fix.
    fs::create_dir_all(dir.0.join("gridpnt")).unwrap();
    fs::write(
        dir.0.join("gridpnt").join("connections.ini"),
        "[mcp]\ntype = sqlite\npath = x.db\n",
    )
    .unwrap();
    let check = gridpnt(&dir, &["config", "check"]);
    assert_ne!(check.status.code(), Some(0));
    assert!(
        text(&check.stderr).contains("rename the connection"),
        "{}",
        text(&check.stderr)
    );
}

/// `gridpnt tools --json` is the MCP server's `tools/list`, and every
/// operation is a command with its own help. (IFACE-001, IFACE-002, IFACE-010)
#[test]
fn the_command_line_offers_every_mcp_tool() {
    let dir = Dir::new("cli-tools");
    let db = TempDb::new(3);
    let file = db.path.to_str().unwrap();

    assert_eq!(
        json_out(&gridpnt(&dir, &["tools", "--json"])),
        json!({ "tools": mcp::tools(true) })
    );
    // A SQLite file is not across a network.
    assert_eq!(
        json_out(&gridpnt(&dir, &["tools", file, "--json"])),
        json!({ "tools": mcp::tools(false) })
    );

    let listed = text(&gridpnt(&dir, &["tools"]).stdout);
    let help = text(&gridpnt(&dir, &["--help"]).stdout);
    for op in OPERATIONS {
        // An operation that is the person's alone is listed as command-only.
        let face = match op.command_only {
            None => op.tool.to_string(),
            Some(why) => format!("Command line only: {why}."),
        };
        assert!(listed.contains(&op.command()) && listed.contains(&face), "{}", op.tool);
        assert!(help.contains(&op.usage()), "--help lacks {}", op.usage());
        let own = gridpnt(&dir, &[op.noun, op.verb, "--help"]);
        assert_eq!(own.status.code(), Some(0));
        let names = if op.command_only.is_none() {
            op.tool
        } else {
            "not an MCP tool"
        };
        assert!(text(&own.stdout).contains(names), "{}", text(&own.stdout));
        // Names follow the convention: `verb_noun`, list tools may pluralise.
        let mechanical = format!("{}_{}", op.verb, op.noun);
        assert!(
            op.tool == mechanical || op.tool == format!("{mechanical}s"),
            "{}",
            op.tool
        );
    }
}

/// An operation run from the command line gives what the MCP tool gives,
/// with every power, and refuses what the tool refuses. (IFACE-004, IFACE-005)
#[test]
fn operations_answer_as_the_mcp_tools_do() {
    let dir = Dir::new("cli-operations");
    let db = TempDb::new(3);
    let file = db.path.to_str().unwrap();

    let table = json_out(&gridpnt(&dir, &["table", "show", file, "people", "--json"]));
    assert_eq!(table["path"], json!(["people"]), "{table}");
    let names: Vec<&str> = table["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["id", "name", "age", "score", "photo"]);

    let page = json_out(&gridpnt(&dir, &["catalog", "list", file, "--limit", "2", "--json"]));
    assert_eq!(page["items"].as_array().unwrap().len(), 2, "{page}");
    let cursor = page["next_cursor"].as_str().unwrap();
    let rest = json_out(&gridpnt(
        &dir,
        &[
            "catalog",
            "list",
            file,
            "--limit=2",
            &format!("--cursor={cursor}"),
            "--json",
        ],
    ));
    assert_eq!(rest["next_cursor"], Json::Null, "{rest}");

    let found = json_out(&gridpnt(&dir, &["catalog", "search", file, "peo", "--json"]));
    assert_eq!(found["items"][0]["path"], json!(["people"]), "{found}");

    let key = json_out(&gridpnt(
        &dir,
        &["key", "check", file, "people", "--columns", "id", "--json"],
    ));
    assert_eq!(key["is_candidate_key"], true, "{key}");

    // The person sees the rows an agent in privacy mode would not.
    let rows = json_out(&gridpnt(
        &dir,
        &["query", "run", file, "SELECT name FROM people ORDER BY id", "--json"],
    ));
    assert!(rows.to_string().contains("rows"), "{rows}");

    // Text for a person by default.
    let shown = gridpnt(&dir, &["table", "show", file, "people"]);
    assert_eq!(shown.status.code(), Some(0));
    assert!(text(&shown.stdout).contains("columns:"), "{}", text(&shown.stdout));

    // The same refusals, as usage errors.
    for wrong in [
        vec!["catalog", "list", file, "--limit", "501"],
        vec!["catalog", "list", file, "--bogus"],
        vec!["table", "show", file],
        vec!["table", "drop", file],
        vec!["catalog"],
    ] {
        let out = gridpnt(&dir, &wrong);
        assert_eq!(out.status.code(), Some(2), "{wrong:?}: {}", text(&out.stderr));
    }
    // A write is refused by the guard, as for an agent.
    let write = gridpnt(&dir, &["query", "run", file, "DELETE FROM people"]);
    assert_eq!(write.status.code(), Some(1));
    assert!(text(&write.stderr).contains("refused"), "{}", text(&write.stderr));
}
