//! `gridpnt install`: the registration with and without powers, both
//! halves of a grant together, and nothing registered without `--run`
//! (IFACE-010). gridpnt runs isolated: only stand-ins on PATH, and every
//! home folder the test's own, so `--run` can never reach a real `claude`
//! or its settings.

#[path = "common/isolated.rs"]
mod isolated;

use std::fs;
use std::path::PathBuf;

use isolated::Isolated;
use serde_json::{Value as Json, json};

/// The project folder `install` runs in.
fn project(isolated: &Isolated) -> PathBuf {
    let folder = isolated.root().join("project");
    fs::create_dir_all(&folder).unwrap();
    folder
}

fn gridpnt(isolated: &Isolated, args: &[&str]) -> std::process::Output {
    isolated
        .gridpnt()
        .args(args)
        .current_dir(project(isolated))
        .output()
        .unwrap()
}

fn json_out(out: &std::process::Output) -> Json {
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn install_prints_both_halves_of_a_grant_and_print_registers_nothing() {
    let dir = Isolated::new("install");
    let granted = json_out(&gridpnt(
        &dir,
        &[
            "install",
            "mcp-claude-code",
            "warehouse",
            "--allow",
            "content,queries",
            "--print",
            "--json",
        ],
    ));
    assert_eq!(
        granted["command"],
        json!([
            "claude",
            "mcp",
            "add",
            "--scope",
            "project",
            "gridpnt-warehouse",
            "--",
            "gridpnt",
            "mcp",
            "warehouse",
            "--allow-content"
        ])
    );
    assert_eq!(granted["allowance"], "gridpnt config set warehouse --allow content");
    // One line and the allowance: no second registration beside it
    // (IFACE-041).
    assert!(granted.get("without_powers").is_none(), "{granted}");

    let plain = json_out(&gridpnt(
        &dir,
        &["install", "mcp-opencode", "warehouse", "--print", "--json"],
    ));
    assert_eq!(plain["allowance"], Json::Null);
    assert_eq!(
        plain["config"]["mcp"]["gridpnt-warehouse"]["command"],
        json!(["gridpnt", "mcp", "warehouse"])
    );
    // Printing registers nothing.
    assert!(!project(&dir).join("opencode.json").exists());

    // Registering merges into opencode.json, keeping what was there, and
    // leaves the allowance to the person.
    fs::write(
        project(&dir).join("opencode.json"),
        r#"{"model": "x", "mcp": {"other": {"type": "local"}}}"#,
    )
    .unwrap();
    let done = json_out(&gridpnt(
        &dir,
        &["install", "mcp-opencode", "warehouse", "--allow", "content", "--json"],
    ));
    assert_eq!(done["status"], "registered");
    assert_eq!(done["allowance"], "gridpnt config set warehouse --allow content");
    let config: Json = serde_json::from_str(&fs::read_to_string(project(&dir).join("opencode.json")).unwrap()).unwrap();
    assert_eq!(config["model"], "x");
    assert_eq!(config["mcp"]["other"]["type"], "local");
    assert_eq!(
        config["mcp"]["gridpnt-warehouse"]["command"],
        json!(["gridpnt", "mcp", "warehouse", "--allow-content"])
    );
    assert!(
        !dir.home
            .join(".config")
            .join("gridpnt")
            .join("connections.ini")
            .exists()
            && !dir
                .home
                .join("AppData")
                .join("Roaming")
                .join("gridpnt")
                .join("connections.ini")
                .exists(),
        "no allowance was given"
    );

    let wrong = gridpnt(&dir, &["install", "mcp-nowhere", "warehouse"]);
    assert_eq!(wrong.status.code(), Some(2));
}

/// Registering for Claude Code runs `claude mcp add` in the project folder: here
/// a stand-in `claude`, the only program on PATH, records what it was given.
/// The real one is never reachable.
#[test]
fn install_registers_with_claude_through_a_stand_in() {
    let dir = Isolated::new("install-claude");
    assert!(
        fs::read_dir(&dir.stand_ins).unwrap().next().is_none(),
        "nothing is on PATH before the stand-in"
    );
    // It prints nothing: what it prints goes to gridpnt's own output.
    dir.stand_in("claude", "");
    let names: Vec<String> = fs::read_dir(&dir.stand_ins)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [if cfg!(windows) { "claude.cmd" } else { "claude" }]);

    let done = json_out(&gridpnt(
        &dir,
        &[
            "install",
            "mcp-claude-code",
            "warehouse",
            "--allow",
            "content",
            "--json",
        ],
    ));
    assert_eq!(done["status"], "registered");
    assert_eq!(done["name"], "gridpnt-warehouse");
    assert_eq!(done["target"], "mcp-claude-code");
    assert_eq!(
        dir.calls("claude"),
        "mcp add --scope project gridpnt-warehouse -- gridpnt mcp warehouse --allow-content\n"
    );
    // The allowance stays the person's to give.
    assert_eq!(done["allowance"], "gridpnt config set warehouse --allow content");
}

/// Without a stand-in, registering starts nothing: the test build refuses
/// rather than search for a real `claude`.
#[test]
fn install_without_a_stand_in_starts_nothing() {
    let dir = Isolated::new("install-no-claude");
    let out = gridpnt(&dir, &["install", "mcp-claude-code", "warehouse"]);
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stdout);
    assert!(error.contains("test build: no host program"), "{error}");
}

/// `install mcp-claude-code` registers through `claude mcp add`, run
/// in the project folder with the launch flags, and leaves the allowance
/// to the person; printing it runs nothing (IFACE-010). Unix only: this
/// stand-in also records the folder it ran in, with `pwd`.
#[cfg(unix)]
#[test]
fn claude_code_is_registered_through_claude_mcp_add_and_print_runs_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Isolated::new("install-claude-unix");
    let called = dir.root().join("called");
    // Records where it was run and its words, one per line, with nothing
    // but /bin/sh and its builtins: PATH holds only stand-ins.
    let claude = dir.stand_ins.join("claude");
    fs::write(
        &claude,
        format!(
            "#!/bin/sh\npwd > '{0}'\nfor word in \"$@\"; do echo \"$word\" >> '{0}'; done\n",
            called.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();

    for args in [
        vec!["install", "mcp-claude-code", "warehouse", "--print"],
        vec![
            "install",
            "mcp-claude-code",
            "warehouse",
            "--allow",
            "content",
            "--print",
            "--json",
        ],
    ] {
        let out = gridpnt(&dir, &args);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(!called.exists(), "printing ran claude: {args:?}");
    }

    let done = json_out(&gridpnt(
        &dir,
        &[
            "install",
            "mcp-claude-code",
            "warehouse",
            "--allow",
            "content",
            "--json",
        ],
    ));
    let record = fs::read_to_string(&called).expect("claude was run");
    let mut lines = record.lines();
    assert_eq!(
        fs::canonicalize(lines.next().unwrap()).unwrap(),
        fs::canonicalize(project(&dir)).unwrap(),
        "run in the project folder"
    );
    assert_eq!(
        lines.collect::<Vec<_>>(),
        [
            "mcp",
            "add",
            "--scope",
            "project",
            "gridpnt-warehouse",
            "--",
            "gridpnt",
            "mcp",
            "warehouse",
            "--allow-content"
        ]
    );
    assert_eq!(done["status"], "registered");
    assert_eq!(done["allowance"], "gridpnt config set warehouse --allow content");
}
