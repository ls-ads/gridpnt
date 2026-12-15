//! One install command, the same in every datapnt tool (IFACE-041,
//! convention A21): the bare command registers, `--print` only looks,
//! launch flags are spelled as `gridpnt mcp` spells them, an existing
//! registration is reported, refused or replaced, and the output has one
//! plain and one JSON shape. gridpnt runs isolated: a stand-in `claude` is
//! the only program on PATH and every home folder is the test's own, so
//! nothing is ever registered on this machine.

#[path = "common/isolated.rs"]
mod isolated;

use std::fs;
use std::path::PathBuf;
use std::process::Output;

use isolated::Isolated;
use serde_json::{Value as Json, json};

const LINE: &str = "claude mcp add --scope user gridpnt -- gridpnt mcp";
const ALLOWANCE: &str = "gridpnt config set NAME --allow content";

fn project(dir: &Isolated) -> PathBuf {
    let folder = dir.root().join("project");
    fs::create_dir_all(&folder).unwrap();
    folder
}

fn gridpnt(dir: &Isolated, args: &[&str]) -> Output {
    dir.gridpnt().args(args).current_dir(project(dir)).output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn json_of(out: &Output) -> Json {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}{}", stdout(out), stderr(out)))
}

/// The lines a person pastes: every line not starting with `#`.
fn pasted(out: &Output) -> Vec<String> {
    stdout(out)
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// A registration as Claude Code keeps it.
fn entry(args: &[&str]) -> Json {
    json!({"type": "stdio", "command": "gridpnt", "args": args, "env": {}})
}

/// Claude Code's own file in the test's home, with `gridpnt` registered for
/// the person, or for one project folder (its local scope).
fn claude_json(dir: &Isolated, user: Option<Json>, local: Option<Json>) {
    let mut file = json!({"numStartups": 3});
    if let Some(user) = user {
        file["mcpServers"] = json!({"gridpnt": user, "other": entry(&["x"])});
    }
    if let Some(local) = local {
        let key = project(dir).to_string_lossy().replace('\\', "/");
        file["projects"] = json!({ key: {"mcpServers": {"gridpnt": local}} });
    }
    fs::write(dir.home.join(".claude.json"), file.to_string()).unwrap();
}

#[test]
fn the_bare_command_registers_and_says_what_and_where() {
    let dir = Isolated::new("a21-bare");
    dir.stand_in("claude", "");
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--allow-content", "--deny-spend"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        dir.calls("claude"),
        "mcp add --scope user gridpnt -- gridpnt mcp --allow-content --deny-spend\n"
    );
    // The line it ran and the person's allowance stand alone; the rest is `#`.
    assert_eq!(
        pasted(&out),
        [format!("{LINE} --allow-content --deny-spend"), ALLOWANCE.to_string()],
        "{}",
        stdout(&out)
    );
    assert!(stdout(&out).contains("user scope"), "{}", stdout(&out));
    // The allowance is the person's, never run or written.
    assert!(
        !dir.home
            .join("own-config")
            .join("gridpnt")
            .join("connections.ini")
            .exists()
    );

    // `--run` is gone: refused like any unknown flag, and nothing runs.
    let dir = Isolated::new("a21-run-gone");
    dir.stand_in("claude", "");
    for target in ["mcp-claude-code", "mcp-opencode"] {
        let out = gridpnt(&dir, &["install", target, "--run"]);
        assert_eq!(out.status.code(), Some(2), "{target}: {}", stdout(&out));
        assert!(
            stderr(&out).starts_with("gridpnt: usage: gridpnt install"),
            "{}",
            stderr(&out)
        );
    }
    assert_eq!(dir.calls("claude"), "");
    assert!(!dir.home.join(".config").join("opencode").join("opencode.json").exists());

    let dir = Isolated::new("a21-project");
    dir.stand_in("claude", "");
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--scope", "project"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(dir.calls("claude"), "mcp add --scope project gridpnt -- gridpnt mcp\n");
    assert!(stdout(&out).contains("project scope"), "{}", stdout(&out));
}

#[test]
fn print_shows_the_common_shapes_and_changes_nothing() {
    let dir = Isolated::new("a21-print");
    dir.stand_in("claude", "");
    let args = [
        "install",
        "mcp-claude-code",
        "--print",
        "--allow-content",
        "--deny-spend",
        "--deny-queries",
        "--budget",
        "10GB",
    ];
    let line = format!("{LINE} --allow-content --deny-queries --deny-spend --budget 10GB");
    let out = gridpnt(&dir, &args);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(pasted(&out), [line.clone(), ALLOWANCE.to_string()], "{}", stdout(&out));

    let shape = json_of(&gridpnt(&dir, &[&args[..], &["--json"]].concat()));
    assert_eq!(shape["target"], "mcp-claude-code");
    assert_eq!(shape["scope"], "user");
    assert_eq!(shape["line"], line.as_str());
    assert_eq!(shape["command"].as_array().unwrap().len(), line.split(' ').count());
    assert_eq!(shape["command"][0], "claude");
    assert_eq!(shape["allowance"], ALLOWANCE);
    assert_eq!(shape["status"], "printed");
    assert_eq!(shape["existing"], Json::Null);
    assert_eq!(dir.calls("claude"), "", "printing ran claude");

    // Without content there is no allowance line.
    let plain = json_of(&gridpnt(&dir, &["install", "mcp-claude-code", "--print", "--json"]));
    assert_eq!(plain["allowance"], Json::Null);
    assert_eq!(plain["line"], LINE);

    // The shipped `--allow LIST` still works, and gives the same line.
    let old = json_of(&gridpnt(
        &dir,
        &["install", "mcp-claude-code", "--print", "--allow", "content", "--json"],
    ));
    assert_eq!(old["line"], format!("{LINE} --allow-content").as_str());

    // A size gridpnt mcp would refuse is refused here too.
    let bad = gridpnt(&dir, &["install", "mcp-claude-code", "--print", "--budget", "lots"]);
    assert_eq!(bad.status.code(), Some(2), "{}", stderr(&bad));
}

#[test]
fn a_connection_registers_for_this_folder_unless_scope_says_user() {
    let dir = Isolated::new("a21-pinned");
    dir.stand_in("claude", "");
    let shape = json_of(&gridpnt(
        &dir,
        &["install", "mcp-claude-code", "shop", "--print", "--json"],
    ));
    assert_eq!(shape["scope"], "project");
    assert_eq!(
        shape["line"],
        "claude mcp add --scope project gridpnt-shop -- gridpnt mcp shop"
    );

    let out = gridpnt(&dir, &["install", "mcp-claude-code", "shop", "--scope", "user"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        dir.calls("claude"),
        "mcp add --scope user gridpnt-shop -- gridpnt mcp shop\n"
    );
    let said = stdout(&out);
    assert!(said.contains("every session") && said.contains("shop"), "{said}");
}

#[test]
fn an_identical_registration_is_reported_and_left_alone() {
    let dir = Isolated::new("a21-same");
    dir.stand_in("claude", "");
    claude_json(&dir, Some(entry(&["mcp", "--deny-spend"])), None);
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--deny-spend", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let shape = json_of(&out);
    assert_eq!(shape["status"], "unchanged");
    assert!(
        shape["said"].as_str().unwrap().contains("already registered"),
        "{shape}"
    );
    assert_eq!(dir.calls("claude"), "");

    // The per-project form reads the folder's .mcp.json.
    let dir = Isolated::new("a21-same-project");
    dir.stand_in("claude", "");
    fs::write(
        project(&dir).join(".mcp.json"),
        json!({"mcpServers": {"gridpnt": entry(&["mcp"])}}).to_string(),
    )
    .unwrap();
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--scope", "project"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("already registered"), "{}", stdout(&out));
    assert_eq!(dir.calls("claude"), "");
}

#[test]
fn a_different_registration_is_refused_unless_replace_and_noted_by_print() {
    let dir = Isolated::new("a21-different");
    dir.stand_in("claude", "");
    claude_json(&dir, Some(entry(&["mcp", "--allow-content"])), None);
    let out = gridpnt(&dir, &["install", "mcp-claude-code"]);
    assert!(!out.status.success());
    let said = format!("{}{}", stdout(&out), stderr(&out));
    assert!(said.contains("gridpnt mcp --allow-content"), "both are shown: {said}");
    assert!(said.contains(LINE), "both are shown: {said}");
    assert!(said.contains("--replace"), "{said}");
    let shape = json_of(&gridpnt(&dir, &["install", "mcp-claude-code", "--json"]));
    assert_eq!(shape["status"], "refused");
    assert_eq!(shape["existing"], "gridpnt mcp --allow-content");
    assert_eq!(dir.calls("claude"), "", "nothing changed");

    // --print notes it and still exits 0.
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--print", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let shape = json_of(&out);
    assert_eq!(shape["status"], "printed");
    assert_eq!(shape["existing"], "gridpnt mcp --allow-content");
    assert_eq!(dir.calls("claude"), "");

    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--replace", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_of(&out)["status"], "replaced");
    assert_eq!(
        dir.calls("claude"),
        "mcp remove --scope user gridpnt\nmcp add --scope user gridpnt -- gridpnt mcp\n",
        "removed and added at that scope only"
    );
}

#[test]
fn a_registration_that_takes_precedence_here_is_named_and_left_alone() {
    let dir = Isolated::new("a21-precedence");
    dir.stand_in("claude", "");
    let mcp_json = json!({"mcpServers": {"gridpnt": entry(&["mcp", "shop"])}}).to_string();
    fs::write(project(&dir).join(".mcp.json"), &mcp_json).unwrap();
    claude_json(&dir, None, Some(entry(&["mcp", "work"])));
    let before = fs::read_to_string(dir.home.join(".claude.json")).unwrap();
    let out = gridpnt(&dir, &["install", "mcp-claude-code"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(dir.calls("claude"), "mcp add --scope user gridpnt -- gridpnt mcp\n");
    let said = stdout(&out);
    assert!(said.contains(".mcp.json"), "the project entry is named: {said}");
    assert!(said.contains("local"), "the local entry is named: {said}");
    assert_eq!(fs::read_to_string(project(&dir).join(".mcp.json")).unwrap(), mcp_json);
    assert_eq!(fs::read_to_string(dir.home.join(".claude.json")).unwrap(), before);
}

#[test]
fn without_claude_it_says_so_prints_the_line_and_fails() {
    let dir = Isolated::new("a21-no-claude");
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--deny-queries"]);
    assert!(!out.status.success());
    assert_eq!(pasted(&out), [format!("{LINE} --deny-queries")], "{}", stdout(&out));
    assert!(stdout(&out).contains("claude"), "{}", stdout(&out));
}

#[test]
fn opencode_takes_the_same_form() {
    let dir = Isolated::new("a21-opencode");
    let file = dir.home.join(".config").join("opencode").join("opencode.json");
    let run = |args: &[&str]| gridpnt(&dir, &[&["install", "mcp-opencode"], args].concat());
    let printed = json_of(&run(&["--deny-spend", "--print", "--json"]));
    assert_eq!(printed["status"], "printed");
    assert!(!file.exists(), "printing wrote opencode.json");

    let out = run(&["--deny-spend"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let config: Json = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        config["mcp"]["gridpnt"]["command"],
        json!(["gridpnt", "mcp", "--deny-spend"])
    );

    let same = json_of(&run(&["--deny-spend", "--json"]));
    assert_eq!(same["status"], "unchanged");

    let different = run(&[]);
    assert!(!different.status.success());
    let config: Json = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        config["mcp"]["gridpnt"]["command"],
        json!(["gridpnt", "mcp", "--deny-spend"])
    );

    let replaced = json_of(&run(&["--replace", "--json"]));
    assert_eq!(replaced["status"], "replaced");
    let config: Json = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(config["mcp"]["gridpnt"]["command"], json!(["gridpnt", "mcp"]));
}

#[test]
fn the_help_shows_print_and_the_mcp_spellings_and_not_run_or_the_old_list() {
    let dir = Isolated::new("a21-help");
    let help = stdout(&gridpnt(&dir, &["install", "--help"]));
    for flag in [
        "--allow-content",
        "--deny-queries",
        "--deny-spend",
        "--budget",
        "--replace",
        "--scope",
        "--print",
        "--json",
    ] {
        assert!(help.contains(flag), "{flag}: {help}");
    }
    assert!(!help.contains("--allow LIST") && !help.contains("--run"), "{help}");
}
