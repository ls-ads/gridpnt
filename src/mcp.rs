//! Model Context Protocol (MCP) server over stdio. (AGENT-001..AGENT-008)
//!
//! Speaks newline-delimited JSON-RPC 2.0 on stdin/stdout. This module never
//! touches a database backend, raw query values, or raw database error strings
//! directly — every call passes through `privacy::AgentSession`, which enforces
//! read-only, privacy mode, comment stripping, and audit logging.

use std::io::{self, BufRead, Write};

use serde::Serialize;
use serde_json::{Value as Json, json};

use crate::config::AgentPolicy;
use crate::privacy::{
    AgentSession, DEFAULT_LIST_LIMIT, DEFAULT_SEARCH_LIMIT, MAX_LIST_LIMIT, MAX_SEARCH_LIMIT, SafeError,
};
use crate::profile::MAX_PROFILE_COLUMNS;

const SUPPORTED_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";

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

fn initialize(session: &AgentSession, params: &Json) -> Json {
    let requested = params.get("protocolVersion").and_then(Json::as_str);
    let version = requested
        .filter(|v| SUPPORTED_VERSIONS.contains(v))
        .unwrap_or(DEFAULT_PROTOCOL_VERSION);

    let policy = session.policy();
    let mode = if policy.privacy {
        "privacy mode ON (no cell values or raw DB errors returned)"
    } else {
        "privacy mode OFF (explicitly enabled in connections.ini)"
    };
    let env_note = match session.env() {
        Some(env) => format!(" [{env}]"),
        None => String::new(),
    };
    let query_note = if policy.queries {
        " Use run_query for read-only SQL."
    } else {
        " Free-form queries are disabled on this connection."
    };
    let instructions = format!(
        "Connected read-only to '{}'{env_note} ({mode}). \
         Use list_catalog, search_catalog, and describe_table to explore schema; \
         profile_table, check_candidate_key, and check_duplicates to profile tables; \
         propose_statement to queue SQL for human review in the TUI (never executed automatically).{query_note}",
        session.connection()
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
    let Some(tool) = all_tools(session).into_iter().find(|tool| tool["name"] == name) else {
        return rpc_error(id, -32602, &format!("unknown tool: {name}"));
    };

    let outcome: Result<String, SafeError> = match check_arguments(&tool["inputSchema"], &args) {
        Err(error) => Err(error),
        Ok(()) => run_tool(session, name, &args),
    };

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

fn run_tool(session: &mut AgentSession, name: &str, args: &Json) -> Result<String, SafeError> {
    match name {
        "list_catalog" => handle_list_catalog(session, args),
        "search_catalog" => handle_search_catalog(session, args),
        "describe_table" => handle_describe_table(session, args),
        "run_query" => handle_run_query(session, args),
        "profile_table" => handle_profile_table(session, args),
        "check_candidate_key" => handle_check_candidate_key(session, args),
        "check_duplicates" => handle_check_duplicates(session, args),
        "propose_statement" => handle_propose_statement(session, args),
        _ => Err(SafeError::own(format!("unknown tool: {name}"))),
    }
}

/// Check a call's arguments against the tool's own input schema, so the
/// schema the client is shown is exactly what is enforced: unknown names,
/// missing required ones and values out of range are refused, never ignored
/// or clamped (convention §7.5). Types are checked again by each handler.
fn check_arguments(schema: &Json, args: &Json) -> Result<(), SafeError> {
    let properties = schema["properties"].as_object().cloned().unwrap_or_default();
    let given = args.as_object().cloned().unwrap_or_default();

    for key in given.keys() {
        if !properties.contains_key(key) {
            let mut valid: Vec<&str> = properties.keys().map(String::as_str).collect();
            valid.sort_unstable();
            return Err(SafeError::own(format!(
                "unknown argument `{key}`; this tool takes {}",
                valid.join(", ")
            )));
        }
    }
    for required in schema["required"].as_array().into_iter().flatten() {
        let key = required.as_str().unwrap_or_default();
        if given.get(key).is_none_or(Json::is_null) {
            return Err(SafeError::own(format!("argument `{key}` is required")));
        }
    }
    for (key, value) in &given {
        let rules = &properties[key];
        if let Some(n) = value.as_u64() {
            let low = rules["minimum"].as_u64();
            let high = rules["maximum"].as_u64();
            if low.is_some_and(|low| n < low) || high.is_some_and(|high| n > high) {
                let range = match (low, high) {
                    (Some(low), Some(high)) => format!("from {low} to {high}"),
                    (Some(low), None) => format!("at least {low}"),
                    (None, Some(high)) => format!("at most {high}"),
                    (None, None) => unreachable!("a bound was broken"),
                };
                return Err(SafeError::own(format!("argument `{key}` is {n}; it must be {range}")));
            }
        }
        if let Some(items) = value.as_array() {
            if rules["minItems"].as_u64().is_some_and(|min| (items.len() as u64) < min) {
                return Err(SafeError::own(format!("argument `{key}` must not be empty")));
            }
            if let Some(max) = rules["maxItems"].as_u64()
                && items.len() as u64 > max
            {
                return Err(SafeError::own(format!(
                    "argument `{key}` has {} items; at most {max} are allowed",
                    items.len()
                )));
            }
        }
        if let Some(text) = value.as_str()
            && rules["minLength"]
                .as_u64()
                .is_some_and(|min| (text.chars().count() as u64) < min)
        {
            return Err(SafeError::own(format!("argument `{key}` must not be empty")));
        }
    }
    Ok(())
}

fn handle_list_catalog(session: &mut AgentSession, args: &Json) -> Result<String, SafeError> {
    let path = optional_string_list(args, "path")?.unwrap_or_default();
    let refresh = optional_bool(args, "refresh")?.unwrap_or(false);
    let limit = optional_usize(args, "limit")?;
    let cursor = optional_str(args, "cursor")?;
    to_compact_json(session.list_catalog(&path, refresh, limit, cursor)?)
}

fn handle_search_catalog(session: &mut AgentSession, args: &Json) -> Result<String, SafeError> {
    let pattern = required_str(args, "pattern")?;
    let scope = optional_string_list(args, "path")?;
    let limit = optional_usize(args, "limit")?;
    let cursor = optional_str(args, "cursor")?;
    to_compact_json(session.search_catalog(pattern, scope.as_deref(), limit, cursor)?)
}

fn handle_describe_table(session: &mut AgentSession, args: &Json) -> Result<String, SafeError> {
    let path = required_string_list(args, "path")?;
    let refresh = optional_bool(args, "refresh")?.unwrap_or(false);
    to_compact_json(session.describe_table(&path, refresh)?)
}

fn handle_run_query(session: &mut AgentSession, args: &Json) -> Result<String, SafeError> {
    let sql = required_str(args, "sql")?;
    to_compact_json(session.run_query(sql)?)
}

fn handle_profile_table(session: &mut AgentSession, args: &Json) -> Result<String, SafeError> {
    let path = required_string_list(args, "path")?;
    let columns = optional_string_list(args, "columns")?;
    to_compact_json(session.profile_table(&path, columns.as_deref())?)
}

fn handle_check_candidate_key(session: &mut AgentSession, args: &Json) -> Result<String, SafeError> {
    let path = required_string_list(args, "path")?;
    let columns = required_string_list(args, "columns")?;
    to_compact_json(session.check_candidate_key(&path, &columns)?)
}

fn handle_check_duplicates(session: &mut AgentSession, args: &Json) -> Result<String, SafeError> {
    let path = required_string_list(args, "path")?;
    let columns = required_string_list(args, "columns")?;
    to_compact_json(session.check_duplicates(&path, &columns)?)
}

fn handle_propose_statement(session: &mut AgentSession, args: &Json) -> Result<String, SafeError> {
    let sql = required_str(args, "sql")?;
    let reason = optional_str(args, "reason")?;
    to_compact_json(session.propose_statement(sql, reason)?)
}

fn to_compact_json(value: impl Serialize) -> Result<String, SafeError> {
    serde_json::to_string(&value).map_err(|e| SafeError::own(format!("serialization error: {e}")))
}

fn optional_str<'a>(args: &'a Json, key: &str) -> Result<Option<&'a str>, SafeError> {
    match args.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| SafeError::own(format!("argument `{key}` must be a string"))),
    }
}

fn required_str<'a>(args: &'a Json, key: &str) -> Result<&'a str, SafeError> {
    args.get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| SafeError::own(format!("argument `{key}` must be a string")))
}

fn required_string_list(args: &Json, key: &str) -> Result<Vec<String>, SafeError> {
    optional_string_list(args, key)?.ok_or_else(|| SafeError::own(format!("argument `{key}` is required")))
}

fn optional_string_list(args: &Json, key: &str) -> Result<Option<Vec<String>>, SafeError> {
    let Some(val) = args.get(key) else { return Ok(None) };
    if val.is_null() {
        return Ok(None);
    }
    let arr = val
        .as_array()
        .ok_or_else(|| SafeError::own(format!("argument `{key}` must be an array of strings")))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| SafeError::own(format!("argument `{key}` must contain only strings")))?;
        out.push(s.to_string());
    }
    Ok(Some(out))
}

fn optional_bool(args: &Json, key: &str) -> Result<Option<bool>, SafeError> {
    let Some(val) = args.get(key) else { return Ok(None) };
    if val.is_null() {
        return Ok(None);
    }
    val.as_bool()
        .map(Some)
        .ok_or_else(|| SafeError::own(format!("argument `{key}` must be a boolean")))
}

fn optional_usize(args: &Json, key: &str) -> Result<Option<usize>, SafeError> {
    let Some(val) = args.get(key) else { return Ok(None) };
    if val.is_null() {
        return Ok(None);
    }
    let n = val
        .as_u64()
        .ok_or_else(|| SafeError::own(format!("argument `{key}` must be a non-negative integer")))?;
    usize::try_from(n)
        .map(Some)
        .map_err(|_| SafeError::own(format!("argument `{key}` is too large")))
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

/// The tools `tools/list` shows. `run_query` is left out while the
/// connection turns free-form queries off.
fn listed_tools(session: &AgentSession) -> Vec<Json> {
    let queries = session.policy().queries;
    all_tools(session)
        .into_iter()
        .filter(|tool| queries || tool["name"] != "run_query")
        .collect()
}

/// Every tool with its input schema and hints. The schemas are the ones
/// `check_arguments` enforces.
fn all_tools(session: &AgentSession) -> Vec<Json> {
    let policy: AgentPolicy = session.policy();
    // A tool that reaches a database over the network is open-world.
    let network = session.reaches_network();
    // Reading the catalog, profiling and queries change nothing and give
    // the same answer when repeated.
    let reads = hints(true, true, network);

    let mut tools = vec![
        json!({
            "name": "list_catalog",
            "description": "List catalog children under a path ([] for top level, [catalog], [catalog, schema], or [catalog, schema, table] for Databricks; [] or [table] for SQLite). Uses the local catalog cache unless refresh=true.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "array", "items": { "type": "string" }, "description": "Catalog path segments; omit or [] for root." },
                    "refresh": { "type": "boolean", "description": "Re-read from the database instead of the cache." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIST_LIMIT, "description": format!("Maximum items to return (default {DEFAULT_LIST_LIMIT}).") },
                    "cursor": { "type": "string", "minLength": 1, "description": "The next_cursor of the previous page, to get the next one." }
                }
            },
            "annotations": reads
        }),
        json!({
            "name": "search_catalog",
            "description": "Smartcase substring search over cached catalog names (and optionally one loaded scope path). Never crawls unpinned or unopened scopes.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["pattern"],
                "properties": {
                    "pattern": { "type": "string", "minLength": 1, "description": "Substring to match (case-insensitive unless it contains uppercase)." },
                    "path": { "type": "array", "items": { "type": "string" }, "description": "Optional scope prefix to load and restrict matches to." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_SEARCH_LIMIT, "description": format!("Maximum matches to return (default {DEFAULT_SEARCH_LIMIT}).") },
                    "cursor": { "type": "string", "minLength": 1, "description": "The next_cursor of the previous page, to get the next one." }
                }
            },
            "annotations": reads
        }),
        json!({
            "name": "describe_table",
            "description": "Return the columns of a table or view: each name, and its type as the catalog shows it, with marks such as pk, not null and fk -> table where the database declares them.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["path"],
                "properties": {
                    "path": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Table path, e.g. [\"people\"] or [\"main\", \"sales\", \"orders\"]." },
                    "refresh": { "type": "boolean", "description": "Re-read from the database instead of the cache." }
                }
            },
            "annotations": reads
        }),
        json!({
            "name": "profile_table",
            "description": "Whole-table structural profile: row count plus per-column non-null count, null count/rate, distinct count, and uniqueness. Returns counts only (never cell values or min/max).",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["path"],
                "properties": {
                    "path": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Table or view path." },
                    "columns": { "type": "array", "items": { "type": "string" }, "maxItems": MAX_PROFILE_COLUMNS, "description": format!("Optional subset of column names (default: first {MAX_PROFILE_COLUMNS}).") }
                }
            },
            "annotations": reads
        }),
        json!({
            "name": "check_candidate_key",
            "description": "Check whether one or more columns form a candidate key (non-empty, zero nulls, zero duplicate tuples). Returns counts only.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["path", "columns"],
                "properties": {
                    "path": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Table or view path." },
                    "columns": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Column names forming the candidate key." }
                }
            },
            "annotations": reads
        }),
        json!({
            "name": "check_duplicates",
            "description": "Count duplicate groups, total rows participating in duplicate groups (duplicate_rows), and largest duplicate group for a column combination. Never returns the duplicate key values.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["path", "columns"],
                "properties": {
                    "path": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Table or view path." },
                    "columns": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Column names to group by." }
                }
            },
            "annotations": reads
        }),
        json!({
            "name": "propose_statement",
            "description": "Queue a single SQL statement (read, write, or DDL) for the human to review, edit, run, or reject inside the gridpnt TUI (`a`). Never executes SQL against the database.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["sql"],
                "properties": {
                    "sql": { "type": "string", "minLength": 1, "description": "Single SQL statement to propose for human review." },
                    "reason": { "type": "string", "description": "Optional short note explaining why this statement is proposed." }
                }
            },
            // A proposal is saved for the person to review: not read-only,
            // and each call queues another. It never touches the database.
            "annotations": hints(false, false, false)
        }),
    ];

    {
        let description = if policy.privacy {
            "Run one read-only SQL statement. Privacy mode is ON: returns result shape only (column names, types, row count, truncation, elapsed time) and never cell values."
        } else {
            "Run one read-only SQL statement. Privacy mode is OFF for this connection: returns bounded rows."
        };
        tools.push(json!({
            "name": "run_query",
            "description": description,
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["sql"],
                "properties": {
                    "sql": { "type": "string", "minLength": 1, "description": "Single read-only SQL statement." }
                }
            },
            "annotations": reads
        }));
    }

    tools
}

/// MCP tool hints. No gridpnt tool destroys anything: the agent face never
/// writes to a database.
fn hints(read_only: bool, idempotent: bool, open_world: bool) -> Json {
    json!({
        "readOnlyHint": read_only,
        "destructiveHint": false,
        "idempotentHint": idempotent,
        "openWorldHint": open_world
    })
}
