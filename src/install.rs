//! `gridpnt install TARGET [CONNECTION]`: how to register `gridpnt mcp`
//! with an agent harness (IFACE-010), in the one form every datapnt tool
//! shares (IFACE-041, convention A21). With no connection it is one
//! registration for the person, serving every connection they set up,
//! once per machine (IFACE-039); with one, the server is pinned to it.
//!
//! Launch flags are spelled as `gridpnt mcp` spells them and go into the
//! launch line unchanged. Without `--run` it prints the line, and the
//! person's own allowance line when content is asked for, and changes
//! nothing. `--run` performs exactly that line: it never gives the
//! allowance, which only the person gives at a terminal. An existing
//! registration, read from the harness's own config, is reported when it
//! is the same, refused when it differs unless `--replace`, and named when
//! one in another scope takes precedence in this folder.

use std::path::Path;

use serde_json::{Value as Json, json};

pub const TARGETS: &[&str] = &["mcp-claude-code", "mcp-opencode"];

/// Where a registration is made: for the person on every project, for the
/// project folder in its shared file, or (a pinned server, as it always
/// was) for this folder alone in the person's own file.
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

fn registration(target: &str, name: &str, line: &[String], scope: Scope) -> Json {
    match target {
        "mcp-claude-code" => {
            let mut command = vec!["claude".to_string(), "mcp".into(), "add".into()];
            // A pinned server keeps the line it always had: claude's own
            // default scope, local to the folder.
            if scope != Scope::Local {
                command.extend(["--scope".into(), scope.word().into()]);
            }
            command.extend([name.to_string(), "--".into()]);
            command.extend(line.iter().cloned());
            let how = match scope {
                Scope::User => "run this once, anywhere: every session of yours can then use it",
                _ => "run this in the project folder",
            };
            json!({ "how": how, "command": command })
        }
        _ => {
            let how = if scope == Scope::User {
                "merge into opencode.json in your opencode config folder (~/.config/opencode): every session of yours can then use it"
            } else {
                "merge into opencode.json in the project folder"
            };
            json!({
                "how": how,
                "config": { "mcp": { name: { "type": "local", "command": line, "enabled": true } } },
            })
        }
    }
}

/// What `install` prints: the registration, and the person's allowance
/// line when content is asked for.
pub fn snippet(target: &str, connection: Option<&str>, launch: &Launch, scope: Scope) -> Result<Json, String> {
    if !TARGETS.contains(&target) {
        return Err(format!(
            "usage: there is no install target `{target}`; the targets are {}",
            TARGETS.join(", ")
        ));
    }
    let scope = if connection.is_some() { Scope::Local } else { scope };
    let name = server_name(connection);
    let line = launch_line(connection, launch);
    let mut out = json!({
        "target": target,
        "connection": connection,
        "scope": scope.word(),
        "name": name,
        "launch": line,
        "register": registration(target, &name, &line, scope),
    });
    if launch.content {
        let how = match connection {
            Some(_) => "once, at a terminal: it asks you to type the connection's name",
            None => "once per connection an agent may read, at a terminal: it asks you to type the connection's name",
        };
        out["allowance"] = json!({
            "how": how,
            "command": ["gridpnt", "config", "set", connection.unwrap_or("NAME"), "--allow", "content"],
        });
    }
    Ok(out)
}

fn joined(value: &Json) -> String {
    value
        .as_array()
        .map(|words| words.iter().filter_map(Json::as_str).collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// The registration as one line, or the opencode block.
fn register_text(register: &Json) -> String {
    match register.get("command") {
        Some(words) => joined(words),
        None => serde_json::to_string_pretty(&register["config"]).unwrap_or_default(),
    }
}

/// The snippet as a person reads it: the line, then the allowance line,
/// each under a comment.
pub fn as_text(snippet: &Json) -> String {
    let mut text = format!(
        "# Register the server ({}):\n{}\n",
        snippet["register"]["how"].as_str().unwrap_or_default(),
        register_text(&snippet["register"])
    );
    if let Some(allowance) = snippet.get("allowance") {
        text.push_str(&format!(
            "# Then allow content ({}):\n{}\n",
            allowance["how"].as_str().unwrap_or_default(),
            joined(&allowance["command"])
        ));
    }
    text
}

/// Register for real (`--run`) in `folder`: exactly the printed line, after
/// reading what is registered already. `home` holds Claude Code's own
/// file. The allowance is never given here.
pub fn run(snippet: &Json, folder: &Path, home: Option<&Path>, replace: bool) -> Result<Json, String> {
    let name = snippet["name"].as_str().unwrap_or_default();
    let scope = Scope::parse(snippet["scope"].as_str().unwrap_or_default()).unwrap_or(Scope::Local);
    let line: Vec<String> = snippet["launch"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w.as_str().map(str::to_string))
        .collect();
    let register = &snippet["register"];
    let mut done = json!({ "registered": name, "target": snippet["target"], "scope": scope.word() });
    let status = if let Some(words) = register["command"].as_array() {
        let words: Vec<&str> = words.iter().filter_map(Json::as_str).collect();
        let claude = ClaudeConfig::read(folder, home);
        done["notes"] = json!(claude.taking_precedence(name, scope));
        match claude.entry(name, scope) {
            Some(existing) if same_claude_entry(existing, &line) => "already",
            Some(existing) => {
                if !replace {
                    return Err(different(name, scope, &claude_entry_text(existing), &words.join(" ")));
                }
                let remove = ["claude", "mcp", "remove", "--scope", scope.word(), name];
                run_claude(&remove, folder, &words.join(" "))?;
                run_claude(&words, folder, &words.join(" "))?;
                "replaced"
            }
            None => {
                run_claude(&words, folder, &words.join(" "))?;
                "registered"
            }
        }
    } else {
        merge_opencode(folder, name, &register["config"]["mcp"][name], replace)?
    };
    done["status"] = json!(status);
    if let Some(allowance) = snippet.get("allowance") {
        done["allowance"] = allowance.clone();
    }
    Ok(done)
}

/// One sentence for what `run` did.
pub fn said(done: &Json) -> String {
    let name = done["registered"].as_str().unwrap_or_default();
    let harness = if done["target"] == "mcp-opencode" {
        "OpenCode"
    } else {
        "Claude Code"
    };
    let scope = done["scope"].as_str().unwrap_or_default();
    let reach = match scope {
        "user" => "every session of yours can use it",
        "project" => "sessions in this project folder can use it",
        _ => "sessions in this folder can use it",
    };
    match done["status"].as_str() {
        Some("already") => {
            format!("{name} is already registered with {harness} at {scope} scope, exactly so; nothing changed.")
        }
        Some("replaced") => format!("Replaced {name} with {harness} at {scope} scope: {reach}."),
        _ => format!("Registered {name} with {harness} at {scope} scope: {reach}."),
    }
}

fn different(name: &str, scope: Scope, existing: &str, new: &str) -> String {
    format!(
        "{name} is already registered at {} scope as `{existing}`, not as `{new}`; nothing changed: \
         install again with --replace to replace it at that scope",
        scope.word()
    )
}

fn run_claude(words: &[&str], folder: &Path, line: &str) -> Result<(), String> {
    let status = crate::host_program::command(words[0])
        .and_then(|mut command| command.args(&words[1..]).current_dir(folder).status())
        .map_err(|e| {
            format!("`claude` could not be started ({e}), so nothing was registered; run this line yourself:\n{line}")
        })?;
    if !status.success() {
        return Err(format!("{} exited with {status}", words.join(" ")));
    }
    Ok(())
}

/// What Claude Code has registered, from its own files: the person's
/// `.claude.json` (user scope, and local scope per folder) and the
/// folder's `.mcp.json` (project scope). A file it cannot read counts as
/// holding nothing: this only decides what to say before running.
struct ClaudeConfig {
    user: Json,
    local: Json,
    project: Json,
}

impl ClaudeConfig {
    fn read(folder: &Path, home: Option<&Path>) -> ClaudeConfig {
        let read = |file: &Path| -> Json {
            std::fs::read_to_string(file)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(Json::Null)
        };
        let person = home.map(|home| read(&home.join(".claude.json"))).unwrap_or(Json::Null);
        let here = same_folder_key(folder);
        let local = person["projects"]
            .as_object()
            .and_then(|projects| projects.iter().find(|(key, _)| same_folder_key(Path::new(key)) == here))
            .map(|(_, project)| project["mcpServers"].clone())
            .unwrap_or(Json::Null);
        ClaudeConfig {
            user: person["mcpServers"].clone(),
            local,
            project: read(&folder.join(".mcp.json"))["mcpServers"].clone(),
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

fn same_claude_entry(entry: &Json, line: &[String]) -> bool {
    let command = entry["command"].as_str().unwrap_or_default();
    let args: Vec<&str> = entry["args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .collect();
    let program = Path::new(command)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    program == line[0] && args == line[1..].iter().map(String::as_str).collect::<Vec<_>>()
}

fn claude_entry_text(entry: &Json) -> String {
    let mut words = vec![entry["command"].as_str().unwrap_or_default().to_string()];
    words.extend(
        entry["args"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| w.as_str().map(str::to_string)),
    );
    words.join(" ")
}

/// Merge the server into `opencode.json` in `folder`, keeping the rest.
fn merge_opencode(folder: &Path, name: &str, server: &Json, replace: bool) -> Result<&'static str, String> {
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
    let status = match servers.get(name) {
        Some(existing) if existing["command"] == server["command"] => return Ok("already"),
        Some(existing) if !replace => {
            return Err(format!(
                "{name} is already in {} as `{}`, not as `{}`; nothing changed: install again with --replace to replace it",
                file.display(),
                joined(&existing["command"]),
                joined(&server["command"])
            ));
        }
        Some(_) => "replaced",
        None => "registered",
    };
    servers.insert(name.to_string(), server.clone());
    let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
    std::fs::write(&file, text + "\n").map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    Ok(status)
}
