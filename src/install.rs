//! `gridpnt install TARGET [CONNECTION]`: how to register `gridpnt mcp`
//! with an agent harness (IFACE-010, convention §4). With no connection it
//! is one registration for the person, serving every connection they
//! allowed an agent, once per machine (IFACE-039); with one, the server is
//! pinned to it, for that project.
//!
//! It prints the registration, with and without powers. With powers it
//! prints both halves together: the launch flags, and the allowance in
//! the person's own connections.ini, which only the person gives, typing
//! the connection's name at a terminal. Only `--run` registers anything,
//! and even then the allowance stays the person's to give.

use std::path::Path;

use serde_json::{Value as Json, json};

use crate::config::Powers;

pub const TARGETS: &[&str] = &["mcp-claude-code", "mcp-opencode"];

/// Where a registration is made: for the person, on every project, or for
/// the project folder alone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    User,
    Project,
}

impl Scope {
    pub fn parse(word: &str) -> Result<Scope, String> {
        match word {
            "user" => Ok(Scope::User),
            "project" => Ok(Scope::Project),
            other => Err(format!("usage: --scope is user or project, not `{other}`")),
        }
    }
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

/// `gridpnt mcp [CONNECTION]` with the flags for `powers`.
fn launch(connection: Option<&str>, powers: &Powers) -> Vec<String> {
    let mut words = vec!["gridpnt".to_string(), "mcp".into()];
    words.extend(connection.map(str::to_string));
    words.extend(powers.names().iter().map(|name| format!("--allow-{name}")));
    words
}

fn registration(target: &str, connection: Option<&str>, powers: &Powers, scope: Scope) -> Json {
    let name = server_name(connection);
    // A pinned registration is the project's, as it always was; the
    // unpinned one is the person's unless they ask for the project's.
    let scope = if connection.is_some() { None } else { Some(scope) };
    match target {
        "mcp-claude-code" => {
            let mut command = vec!["claude".to_string(), "mcp".into(), "add".into()];
            let how = match scope {
                Some(Scope::User) => {
                    command.extend(["--scope".into(), "user".into()]);
                    "run this once, anywhere: every session of yours can then use it"
                }
                Some(Scope::Project) => {
                    command.extend(["--scope".into(), "project".into()]);
                    "run this in the project folder"
                }
                None => "run this in the project folder",
            };
            command.extend([name, "--".into()]);
            command.extend(launch(connection, powers));
            json!({ "how": how, "command": command })
        }
        _ => {
            let how = if scope == Some(Scope::User) {
                "merge into opencode.json in your opencode config folder (~/.config/opencode): every session of yours can then use it"
            } else {
                "merge into opencode.json in the project folder"
            };
            json!({
                "how": how,
                "config": { "mcp": { name: { "type": "local", "command": launch(connection, powers), "enabled": true } } },
            })
        }
    }
}

/// What to run or add for `target`: the registration with the powers
/// asked for, the allowance those need, and the registration without any.
pub fn snippet(target: &str, connection: Option<&str>, powers: &Powers, scope: Scope) -> Result<Json, String> {
    if !TARGETS.contains(&target) {
        return Err(format!(
            "usage: there is no install target `{target}`; the targets are {}",
            TARGETS.join(", ")
        ));
    }
    // Queries and spend are on by default (IFACE-040): only content takes
    // a flag and an allowance, so a request for the others asks nothing.
    let powers = &Powers {
        content: powers.content,
        ..Powers::default()
    };
    let mut out = json!({
        "target": target,
        "connection": connection,
        "register": registration(target, connection, powers, scope),
    });
    if powers.names().is_empty() {
        out["with_powers"] = json!(
            "queries and spend are on unless denied (--deny-queries, --deny-spend); install again with \
             --allow content to share cell values too, with the allowance that needs"
        );
    } else {
        let how = match connection {
            Some(_) => "once, at a terminal: it asks you to type the connection's name, and --allow is the whole list",
            None => {
                "once per connection an agent may use, at a terminal: it asks you to type the connection's name, \
                 and --allow is the whole list"
            }
        };
        out["allowance"] = json!({
            "how": how,
            "command": ["gridpnt", "config", "set", connection.unwrap_or("NAME"), "--allow", powers.names().join(",")],
        });
        out["without_powers"] = registration(target, connection, &Powers::default(), scope);
    }
    Ok(out)
}

/// The snippet as a person reads it: shell lines and comments.
pub fn as_text(snippet: &Json) -> String {
    let command = |value: &Json| -> String {
        value
            .as_array()
            .map(|words| words.iter().filter_map(Json::as_str).collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    };
    let register = |value: &Json| -> String {
        match value.get("command") {
            Some(words) => command(words),
            None => serde_json::to_string_pretty(&value["config"]).unwrap_or_default(),
        }
    };
    let mut text = String::new();
    if let Some(allowance) = snippet.get("allowance") {
        text.push_str(&format!(
            "# 1. Allow the powers ({}):\n{}\n# 2. Register the server ({}):\n",
            allowance["how"].as_str().unwrap_or_default(),
            command(&allowance["command"]),
            snippet["register"]["how"].as_str().unwrap_or_default()
        ));
    } else {
        text.push_str(&format!(
            "# Register the server ({}):\n",
            snippet["register"]["how"].as_str().unwrap_or_default()
        ));
    }
    text.push_str(&register(&snippet["register"]));
    text.push('\n');
    if let Some(plain) = snippet.get("without_powers") {
        text.push_str("# Without powers the agent sees names, types, keys and counts:\n");
        for line in register(plain).lines() {
            text.push_str(&format!("#   {line}\n"));
        }
    }
    if let Some(hint) = snippet.get("with_powers").and_then(Json::as_str) {
        text.push_str(&format!("# To grant powers, {hint}.\n"));
    }
    text
}

/// Register for real (`--run`): run `claude mcp add`, or merge the server
/// into `opencode.json` in `folder`. The allowance is never given here.
pub fn run(snippet: &Json, folder: &Path) -> Result<Json, String> {
    let register = &snippet["register"];
    if let Some(words) = register["command"].as_array() {
        let words: Vec<&str> = words.iter().filter_map(Json::as_str).collect();
        let status = crate::host_program::command(words[0])
            .and_then(|mut command| command.args(&words[1..]).current_dir(folder).status())
            .map_err(|e| format!("cannot run {}: {e}; is it installed and on PATH?", words[0]))?;
        if !status.success() {
            return Err(format!("{} exited with {status}", words.join(" ")));
        }
    } else {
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
        for (name, server) in register["config"]["mcp"].as_object().into_iter().flatten() {
            servers.insert(name.clone(), server.clone());
        }
        let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
        std::fs::write(&file, text + "\n").map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    }
    let mut done = json!({ "registered": snippet["connection"], "target": snippet["target"] });
    if let Some(allowance) = snippet.get("allowance") {
        done["allowance"] = allowance.clone();
    }
    Ok(done)
}
