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

const SUPPORTED_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// What an unknown version falls back to (convention A7).
const DEFAULT_PROTOCOL_VERSION: &str = "2025-11-25";

/// Serve MCP requests on standard input/output until stdin reaches EOF.
pub fn run(mut session: AgentSession) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve(&mut session, stdin.lock(), stdout.lock())
}

/// Serve MCP requests from `input` and write responses to `output`.
pub fn serve(session: &mut AgentSession, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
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
fn handle_request(session: &mut AgentSession, request: &Json) -> Option<Json> {
    let id = request.get("id").cloned();
    let Some(method) = request.get("method").and_then(Json::as_str) else {
        return id.map(|id| rpc_error(id, -32600, "invalid request: missing method"));
    };

    // Notifications carry no `id` and must never produce a response.
    let id = id?;
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => Some(rpc_ok(id, initialize(session, &params))),
        "ping" => Some(rpc_ok(id, json!({}))),
        "tools/list" => Some(rpc_ok(id, json!({ "tools": listed_tools(session) }))),
        "tools/call" => Some(call_tool(session, id, &params)),
        _ => Some(rpc_error(id, -32601, &format!("method not found: {method}"))),
    }
}

fn initialize(session: &mut AgentSession, params: &Json) -> Json {
    // The audit log names the client by what it calls itself (A10).
    let client = params.pointer("/clientInfo/name").and_then(Json::as_str);
    session.set_actor(crate::audit::mcp_actor(client));
    let requested = params.get("protocolVersion").and_then(Json::as_str);
    let version = requested
        .filter(|v| SUPPORTED_VERSIONS.contains(v))
        .unwrap_or(DEFAULT_PROTOCOL_VERSION);

    let env_note = match session.env() {
        Some(env) => format!(" [{env}]"),
        None => String::new(),
    };
    // Every power, granted or not, so the agent knows what it may ask the
    // person for (IFACE-019).
    let powers = session.powers();
    let state = |held: bool| if held { "granted" } else { "not granted" };
    let instructions = format!(
        "Connected read-only to '{}'{env_note}. Start with list_catalog or search_catalog, then show_table; \
         profile_table, check_key and check_duplicates count without returning values; add_proposal queues a \
         statement for the person to review and never runs it. Powers: content {} (cell values, comments and \
         database errors; without it only names, types, keys, counts and result shapes), queries {} (run_query), \
         spend {} (operations that cost money). Only the person grants powers, with --allow-content, \
         --allow-queries or --allow-spend when starting gridpnt mcp.",
        session.connection(),
        state(powers.content),
        state(powers.queries),
        state(powers.spend),
    );
    json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": {}
        },
        "serverInfo": {
            "name": "gridpnt",
            "version": env!("CARGO_PKG_VERSION")
        },
        "instructions": instructions
    })
}

fn call_tool(session: &mut AgentSession, id: Json, params: &Json) -> Json {
    let Some(name) = params.get("name").and_then(Json::as_str) else {
        return rpc_error(id, -32602, "missing tool name");
    };
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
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
