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
    Command::new(env!("CARGO_BIN_EXE_gridpnt"))
        .args(args)
        .current_dir(&dir.0)
        .env("APPDATA", &dir.0)
        .env("LOCALAPPDATA", &dir.0)
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("XDG_STATE_HOME", &dir.0)
        .env("XDG_CACHE_HOME", &dir.0)
        .output()
        .unwrap()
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
