//! `gridpnt install TARGET CONNECTION`: how to register `gridpnt mcp` for
//! one connection with an agent harness (IFACE-010, convention §4).
//!
//! It prints the registration, with and without powers. With powers it
//! prints both halves together: the launch flags, and the allowance in
//! the person's own connections.ini, which only the person gives, typing
//! the connection's name at a terminal. Only `--run` registers anything,
//! and even then the allowance stays the person's to give.

use std::path::Path;
use std::process::Command;

use serde_json::{Value as Json, json};

use crate::config::Powers;

pub const TARGETS: &[&str] = &["mcp-claude-code", "mcp-opencode"];

/// The server's name in the harness: one per connection.
fn server_name(connection: &str) -> String {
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

/// `gridpnt mcp CONNECTION` with the flags for `powers`.
fn launch(connection: &str, powers: &Powers) -> Vec<String> {
    let mut words = vec!["gridpnt".to_string(), "mcp".into(), connection.into()];
    words.extend(powers.names().iter().map(|name| format!("--allow-{name}")));
    words
}

fn registration(target: &str, connection: &str, powers: &Powers) -> Json {
    let name = server_name(connection);
    match target {
        "mcp-claude-code" => {
            let mut command = vec!["claude".to_string(), "mcp".into(), "add".into(), name, "--".into()];
            command.extend(launch(connection, powers));
            json!({ "how": "run this in the project folder", "command": command })
        }
        _ => json!({
            "how": "merge into opencode.json in the project folder",
            "config": { "mcp": { name: { "type": "local", "command": launch(connection, powers), "enabled": true } } },
        }),
    }
}

/// What to run or add for `target`: the registration with the powers
/// asked for, the allowance those need, and the registration without any.
pub fn snippet(target: &str, connection: &str, powers: &Powers) -> Result<Json, String> {
    if !TARGETS.contains(&target) {
        return Err(format!(
            "usage: there is no install target `{target}`; the targets are {}",
            TARGETS.join(", ")
        ));
    }
    let mut out = json!({
        "target": target,
        "connection": connection,
        "register": registration(target, connection, powers),
    });
    if powers.names().is_empty() {
        out["with_powers"] = json!(
            "install again with --allow content,queries,spend (or fewer) for the flags and the allowance they need"
        );
    } else {
        out["allowance"] = json!({
            "how": "once, at a terminal: it asks you to type the connection's name, and --allow is the whole list",
            "command": ["gridpnt", "config", "set", connection, "--allow", powers.names().join(",")],
        });
        out["without_powers"] = registration(target, connection, &Powers::default());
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
        let status = Command::new(words[0])
            .args(&words[1..])
            .current_dir(folder)
            .status()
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
