//! `gridpnt install`: the registration with and without powers, both
//! halves of a grant together, and nothing registered without `--run`
//! (IFACE-010).

#[path = "common/dir.rs"]
mod dir;

use std::fs;
use std::process::Command;

use dir::Dir;
use serde_json::{Value as Json, json};

fn gridpnt(dir: &Dir, args: &[&str]) -> std::process::Output {
    fs::create_dir_all(&dir.0).unwrap();
    // Nothing of the person's is reachable: PATH names only an empty
    // folder of the test's own, and every folder a program could read
    // settings from is the test's.
    let bin = dir.0.join("empty-bin");
    fs::create_dir_all(&bin).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_gridpnt"));
    command.args(args).current_dir(&dir.0).env("PATH", &bin);
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
    ] {
        command.env(key, &dir.0);
    }
    command.env_remove("GRIDPNT_HOME").output().unwrap()
}

fn json_out(out: &std::process::Output) -> Json {
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn install_prints_both_halves_of_a_grant_and_registers_only_with_run() {
    let dir = Dir::new("install");
    let granted = json_out(&gridpnt(
        &dir,
        &[
            "install",
            "mcp-claude-code",
            "warehouse",
            "--allow",
            "content,queries",
            "--json",
        ],
    ));
    assert_eq!(
        granted["register"]["command"],
        json!([
            "claude",
            "mcp",
            "add",
            "gridpnt-warehouse",
            "--",
            "gridpnt",
            "mcp",
            "warehouse",
            "--allow-content",
            "--allow-queries"
        ])
    );
    assert_eq!(
        granted["allowance"]["command"],
        json!(["gridpnt", "config", "set", "warehouse", "--allow", "content,queries"])
    );
    assert_eq!(
        granted["without_powers"]["command"],
        json!([
            "claude",
            "mcp",
            "add",
            "gridpnt-warehouse",
            "--",
            "gridpnt",
            "mcp",
            "warehouse"
        ])
    );

    let plain = json_out(&gridpnt(&dir, &["install", "mcp-opencode", "warehouse", "--json"]));
    assert!(plain.get("allowance").is_none());
    assert_eq!(
        plain["register"]["config"]["mcp"]["gridpnt-warehouse"]["command"],
        json!(["gridpnt", "mcp", "warehouse"])
    );
    // Printing registers nothing.
    assert!(!dir.0.join("opencode.json").exists());

    // --run merges into opencode.json, keeping what was there, and leaves
    // the allowance to the person.
    fs::write(
        dir.0.join("opencode.json"),
        r#"{"model": "x", "mcp": {"other": {"type": "local"}}}"#,
    )
    .unwrap();
    let done = json_out(&gridpnt(
        &dir,
        &[
            "install",
            "mcp-opencode",
            "warehouse",
            "--allow",
            "content",
            "--run",
            "--json",
        ],
    ));
    assert_eq!(done["allowance"]["command"][4], "--allow");
    let config: Json = serde_json::from_str(&fs::read_to_string(dir.0.join("opencode.json")).unwrap()).unwrap();
    assert_eq!(config["model"], "x");
    assert_eq!(config["mcp"]["other"]["type"], "local");
    assert_eq!(
        config["mcp"]["gridpnt-warehouse"]["command"],
        json!(["gridpnt", "mcp", "warehouse", "--allow-content"])
    );
    assert!(
        !dir.0.join("gridpnt").join("connections.ini").exists(),
        "no allowance was given"
    );

    let wrong = gridpnt(&dir, &["install", "mcp-nowhere", "warehouse"]);
    assert_eq!(wrong.status.code(), Some(2));
}

/// `install mcp-claude-code --run` registers through `claude mcp add`, run
/// in this folder with the launch flags, and leaves the allowance to the
/// person; printing it runs nothing (IFACE-010). Unix only: the stand-in
/// `claude` is a shell script, and Windows runs only `.exe` files by name.
#[cfg(unix)]
#[test]
fn claude_code_is_registered_through_claude_mcp_add_only_with_run() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new("install-claude");
    let bin = dir.0.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let called = dir.0.join("called");
    // Records its words, one per line, and where it was run.
    fs::write(
        bin.join("claude"),
        format!(
            "#!/bin/sh\npwd > '{0}'\nfor word in \"$@\"; do echo \"$word\" >> '{0}'; done\n",
            called.display()
        ),
    )
    .unwrap();
    fs::set_permissions(bin.join("claude"), fs::Permissions::from_mode(0o755)).unwrap();
    // Nothing of the person's is reachable: PATH holds only the stand-in,
    // which needs nothing but /bin/sh and its builtins, and every folder a
    // program could read settings from is inside the test's own.
    let install = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_gridpnt"));
        command.args(args).current_dir(&dir.0).env("PATH", &bin);
        for key in [
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
        ] {
            command.env(key, &dir.0);
        }
        command.env_remove("GRIDPNT_HOME").output().unwrap()
    };

    for args in [
        vec!["install", "mcp-claude-code", "warehouse"],
        vec![
            "install",
            "mcp-claude-code",
            "warehouse",
            "--allow",
            "queries",
            "--json",
        ],
    ] {
        let out = install(&args);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(!called.exists(), "printing ran claude: {args:?}");
    }

    let done = json_out(&install(&[
        "install",
        "mcp-claude-code",
        "warehouse",
        "--allow",
        "queries",
        "--run",
        "--json",
    ]));
    let record = fs::read_to_string(&called).expect("claude was run");
    let mut lines = record.lines();
    assert_eq!(
        fs::canonicalize(lines.next().unwrap()).unwrap(),
        fs::canonicalize(&dir.0).unwrap(),
        "run in this folder"
    );
    assert_eq!(
        lines.collect::<Vec<_>>(),
        [
            "mcp",
            "add",
            "gridpnt-warehouse",
            "--",
            "gridpnt",
            "mcp",
            "warehouse",
            "--allow-queries"
        ]
    );
    assert_eq!(done["registered"], "warehouse");
    assert_eq!(
        done["allowance"]["command"],
        json!(["gridpnt", "config", "set", "warehouse", "--allow", "queries"])
    );
    assert!(
        !dir.0.join("gridpnt").join("connections.ini").exists(),
        "no allowance was given"
    );
}
