//! The command line's contract (IFACE-006, IFACE-007): every command takes
//! `--help` and answers on standard output with exit 0, usage errors exit 2,
//! bare `gridpnt` prints its usage on standard error and exits 2, command
//! words cannot be connection names, and `gridpnt --` opens any target.

mod common;

#[path = "common/dir.rs"]
mod dir;

#[path = "common/isolated.rs"]
mod isolated;

use std::fs;
use std::process::Output;

use common::TempDb;
use dir::Dir;
use gridpnt::mcp;
use gridpnt::operations::OPERATIONS;
use serde_json::{Value as Json, json};

/// Run gridpnt with its config, cache and state folders in `dir`.
fn gridpnt(dir: &Dir, args: &[&str]) -> Output {
    fs::create_dir_all(&dir.0).unwrap();
    let isolated = isolated::Isolated::new("cli");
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
        vec!["mcp", "--help"],
        vec!["lsp", "--help"],
        vec!["send", "-h"],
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
        vec!["mcp", "a", "b"],
        vec!["view", "a", "b"],
        vec!["--"],
        vec!["--", "a", "b"],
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
    let missing = gridpnt(&dir, &["--", "no-such-connection-or-file.db"]);
    assert_eq!(missing.status.code(), Some(1), "{}", text(&missing.stderr));
}

#[test]
fn flags_take_a_value_either_way() {
    let dir = Dir::new("cli-flag-forms");
    // Both forms reach the same check: there is no gridpnt running to send to.
    for command in [&["send", "--to", "nobody"][..], &["send", "--to=nobody"]] {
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
        // Names follow the convention: `verb_noun`, list tools may pluralise;
        // a standard command of the family is named for itself.
        if op.verb.is_empty() {
            assert_eq!(op.tool, op.noun);
            continue;
        }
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

/// The command line is the person: `query run` returns the grid's 10,000
/// rows, not the agent's 200, under the same guard (IFACE-004).
#[test]
fn query_run_returns_the_grids_ten_thousand_rows() {
    let dir = Dir::new("cli-ten-thousand");
    let db = TempDb::new(12_000);
    let file = db.path.to_str().unwrap();
    let result = json_out(&gridpnt(
        &dir,
        &["query", "run", file, "SELECT n FROM numbers", "--json"],
    ));
    assert_eq!(result["rows"].as_array().unwrap().len(), gridpnt::exec::ROW_CAP);
    assert_eq!(result["truncated"], true);
    // The guard is the same: a write is refused.
    let write = gridpnt(&dir, &["query", "run", file, "DELETE FROM numbers"]);
    assert_ne!(write.status.code(), Some(0));
}

/// An error is one line, `gridpnt: message`, on standard error, with
/// nothing on standard output, `--json` or not (IFACE-022).
#[test]
fn an_error_is_one_line_on_standard_error() {
    let dir = Dir::new("cli-error-line");
    let db = TempDb::new(0);
    let file = db.path.to_str().unwrap();
    for json in [false, true] {
        let mut args = vec!["query", "run", file, "SELECT nope FROM nowhere"];
        if json {
            args.push("--json");
        }
        let out = gridpnt(&dir, &args);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty(), "{}", text(&out.stdout));
        let err = text(&out.stderr);
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(
            err.starts_with("gridpnt: ") && err[9..].starts_with(char::is_lowercase),
            "{err}"
        );
    }
    assert_eq!(
        gridpnt::operations::error_line("relation \"x\" does not exist\n  DETAIL: none\n\n"),
        "relation \"x\" does not exist; DETAIL: none"
    );
}

/// `GRIDPNT_HOME` moves gridpnt's own files: connections.ini and settings
/// in it, the cache and state in folders inside it (IFACE-011). Trust
/// never moves with it: tests/mcp_powers.rs plants it as a route.
#[test]
fn gridpnt_home_moves_the_files() {
    let dir = Dir::new("cli-gridpnt-home");
    let home = dir.0.join("elsewhere");
    fs::create_dir_all(&home).unwrap();
    let db = TempDb::new(0);
    fs::write(
        home.join("connections.ini"),
        format!(
            "[moved]\ntype = sqlite\npath = {}\n",
            db.path.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    let isolated = isolated::Isolated::new("cli");
    let out = isolated
        .gridpnt()
        .args(["catalog", "list", "moved", "--json"])
        .env("GRIDPNT_HOME", &home)
        .env("APPDATA", dir.0.join("not-here"))
        .env("LOCALAPPDATA", dir.0.join("not-here"))
        .env("XDG_CONFIG_HOME", dir.0.join("not-here"))
        .env("XDG_STATE_HOME", dir.0.join("not-here"))
        .env("XDG_CACHE_HOME", dir.0.join("not-here"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(home.join("state").join("audit.jsonl").exists());
    assert!(!dir.0.join("not-here").exists());
    let isolated = isolated::Isolated::new("cli");
    let path = isolated
        .gridpnt()
        .args(["config", "path"])
        .env("GRIDPNT_HOME", &home)
        .output()
        .unwrap();
    assert_eq!(
        text(&path.stdout).trim(),
        home.join("connections.ini").display().to_string()
    );
}

/// Times are UTC: `YYYY-MM-DD HH:MM:SS` in text, RFC 3339 in JSON, and a
/// date the person wrote stays as written (IFACE-032).
#[test]
fn times_are_utc_in_text_and_rfc_3339_in_json() {
    use gridpnt::audit::{now_utc, text_time};
    let now = now_utc();
    assert!(now.ends_with('Z') && now.len() == 20, "{now}");
    let shown = text_time(&now).unwrap();
    assert_eq!(shown.len(), 19);
    assert_eq!(&shown[10..11], " ");
    assert_eq!(text_time("2026-12-11"), None);
    assert_eq!(text_time("2026-12-11T09:14:03+01:00"), None);

    let dir = Dir::new("cli-times");
    let db = TempDb::new(0);
    let file = db.path.to_str().unwrap();
    let added = json_out(&gridpnt(
        &dir,
        &["proposal", "add", file, "SELECT 1", "--reason", "x", "--json"],
    ));
    let id = added["proposal_id"].as_str().unwrap();
    let json = json_out(&gridpnt(&dir, &["proposal", "show", file, id, "--json"]));
    let time = json["time"].as_str().unwrap();
    assert!(text_time(time).is_some(), "{time}");
    let text_out = text(&gridpnt(&dir, &["proposal", "show", file, id]).stdout);
    assert!(text_out.contains(&text_time(time).unwrap()), "{text_out}");
}

/// `--json` is global: before the command it prints exactly what it
/// prints after it, the MCP tool's schema and nothing else (IFACE-005).
#[test]
fn json_goes_before_or_after_the_command() {
    let dir = Dir::new("cli-global-json");
    let db = TempDb::new(3);
    let file = db.path.to_str().unwrap();
    for args in [vec!["catalog", "list", file], vec!["status", file], vec!["tools", file]] {
        let mut after = args.clone();
        after.push("--json");
        let mut before = vec!["--json"];
        before.extend(&args);
        assert_eq!(
            json_out(&gridpnt(&dir, &before)),
            json_out(&gridpnt(&dir, &after)),
            "{args:?}"
        );
    }
}

/// `--budget` takes a size, and a bad one is a usage error (IFACE-015).
#[test]
fn a_budget_must_be_a_size() {
    let db = common::TempDb::new(1);
    let isolated = isolated::Isolated::new("cli");
    let out = isolated
        .gridpnt()
        .args([
            "query",
            "run",
            db.path.to_str().unwrap(),
            "select 1",
            "--budget",
            "lots",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("`lots` is not a size"));
}

/// A database that cannot say what a statement will bill before running it
/// cannot hold one to `--budget`, so a budget for it is a usage error that
/// names the database, on every command and at `gridpnt mcp` start-up,
/// never silently ignored (IFACE-015).
#[test]
fn a_budget_is_refused_where_it_cannot_be_held() {
    let db = common::TempDb::new(1);
    let path = db.path.to_str().unwrap();
    for args in [
        vec!["query", "run", path, "select 1", "--budget=1GB", "--json"],
        vec!["query", "run", path, "select 1", "--budget", "1GB"],
        vec!["table", "profile", path, "people", "--budget", "1GB"],
        vec!["mcp", path, "--budget", "1GB"],
    ] {
        let isolated = isolated::Isolated::new("cli");
        let out = isolated
            .gridpnt()
            .args(&args)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(
            stderr.contains("--budget is refused") && stderr.contains("(sqlite)"),
            "{args:?}: {stderr}"
        );
        assert!(out.stdout.is_empty(), "{args:?}: nothing ran");
    }
}

/// `run` means executing in every datapnt tool (IFACE-008), so the old name
/// for handing a statement to a running gridpnt is refused, in one line that
/// names the command to use, and sends nothing.
#[test]
fn run_is_not_send() {
    let dir = Dir::new("cli-run-is-not-send");
    for command in [&["run"][..], &["run", "--help"], &["run", "--to", "nobody", "file.sql"]] {
        let out = gridpnt(&dir, command);
        assert_eq!(out.status.code(), Some(2), "gridpnt {command:?}");
        assert!(out.stdout.is_empty(), "gridpnt {command:?} printed on standard output");
        let error = text(&out.stderr);
        assert_eq!(error.trim_end().lines().count(), 1, "{error}");
        assert!(error.contains("gridpnt send"), "{error}");
    }
}

/// Every command and subcommand answers both `-h` and `--help`, after a
/// target or flags as well as alone, on standard output with exit 0
/// (IFACE-006).
#[test]
fn every_command_and_subcommand_takes_both_help_flags() {
    let dir = Dir::new("cli-help-everywhere");
    let mut commands: Vec<Vec<String>> = [
        vec!["mcp"],
        vec!["lsp"],
        vec!["lsp", "shop"],
        vec!["send"],
        vec!["erd"],
        vec!["erd", "shop"],
        vec!["tools"],
        vec!["tools", "shop"],
        vec!["status"],
        vec!["status", "shop"],
        vec!["install"],
        vec!["install", "mcp-opencode", "shop"],
        vec!["config"],
    ]
    .iter()
    .map(|words| words.iter().map(|w| w.to_string()).collect())
    .collect();
    for sub in ["path", "list", "show", "set", "add", "remove", "check", "edit"] {
        commands.push(vec!["config".into(), sub.into()]);
        commands.push(vec!["config".into(), sub.into(), "shop".into()]);
    }
    commands.push(["config", "set", "shop", "--env", "dev"].map(String::from).to_vec());
    commands.push(["config", "remove", "shop", "--yes"].map(String::from).to_vec());
    for op in OPERATIONS {
        let words: Vec<String> = op.command().split(' ').map(String::from).collect();
        commands.push(vec![op.noun.to_string()]);
        commands.push(words.clone());
        let mut targeted = words;
        targeted.push("shop".into());
        commands.push(targeted);
    }
    for command in commands {
        for flag in ["-h", "--help"] {
            let mut args: Vec<&str> = command.iter().map(String::as_str).collect();
            args.push(flag);
            let out = gridpnt(&dir, &args);
            assert_eq!(out.status.code(), Some(0), "gridpnt {args:?}: {}", text(&out.stderr));
            assert!(
                text(&out.stdout).contains("usage"),
                "gridpnt {args:?}: {}",
                text(&out.stdout)
            );
            assert!(out.stderr.is_empty(), "gridpnt {args:?}: {}", text(&out.stderr));
        }
    }
    for version in ["--version", "-V"] {
        let out = gridpnt(&dir, &[version]);
        assert_eq!(out.status.code(), Some(0));
        // `gridpnt 0.1.0-alpha (abc1234 2026-12-12)`: the version, then the
        // commit and its date, so two alpha builds can be told apart.
        let printed = text(&out.stdout);
        let line = printed.trim_end();
        let expected = format!("gridpnt {} (", env!("CARGO_PKG_VERSION"));
        assert!(line.starts_with(&expected), "{line}");
        let stamp = line[expected.len()..]
            .strip_suffix(')')
            .unwrap_or_else(|| panic!("{line}"));
        let (commit, date) = stamp.split_once(' ').unwrap_or_else(|| panic!("{line}"));
        assert!(
            commit.len() == 7 && commit.chars().all(|c| c.is_ascii_hexdigit()),
            "{line}"
        );
        assert!(
            date.len() == 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-',
            "{line}"
        );
    }
}

/// Help names every alias a command answers to and every value a flag
/// takes (IFACE-006).
#[test]
fn help_names_every_alias_and_allowed_value() {
    let dir = Dir::new("cli-help-values");
    let help = |args: &[&str]| text(&gridpnt(&dir, args).stdout);

    let top = help(&["--help"]);
    for alias in ["-h", "--help", "help", "-V", "--version"] {
        assert!(top.contains(alias), "gridpnt --help lacks {alias}");
    }
    // `add` is config set's old name; the --write and --allow values.
    let config = help(&["config", "--help"]);
    for named in ["`gridpnt config add`", "on|off", "content", "queries", "spend", "none"] {
        assert!(config.contains(named), "config --help lacks {named}");
    }
    let install = help(&["install", "--help"]);
    for named in gridpnt::install::TARGETS.iter().chain(&["content", "queries", "spend"]) {
        assert!(install.contains(named), "install --help lacks {named}");
    }
    let mcp = help(&["mcp", "--help"]);
    for named in [
        "--allow-content",
        "--allow-queries",
        "--allow-spend",
        "--budget",
        "10GB",
    ] {
        assert!(mcp.contains(named), "mcp --help lacks {named}");
    }
    // An operation's help names the values each of its flags takes: a
    // count's default and limit, and the words an on/off flag takes.
    for op in OPERATIONS {
        let command = op.command();
        let mut args: Vec<&str> = command.split(' ').collect();
        args.push("--help");
        let shown = help(&args);
        for param in op.params {
            match param.shape {
                gridpnt::operations::Shape::Count { max, default, .. } => {
                    assert!(
                        shown.contains(&format!("{default} unless set, at most {max}")),
                        "gridpnt {} --help lacks --{}'s values",
                        op.command(),
                        param.name
                    );
                }
                gridpnt::operations::Shape::Flag => {
                    for word in ["on", "off", "true", "false", "yes", "no"] {
                        assert!(
                            shown.contains(&format!("={word}")) || shown.contains(&format!("|{word}")),
                            "gridpnt {} --help does not say --{} takes {word}",
                            op.command(),
                            param.flag_name()
                        );
                    }
                }
                _ => {}
            }
        }
    }
}

/// Every flag that takes a value takes it as `--name value` and as
/// `--name=value`, to the same effect: each operation's, each of `config
/// set`'s, and those of install, erd, mcp and send (IFACE-006).
#[test]
fn every_flag_takes_its_value_either_way() {
    use gridpnt::operations::{Shape, parse_command_line};
    for op in OPERATIONS {
        for param in op.params.iter().filter(|p| !p.positional) {
            let value = match param.shape {
                Shape::Flag => continue,
                Shape::Count { default, .. } => default.to_string(),
                Shape::Names { .. } => "a,b".to_string(),
                Shape::Text => "x".to_string(),
            };
            let name = format!("--{}", param.flag_name());
            let spaced = parse_command_line(op, &[name.clone(), value.clone()]).unwrap();
            let joined = parse_command_line(op, &[format!("{name}={value}")]).unwrap();
            assert_eq!(spaced, joined, "{} {name}", op.command());
        }
        // An on/off flag takes `=on` and `=off` as well as standing alone.
        for param in op.params.iter().filter(|p| p.shape == Shape::Flag) {
            let name = format!("--{}", param.flag_name());
            let alone = parse_command_line(op, std::slice::from_ref(&name)).unwrap();
            for word in ["on", "true", "yes"] {
                assert_eq!(parse_command_line(op, &[format!("{name}={word}")]).unwrap(), alone);
            }
            for word in ["off", "false", "no"] {
                let off = parse_command_line(op, &[format!("{name}={word}")]).unwrap();
                assert_eq!(off.0[param.name], false, "{} {name}={word}", op.command());
            }
        }
    }

    // Each of `config set`'s flags, given a value both ways, saves the same
    // file or is refused with the same words.
    let dir = Dir::new("cli-config-flag-forms");
    fs::create_dir_all(&dir.0).unwrap();
    let cfg = dir.0.join("connections.ini");
    let set = |args: Vec<String>| -> (Result<(), String>, String) {
        let _ = fs::remove_file(&cfg);
        let mut out = Vec::new();
        let done = gridpnt::config_cli::run_at(&args, Some(cfg.clone()), &mut std::io::empty(), &mut out, false);
        (done, fs::read_to_string(&cfg).unwrap_or_default())
    };
    let mut saved = 0;
    for (flag, _) in gridpnt::config_cli::add_flags() {
        let start = ["set", "shop", "--type", "sqlite", "--path", "shop.db"].map(String::from);
        let value = if *flag == "type" { "sqlite" } else { "dev" };
        let mut spaced = start.to_vec();
        spaced.extend([format!("--{flag}"), value.to_string()]);
        let mut joined = start.to_vec();
        joined.push(format!("--{flag}={value}"));
        let (a, b) = (set(spaced), set(joined));
        assert_eq!(a, b, "config set --{flag}");
        saved += usize::from(a.0.is_ok());
    }
    assert!(saved > 3, "too few flags were saved to compare: {saved}");

    // The other commands' flags.
    let run = Dir::new("cli-other-flag-forms");
    let db = TempDb::new(0);
    let file = db.path.to_str().unwrap();
    for (spaced, joined) in [
        (
            vec![
                "install",
                "mcp-opencode",
                "shop",
                "--allow",
                "queries",
                "--print",
                "--json",
            ],
            vec![
                "install",
                "mcp-opencode",
                "shop",
                "--allow=queries",
                "--print",
                "--json",
            ],
        ),
        (
            vec!["erd", file, "--schema", "main", "people"],
            vec!["erd", file, "--schema=main", "people"],
        ),
        (
            vec!["query", "run", file, "select 1", "--budget", "1GB"],
            vec!["query", "run", file, "select 1", "--budget=1GB"],
        ),
        (vec!["mcp", file, "--budget", "1GB"], vec!["mcp", file, "--budget=1GB"]),
    ] {
        let (a, b) = (gridpnt(&run, &spaced), gridpnt(&run, &joined));
        assert_eq!(
            (a.status.code(), text(&a.stdout), text(&a.stderr)),
            (b.status.code(), text(&b.stdout), text(&b.stderr)),
            "{spaced:?}"
        );
    }
}

/// A usage error is one line on standard error, `gridpnt: ` and lower
/// case, naming where the help is, with exit 2 and nothing on standard
/// output; `--json` changes none of that (IFACE-022, IFACE-006).
#[test]
fn a_usage_error_is_one_line_that_names_the_help() {
    let dir = Dir::new("cli-usage-line");
    let db = TempDb::new(0);
    let file = db.path.to_str().unwrap();
    for command in [
        vec!["mcp", "a", "b"],
        vec!["view", "a", "b"],
        vec!["send", "--bogus"],
        vec!["send", "--to"],
        vec!["erd"],
        vec!["config", "bogus"],
        vec!["config", "show"],
        vec!["config", "check", "a", "b"],
        vec!["config", "remove"],
        vec!["config", "ls"],
        vec!["config", "set", "x", "--no-such-flag", "1"],
        vec!["config", "set", "x", "--host"],
        vec!["config", "set", "x", "y"],
        vec!["status", "a", "b"],
        vec!["tools", "a", "b"],
        vec!["install", "mcp-opencode", "shop", "--scope", "everywhere"],
        vec!["install", "mcp-nowhere", "shop"],
        vec!["lsp", "a", "b"],
        vec!["catalog"],
        vec!["catalog", "drop", file],
        vec!["catalog", "list", file, "--limit", "501"],
        vec!["table", "show", file],
        vec!["query", "run", file, "select 1", "--budget", "lots"],
        vec!["a", "b"],
        vec!["--bogus"],
    ] {
        // A flag left without its value would take `--json` as it.
        let wants_value = matches!(command.last(), Some(&"--to" | &"--host"));
        for json in [false, true] {
            let mut args = command.clone();
            if json && !wants_value {
                args.push("--json");
            }
            let out = gridpnt(&dir, &args);
            let err = text(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "gridpnt {args:?}: {err}");
            assert!(out.stdout.is_empty(), "gridpnt {args:?}: {}", text(&out.stdout));
            assert_eq!(err.lines().count(), 1, "gridpnt {args:?}: {err}");
            assert!(
                // Lower case: its first letter, past any quote of what was typed.
                err.starts_with("gridpnt: ")
                    && err[9..]
                        .trim_start_matches(|c: char| !c.is_alphabetic())
                        .starts_with(char::is_lowercase),
                "gridpnt {args:?}: {err}"
            );
            assert!(
                err.contains("--help"),
                "gridpnt {args:?} does not say where the help is: {err}"
            );
        }
    }
}

/// `--yes` never approves a write: not for `query run`, not for `proposal
/// apply`, even on a connection with `write = on` (IFACE-016).
#[test]
fn yes_never_approves_a_write() {
    let dir = Dir::new("cli-yes-no-write");
    let db = TempDb::new(0);
    fs::create_dir_all(dir.0.join("gridpnt")).unwrap();
    fs::write(
        dir.0.join("gridpnt").join("connections.ini"),
        format!(
            "[shop]\ntype = sqlite\npath = {}\nwrite = on\n",
            db.path.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    let count = || -> i64 {
        rusqlite::Connection::open(&db.path)
            .unwrap()
            .query_row("SELECT count(*) FROM people", [], |r| r.get(0))
            .unwrap()
    };
    for yes in ["--yes", "--yes=on"] {
        let out = gridpnt(&dir, &["query", "run", "shop", "DELETE FROM people", yes]);
        assert_ne!(out.status.code(), Some(0), "{}", text(&out.stdout));
        assert!(text(&out.stderr).contains("refused"), "{}", text(&out.stderr));
    }
    let added = json_out(&gridpnt(
        &dir,
        &["proposal", "add", "shop", "DELETE FROM people", "--json"],
    ));
    let id = added["proposal_id"].as_str().unwrap();
    for args in [
        vec!["proposal", "apply", "shop", id, "--yes"],
        vec!["proposal", "apply", "shop", id],
    ] {
        let out = gridpnt(&dir, &args);
        assert_ne!(out.status.code(), Some(0), "{args:?}: {}", text(&out.stdout));
    }
    assert_eq!(count(), 3, "nothing was deleted");
}

/// gridpnt has no flag of its own for a credential: `--key-env`,
/// `--key-command` and `--key-store` are refused everywhere, and no help
/// names them (IFACE-023).
#[test]
fn there_is_no_flag_of_gridpnts_own_for_a_credential() {
    let dir = Dir::new("cli-no-key-flags");
    let db = TempDb::new(0);
    let file = db.path.to_str().unwrap();
    for flag in ["--key-env", "--key-command", "--key-store"] {
        for args in [
            vec!["config", "set", "shop", "--type", "sqlite", "--path", "x.db", flag, "X"],
            vec!["mcp", file, flag, "X"],
            vec!["query", "run", file, "select 1", flag, "X"],
            vec!["catalog", "list", file, flag, "X"],
            vec!["lsp", file, flag, "X"],
            vec!["install", "mcp-opencode", "shop", flag, "X"],
        ] {
            let out = gridpnt(&dir, &args);
            assert_ne!(out.status.code(), Some(0), "{args:?} was taken");
            assert!(out.stdout.is_empty(), "{args:?}: {}", text(&out.stdout));
        }
    }
    let mut helps: Vec<String> = ["", "config ", "mcp ", "install "].map(String::from).to_vec();
    helps.extend(OPERATIONS.iter().map(|op| format!("{} ", op.command())));
    for command in helps {
        let mut args: Vec<&str> = command.split_whitespace().collect();
        args.push("--help");
        let shown = text(&gridpnt(&dir, &args).stdout);
        assert!(!shown.contains("--key-"), "gridpnt {args:?} names a key flag");
    }
}

/// Every time in gridpnt's state files is RFC 3339 in UTC: the audit log
/// and the proposals (IFACE-032). A date the person wrote is printed as
/// written, never turned into a time.
#[test]
fn state_files_hold_rfc_3339_times_and_a_written_date_stays() {
    use gridpnt::audit::text_time;
    let dir = Dir::new("cli-state-times");
    let home = dir.0.join("home");
    fs::create_dir_all(&home).unwrap();
    let db = TempDb::new(0);
    let file = db.path.to_str().unwrap();
    let run = |args: &[&str]| {
        let isolated = isolated::Isolated::new("cli");
        isolated
            .gridpnt()
            .args(args)
            .env("GRIDPNT_HOME", &home)
            .output()
            .unwrap()
    };
    run(&["catalog", "list", file]);
    run(&["proposal", "add", file, "SELECT 1", "--reason", "2026-12-11"]);
    run(&["query", "run", file, "SELECT 1"]);
    let state = home.join("state");
    let mut times = 0;
    for entry in fs::read_dir(&state).unwrap() {
        let path = entry.unwrap().path();
        for line in fs::read_to_string(&path).unwrap().lines() {
            let record: Json = serde_json::from_str(line).unwrap();
            let time = record["time"]
                .as_str()
                .unwrap_or_else(|| panic!("{}: {line}", path.display()));
            assert!(
                text_time(time).is_some(),
                "{}: `{time}` is not RFC 3339 UTC",
                path.display()
            );
            times += 1;
        }
    }
    assert!(times >= 3, "{times} times found in {}", state.display());

    // The date the person wrote as the reason stays a date.
    let listed = text(&run(&["proposal", "list", file]).stdout);
    assert!(listed.contains("2026-12-11"), "{listed}");
    assert!(!listed.contains("2026-12-11 00:00:00"), "{listed}");
    assert_eq!(
        gridpnt::operations::render_text(&json!({ "due": "2026-12-11" })),
        "due: 2026-12-11\n"
    );
}

/// There is no `view` command (convention 3.2): `gridpnt view X` is refused
/// like any unknown command, with no help of its own.
#[test]
fn view_is_not_a_command() {
    let dir = Dir::new("cli-no-view");
    for args in [&["view", "shop"][..], &["view", "--help"]] {
        let out = gridpnt(&dir, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", text(&out.stderr));
        assert!(
            text(&out.stderr).starts_with("gridpnt: usage: gridpnt <connection|file>, or a command"),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert!(out.stdout.is_empty(), "{args:?}: {}", text(&out.stdout));
    }
}

/// A file named like a command opens by a path, `./status`, or after `--`,
/// which ends the command words; the bare word stays the command.
#[test]
fn a_target_named_like_a_command_opens_after_dashes_or_as_a_path() {
    let dir = Dir::new("cli-named-like-a-command");
    fs::create_dir_all(&dir.0).unwrap();
    fs::write(dir.0.join("status"), "not a database").unwrap();
    let isolated = isolated::Isolated::new("cli-named-like-a-command");
    let run = |args: &[&str]| {
        isolated
            .gridpnt()
            .args(args)
            .current_dir(&dir.0)
            .env("XDG_CONFIG_HOME", &dir.0)
            .env("APPDATA", &dir.0)
            .output()
            .unwrap()
    };
    let command = run(&["status"]);
    assert_eq!(command.status.code(), Some(0), "{}", text(&command.stderr));
    for args in [&["--", "status"][..], &["./status"]] {
        let out = run(args);
        // It tried to open the file: no status, and a failure that is not
        // about the arguments.
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", text(&out.stderr));
        assert!(out.stdout.is_empty(), "{args:?} ran the command: {}", text(&out.stdout));
    }
}
