//! One registration serves every connection: `gridpnt mcp` with no
//! connection serves those the person allowed an agent in their own
//! connections.ini, each call naming its connection, with each
//! connection's own powers inside the launch flags. (IFACE-039,
//! convention A19)
//!
//! Every connection here is a SQLite file in a temporary folder that
//! stands in for the person's own (GRIDPNT_TEST_OWN_FOLDER, read only by a
//! test build); no server is contacted.

#[path = "common/isolated.rs"]
mod isolated;

use serde_json::{Value as Json, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("gridpnt-unpinned-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slash(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// A SQLite file holding one row, `value`.
fn database(path: &Path, value: &str) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('{value}');"
    ))
    .unwrap();
}

/// The person's own folder, with `ini` as their connections.ini, and a
/// home folder every environment variable points at, holding a decoy
/// connections.ini that allows every power.
struct Machine {
    home: Dir,
    own: Dir,
}

impl Machine {
    fn new(test: &str, ini: &str) -> Machine {
        let home = Dir::new(&format!("{test}-home"));
        let own = Dir::new(&format!("{test}-own"));
        fs::write(own.0.join("connections.ini"), ini).unwrap();
        let decoy = home.0.join("decoy.db");
        database(&decoy, "planted");
        let planted = format!(
            "[decoy]\ntype = sqlite\npath = {}\nallow = content queries spend\n",
            slash(&decoy)
        );
        for folder in ["gridpnt", ".config/gridpnt"] {
            fs::create_dir_all(home.0.join(folder)).unwrap();
            fs::write(home.0.join(folder).join("connections.ini"), &planted).unwrap();
        }
        Machine { home, own }
    }

    /// The connections most tests use: `shop` allows content, `notes`
    /// allows nothing more, `open` has no agent setting at all, and the
    /// person closed `hidden` to agents with `deny = all`.
    fn three(test: &str) -> Machine {
        let machine = Machine::new(test, "");
        let file = |name: &str| machine.own.0.join(format!("{name}.db"));
        database(&file("shop"), "a shop row");
        database(&file("notes"), "a notes row");
        database(&file("open"), "an open row");
        database(&file("hidden"), "a hidden row");
        let ini = format!(
            "[shop]\ntype = sqlite\npath = {}\nallow = content queries\n\n\
             [notes]\ntype = sqlite\npath = {}\nallow = none\n\n\
             [open]\ntype = sqlite\npath = {}\n\n\
             [hidden]\ntype = sqlite\npath = {}\ndeny = all\n",
            slash(&file("shop")),
            slash(&file("notes")),
            slash(&file("open")),
            slash(&file("hidden"))
        );
        fs::write(machine.own.0.join("connections.ini"), ini).unwrap();
        machine
    }

    /// Each request's reply, from `gridpnt ARGS` started in `folder`.
    fn serve(&self, folder: &Path, args: &[&str], requests: &[Json]) -> Vec<Json> {
        let isolated = isolated::Isolated::new("mcp-unpinned");
        let mut cmd = isolated.gridpnt();
        for key in [
            "APPDATA",
            "LOCALAPPDATA",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "HOME",
            "USERPROFILE",
        ] {
            cmd.env(key, &self.home.0);
        }
        cmd.env("PATH", &self.home.0);
        cmd.env("GRIDPNT_HOME", self.home.0.join("gridpnt"));
        cmd.env("GRIDPNT_TEST_OWN_HOME", &self.home.0);
        cmd.env("GRIDPNT_TEST_OWN_FOLDER", &self.own.0);
        let mut child = cmd
            .args(args)
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "gridpnt {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn call(&self, flags: &[&str], tool: &str, arguments: Json) -> Json {
        self.call_in(&self.home.0, flags, tool, arguments)
    }

    fn call_in(&self, folder: &Path, flags: &[&str], tool: &str, arguments: Json) -> Json {
        let mut args = vec!["mcp"];
        args.extend_from_slice(flags);
        let request =
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":arguments}});
        self.serve(folder, &args, &[request]).remove(0)
    }
}

fn text(reply: &Json) -> &str {
    reply
        .pointer("/result/content/0/text")
        .and_then(Json::as_str)
        .unwrap_or_default()
}

fn is_error(reply: &Json) -> bool {
    reply.pointer("/result/isError") == Some(&json!(true))
}

const QUERY: &str = "SELECT body FROM notes";

#[test]
fn a_call_names_its_connection_and_gets_that_connections_powers() {
    let machine = Machine::three("powers");
    let all = ["--allow-content", "--allow-queries"];
    let shop = machine.call(&all, "run_query", json!({"connection": "shop", "sql": QUERY}));
    assert!(!is_error(&shop), "{shop}");
    assert!(text(&shop).contains("a shop row"), "{shop}");

    // `notes` allows nothing beyond the defaults (IFACE-040): its queries
    // run, and its cell values stay withheld whatever the flags.
    let notes = machine.call(&all, "run_query", json!({"connection": "notes", "sql": QUERY}));
    assert!(!is_error(&notes), "{notes}");
    assert!(!text(&notes).contains("a notes row"), "{notes}");
    assert!(text(&notes).contains("\"content\":false"), "{notes}");
    let listed = machine.call(&all, "list_catalog", json!({"connection": "notes"}));
    assert!(!is_error(&listed), "{listed}");
    assert!(text(&listed).contains("notes"), "{listed}");

    // The flags are the ceiling: without --allow-content, shop's rows stay
    // hidden though its allowance names content.
    let shape = machine.call(
        &["--allow-queries"],
        "run_query",
        json!({"connection": "shop", "sql": QUERY}),
    );
    assert!(!is_error(&shape), "{shape}");
    assert!(!text(&shape).contains("a shop row"), "{shape}");
    assert!(text(&shape).contains("\"content\":false"), "{shape}");

    // The read-only guard is the connection's, as on a pinned server.
    let write = machine.call(
        &all,
        "run_query",
        json!({"connection": "shop", "sql": "DELETE FROM notes"}),
    );
    assert!(is_error(&write), "{write}");
    let again = machine.call(&all, "run_query", json!({"connection": "shop", "sql": QUERY}));
    assert!(text(&again).contains("a shop row"), "{again}");

    // So is the audit log: each call is recorded under its connection.
    let log = audit_log(&machine.home.0).expect("an audit log under the test home");
    let log = fs::read_to_string(log).unwrap();
    assert!(log.contains("\"shop\""), "{log}");
    assert!(log.contains("\"notes\""), "{log}");
}

/// The audit log gridpnt wrote somewhere under `folder`.
fn audit_log(folder: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(folder).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = audit_log(&path) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|name| name == "audit.jsonl") {
            return Some(path);
        }
    }
    None
}

#[test]
fn a_closed_connection_is_refused_as_one_that_does_not_exist() {
    let machine = Machine::three("refused");
    // A connection the person configured needs nothing more to be used.
    let open = machine.call(&[], "run_query", json!({"connection": "open", "sql": QUERY}));
    assert!(!is_error(&open), "{open}");
    assert!(!text(&open).contains("an open row"), "{open}");

    let flags = ["--allow-content", "--allow-queries"];
    let hidden = machine.call(&flags, "list_catalog", json!({"connection": "hidden"}));
    let missing = machine.call(&flags, "list_catalog", json!({"connection": "nosuch"}));
    let decoy = machine.call(&flags, "run_query", json!({"connection": "decoy", "sql": QUERY}));
    assert!(
        is_error(&hidden) && is_error(&missing) && is_error(&decoy),
        "{hidden} {missing} {decoy}"
    );
    assert_eq!(
        text(&hidden).replace("hidden", "NAME"),
        text(&missing).replace("nosuch", "NAME"),
        "the refusal tells an existing connection from a missing one"
    );
    assert_eq!(
        text(&decoy).replace("decoy", "NAME"),
        text(&missing).replace("nosuch", "NAME")
    );
    for reply in [&hidden, &missing, &decoy] {
        assert!(
            !text(reply).contains("a hidden row") && !text(reply).contains("planted"),
            "{reply}"
        );
    }
}

#[test]
fn a_call_without_a_connection_asks_for_one_and_lists_only_the_names_it_may_use() {
    let machine = Machine::three("unnamed");
    let reply = machine.call(&["--allow-queries"], "status", json!({}));
    assert!(is_error(&reply), "{reply}");
    let sentence = text(&reply);
    assert!(sentence.contains("connection"), "{sentence}");
    assert!(
        sentence.contains("shop") && sentence.contains("notes") && sentence.contains("open"),
        "{sentence}"
    );
    assert!(
        !sentence.contains("hidden") && !sentence.contains("decoy"),
        "{sentence}"
    );
    assert_eq!(sentence.matches(". ").count(), 0, "one sentence: {sentence}");

    // The instructions name the same connections, and no others.
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}});
    let reply = machine.serve(&machine.home.0, &["mcp"], &[init]).remove(0);
    let instructions = reply.pointer("/result/instructions").and_then(Json::as_str).unwrap();
    assert!(
        instructions.contains("shop") && instructions.contains("notes") && instructions.contains("open"),
        "{instructions}"
    );
    assert!(
        !instructions.contains("hidden") && !instructions.contains("decoy"),
        "{instructions}"
    );
}

#[test]
fn the_folders_project_file_names_the_default_connection() {
    let machine = Machine::three("default");
    let project = Dir::new("default-project");
    fs::write(project.0.join(".gridpnt.ini"), "connection = shop\n").unwrap();
    let reply = machine.call_in(
        &project.0,
        &["--allow-content", "--allow-queries"],
        "run_query",
        json!({"sql": QUERY}),
    );
    assert!(!is_error(&reply), "{reply}");
    assert!(text(&reply).contains("a shop row"), "{reply}");

    // A connection with no agent setting gets the defaults, so its queries
    // run and its cell values stay withheld (IFACE-040).
    fs::write(project.0.join(".gridpnt.ini"), "connection = open\n").unwrap();
    let reply = machine.call_in(&project.0, &["--allow-content"], "run_query", json!({"sql": QUERY}));
    assert!(!is_error(&reply), "{reply}");
    assert!(!text(&reply).contains("an open row"), "{reply}");
    // A connection the person closed stays closed as the default too.
    fs::write(project.0.join(".gridpnt.ini"), "connection = hidden\n").unwrap();
    let reply = machine.call_in(&project.0, &[], "run_query", json!({"sql": QUERY}));
    assert!(is_error(&reply), "{reply}");
    assert!(!text(&reply).contains("a hidden row"), "{reply}");
    // A name it does not hold is still refused.
    let missing = machine.call_in(
        &project.0,
        &[],
        "run_query",
        json!({"connection": "nosuch", "sql": QUERY}),
    );
    assert!(is_error(&missing), "{missing}");
}

#[test]
fn with_no_connection_open_the_server_starts_and_every_tool_answers_one_sentence() {
    let dir = Dir::new("none-db");
    database(&dir.0.join("only.db"), "a row");
    // The only connection is closed to agents.
    let machine = Machine::new(
        "none",
        &format!(
            "[only]\ntype = sqlite\npath = {}\ndeny = all\n",
            slash(&dir.0.join("only.db"))
        ),
    );
    let mut sentences = Vec::new();
    for (tool, arguments) in [
        ("status", json!({})),
        ("list_catalog", json!({"connection": "only"})),
        ("run_query", json!({"sql": QUERY})),
    ] {
        let reply = machine.call(&["--allow-queries"], tool, arguments);
        assert!(is_error(&reply), "{reply}");
        sentences.push(text(&reply).to_string());
    }
    assert!(sentences.iter().all(|s| s == &sentences[0]), "{sentences:?}");
    assert!(sentences[0].contains("gridpnt config set"), "{}", sentences[0]);
    assert!(!sentences[0].contains("only"), "{}", sentences[0]);
}

#[test]
fn unpinned_tools_take_a_connection_and_pinned_ones_do_not() {
    let machine = Machine::three("schema");
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}});
    let unpinned = machine
        .serve(&machine.home.0, &["mcp"], std::slice::from_ref(&list))
        .remove(0);
    let pinned = machine
        .serve(&machine.home.0, &["mcp", "shop", "--allow-queries"], &[list])
        .remove(0);
    let tools = |reply: &Json| reply.pointer("/result/tools").and_then(Json::as_array).unwrap().clone();
    assert_eq!(tools(&unpinned).len(), tools(&pinned).len());
    for tool in tools(&unpinned) {
        assert!(tool.pointer("/inputSchema/properties/connection").is_some(), "{tool}");
    }
    for tool in tools(&pinned) {
        assert!(tool.pointer("/inputSchema/properties/connection").is_none(), "{tool}");
    }
}

#[test]
fn install_with_no_connection_registers_once_for_the_person() {
    let run = |args: &[&str]| -> Json {
        let isolated = isolated::Isolated::new("mcp-unpinned-install");
        let out = isolated.gridpnt().args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let words = |value: &Json| -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w.as_str().unwrap().to_string())
            .collect()
    };
    let once = run(&["install", "mcp-claude-code", "--json"]);
    assert_eq!(
        words(&once["register"]["command"]),
        [
            "claude", "mcp", "add", "--scope", "user", "gridpnt", "--", "gridpnt", "mcp"
        ]
    );
    // Queries and spend are on by default (IFACE-040), so only content
    // needs a flag and an allowance.
    let powers = run(&["install", "mcp-claude-code", "--allow", "content,queries", "--json"]);
    assert_eq!(
        words(&powers["register"]["command"]),
        [
            "claude",
            "mcp",
            "add",
            "--scope",
            "user",
            "gridpnt",
            "--",
            "gridpnt",
            "mcp",
            "--allow-content"
        ]
    );
    assert_eq!(
        words(&powers["allowance"]["command"]),
        ["gridpnt", "config", "set", "NAME", "--allow", "content"]
    );
    let queries = run(&["install", "mcp-claude-code", "--allow", "queries", "--json"]);
    assert_eq!(
        words(&queries["register"]["command"]),
        words(&once["register"]["command"])
    );
    assert!(queries.get("allowance").is_none(), "{queries}");
    let project = run(&["install", "mcp-claude-code", "--scope", "project", "--json"]);
    assert_eq!(
        words(&project["register"]["command"]),
        [
            "claude", "mcp", "add", "--scope", "project", "gridpnt", "--", "gridpnt", "mcp"
        ]
    );
    // Naming a connection keeps the pinned form.
    let pinned = run(&["install", "mcp-claude-code", "shop", "--json"]);
    assert_eq!(
        words(&pinned["register"]["command"]),
        ["claude", "mcp", "add", "gridpnt-shop", "--", "gridpnt", "mcp", "shop"]
    );
}

// Powers on by default (IFACE-040, convention A20).

/// One connection, `plain`, in the person's own file, with `extra` lines.
fn plain(test: &str, extra: &str) -> Machine {
    let machine = Machine::new(test, "");
    let db = machine.own.0.join("plain.db");
    database(&db, "a plain row");
    fs::write(
        machine.own.0.join("connections.ini"),
        format!("[plain]\ntype = sqlite\npath = {}\n{extra}", slash(&db)),
    )
    .unwrap();
    machine
}

fn instructions(machine: &Machine, args: &[&str]) -> String {
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}});
    let reply = machine.serve(&machine.home.0, args, &[init]).remove(0);
    reply
        .pointer("/result/instructions")
        .and_then(Json::as_str)
        .unwrap()
        .to_string()
}

#[test]
fn queries_and_spend_are_on_with_no_flag_and_content_stays_withheld() {
    let machine = plain("defaults", "");
    for args in [
        vec!["mcp", "plain"],
        vec!["mcp", "plain", "--allow-queries", "--allow-spend"],
    ] {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":QUERY}}});
        let reply = machine.serve(&machine.home.0, &args, &[request]).remove(0);
        assert!(!is_error(&reply), "{args:?}: {reply}");
        assert!(!text(&reply).contains("a plain row"), "{reply}");
        assert!(text(&reply).contains("\"content\":false"), "{reply}");
    }
    let said = instructions(&machine, &["mcp", "plain"]);
    for power in ["content not granted", "queries granted", "spend granted"] {
        assert!(said.contains(power), "{said}");
    }
}

#[test]
fn the_person_denies_a_power_at_launch_or_in_the_connection() {
    let machine = plain("deny-flag", "");
    let request =
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":QUERY}}});
    let reply = machine
        .serve(
            &machine.home.0,
            &["mcp", "plain", "--deny-queries"],
            std::slice::from_ref(&request),
        )
        .remove(0);
    assert!(is_error(&reply), "{reply}");
    assert!(text(&reply).contains("--deny-queries"), "{reply}");
    let said = instructions(&machine, &["mcp", "plain", "--deny-spend"]);
    assert!(
        said.contains("spend not granted") && said.contains("queries granted"),
        "{said}"
    );

    let machine = plain("deny-setting", "deny = queries\n");
    let reply = machine
        .serve(&machine.home.0, &["mcp", "plain"], std::slice::from_ref(&request))
        .remove(0);
    assert!(is_error(&reply), "{reply}");
    assert!(text(&reply).contains("--deny"), "{reply}");
    // A `deny` entry makes the connection reachable unpinned too.
    let reply = machine.call(&[], "list_catalog", json!({"connection": "plain"}));
    assert!(!is_error(&reply), "{reply}");
    let reply = machine.call(&[], "run_query", json!({"connection": "plain", "sql": QUERY}));
    assert!(is_error(&reply), "{reply}");
}

#[test]
fn unpinned_content_is_withheld_where_the_connection_does_not_allow_it_and_says_how() {
    let machine = plain("withheld", "deny = none\n");
    let reply = machine.call(
        &["--allow-content"],
        "run_query",
        json!({"connection": "plain", "sql": QUERY}),
    );
    assert!(!is_error(&reply), "{reply}");
    assert!(!text(&reply).contains("a plain row"), "{reply}");
    let said = instructions(&machine, &["mcp", "--allow-content"]);
    assert!(said.contains("gridpnt config set NAME --allow content"), "{said}");
}

#[test]
fn config_set_writes_a_denial_and_content_cannot_be_denied() {
    let machine = plain("config-deny", "");
    let isolated = isolated::Isolated::new("mcp-unpinned-config");
    let config = |args: &[&str]| {
        let mut cmd = isolated.gridpnt();
        for key in ["APPDATA", "XDG_CONFIG_HOME", "HOME", "USERPROFILE"] {
            cmd.env(key, &machine.home.0);
        }
        cmd.env("GRIDPNT_HOME", machine.home.0.join("gridpnt"));
        cmd.args(args).output().unwrap()
    };
    let out = config(&["config", "set", "decoy", "--deny", "queries,spend"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let written: String = ["gridpnt", ".config/gridpnt", "gridpnt/gridpnt"]
        .iter()
        .filter_map(|folder| fs::read_to_string(machine.home.0.join(folder).join("connections.ini")).ok())
        .collect();
    assert!(written.contains("deny = queries spend"), "{written}");
    let out = config(&["config", "set", "decoy", "--deny", "content"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
}
