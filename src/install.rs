//! `gridpnt install TARGET [CONNECTION]`: register `gridpnt mcp` with an
//! agent harness (IFACE-010), in the one form every datapnt tool shares
//! (IFACE-041, convention A21). With no connection it is one registration
//! for the person, serving every connection they set up, once per machine
//! (IFACE-039); with one, the server is pinned to it.
//!
//! The bare command registers: it runs the `claude mcp add` line, or
//! merges the server into opencode.json, and says what it did. `--print`
//! shows the same and changes nothing. Launch flags are spelled as
//! `gridpnt mcp` spells them and go into the line unchanged. Content's
//! allowance is printed for the person and never given here. An existing
//! registration, read from the harness's own files, is reported when it is
//! the same, refused when it differs unless `--replace`, and named when one
//! in another scope takes precedence in this folder.
//!
//! Output has one shape across the family: plain text where every line to
//! paste stands alone and the rest start with `#`, or one JSON object.

use std::path::Path;

use serde_json::{Value as Json, json};

pub const TARGETS: &[&str] = &["mcp-claude-code", "mcp-opencode"];

/// Where a registration is made: for the person on every project, or for
/// the project folder in its shared `.mcp.json`. `Local` is Claude Code's
/// own per-folder entry in the person's file, read only to name one that
/// takes precedence.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    User,
    Project,
    Local,
}

impl Scope {
    /// `--scope`: user or project.
    pub fn parse(word: &str) -> Result<Scope, String> {
        match word {
            "user" => Ok(Scope::User),
            "project" => Ok(Scope::Project),
            other => Err(format!("usage: --scope is user or project, not `{other}`")),
        }
    }

    fn word(self) -> &'static str {
        match self {
            Scope::User => "user",
            Scope::Project => "project",
            Scope::Local => "local",
        }
    }
}

/// The launch flags, spelled as `gridpnt mcp` spells them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub content: bool,
    pub deny_queries: bool,
    pub deny_spend: bool,
    /// As the person wrote it, already checked as a size.
    pub budget: Option<String>,
}

/// What `install` does: look, or register (replacing a different
/// registration only when asked).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Print,
    Register { replace: bool },
}

/// The server's name in the harness: `gridpnt` for the unpinned server,
/// one per connection for a pinned one.
fn server_name(connection: Option<&str>) -> String {
    let Some(connection) = connection else {
        return "gridpnt".into();
    };
    let safe: String = connection
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("gridpnt-{safe}")
}

/// `gridpnt mcp [CONNECTION]` with the launch flags, always in one order,
/// so the same request gives the same line.
fn launch_line(connection: Option<&str>, launch: &Launch) -> Vec<String> {
    let mut words = vec!["gridpnt".to_string(), "mcp".into()];
    words.extend(connection.map(str::to_string));
    for (on, flag) in [
        (launch.content, "--allow-content"),
        (launch.deny_queries, "--deny-queries"),
        (launch.deny_spend, "--deny-spend"),
    ] {
        if on {
            words.push(flag.into());
        }
    }
    if let Some(budget) = &launch.budget {
        words.extend(["--budget".into(), budget.clone()]);
    }
    words
}

/// The plan: what would be registered, in the family's JSON shape
/// (`target`, `scope`, `line`, `command`, `allowance`), with gridpnt's own
/// fields beside it. A connection without `--scope` is this folder's.
pub fn plan(target: &str, connection: Option<&str>, launch: &Launch, scope: Option<Scope>) -> Result<Json, String> {
    if !TARGETS.contains(&target) {
        return Err(format!(
            "usage: there is no install target `{target}`; the targets are {}",
            TARGETS.join(", ")
        ));
    }
    let scope = scope.unwrap_or(if connection.is_some() {
        Scope::Project
    } else {
        Scope::User
    });
    let name = server_name(connection);
    let launch_words = launch_line(connection, launch);
    let mut out = json!({
        "target": target,
        "connection": connection,
        "name": name,
        "scope": scope.word(),
        "launch": launch_words,
        "allowance": Json::Null,
        "notes": [],
    });
    if target == "mcp-claude-code" {
        let mut command = vec![
            "claude".to_string(),
            "mcp".into(),
            "add".into(),
            "--scope".into(),
            scope.word().into(),
        ];
        command.extend([name.clone(), "--".into()]);
        command.extend(launch_words.iter().cloned());
        out["line"] = json!(command.join(" "));
        out["command"] = json!(command);
        out["how"] = json!(match scope {
            Scope::User => "every session of yours can use it",
            _ => "sessions in this project folder can use it",
        });
    } else {
        // opencode runs the launch line itself, from its own config file.
        out["line"] = json!(launch_words.join(" "));
        out["command"] = json!(launch_words);
        out["config"] = json!({ "mcp": { &name: { "type": "local", "command": launch_words, "enabled": true } } });
        out["how"] = json!(if scope == Scope::User {
            "merge into opencode.json in your opencode config folder (~/.config/opencode)"
        } else {
            "merge into opencode.json in the project folder"
        });
    }
    if launch.content {
        out["allowance"] = json!(format!(
            "gridpnt config set {} --allow content",
            connection.unwrap_or("NAME")
        ));
        out["allowance_how"] = json!(match connection {
            Some(_) => "once, at a terminal: it asks you to type the connection's name",
            None => "once per connection an agent may read, at a terminal: it asks you to type the connection's name",
        });
    }
    if let (Some(connection), Scope::User) = (connection, scope) {
        out["notes"] = json!([format!(
            "Every session of yours will then serve the connection {connection} alone, through {name}."
        )]);
    }
    Ok(out)
}

/// Look or register: the plan with `status`, `existing` and `said` filled
/// in, and whether it succeeded. `folder` is where the harness's file for
/// this scope is (the project folder, or opencode's own); `here` is the
/// folder install runs in; `home` holds Claude Code's `.claude.json`.
pub fn finish(plan: &Json, mode: Mode, folder: &Path, here: &Path, home: Option<&Path>) -> (Json, bool) {
    let mut out = plan.clone();
    out["existing"] = Json::Null;
    out["said"] = Json::Null;
    let name = plan["name"].as_str().unwrap_or_default().to_string();
    let scope = Scope::parse(plan["scope"].as_str().unwrap_or_default()).unwrap_or(Scope::User);
    let line = plan["line"].as_str().unwrap_or_default().to_string();
    let launch: Vec<String> = words(&plan["launch"]);
    let opencode = plan["target"] == "mcp-opencode";
    let harness = if opencode { "OpenCode" } else { "Claude Code" };
    let at = format!("{harness} at {} scope", scope.word());

    // What is there already, read from the harness's own files.
    let existing: Option<Vec<String>> = if opencode {
        read_json(&folder.join("opencode.json"))["mcp"]
            .get(&name)
            .map(|entry| words(&entry["command"]))
    } else {
        let claude = ClaudeConfig::read(here, home);
        let mut notes = words(&out["notes"]);
        notes.extend(claude.taking_precedence(&name, scope));
        out["notes"] = json!(notes);
        claude.entry(&name, scope).map(claude_entry_words)
    };
    let same = existing.as_ref() == Some(&launch);
    let different = existing.as_ref().filter(|_| !same).map(|w| w.join(" "));
    out["existing"] = json!(different);

    let (status, said, ok) = match (mode, &different) {
        (Mode::Print, _) => {
            let said = if same {
                Some(format!(
                    "{name} is already registered exactly so with {at}; registering would change nothing."
                ))
            } else {
                different.as_ref().map(|old| {
                    format!(
                        "{name} is already registered with {at} as `{old}`; registering this would be refused unless --replace."
                    )
                })
            };
            ("printed", said, true)
        }
        (Mode::Register { .. }, _) if same => (
            "unchanged",
            Some(format!(
                "{name} is already registered with {at}, exactly so; nothing changed."
            )),
            true,
        ),
        (Mode::Register { replace: false }, Some(old)) => (
            "refused",
            Some(format!(
                "{name} is already registered with {at} as `{old}`, not as below; nothing changed: install again with --replace to replace it at that scope."
            )),
            false,
        ),
        (Mode::Register { replace }, _) => {
            let replacing = replace && different.is_some();
            let done = if opencode {
                merge_opencode(folder, &name, &plan["config"]["mcp"][&name])
            } else {
                let add = words(&plan["command"]);
                let remove = ["claude", "mcp", "remove", "--scope", scope.word(), &name].map(String::from);
                let steps: Vec<&[String]> = if replacing { vec![&remove, &add] } else { vec![&add] };
                steps.into_iter().try_for_each(|step| run_claude(step, here))
            };
            match done {
                Ok(()) => {
                    let how = plan["how"].as_str().unwrap_or_default();
                    if replacing {
                        ("replaced", Some(format!("Replaced {name} with {at}: {how}.")), true)
                    } else {
                        ("registered", Some(format!("Registered {name} with {at}: {how}.")), true)
                    }
                }
                Err(why) => ("printed", Some(why), false),
            }
        }
    };
    out["status"] = json!(status);
    out["said"] = json!(said);
    if !line.is_empty() {
        out["line"] = json!(line);
    }
    (out, ok)
}

fn words(value: &Json) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w.as_str().map(str::to_string))
        .collect()
}

fn read_json(file: &Path) -> Json {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Json::Null)
}

/// The outcome as a person reads it: every line to paste, or that install
/// ran, alone on its line; everything else after `#`.
pub fn as_text(out: &Json) -> String {
    let mut text = String::new();
    let comment = |text: &mut String, line: &str| text.push_str(&format!("# {line}\n"));
    if let Some(said) = out["said"].as_str() {
        for line in said.lines() {
            comment(&mut text, line);
        }
    }
    for note in words(&out["notes"]) {
        comment(&mut text, &note);
    }
    let status = out["status"].as_str().unwrap_or_default();
    if status != "unchanged" {
        let ran = matches!(status, "registered" | "replaced");
        if out["target"] == "mcp-opencode" {
            let how = out["how"].as_str().unwrap_or_default();
            comment(
                &mut text,
                &if ran {
                    format!("Merged ({how}):")
                } else {
                    format!("To register, {how}:")
                },
            );
            text.push_str(&serde_json::to_string_pretty(&out["config"]).unwrap_or_default());
            text.push('\n');
        } else {
            if !ran {
                let how = match out["scope"].as_str() {
                    Some("user") => "run this once, anywhere: every session of yours can then use it",
                    _ => "run this in the project folder",
                };
                comment(&mut text, &format!("Register the server ({how}):"));
            }
            text.push_str(out["line"].as_str().unwrap_or_default());
            text.push('\n');
        }
    }
    if let Some(allowance) = out["allowance"].as_str() {
        comment(
            &mut text,
            &format!(
                "Then allow content ({}):",
                out["allowance_how"].as_str().unwrap_or_default()
            ),
        );
        text.push_str(allowance);
        text.push('\n');
    }
    text
}

fn run_claude(words: &[String], folder: &Path) -> Result<(), String> {
    let status = crate::host_program::command(&words[0])
        .and_then(|mut command| command.args(&words[1..]).current_dir(folder).status())
        .map_err(|e| {
            format!("`claude` could not be started ({e}), so nothing was registered: run this line yourself.")
        })?;
    if !status.success() {
        return Err(format!(
            "`{}` exited with {status}, so it may not be registered.",
            words.join(" ")
        ));
    }
    Ok(())
}

/// What Claude Code has registered, from its own files: the person's
/// `.claude.json` (user scope, and local scope per folder) and the
/// folder's `.mcp.json` (project scope). Never found by starting a server.
/// A file it cannot read counts as holding nothing.
struct ClaudeConfig {
    user: Json,
    local: Json,
    project: Json,
}

impl ClaudeConfig {
    fn read(folder: &Path, home: Option<&Path>) -> ClaudeConfig {
        let person = home
            .map(|home| read_json(&home.join(".claude.json")))
            .unwrap_or(Json::Null);
        let here = same_folder_key(folder);
        let local = person["projects"]
            .as_object()
            .and_then(|projects| projects.iter().find(|(key, _)| same_folder_key(Path::new(key)) == here))
            .map(|(_, project)| project["mcpServers"].clone())
            .unwrap_or(Json::Null);
        ClaudeConfig {
            user: person["mcpServers"].clone(),
            local,
            project: read_json(&folder.join(".mcp.json"))["mcpServers"].clone(),
        }
    }

    fn entry(&self, name: &str, scope: Scope) -> Option<&Json> {
        let servers = match scope {
            Scope::User => &self.user,
            Scope::Project => &self.project,
            Scope::Local => &self.local,
        };
        servers.get(name).filter(|entry| entry.is_object())
    }

    /// One sentence for each entry of `name` in a scope that wins over
    /// `scope` in this folder: local, then project, then user.
    fn taking_precedence(&self, name: &str, scope: Scope) -> Vec<String> {
        let mut notes = Vec::new();
        if scope != Scope::Local && self.entry(name, Scope::Local).is_some() {
            notes.push(format!(
                "A local entry for {name} in this folder, in your .claude.json, takes precedence here and was left alone."
            ));
        }
        if scope == Scope::User && self.entry(name, Scope::Project).is_some() {
            notes.push(format!(
                "A per-project entry for {name} in this folder's .mcp.json takes precedence here and was left alone."
            ));
        }
        notes
    }
}

/// A folder as Claude Code keys it, made comparable: resolved where it
/// exists (macOS's /var is /private/var), forward slashes, no trailing
/// slash, and on Windows without regard to case or the \\?\ prefix.
fn same_folder_key(folder: &Path) -> String {
    let resolved = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let key = resolved.to_string_lossy().replace('\\', "/");
    let key = key.strip_prefix("//?/").unwrap_or(&key);
    let key = key.trim_end_matches('/');
    if cfg!(windows) {
        key.to_lowercase()
    } else {
        key.to_string()
    }
}

/// A Claude Code entry as the launch words: the program's bare name, then
/// its arguments.
fn claude_entry_words(entry: &Json) -> Vec<String> {
    let command = entry["command"].as_str().unwrap_or_default();
    let program = Path::new(command)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(command)
        .to_string();
    let mut out = vec![program];
    out.extend(words(&entry["args"]));
    out
}

/// Merge the server into `opencode.json` in `folder`, keeping the rest.
fn merge_opencode(folder: &Path, name: &str, server: &Json) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
    let file = folder.join("opencode.json");
    let mut config: Json = match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is not JSON: {e}", file.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    let Some(fields) = config.as_object_mut() else {
        return Err(format!("{} does not hold a JSON object", file.display()));
    };
    let servers = fields.entry("mcp").or_insert_with(|| json!({}));
    let Some(servers) = servers.as_object_mut() else {
        return Err(format!("`mcp` in {} is not an object", file.display()));
    };
    servers.insert(name.to_string(), server.clone());
    let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
    std::fs::write(&file, text + "\n").map_err(|e| format!("cannot write {}: {e}", file.display()))
}
