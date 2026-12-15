//! One install command, the same in every datapnt tool (IFACE-041,
//! convention A21): launch flags spelled as `gridpnt mcp` spells them,
//! `--run` doing exactly the printed line, and an existing registration
//! reported, refused or replaced. gridpnt runs isolated: a stand-in
//! `claude` is the only program on PATH and every home folder is the
//! test's own, so nothing is ever registered on this machine.

#[path = "common/isolated.rs"]
mod isolated;

use std::fs;
use std::path::PathBuf;
use std::process::Output;

use isolated::Isolated;
use serde_json::{Value as Json, json};

const LINE: &str = "claude mcp add --scope user gridpnt -- gridpnt mcp";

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

fn words(value: &Json) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_string())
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
fn launch_flags_are_spelled_as_gridpnt_mcp_spells_them_and_printing_changes_nothing() {
    let dir = Isolated::new("a21-flags");
    dir.stand_in("claude", "");
    let out = gridpnt(
        &dir,
        &[
            "install",
            "mcp-claude-code",
            "--allow-content",
            "--deny-spend",
            "--deny-queries",
            "--budget",
            "10GB",
            "--json",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let printed: Json = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        words(&printed["register"]["command"]).join(" "),
        format!("{LINE} --allow-content --deny-queries --deny-spend --budget 10GB")
    );
    assert_eq!(
        words(&printed["allowance"]["command"]).join(" "),
        "gridpnt config set NAME --allow content"
    );

    // The shipped `--allow LIST` still works, and gives the same line.
    let old: Json =
        serde_json::from_slice(&gridpnt(&dir, &["install", "mcp-claude-code", "--allow", "content", "--json"]).stdout)
            .unwrap();
    assert_eq!(
        words(&old["register"]["command"]).join(" "),
        format!("{LINE} --allow-content")
    );

    // As text: the line, then the person's allowance line, and nothing run.
    let text = stdout(&gridpnt(&dir, &["install", "mcp-claude-code", "--allow-content"]));
    let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(
        lines,
        [
            format!("{LINE} --allow-content").as_str(),
            "gridpnt config set NAME --allow content"
        ],
        "{text}"
    );
    assert_eq!(dir.calls("claude"), "", "printing ran claude");

    // A size gridpnt mcp would refuse is refused here too.
    let bad = gridpnt(&dir, &["install", "mcp-claude-code", "--budget", "lots"]);
    assert_eq!(bad.status.code(), Some(2), "{}", stderr(&bad));
}

#[test]
fn run_does_exactly_the_printed_line_and_says_what_and_where() {
    let dir = Isolated::new("a21-run");
    dir.stand_in("claude", "");
    let out = gridpnt(
        &dir,
        &["install", "mcp-claude-code", "--allow-content", "--deny-spend", "--run"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        dir.calls("claude"),
        "mcp add --scope user gridpnt -- gridpnt mcp --allow-content --deny-spend\n"
    );
    let said = stdout(&out);
    assert!(said.contains("user scope"), "{said}");
    // The allowance is printed for the person, never run or written.
    assert!(said.contains("gridpnt config set NAME --allow content"), "{said}");
    assert!(
        !dir.home
            .join("own-config")
            .join("gridpnt")
            .join("connections.ini")
            .exists()
    );

    let project_scope = Isolated::new("a21-run-project");
    project_scope.stand_in("claude", "");
    let out = gridpnt(
        &project_scope,
        &["install", "mcp-claude-code", "--scope", "project", "--run"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        project_scope.calls("claude"),
        "mcp add --scope project gridpnt -- gridpnt mcp\n"
    );
    assert!(stdout(&out).contains("project scope"), "{}", stdout(&out));
}

#[test]
fn an_identical_registration_is_reported_and_left_alone() {
    let dir = Isolated::new("a21-same");
    dir.stand_in("claude", "");
    claude_json(&dir, Some(entry(&["mcp", "--deny-spend"])), None);
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--deny-spend", "--run"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("already registered"), "{}", stdout(&out));
    assert_eq!(dir.calls("claude"), "");

    // The per-project form reads the folder's .mcp.json.
    let dir = Isolated::new("a21-same-project");
    dir.stand_in("claude", "");
    fs::write(
        project(&dir).join(".mcp.json"),
        json!({"mcpServers": {"gridpnt": entry(&["mcp"])}}).to_string(),
    )
    .unwrap();
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--scope", "project", "--run"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("already registered"), "{}", stdout(&out));
    assert_eq!(dir.calls("claude"), "");
}

#[test]
fn a_different_registration_is_refused_unless_replace() {
    let dir = Isolated::new("a21-different");
    dir.stand_in("claude", "");
    claude_json(&dir, Some(entry(&["mcp", "--allow-content"])), None);
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--run"]);
    assert!(!out.status.success());
    let said = format!("{}{}", stdout(&out), stderr(&out));
    assert!(said.contains("gridpnt mcp --allow-content"), "both are shown: {said}");
    assert!(said.contains(LINE), "both are shown: {said}");
    assert!(said.contains("--replace"), "{said}");
    assert_eq!(dir.calls("claude"), "", "nothing changed");

    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--run", "--replace"]);
    assert!(out.status.success(), "{}", stderr(&out));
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
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--run"]);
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
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "--deny-queries", "--run"]);
    assert!(!out.status.success());
    let said = format!("{}{}", stdout(&out), stderr(&out));
    assert!(said.contains(&format!("{LINE} --deny-queries")), "{said}");
    assert!(said.contains("claude"), "{said}");
}

#[test]
fn opencode_takes_the_same_form() {
    let dir = Isolated::new("a21-opencode");
    let file = dir.home.join(".config").join("opencode").join("opencode.json");
    let run = |args: &[&str]| gridpnt(&dir, &[&["install", "mcp-opencode"], args, &["--run"]].concat());
    let out = run(&["--deny-spend"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let config: Json = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        config["mcp"]["gridpnt"]["command"],
        json!(["gridpnt", "mcp", "--deny-spend"])
    );

    let same = run(&["--deny-spend"]);
    assert!(same.status.success(), "{}", stderr(&same));
    assert!(stdout(&same).contains("already registered"), "{}", stdout(&same));

    let different = run(&[]);
    assert!(!different.status.success());
    let config: Json = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        config["mcp"]["gridpnt"]["command"],
        json!(["gridpnt", "mcp", "--deny-spend"])
    );

    let replaced = run(&["--replace"]);
    assert!(replaced.status.success(), "{}", stderr(&replaced));
    let config: Json = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(config["mcp"]["gridpnt"]["command"], json!(["gridpnt", "mcp"]));
}

#[test]
fn the_help_shows_the_mcp_spellings_and_not_the_old_list() {
    let dir = Isolated::new("a21-help");
    let help = stdout(&gridpnt(&dir, &["install", "--help"]));
    for flag in [
        "--allow-content",
        "--deny-queries",
        "--deny-spend",
        "--budget",
        "--replace",
        "--scope",
        "--run",
        "--json",
    ] {
        assert!(help.contains(flag), "{flag}: {help}");
    }
    assert!(!help.contains("--allow LIST"), "{help}");
}
