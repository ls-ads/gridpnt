//! Model Context Protocol (MCP) server over stdio. (AGENT-001..AGENT-008)
//!
//! Speaks newline-delimited JSON-RPC 2.0 on stdin/stdout. This module never
//! touches a database backend, raw query values, or raw database error strings
//! directly — every call passes through `privacy::AgentSession`, which enforces
//! read-only, privacy mode, comment stripping, and audit logging.

use std::io::{self, BufRead, Write};

use serde_json::{Value as Json, json};

use crate::operations;
use crate::privacy::{AgentSession, SafeError};

mod sessions;
pub use sessions::Sessions;

/// What an MCP server serves: one pinned connection, or every connection
/// the person allowed an agent, each call naming its own (IFACE-039).
pub trait Served {
    /// The session a call goes to, taking `connection` out of its
    /// arguments where the server serves more than one; or the one
    /// sentence the agent gets instead.
    fn session_for(&mut self, args: &mut Json) -> Result<&mut AgentSession, String>;
    /// What `initialize` and `server/discover` tell the agent.
    fn instructions(&self) -> String;
    /// The tools `tools/list` shows.
    fn tools(&self) -> Vec<Json>;
    /// Who the audit log says acted, from what the client calls itself.
    fn set_actor(&mut self, actor: String);
}

impl Served for AgentSession {
    fn session_for(&mut self, _: &mut Json) -> Result<&mut AgentSession, String> {
        Ok(self)
    }
    fn instructions(&self) -> String {
        instructions(self)
    }
    fn tools(&self) -> Vec<Json> {
        listed_tools(self)
    }
    fn set_actor(&mut self, actor: String) {
        AgentSession::set_actor(self, actor);
    }
}

/// The versions a client asks for with `initialize` (convention 7.2).
const SUPPORTED_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// What an unknown version falls back to (convention A7).
const DEFAULT_PROTOCOL_VERSION: &str = "2025-11-25";
/// The stateless versions: no `initialize`, each request names its version
/// and client in `_meta`, and `server/discover` says what the server is.
const STATELESS_VERSIONS: &[&str] = &["2026-07-28"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const SERVER_KEY: &str = "io.modelcontextprotocol/serverInfo";
const CLIENT_KEY: &str = "io.modelcontextprotocol/clientInfo";
/// How long a client may keep `server/discover` and `tools/list`: the
/// tools never change while the server runs.
const LIST_TTL_MS: u64 = 3_600_000;
const UNSUPPORTED_VERSION: i64 = -32022;

/// Serve MCP requests on standard input/output until stdin reaches EOF.
pub fn run(mut server: impl Served) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve(&mut server, stdin.lock(), stdout.lock())
}

/// Serve MCP requests from `input` and write responses to `output`.
pub fn serve(session: &mut impl Served, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        let read = input.read_line(&mut line)?;
        if read == 0 {
            return Ok(());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let request: Json = match serde_json::from_str(trimmed) {
            Ok(val) => val,
            Err(err) => {
                write_json(
                    &mut output,
                    &rpc_error(Json::Null, -32700, &format!("parse error: {err}")),
                )?;
                continue;
            }
        };
        if let Some(reply) = handle_request(session, &request) {
            write_json(&mut output, &reply)?;
        }
    }
}

fn write_json(output: &mut impl Write, value: &Json) -> io::Result<()> {
    serde_json::to_writer(&mut *output, value).map_err(io::Error::other)?;
    output.write_all(b"\n")?;
    output.flush()
}

/// Handle one JSON-RPC message. Returns `None` for notifications (no `id`).
fn handle_request(session: &mut impl Served, request: &Json) -> Option<Json> {
    let id = request.get("id").cloned();
    let Some(method) = request.get("method").and_then(Json::as_str) else {
        return id.map(|id| rpc_error(id, -32600, "invalid request: missing method"));
    };

    // Notifications carry no `id` and must never produce a response.
    let id = id?;
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));

    if let Some(version) = params.pointer("/_meta").and_then(|meta| meta.get(VERSION_KEY)) {
        return Some(stateless(session, id, method, version, &params));
    }

    match method {
        "initialize" => Some(rpc_ok(id, initialize(session, &params))),
        "ping" => Some(rpc_ok(id, json!({}))),
        "tools/list" => Some(rpc_ok(id, json!({ "tools": session.tools() }))),
        "tools/call" => Some(call_tool(session, id, &params)),
        _ => Some(rpc_error(id, -32601, &format!("method not found: {method}"))),
    }
}

/// A request in a stateless version: it carries its version and client, and
/// every result says it is complete and which server gave it.
fn stateless(session: &mut impl Served, id: Json, method: &str, version: &Json, params: &Json) -> Json {
    if !version.as_str().is_some_and(|v| STATELESS_VERSIONS.contains(&v)) {
        return json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": UNSUPPORTED_VERSION,
                "message": format!("gridpnt does not speak protocol version {version}"),
                "data": { "supported": STATELESS_VERSIONS, "requested": version }
            }
        });
    }
    let client = params
        .pointer("/_meta")
        .and_then(|meta| meta.get(CLIENT_KEY))
        .and_then(|info| info.get("name"))
        .and_then(Json::as_str);
    session.set_actor(crate::audit::mcp_actor(client));
    let mut reply = match method {
        "server/discover" => rpc_ok(
            id,
            json!({
                "supportedVersions": STATELESS_VERSIONS,
                "capabilities": { "tools": { "listChanged": false } },
                "instructions": session.instructions(),
                "ttlMs": LIST_TTL_MS,
                "cacheScope": "public"
            }),
        ),
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => rpc_ok(
            id,
            json!({ "tools": session.tools(), "ttlMs": LIST_TTL_MS, "cacheScope": "private" }),
        ),
        "tools/call" => call_tool(session, id, params),
        _ => return rpc_error(id, -32601, &format!("method not found: {method}")),
    };
    if let Some(result) = reply.get_mut("result").and_then(Json::as_object_mut) {
        result.insert("resultType".into(), json!("complete"));
        result.insert("_meta".into(), json!({ SERVER_KEY: server_info() }));
    }
    reply
}

fn server_info() -> Json {
    json!({ "name": "gridpnt", "version": env!("CARGO_PKG_VERSION") })
}

fn initialize(session: &mut impl Served, params: &Json) -> Json {
    // The audit log names the client by what it calls itself (A10).
    let client = params.pointer("/clientInfo/name").and_then(Json::as_str);
    session.set_actor(crate::audit::mcp_actor(client));
    let requested = params.get("protocolVersion").and_then(Json::as_str);
    let version = requested
        .filter(|v| SUPPORTED_VERSIONS.contains(v))
        .unwrap_or(DEFAULT_PROTOCOL_VERSION);

    json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": {}
        },
        "serverInfo": server_info(),
        "instructions": session.instructions()
    })
}

/// What gridpnt is, what to call first, and every power, granted or not,
/// so the agent knows what it may ask the person for (IFACE-029).
fn instructions(session: &AgentSession) -> String {
    let env_note = match session.env() {
        Some(env) => format!(" [{env}]"),
        None => String::new(),
    };
    let powers = session.powers();
    let state = |held: bool| if held { "granted" } else { "not granted" };
    format!(
        "gridpnt is the person's one door to their databases: it reads the catalog, profiles tables and \
         queues statements for the person to review, and never writes. Connected read-only to '{}'{env_note}. \
         Start with status, then list_catalog or search_catalog, then show_table; \
         profile_table, check_key and check_duplicates count without returning values; add_proposal queues a \
         statement for the person to review and never runs it; check_query and format_query look at a statement \
         without running it. Powers: content {} (cell values, comments and \
         database errors; without it only names, types, keys, counts and result shapes), queries {} (run_query), \
         spend {} (operations that cost money, each with confirm: true). Content is granted only by the \
         person, with --allow-content and the connection's `gridpnt config set NAME --allow content`; queries and \
         spend are on unless the person denies them with --deny-queries, --deny-spend or \
         `gridpnt config set NAME --deny ...`. An agent never writes to a database.",
        session.connection(),
        state(powers.content),
        state(powers.queries),
        state(powers.spend),
    )
}

fn call_tool(server: &mut impl Served, id: Json, params: &Json) -> Json {
    let Some(name) = params.get("name").and_then(Json::as_str) else {
        return rpc_error(id, -32602, "missing tool name");
    };
    let mut args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    if !args.is_object() {
        return rpc_error(id, -32602, "tool arguments must be a JSON object");
    }
    let Some(op) = operations::by_tool(name) else {
        let message = match operations::renamed_tool(name) {
            Some(now) => format!("there is no tool `{name}`; it is now `{now}`"),
            None => format!("there is no tool `{name}`"),
        };
        return rpc_error(id, -32602, &message);
    };

    let answer = |sentence: &str| json!({ "content": [{ "type": "text", "text": sentence }], "isError": true });
    let session = match server.session_for(&mut args) {
        Ok(session) => session,
        Err(sentence) => return rpc_ok(id, answer(&sentence)),
    };
    if let Some(sentence) = session.stopped_by() {
        return rpc_ok(id, answer(sentence));
    }
    let outcome = operations::check_arguments(op, &args)
        .and_then(|()| operations::run(session, op, &args))
        .and_then(|value| {
            serde_json::to_string(&value).map_err(|e| SafeError::own(format!("serialization error: {e}")))
        });

    match outcome {
        Ok(text) => rpc_ok(
            id,
            json!({
                "content": [{ "type": "text", "text": text }],
                "isError": false
            }),
        ),
        Err(error) => rpc_ok(
            id,
            json!({
                "content": [{ "type": "text", "text": error.as_str() }],
                "isError": true
            }),
        ),
    }
}
fn rpc_ok(id: Json, result: Json) -> Json {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn rpc_error(id: Json, code: i64, message: &str) -> Json {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

/// The tools `tools/list` shows: every operation, whatever the powers, so
/// the list never changes; a call that needs a power not granted is
/// refused by the power's name (convention §7.8).
pub fn listed_tools(session: &AgentSession) -> Vec<Json> {
    tools(session.reaches_network())
}

/// Every operation as an MCP tool, for a database across a network or not;
/// those that are the person's alone are not tools (convention §9).
pub fn tools(network: bool) -> Vec<Json> {
    operations::OPERATIONS
        .iter()
        .filter(|op| op.command_only.is_none())
        .map(|op| op.tool_json(network))
        .collect()
}
