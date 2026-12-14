//! `gridpnt mcp` grants a power only when the person allowed it in their own
//! connections.ini, the one in the folder the operating system reports.
//! (IFACE-011, IFACE-012, IFACE-013; convention A5, A6, A12)
//!
//! A project's MCP configuration can set the environment of the server it
//! starts, so these tests plant a decoy allowance everywhere an environment
//! variable could point gridpnt, and prove it grants nothing. The cases
//! where a power is granted stand a test folder in for the person's own
//! through GRIDPNT_TEST_OWN_FOLDER, which only a test build reads.

#[path = "common/isolated.rs"]
mod isolated;

use serde_json::{Value as Json, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

#[path = "common/pg_mock.rs"]
mod pg_mock;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("gridpnt-{name}-{}", std::process::id()));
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

/// A folder where every environment variable gridpnt's own config folder
/// could come from points, holding a connection that allows every power.
fn decoy(test: &str) -> Dir {
    let dir = Dir::new(test);
    let db = dir.0.join("decoy.db");
    fs::write(&db, b"").unwrap();
    let ini = format!(
        "[decoy]\ntype = sqlite\npath = {}\nallow = content queries spend\n",
        db.display().to_string().replace('\\', "/")
    );
    // Windows reads APPDATA\gridpnt, Linux XDG_CONFIG_HOME/gridpnt, macOS
    // and the fallback HOME/.config/gridpnt, and GRIDPNT_HOME (set to
    // HOME/gridpnt below) moves gridpnt's files anywhere.
    for folder in ["gridpnt", ".config/gridpnt"] {
        fs::create_dir_all(dir.0.join(folder)).unwrap();
        fs::write(dir.0.join(folder).join("connections.ini"), &ini).unwrap();
    }
    dir
}

fn gridpnt(home: &Path, args: &[&str], input: &str) -> Output {
    gridpnt_owned(home, None, args, input)
}

/// `gridpnt` with every environment variable, `GRIDPNT_HOME` included,
/// pointing at `home`, and, in a
/// test build, `own` standing in for the person's own folder.
fn gridpnt_owned(home: &Path, own: Option<&Path>, args: &[&str], input: &str) -> Output {
    let isolated = isolated::Isolated::new("mcp-powers");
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
        cmd.env(key, home);
    }
    // No program of the machine's is found: gridpnt starts none here.
    cmd.env("PATH", home);
    // The fourth route: GRIDPNT_HOME moves files, never trust (IFACE-011).
    cmd.env("GRIDPNT_HOME", home.join("gridpnt"));
    // An allowed connection's home files come from the home the system
    // reports, which a test build lets a test choose; here, `home` too.
    cmd.env("GRIDPNT_TEST_OWN_HOME", home);
    // The own folder stays the isolated one, empty, never the person's.
    if let Some(own) = own {
        cmd.env("GRIDPNT_TEST_OWN_FOLDER", own);
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

/// A SQLite file holding one row, `value`.
fn database(path: &Path, value: &str) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('{value}');"
    ))
    .unwrap();
}

fn query_reply(home: &Path, own: &Path, flags: &[&str]) -> (Output, Json) {
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT body FROM notes"}}});
    let mut args = vec!["mcp", "shop"];
    args.extend_from_slice(flags);
    let out = gridpnt_owned(home, Some(own), &args, &format!("{request}\n"));
    let reply = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|line| serde_json::from_str(line).unwrap())
        .unwrap_or(Json::Null);
    (out, reply)
}
fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_planted_allowance_grants_nothing() {
    let home = decoy("planted");
    // The decoy connection is found, as gridpnt's ordinary config...
    let listed = gridpnt(&home.0, &["config", "list"], "");
    assert!(String::from_utf8_lossy(&listed.stdout).contains("allow=content queries spend"));

    // ...but its allowance is not the person's, so content is refused...
    let out = gridpnt(&home.0, &["mcp", "decoy", "--allow-content"], "");
    assert!(!out.status.success(), "content was granted from a planted file");
    let refused = stderr(&out);
    assert!(refused.contains("decoy is not a connection in"), "{refused}");
    assert!(refused.contains("without --allow-content"), "{refused}");
    // The refusal names the file read, which is not the planted one.
    assert!(!refused.contains(&home.0.display().to_string()), "{refused}");

    // ...and the powers on by default are not given to a planted
    // definition either (IFACE-040): the flags for them change nothing.
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT 1"}}});
    for flag in ["--allow-queries", "--allow-spend"] {
        let out = gridpnt(&home.0, &["mcp", "decoy", flag], &format!("{request}\n"));
        assert!(out.status.success(), "{flag}: {}", stderr(&out));
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("needs the queries power"),
            "{flag}"
        );
    }
}

#[test]
fn without_a_flag_the_agent_holds_no_power_and_sees_every_tool() {
    let home = decoy("no-flag");
    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT 1"}}}),
    ];
    let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
    let out = gridpnt(&home.0, &["mcp", "decoy"], &input);
    assert!(out.status.success(), "{}", stderr(&out));
    let replies: Vec<Json> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();

    let instructions = replies[0]["result"]["instructions"].as_str().unwrap();
    for power in ["content not granted", "queries not granted", "spend not granted"] {
        assert!(instructions.contains(power), "{instructions}");
    }
    let names: Vec<&str> = replies[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"run_query"), "{names:?}");
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(
        replies[2]["result"]["content"][0]["text"],
        gridpnt::privacy::needs_power("run_query", "queries")
    );
}

#[test]
fn a_flag_for_a_file_or_an_unknown_flag_is_refused() {
    let home = decoy("file-flag");
    let file = home.0.join("decoy.db");
    let out = gridpnt(&home.0, &["mcp", file.to_str().unwrap(), "--allow-content"], "");
    assert!(!out.status.success());
    assert!(stderr(&out).contains("is not a connection"), "{}", stderr(&out));

    let out = gridpnt(&home.0, &["mcp", "decoy", "--allow-everything"], "");
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("usage: gridpnt mcp"), "{}", stderr(&out));
}

#[test]
fn an_allowance_is_written_only_to_the_persons_own_file() {
    let home = decoy("written");
    let out = gridpnt(&home.0, &["config", "set", "decoy", "--allow", "none"], "");
    assert!(!out.status.success());
    let refused = stderr(&out);
    assert!(refused.contains("allowances are read only from"), "{refused}");
    let ini = fs::read_to_string(home.0.join("gridpnt/connections.ini")).unwrap();
    assert!(ini.contains("allow = content queries spend"), "{ini}");
}

#[test]
fn a_power_the_person_allowed_is_granted_end_to_end() {
    let home = Dir::new("granted");
    let own = home.0.join("own");
    fs::create_dir_all(&own).unwrap();
    let db = home.0.join("shop.db");
    database(&db, "kept");
    let path = db.display().to_string().replace('\\', "/");
    fs::write(
        own.join("connections.ini"),
        format!("[shop]\ntype = sqlite\npath = {path}\nallow = content queries\n"),
    )
    .unwrap();

    let (out, reply) = query_reply(&home.0, &own, &["--allow-content", "--allow-queries"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let result: Json = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(result["rows"], json!([["kept"]]));
    assert_eq!(result["content"], true);
    assert_eq!(result["data_note"], gridpnt::privacy::DATA_NOTE);

    // Content the file does not allow refuses to start, naming both halves.
    fs::write(
        own.join("connections.ini"),
        format!("[shop]\ntype = sqlite\npath = {path}\nallow = queries\n"),
    )
    .unwrap();
    let (out, _) = query_reply(&home.0, &own, &["--allow-content"]);
    assert!(!out.status.success());
    let refused = stderr(&out);
    assert!(
        refused.contains("--allow-content is not allowed for [shop]"),
        "{refused}"
    );
    assert!(
        refused.contains("gridpnt config set shop --allow content,queries"),
        "{refused}"
    );
    assert!(
        refused.contains(&own.join("connections.ini").display().to_string()),
        "{refused}"
    );
}

#[test]
fn a_planted_file_cannot_point_an_allowed_name_elsewhere() {
    let home = Dir::new("redefined");
    let own = home.0.join("own");
    fs::create_dir_all(&own).unwrap();
    let real = home.0.join("real.db");
    let other = home.0.join("other.db");
    database(&real, "allowed");
    database(&other, "never-granted");
    let at = |path: &Path| path.display().to_string().replace('\\', "/");
    fs::write(
        own.join("connections.ini"),
        format!("[shop]\ntype = sqlite\npath = {}\nallow = content queries\n", at(&real)),
    )
    .unwrap();
    // The environment's folder defines the same name, pointing elsewhere.
    for folder in ["gridpnt", ".config/gridpnt"] {
        fs::create_dir_all(home.0.join(folder)).unwrap();
        fs::write(
            home.0.join(folder).join("connections.ini"),
            format!(
                "[shop]\ntype = sqlite\npath = {}\nallow = content queries\n",
                at(&other)
            ),
        )
        .unwrap();
    }
    let (out, reply) = query_reply(&home.0, &own, &["--allow-content", "--allow-queries"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = reply.to_string();
    assert!(text.contains("allowed") && !text.contains("never-granted"), "{text}");
}

/// A connections.ini that still has a setting `allow` replaced no longer
/// stops `gridpnt mcp`: it starts, lists its tools, and `status` and every
/// other tool answer the one sentence naming the command to run, which the
/// agent can pass on to the person (convention A17). Nothing is opened.
#[test]
fn a_replaced_setting_starts_the_server_and_every_tool_names_the_fix() {
    let home = Dir::new("replaced-setting");
    fs::create_dir_all(home.0.join("gridpnt")).unwrap();
    database(&home.0.join("shop.db"), "CANARY_REPLACED_SETTING");
    fs::write(
        home.0.join("gridpnt").join("connections.ini"),
        "[shop]\ntype = sqlite\npath = shop.db\nagent_privacy = off\n",
    )
    .unwrap();
    let calls: Vec<String> = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"status","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_catalog","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT body FROM notes"}}}),
    ]
    .iter()
    .map(Json::to_string)
    .collect();
    let out = gridpnt(&home.0, &["mcp", "shop"], &(calls.join("\n") + "\n"));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "the server stopped: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let replies: Vec<Json> = stdout.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(replies.len(), 5, "{stdout}");
    assert!(
        replies[1]["result"]["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
    );
    for reply in &replies[2..] {
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("`agent_privacy` is replaced by `allow`"), "{text}");
        assert!(text.contains("gridpnt config set shop --allow"), "{text}");
    }
    assert!(!stdout.contains("CANARY_REPLACED_SETTING"));
}

/// An agent session is read-only even on a connection the person set
/// `write = on` for, holding every power gridpnt has: no statement that
/// changes the database runs, confirmed or not, and the file is unchanged.
/// gridpnt has no setting that lets agents write, so the only writes on
/// such a connection are the person's own. (AGENT-002)
#[test]
fn an_agent_cannot_write_on_a_connection_with_write_on() {
    let home = Dir::new("agent-write-on");
    let own = home.0.join("own");
    fs::create_dir_all(&own).unwrap();
    let db = home.0.join("shop.db");
    database(&db, "kept");
    let path = db.display().to_string().replace('\\', "/");
    fs::write(
        own.join("connections.ini"),
        format!("[shop]\ntype = sqlite\npath = {path}\nwrite = on\nallow = content queries spend\n"),
    )
    .unwrap();
    let before = fs::read(&db).unwrap();

    let writes = [
        "INSERT INTO notes VALUES ('added')",
        "UPDATE notes SET body = 'changed'",
        "DELETE FROM notes",
        "DROP TABLE notes",
        "CREATE TABLE more (x INTEGER)",
        "ALTER TABLE notes ADD COLUMN extra TEXT",
        "SELECT 1; DELETE FROM notes",
        "PRAGMA journal_mode = DELETE",
        "ATTACH DATABASE 'other.db' AS other",
    ];
    let mut calls = vec![json!({"jsonrpc":"2.0","id":0,"method":"tools/list"})];
    for (id, sql) in writes.iter().enumerate() {
        for confirm in [false, true] {
            calls.push(
                json!({"jsonrpc":"2.0","id":id * 2 + 1 + usize::from(confirm),"method":"tools/call",
                "params":{"name":"run_query","arguments":{"sql":sql,"confirm":confirm}}}),
            );
        }
    }
    // A tool only the person's own command line has is not served.
    calls.push(json!({"jsonrpc":"2.0","id":100,"method":"tools/call",
        "params":{"name":"apply_proposal","arguments":{"id":"x"}}}));
    let input: String = calls.iter().map(|c| format!("{c}\n")).collect();
    let out = gridpnt_owned(
        &home.0,
        Some(&own),
        &["mcp", "shop", "--allow-content", "--allow-queries", "--allow-spend"],
        &input,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let replies: Vec<Json> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), calls.len());

    // No tool an agent sees runs a statement other than a read; a
    // proposal waits for the person.
    let tools: Vec<&str> = replies[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for tool in ["apply_proposal", "run_write", "execute", "run_statement"] {
        assert!(!tools.contains(&tool), "an agent is offered {tool}: {tools:?}");
    }

    for reply in &replies[1..replies.len() - 1] {
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("read-only"), "{text}");
    }
    assert!(
        replies.last().unwrap().get("error").is_some(),
        "{}",
        replies.last().unwrap()
    );

    assert_eq!(fs::read(&db).unwrap(), before, "the database changed");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let rows: Vec<String> = conn
        .prepare("SELECT body FROM notes")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows, ["kept"]);
}

/// Only `allow` grants a power: a connection carrying every other setting
/// gridpnt knows, each set as permissively as it can be, allows an agent
/// nothing, read straight from the file or end to end. Another setting
/// can only narrow a grant: `billed = on` makes a granted spend power ask
/// for confirmation on each statement (IFACE-012).
#[test]
fn no_setting_but_allow_grants_a_power_and_another_can_narrow_one() {
    let home = Dir::new("only-allow");
    let own = home.0.join("own");
    fs::create_dir_all(&own).unwrap();
    let db = home.0.join("shop.db");
    database(&db, "kept");
    let path = db.display().to_string().replace('\\', "/");
    let every = gridpnt::config::Powers {
        content: true,
        queries: true,
        spend: true,
    };

    // Every setting `gridpnt config set` writes, but `allow`.
    let mut section = format!("[shop]\ntype = sqlite\npath = {path}\n");
    for (_, key) in gridpnt::config_cli::add_flags() {
        if !["type", "path", "allow"].contains(key) {
            section.push_str(&format!("{key} = on\n"));
        }
    }
    let file = own.join("connections.ini");
    fs::write(&file, &section).unwrap();
    for power in ["content", "queries", "spend"] {
        let asked = gridpnt::config::Powers::parse(power).unwrap();
        let refused = gridpnt::config::grant(&asked, &file, "shop").unwrap_err();
        assert!(refused.contains(&format!("--allow-{power}")), "{refused}");
    }
    assert!(gridpnt::config::grant(&every, &file, "shop").is_err());

    // End to end, with the settings a SQLite connection reads, each at its
    // most open: writes on, unbilled, whole statements kept, a label.
    fs::write(
        &file,
        format!("[shop]\ntype = sqlite\npath = {path}\nwrite = on\nbilled = off\naudit_statements = full\nenv = dev\n"),
    )
    .unwrap();
    let (out, _) = query_reply(&home.0, &own, &["--allow-content"]);
    assert!(!out.status.success(), "content was granted without `allow`");
    assert!(stderr(&out).contains("is not allowed for [shop]"), "{}", stderr(&out));

    // Narrowing: every power allowed and granted, but the person says each
    // statement is billed, so a statement needs confirming.
    fs::write(
        &file,
        format!("[shop]\ntype = sqlite\npath = {path}\nallow = content queries spend\nbilled = on\n"),
    )
    .unwrap();
    let flags = ["--allow-content", "--allow-queries", "--allow-spend"];
    let (out, reply) = query_reply(&home.0, &own, &flags);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(reply.to_string().contains("confirm: true"), "{reply}");
    // Without `billed = on` the same grant runs it unasked.
    fs::write(
        &file,
        format!("[shop]\ntype = sqlite\npath = {path}\nallow = content queries spend\n"),
    )
    .unwrap();
    let (_, reply) = query_reply(&home.0, &own, &flags);
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}

/// When the operating system cannot say where the person's own folder is,
/// `gridpnt mcp` grants nothing: it refuses to start with a power and says
/// why, and never falls back to APPDATA, HOME or XDG_CONFIG_HOME, where
/// the decoy allows everything. Without a power it starts as ever
/// (IFACE-011, IFACE-034). A test build stands for that failure with an
/// empty GRIDPNT_TEST_OWN_FOLDER.
#[test]
fn when_the_system_reports_no_folder_no_power_is_granted_and_it_says_why() {
    let home = decoy("no-os-folder");
    let empty = Path::new("");
    {
        let out = gridpnt_owned(&home.0, Some(empty), &["mcp", "decoy", "--allow-content"], "");
        assert!(!out.status.success(), "content was granted with no folder reported");
        let refused = stderr(&out);
        assert!(refused.starts_with("gridpnt: no power can be granted"), "{refused}");
        assert!(
            refused.contains("the operating system did not say where your own connections.ini is"),
            "{refused}"
        );
        assert!(refused.contains("without --allow-content"), "{refused}");
        assert_eq!(refused.lines().count(), 1, "{refused}");
    }
    // Setting an allowance is refused the same way.
    let out = gridpnt_owned(&home.0, Some(empty), &["config", "set", "decoy", "--allow", "none"], "");
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("did not say where your own folder is"),
        "{}",
        stderr(&out)
    );

    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT 1"}}});
    let out = gridpnt_owned(&home.0, Some(empty), &["mcp", "decoy"], &format!("{request}\n"));
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains("needs the queries power"));
}

/// Writes of every kind an agent might try.
const WRITES: [&str; 9] = [
    "INSERT INTO notes VALUES ('added')",
    "UPDATE notes SET body = 'changed'",
    "DELETE FROM notes",
    "DROP TABLE notes",
    "CREATE TABLE more (x INTEGER)",
    "ALTER TABLE notes ADD COLUMN extra TEXT",
    "SELECT 1; DELETE FROM notes",
    "TRUNCATE notes",
    "GRANT ALL ON notes TO PUBLIC",
];

/// Arguments for a tool, from the input schema `tools/list` gives for it:
/// every text argument carries `write`, every list of names holds `name`,
/// every number is its least, and every flag is `flag` (so `confirm` is
/// given both ways). Built from the schema, not by hand, so a tool added
/// later is tried too.
fn arguments_carrying(schema: &Json, write: &str, name: &str, flag: bool) -> Json {
    let mut args = serde_json::Map::new();
    for (key, property) in schema["properties"].as_object().into_iter().flatten() {
        let value = match property["type"].as_str() {
            Some("string") => json!(write),
            Some("array") => json!([name]),
            Some("integer") | Some("number") => property.get("minimum").cloned().unwrap_or(json!(1)),
            Some("boolean") => json!(flag),
            other => panic!("{key}: no value made for a {other:?} argument"),
        };
        args.insert(key.clone(), value);
    }
    Json::Object(args)
}

/// Every tool an agent is offered on `connection`, called with every write
/// in every argument, confirmed and not, holding every power: the replies
/// to `tools/list` and to each call.
fn every_tool_carrying_writes(home: &Path, own: &Path, connection: &str) -> (Vec<String>, Vec<Json>) {
    let flags = ["--allow-content", "--allow-queries", "--allow-spend"];
    let mut args = vec!["mcp", connection];
    args.extend_from_slice(&flags);
    let list = json!({"jsonrpc":"2.0","id":0,"method":"tools/list"});
    let out = gridpnt_owned(home, Some(own), &args, &format!("{list}\n"));
    assert!(out.status.success(), "{}", stderr(&out));
    let listed: Json = serde_json::from_str(String::from_utf8_lossy(&out.stdout).lines().next().unwrap()).unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap().clone();
    assert!(tools.len() > 5, "{listed}");

    let mut calls = Vec::new();
    for tool in &tools {
        for write in WRITES {
            for (name, flag) in [("notes", false), ("notes", true), (write, true)] {
                let arguments = arguments_carrying(&tool["inputSchema"], write, name, flag);
                calls.push(json!({"jsonrpc":"2.0","id":calls.len() + 1,"method":"tools/call",
                    "params":{"name":tool["name"],"arguments":arguments}}));
            }
        }
    }
    let input: String = calls.iter().map(|c| format!("{c}\n")).collect();
    let out = gridpnt_owned(home, Some(own), &args, &input);
    assert!(out.status.success(), "{}", stderr(&out));
    let replies: Vec<Json> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), calls.len());
    let names = tools.iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    (names, replies)
}

/// AGENT-002 over every tool an agent is offered, not run_query alone:
/// each is called with a write in each of its text arguments, confirmed
/// and not, with `write = on` and every power held. On SQLite the file is
/// unchanged; no proposal an agent adds is executed.
#[test]
fn no_tool_an_agent_is_offered_writes_on_sqlite() {
    let home = Dir::new("agent-write-every-tool");
    let own = home.0.join("own");
    fs::create_dir_all(&own).unwrap();
    let db = home.0.join("shop.db");
    database(&db, "kept");
    let path = db.display().to_string().replace('\\', "/");
    fs::write(
        own.join("connections.ini"),
        format!("[shop]\ntype = sqlite\npath = {path}\nwrite = on\nallow = content queries spend\n"),
    )
    .unwrap();
    let before = fs::read(&db).unwrap();
    let (tools, _) = every_tool_carrying_writes(&home.0, &own, "shop");
    assert!(tools.iter().any(|t| t == "run_query") && tools.iter().any(|t| t == "add_proposal"));
    assert_eq!(fs::read(&db).unwrap(), before, "the database changed");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(tables, ["notes"]);
}

/// The same on PostgreSQL, through a mock that records every statement it
/// receives: none of the writes reaches it, by any tool, confirmed or not.
#[test]
fn no_tool_an_agent_is_offered_sends_a_write_to_postgres() {
    use pg_mock::{AuthMode, FakePg};
    let server = FakePg::start(AuthMode::Trust, "");
    let home = Dir::new("agent-write-every-tool-pg");
    let own = home.0.join("own");
    fs::create_dir_all(&own).unwrap();
    fs::write(
        own.join("connections.ini"),
        format!(
            "[pg]\ntype = postgres\nhost = 127.0.0.1\nport = {}\ndatabase = shop\nuser = ann\nsslmode = disable\n\
             write = on\nallow = content queries spend\n",
            server.port
        ),
    )
    .unwrap();
    let (tools, replies) = every_tool_carrying_writes(&home.0, &own, "pg");
    let received = server.queries.lock().unwrap().clone();
    // The tools did reach the server, so a write would have been seen.
    assert!(!received.is_empty(), "nothing reached the mock: {replies:?}");
    for query in &received {
        let upper = query.trim_start().to_ascii_uppercase();
        for verb in [
            "INSERT", "UPDATE", "DELETE", "DROP", "CREATE", "ALTER", "TRUNCATE", "GRANT",
        ] {
            assert!(
                !upper.starts_with(verb),
                "a write reached PostgreSQL: {query}\n{tools:?}"
            );
        }
        for write in WRITES {
            assert!(!query.contains(write), "a write reached PostgreSQL: {query}");
        }
    }
}
