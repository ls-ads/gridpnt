//! MCP stdio server: JSON-RPC framing, schema tools, profiling tools,
//! read-only guard, policy switches, and audit logging. (AGENT-001..AGENT-008)

mod common;

#[path = "common/dir.rs"]
mod dir;

#[path = "common/isolated.rs"]
mod isolated;

use std::io::Cursor;

use common::TempDb;
use dir::Dir;
use gridpnt::audit::AuditLog;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::mcp;
use gridpnt::privacy::{AgentSession, MCP_ROW_CAP};
use serde_json::{Value as Json, json};

fn exchange(session: &mut AgentSession, requests: &[Json]) -> Vec<Json> {
    let mut raw_in = String::new();
    for req in requests {
        raw_in.push_str(&req.to_string());
        raw_in.push('\n');
    }
    let mut raw_out = Vec::new();
    mcp::serve(session, Cursor::new(raw_in), &mut raw_out).unwrap();
    String::from_utf8(raw_out)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn call(session: &mut AgentSession, name: &str, args: Json) -> (Json, bool) {
    let replies = exchange(
        session,
        &[json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        })],
    );
    assert_eq!(replies.len(), 1);
    let result = &replies[0]["result"];
    let is_error = result["isError"].as_bool().unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    if is_error {
        (Json::String(text.to_string()), true)
    } else {
        (serde_json::from_str(text).unwrap(), false)
    }
}

fn sqlite_session(rows: usize, policy: AgentPolicy, dir: &Dir) -> (TempDb, AgentSession, std::path::PathBuf) {
    let db = TempDb::new(rows);
    let sqlite = Sqlite::open(&db.path).unwrap();
    let audit_file = dir.0.join("audit.jsonl");
    let session = AgentSession::with_cache(
        Box::new(sqlite),
        "testdb".into(),
        Some("dev".into()),
        policy,
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    (db, session, audit_file)
}

#[test]
fn handshake_notifications_and_error_codes() {
    let dir = Dir::new("mcp-handshake");
    let (_db, mut session, _) = sqlite_session(0, AgentPolicy::default(), &dir);

    let replies = exchange(
        &mut session,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
            // Notifications must produce no response.
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "no/such/method"}),
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "no_such_tool"}}),
        ],
    );

    assert_eq!(replies.len(), 5);
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "gridpnt");
    assert!(
        replies[0]["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("content not granted")
    );

    assert_eq!(replies[1]["id"], 2);
    assert_eq!(replies[1]["result"], json!({}));

    let tool_names: Vec<&str> = replies[2]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tool_names,
        [
            "status",
            "list_catalog",
            "search_catalog",
            "show_table",
            "profile_table",
            "check_key",
            "check_duplicates",
            "run_query",
            "format_query",
            "check_query",
            "show_erd",
            "add_proposal",
            "list_proposals",
            "show_proposal"
        ]
    );

    assert_eq!(replies[3]["error"]["code"], -32601);
    assert_eq!(replies[4]["error"]["code"], -32602);

    // Invalid JSON returns parse error (-32700) and server keeps going.
    let mut raw_out = Vec::new();
    mcp::serve(&mut session, Cursor::new("{not json\n"), &mut raw_out).unwrap();
    let reply: Json = serde_json::from_slice(&raw_out).unwrap();
    assert_eq!(reply["error"]["code"], -32700);
}

#[test]
fn schema_tools_list_search_and_describe() {
    let dir = Dir::new("mcp-schema");
    let (_db, mut session, _) = sqlite_session(0, AgentPolicy::default(), &dir);

    let (page, err) = call(&mut session, "list_catalog", json!({"limit": 2}));
    assert!(!err);
    assert_eq!(page["total"], 3);
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    assert_eq!(page["items"][0]["name"], "adults");
    assert_eq!(page["items"][1]["name"], "numbers");
    let cursor = page["next_cursor"].as_str().unwrap().to_string();

    let (page2, err) = call(&mut session, "list_catalog", json!({"limit": 2, "cursor": cursor}));
    assert!(!err);
    assert_eq!(page2["items"].as_array().unwrap().len(), 1);
    assert_eq!(page2["items"][0]["name"], "people");
    assert_eq!(page2["next_cursor"], Json::Null, "the last page says so");

    // The old offset argument and a made-up cursor are refused.
    let (_, err) = call(&mut session, "list_catalog", json!({"offset": 2}));
    assert!(err);
    let (text, err) = call(&mut session, "list_catalog", json!({"cursor": "page-two"}));
    assert!(err && text.as_str().unwrap().contains("does not belong"), "{text}");

    // A cursor from another listing is refused, not answered with a page.
    let (other, _) = call(&mut session, "list_catalog", json!({"path": ["people"], "limit": 1}));
    let foreign = other["next_cursor"].as_str().unwrap().to_string();
    let (_, err) = call(&mut session, "list_catalog", json!({"limit": 2, "cursor": foreign}));
    assert!(err, "a cursor from another path must be refused");

    // `reason` must be a string when given.
    let (_, err) = call(&mut session, "add_proposal", json!({"sql": "SELECT 1", "reason": 5}));
    assert!(err);

    // Search pages the same way.
    let (hits, err) = call(&mut session, "search_catalog", json!({"pattern": "e", "limit": 1}));
    assert!(!err);
    assert_eq!(hits["items"].as_array().unwrap().len(), 1);
    let first = hits["items"][0]["path"].clone();
    let cursor = hits["next_cursor"].as_str().unwrap().to_string();
    let (more, err) = call(
        &mut session,
        "search_catalog",
        json!({"pattern": "e", "limit": 1, "cursor": cursor}),
    );
    assert!(!err);
    assert_ne!(more["items"][0]["path"], first, "the next page starts after the first");

    let (desc, err) = call(&mut session, "show_table", json!({"path": ["people"]}));
    assert!(!err);
    let cols: Vec<&str> = desc["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(cols, ["id", "name", "age", "score", "photo"]);
    assert_eq!(desc["columns"][0], json!({"name": "id", "type": "integer pk"}));

    // Search finds both table names and already-cached columns (smartcase).
    let (hits, err) = call(&mut session, "search_catalog", json!({"pattern": "peo"}));
    assert!(!err);
    assert_eq!(hits["items"][0]["path"], json!(["people"]));

    let (col_hits, err) = call(
        &mut session,
        "search_catalog",
        json!({"pattern": "score", "path": ["people"]}),
    );
    assert!(!err);
    assert_eq!(col_hits["items"][0]["path"], json!(["people", "score"]));
}

#[test]
fn profiling_candidate_key_and_duplicate_checks() {
    let dir = Dir::new("mcp-profile");
    std::fs::create_dir_all(&dir.0).unwrap();
    let db_path = dir.0.join("prof.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        // Include a column named like a SQL change keyword (`delete`) to prove
        // identifier quoting keeps profiling compatible with the read-only guard.
        conn.execute_batch(
            "CREATE TABLE orders (
                id INTEGER PRIMARY KEY,
                customer TEXT,
                region TEXT NOT NULL,
                \"delete\" INTEGER
            );
            INSERT INTO orders VALUES (1, 'acme', 'us', 10);
            INSERT INTO orders VALUES (2, 'acme', 'eu', 20);
            INSERT INTO orders VALUES (3, 'beta', 'us', 10);
            INSERT INTO orders VALUES (4, NULL,   'us', 10);
            CREATE TABLE empty_t (id INTEGER);",
        )
        .unwrap();
    }

    let sqlite = Sqlite::open(&db_path).unwrap();
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(sqlite),
        "prof".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );

    let (prof, err) = call(&mut session, "profile_table", json!({"path": ["orders"]}));
    assert!(!err, "{prof}");
    assert_eq!(prof["row_count"], 4);
    assert_eq!(prof["total_columns"], 4);
    assert_eq!(prof["truncated_columns"], false);
    let cols = prof["columns"].as_array().unwrap();
    assert_eq!(cols[0]["name"], "id");
    assert_eq!(cols[0]["null_count"], 0);
    assert_eq!(cols[0]["distinct_count"], 4);
    assert_eq!(cols[0]["is_unique"], true);
    assert_eq!(cols[1]["name"], "customer");
    assert_eq!(cols[1]["null_count"], 1);
    assert_eq!(cols[1]["null_rate"], 0.25);
    assert_eq!(cols[1]["distinct_count"], 2);
    assert_eq!(cols[1]["is_unique"], false);
    assert_eq!(cols[3]["name"], "delete");
    assert_eq!(cols[3]["distinct_count"], 2);

    // `id` is a candidate key.
    let (pk, err) = call(
        &mut session,
        "check_key",
        json!({"path": ["orders"], "columns": ["id"]}),
    );
    assert!(!err);
    assert_eq!(pk["is_candidate_key"], true);
    assert_eq!(pk["null_rows"], 0);
    assert_eq!(pk["duplicate_groups"], 0);

    // `(customer, region)` is not a candidate key because of the NULL customer.
    let (ck, err) = call(
        &mut session,
        "check_key",
        json!({"path": ["orders"], "columns": ["customer", "region"]}),
    );
    assert!(!err);
    assert_eq!(ck["is_candidate_key"], false);
    assert_eq!(ck["null_rows"], 1);
    assert_eq!(ck["duplicate_groups"], 0);

    // `region` has 1 duplicate group ('us' appears 3 times).
    let (dups, err) = call(
        &mut session,
        "check_duplicates",
        json!({"path": ["orders"], "columns": ["region"]}),
    );
    assert!(!err);
    assert_eq!(dups["has_duplicates"], true);
    assert_eq!(dups["duplicate_groups"], 1);
    assert_eq!(dups["duplicate_rows"], 3);
    assert_eq!(dups["max_group_size"], 3);

    // An empty table is not a candidate key.
    let (empty_ck, err) = call(
        &mut session,
        "check_key",
        json!({"path": ["empty_t"], "columns": ["id"]}),
    );
    assert!(!err);
    assert_eq!(empty_ck["total_rows"], 0);
    assert_eq!(empty_ck["is_candidate_key"], false);

    // Every profiling statement was appended to the audit log.
    let log = std::fs::read_to_string(&audit_file).unwrap();
    let entries: Vec<Json> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[0]["tool"], "profile_table");
    assert_eq!(entries[0]["outcome"], "ok");
    assert_eq!(entries[1]["tool"], "check_key");
    assert_eq!(entries[3]["tool"], "check_duplicates");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&audit_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn run_query_respects_privacy_mode_row_bounds_guard_and_disable_flag() {
    let dir = Dir::new("mcp-query");

    // 1. Default privacy mode: shape only, no rows, writes refused and audited.
    let (_db, mut session, audit_file) = sqlite_session(0, AgentPolicy::default(), &dir);
    let (shape, err) = call(
        &mut session,
        "run_query",
        json!({"sql": "SELECT id, name, score FROM people ORDER BY id"}),
    );
    assert!(!err, "{shape}");
    assert_eq!(shape["content"], false);
    assert_eq!(shape["row_count"], 3);
    assert!(shape.get("rows").is_none());
    assert_eq!(shape["columns"][0], json!({"name": "id", "type": "integer"}));
    assert_eq!(shape["columns"][1], json!({"name": "name", "type": "text"}));

    let (refused, err) = call(&mut session, "run_query", json!({"sql": "DELETE FROM people"}));
    assert!(err);
    assert!(refused.as_str().unwrap().starts_with("refused (read-only)"));

    let log = std::fs::read_to_string(&audit_file).unwrap();
    let entries: Vec<Json> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["classification"], "read");
    assert_eq!(entries[0]["row_count"], 3);
    assert_eq!(entries[1]["classification"], "write");
    assert_eq!(entries[1]["outcome"], "refused");

    // 2. With content granted: bounded rows returned up to MCP_ROW_CAP.
    let open_policy = AgentPolicy {
        privacy: false,
        comments: true,
        queries: true,
    };
    let dir_open = Dir::new("mcp-open");
    let (_db2, mut open_session, _) = sqlite_session(MCP_ROW_CAP + 5, open_policy, &dir_open);
    let (rows_res, err) = call(&mut open_session, "run_query", json!({"sql": "SELECT n FROM numbers"}));
    assert!(!err);
    assert_eq!(rows_res["content"], true);
    assert_eq!(rows_res["data_note"], gridpnt::privacy::DATA_NOTE);
    assert_eq!(rows_res["returned_rows"], MCP_ROW_CAP);
    assert_eq!(rows_res["truncated"], true);

    // 3. Without queries: run_query is still listed, so the tool list never
    // changes, and a call is refused by the power's name (convention §7.8).
    let no_query_policy = AgentPolicy {
        privacy: true,
        comments: false,
        queries: false,
    };
    let dir_nq = Dir::new("mcp-no-queries");
    let (_db3, mut nq_session, _) = sqlite_session(0, no_query_policy, &dir_nq);
    let replies = exchange(
        &mut nq_session,
        &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})],
    );
    let names: Vec<&str> = replies[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"run_query"));

    let (denied, err) = call(&mut nq_session, "run_query", json!({"sql": "SELECT 1"}));
    assert!(err);
    assert_eq!(
        denied.as_str().unwrap(),
        "`run_query` needs --allow-queries, which the person grants when starting `gridpnt mcp` \
         and allows for this connection with `gridpnt config set`"
    );
    // Fixed profiling tools still work when free-form queries are disabled.
    let (prof, err) = call(&mut nq_session, "profile_table", json!({"path": ["people"]}));
    assert!(!err, "{prof}");
    assert_eq!(prof["row_count"], 3);
}

#[test]
fn propose_statement_queues_for_human_review_without_executing() {
    let dir = Dir::new("mcp-propose");
    let db = TempDb::new(0);
    let sqlite = Sqlite::open(&db.path).unwrap();
    let review = gridpnt::review::ReviewStore::in_dir(dir.0.clone());
    let mut session = AgentSession::with_cache(
        Box::new(sqlite),
        "testdb".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(dir.0.join("audit.jsonl")),
    )
    .with_review(review.clone());

    let (receipt, err) = call(
        &mut session,
        "add_proposal",
        json!({
            "sql": "DELETE FROM people",
            "reason": "clear staging rows"
        }),
    );
    assert!(!err, "{receipt}");
    assert_eq!(receipt["status"], "pending");
    assert!(
        receipt["proposal_id"].as_str().is_some_and(|id| !id.is_empty()),
        "{receipt}"
    );
    assert_eq!(receipt["classification"], "write");
    assert_eq!(receipt["missing_where"], true);

    // Multi-statement proposals are refused fail-closed.
    let (bad, err) = call(
        &mut session,
        "add_proposal",
        json!({"sql": "DELETE FROM people WHERE id = 1; DROP TABLE people"}),
    );
    assert!(err);
    assert!(bad.as_str().unwrap().contains("refused proposal"));

    // Database was NEVER mutated by `propose_statement`.
    let conn = rusqlite::Connection::open(&db.path).unwrap();
    let count: i64 = conn.query_row("SELECT count(*) FROM people", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 3);

    // Proposal is visible to the TUI through `ReviewStore`.
    let items = review.load_for_connection("testdb", 20);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].statement, "DELETE FROM people");
    assert!(items[0].missing_where);
    assert_eq!(items[0].note.as_deref(), Some("clear staging rows"));
}

/// Each tool's hints say what it does: reads are read-only and idempotent,
/// a proposal is neither, and a database on the network makes reads
/// open-world. Every schema refuses names it does not declare. (IFACE-018)
#[test]
fn tool_hints_and_schemas_are_accurate() {
    let dir = Dir::new("mcp-hints");
    let list = |session: &mut AgentSession| -> Vec<Json> {
        let replies = exchange(session, &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})]);
        replies[0]["result"]["tools"].as_array().unwrap().clone()
    };
    let (_db, session, _) = sqlite_session(0, AgentPolicy::default(), &dir);
    let mut local = session;
    for tool in list(&mut local) {
        let name = tool["name"].as_str().unwrap();
        let hints = &tool["annotations"];
        let proposes = name == "add_proposal";
        assert_eq!(hints["readOnlyHint"], !proposes, "{name}");
        assert_eq!(hints["idempotentHint"], !proposes, "{name}");
        assert_eq!(hints["destructiveHint"], false, "{name}");
        assert_eq!(hints["openWorldHint"], false, "{name} on a local file");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{name}");
    }

    let (_db2, session, _) = sqlite_session(0, AgentPolicy::default(), &dir);
    let mut remote = session.with_network(true);
    for tool in list(&mut remote) {
        let name = tool["name"].as_str().unwrap();
        // Only what asks the database reaches across the network; proposals,
        // formatting and checks stay on the person's machine.
        let expected = !name.contains("proposal") && !["format_query", "check_query", "status"].contains(&name);
        assert_eq!(tool["annotations"]["openWorldHint"], expected, "{name} over a network");
    }
}

/// Arguments the schema does not allow are refused with the reason, never
/// ignored or clamped. (IFACE-018)
#[test]
fn arguments_outside_the_schema_are_refused() {
    let dir = Dir::new("mcp-strict");
    let (_db, mut session, _) = sqlite_session(3, AgentPolicy::default(), &dir);

    let (text, is_error) = call(&mut session, "list_catalog", json!({"limit": 501}));
    assert!(is_error);
    assert!(text.as_str().unwrap().contains("from 1 to 500"), "{text}");

    let (text, is_error) = call(&mut session, "list_catalog", json!({"limit": 0}));
    assert!(is_error, "{text}");

    let (text, is_error) = call(&mut session, "search_catalog", json!({"pattern": "p", "limit": 201}));
    assert!(is_error);
    assert!(text.as_str().unwrap().contains("from 1 to 200"), "{text}");

    let (text, is_error) = call(&mut session, "run_query", json!({"sql": "SELECT 1", "privacy": false}));
    assert!(is_error);
    let text = text.as_str().unwrap();
    assert!(
        text.contains("unknown argument `privacy`") && text.contains("sql"),
        "{text}"
    );

    let (text, is_error) = call(&mut session, "show_table", json!({}));
    assert!(is_error);
    assert!(text.as_str().unwrap().contains("`path` is required"), "{text}");

    let (text, is_error) = call(
        &mut session,
        "check_duplicates",
        json!({"path": ["people"], "columns": []}),
    );
    assert!(is_error);
    assert!(text.as_str().unwrap().contains("must not be empty"), "{text}");

    // Within range still works.
    let (_, is_error) = call(&mut session, "list_catalog", json!({"limit": 500}));
    assert!(!is_error);
}

/// The stateless protocol: no `initialize`, each request names its version
/// and client, `server/discover` says what gridpnt is, and a version gridpnt
/// does not speak is refused with the ones it does. A legacy version it does
/// not know falls back to 2025-11-25. (IFACE-019, convention A7)
#[test]
fn stateless_requests_need_no_initialize() {
    let dir = Dir::new("mcp-stateless");
    let (_db, mut session, audit_file) = sqlite_session(0, AgentPolicy::default(), &dir);
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "Stateless Client", "version": "1" }
    });
    let replies = exchange(
        &mut session,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": { "_meta": meta }}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                   "params": { "_meta": meta, "name": "list_catalog", "arguments": {} }}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list",
                   "params": { "_meta": { "io.modelcontextprotocol/protocolVersion": "2099-01-01" } }}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "initialize",
                   "params": { "protocolVersion": "1999-01-01", "capabilities": {} }}),
        ],
    );
    let discover = &replies[0]["result"];
    assert_eq!(discover["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(discover["resultType"], "complete");
    assert_eq!(
        discover["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "gridpnt"
    );
    assert!(
        discover["instructions"]
            .as_str()
            .unwrap()
            .contains("Powers: content not granted")
    );

    assert_eq!(replies[1]["result"]["isError"], false, "{}", replies[1]);
    assert_eq!(replies[1]["result"]["resultType"], "complete");
    let logged = std::fs::read_to_string(&audit_file).unwrap();
    assert!(logged.contains("\"actor\":\"mcp:Stateless Client\""), "{logged}");

    assert_eq!(replies[2]["error"]["code"], -32022);
    assert_eq!(replies[2]["error"]["data"]["supported"], json!(["2026-07-28"]));
    assert_eq!(replies[3]["result"]["protocolVersion"], "2025-11-25");
}

/// What an agent loads at connect, the tools and the instructions, stays
/// under 16 KB, about 4,000 tokens (IFACE-029, convention 7.3).
#[test]
fn what_loads_at_connect_stays_under_budget() {
    let dir = Dir::new("mcp-budget");
    let (_db, mut session, _) = sqlite_session(0, AgentPolicy::default(), &dir);
    let replies = exchange(
        &mut session,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                   "params": { "protocolVersion": "2025-06-18", "capabilities": {} }}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        ],
    );
    let instructions = replies[0]["result"]["instructions"].as_str().unwrap();
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "gridpnt");
    for first in ["list_catalog", "search_catalog", "show_table"] {
        assert!(instructions.contains(first), "{instructions}");
    }
    let loaded = instructions.len() + replies[1]["result"]["tools"].to_string().len();
    assert!(loaded <= 16_000, "{loaded} bytes load at connect");
}

/// An argument that fails the schema is a tool error carrying the sentence
/// the command line prints for the same mistake; an unknown tool is a
/// protocol error (IFACE-033, convention A7).
#[test]
fn a_bad_argument_says_what_the_command_line_says() {
    let dir = Dir::new("mcp-bad-argument");
    let (db, mut session, _) = sqlite_session(0, AgentPolicy::default(), &dir);
    for (args, words) in [
        (json!({ "limit": "many" }), ["--limit", "many"]),
        (json!({ "limit": 0 }), ["--limit", "0"]),
    ] {
        let (text, is_error) = call(&mut session, "list_catalog", args);
        assert!(is_error);
        let sentence = text.as_str().unwrap().to_string();
        let isolated = isolated::Isolated::new("mcp");
        let out = isolated
            .gridpnt()
            .args(["catalog", "list", db.path.to_str().unwrap()])
            .args(words)
            .env("XDG_STATE_HOME", &dir.0)
            .env("LOCALAPPDATA", &dir.0)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let printed = String::from_utf8_lossy(&out.stderr);
        assert!(printed.contains(&sentence), "{printed} lacks {sentence}");
    }
    let replies = exchange(
        &mut session,
        &[json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "nope", "arguments": {} }})],
    );
    assert_eq!(replies[0]["error"]["code"], -32602);
    assert_eq!(replies[0]["error"]["message"], "there is no tool `nope`");
}

/// One operation gives one result: what an MCP tool returns is what the
/// command line prints with `--json`, field for field, for every operation
/// that asks no power (IFACE-001).
#[test]
fn the_command_line_prints_what_the_tool_returns() {
    let dir = Dir::new("mcp-same-result");
    let (db, session, _) = sqlite_session(3, AgentPolicy::default(), &dir);
    // As `gridpnt mcp` opens it: in the connection's dialect.
    let sqlite = gridpnt::lsp::dialect::by_name("sqlite").unwrap();
    let mut session = session.with_dialect(sqlite, false);
    let target = db.path.to_str().unwrap();
    let cases: [(&str, Json, &[&str]); 6] = [
        ("list_catalog", json!({}), &["catalog", "list"]),
        (
            "search_catalog",
            json!({ "pattern": "peo" }),
            &["catalog", "search", "", "peo"],
        ),
        (
            "show_table",
            json!({ "path": ["people"] }),
            &["table", "show", "", "people"],
        ),
        (
            "format_query",
            json!({ "sql": "select id,name from people" }),
            &["query", "format", "", "select id,name from people"],
        ),
        (
            "check_query",
            json!({ "sql": "select nope from people" }),
            &["query", "check", "", "select nope from people"],
        ),
        ("show_erd", json!({}), &["erd", "show"]),
    ];
    for (tool, args, words) in cases {
        let (returned, is_error) = call(&mut session, tool, args);
        assert!(!is_error, "{tool}: {returned}");
        // The target goes after `NOUN VERB`, before the operation's own words.
        let mut argv: Vec<&str> = words[..2].to_vec();
        argv.push(target);
        argv.extend(words.iter().skip(3));
        argv.push("--json");
        let isolated = isolated::Isolated::new("mcp");
        let out = isolated
            .gridpnt()
            .args(&argv)
            .env("GRIDPNT_HOME", dir.0.join("home"))
            .output()
            .unwrap();
        let printed: Json = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{tool}: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(printed, returned, "{tool}");
    }
}

/// Whether `value` holds a null or an empty string, list or object
/// anywhere, apart from a page's `items` and `next_cursor` at the top.
fn holds_an_empty_field(value: &Json, top: bool) -> Option<String> {
    match value {
        Json::Object(fields) => fields.iter().find_map(|(key, value)| {
            let kept = top && (key == "items" || key == "next_cursor");
            let empty = match value {
                Json::Null => true,
                Json::String(text) => text.is_empty(),
                Json::Array(items) => items.is_empty(),
                Json::Object(fields) => fields.is_empty(),
                _ => false,
            };
            if empty && !kept {
                return Some(format!("`{key}` is {value}"));
            }
            holds_an_empty_field(value, false)
        }),
        Json::Array(items) => items.iter().find_map(|item| holds_an_empty_field(item, false)),
        _ => None,
    }
}

/// Every operation in the table, run by an agent holding every power and
/// by the person at the command line, gives the same result: `--json`
/// prints exactly what the tool returns, on one line and nothing else
/// (IFACE-001, IFACE-005). Each MCP result is one text block of compact
/// JSON with no null or empty field, `false` and `0` kept, and the data
/// note where it holds the person's material (IFACE-005). Every operation,
/// the command line's own included, is in the audit log under its actor,
/// and no database error text is, even for an agent with the content
/// power (IFACE-020).
#[test]
fn every_operation_answers_alike_on_both_faces_and_is_recorded() {
    use std::process::Stdio;

    let dir = Dir::new("mcp-every-operation");
    // gridpnt's files, and the person's own folder, are both `home`.
    let home = dir.0.join("home");
    let own_home = dir.0.join("own-home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&own_home).unwrap();
    let db = TempDb::new(3);
    std::fs::write(
        home.join("connections.ini"),
        format!(
            "[shop]\ntype = sqlite\npath = {}\nallow = content queries spend\n",
            db.path.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    let gridpnt = |args: &[&str], input: &str| {
        use std::io::Write;
        let isolated = isolated::Isolated::new("mcp");
        let mut child = isolated
            .gridpnt()
            .args(args)
            .env("GRIDPNT_HOME", &home)
            .env("GRIDPNT_TEST_OWN_FOLDER", &home)
            .env("GRIDPNT_TEST_OWN_HOME", &own_home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        child.wait_with_output().unwrap()
    };
    let agent = |tool: &str, args: &Json| -> Json {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                             "params": { "name": tool, "arguments": args }});
        let out = gridpnt(
            &["mcp", "shop", "--allow-content", "--allow-queries", "--allow-spend"],
            &format!("{request}\n"),
        );
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(
            stdout.lines().count(),
            1,
            "{tool}: {stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_str::<Json>(&stdout).unwrap()["result"].clone()
    };
    let person = |words: &[&str]| -> String {
        let mut args = words.to_vec();
        args.push("--json");
        let out = gridpnt(&args, "");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    // Each tool's arguments, and the same as the command line's words. A
    // tool with no case here fails the test.
    let sql = "SELECT id, name, score FROM people ORDER BY id";
    let cases: Vec<(&str, Json, Vec<&str>)> = vec![
        ("status", json!({}), vec!["status", "shop"]),
        ("list_catalog", json!({}), vec!["catalog", "list", "shop"]),
        (
            "search_catalog",
            json!({ "pattern": "peo" }),
            vec!["catalog", "search", "shop", "peo"],
        ),
        (
            "show_table",
            json!({ "path": ["people"] }),
            vec!["table", "show", "shop", "people"],
        ),
        (
            "profile_table",
            json!({ "path": ["people"] }),
            vec!["table", "profile", "shop", "people"],
        ),
        (
            "check_key",
            json!({ "path": ["people"], "columns": ["id"] }),
            vec!["key", "check", "shop", "people", "--columns", "id"],
        ),
        (
            "check_duplicates",
            json!({ "path": ["people"], "columns": ["age"] }),
            vec!["duplicates", "check", "shop", "people", "--columns", "age"],
        ),
        ("run_query", json!({ "sql": sql }), vec!["query", "run", "shop", sql]),
        (
            "format_query",
            json!({ "sql": "select id,name from people" }),
            vec!["query", "format", "shop", "select id,name from people"],
        ),
        (
            "check_query",
            json!({ "sql": "select nope from people" }),
            vec!["query", "check", "shop", "select nope from people"],
        ),
        ("show_erd", json!({}), vec!["erd", "show", "shop"]),
        (
            "add_proposal",
            json!({ "sql": "SELECT 1", "reason": "why" }),
            vec!["proposal", "add", "shop", "SELECT 1", "--reason", "why"],
        ),
        ("list_proposals", json!({}), vec!["proposal", "list", "shop"]),
    ];
    let mut covered: Vec<&str> = cases.iter().map(|(tool, _, _)| *tool).collect();
    covered.push("show_proposal");
    for op in gridpnt::operations::OPERATIONS
        .iter()
        .filter(|op| op.command_only.is_none())
    {
        assert!(covered.contains(&op.tool), "no case for {}", op.tool);
    }

    let mut kept_false_and_zero = (false, false);
    let mut check = |tool: &str, args: &Json, words: &[&str]| {
        let result = agent(tool, args);
        assert_eq!(result["isError"], false, "{tool}: {result}");
        // One text block of compact JSON.
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 1, "{tool}: {result}");
        assert_eq!(content[0]["type"], "text");
        let text = content[0]["text"].as_str().unwrap();
        let mut returned: Json = serde_json::from_str(text).unwrap();
        assert_eq!(text, serde_json::to_string(&returned).unwrap(), "{tool}: not compact");
        if let Some(found) = holds_an_empty_field(&returned, true) {
            panic!("{tool}: {found} in {returned}");
        }
        let shown = returned.to_string();
        kept_false_and_zero.0 |= shown.contains(":false");
        kept_false_and_zero.1 |= shown.contains(":0,") || shown.contains(":0}");

        let printed = person(words);
        assert_eq!(printed.lines().count(), 1, "{tool}: {printed}");
        let mut printed: Json = serde_json::from_str(&printed).unwrap_or_else(|e| panic!("{tool}: {e}: {printed}"));
        let answer = returned.clone();
        if tool == "add_proposal" {
            // Each face queued a proposal of its own.
            for value in [&mut returned, &mut printed] {
                value.as_object_mut().unwrap().remove("proposal_id");
            }
        }
        // Each face times its own run, so the time is compared for
        // presence only, wherever it sits in the answer.
        fn without_time(value: &mut Json) -> usize {
            let mut found = 0;
            match value {
                Json::Object(map) => {
                    found += usize::from(map.remove("elapsed_ms").is_some());
                    found += map.values_mut().map(without_time).sum::<usize>();
                }
                Json::Array(items) => found += items.iter_mut().map(without_time).sum::<usize>(),
                _ => {}
            }
            found
        }
        assert_eq!(
            without_time(&mut printed),
            without_time(&mut returned),
            "{tool}: elapsed_ms"
        );
        assert_eq!(printed, returned, "{tool}");
        answer
    };
    let mut first_proposal = String::new();
    for (tool, args, words) in &cases {
        let returned = check(tool, args, words);
        if *tool == "run_query" {
            // The person's material, with its note.
            assert_eq!(returned["rows"][0][1], "Ada", "{returned}");
            assert_eq!(returned["data_note"], gridpnt::privacy::DATA_NOTE);
        }
        if *tool == "add_proposal" {
            first_proposal = returned["proposal_id"].as_str().unwrap().to_string();
        }
    }
    let id = first_proposal.clone();
    check(
        "show_proposal",
        &json!({ "id": id }),
        &["proposal", "show", "shop", &id],
    );
    assert_eq!(kept_false_and_zero, (true, true), "false and 0 are kept");

    // The person's own operations, at no terminal: refused, and recorded.
    for verb in ["apply", "reject"] {
        let out = gridpnt(&["proposal", verb, "shop", &first_proposal], "");
        assert!(!out.status.success(), "{verb}");
    }
    // A database error, from each face.
    let wrong = json!({ "sql": "SELECT nope FROM nowhere" });
    let refused = agent("run_query", &wrong);
    assert_eq!(refused["isError"], true);
    assert!(
        refused.to_string().contains("no such table"),
        "the agent holds the content power: {refused}"
    );
    let out = gridpnt(&["query", "run", "shop", "SELECT nope FROM nowhere"], "");
    assert!(String::from_utf8_lossy(&out.stderr).contains("no such table"));

    let log = std::fs::read_to_string(home.join("state").join("audit.jsonl")).unwrap();
    let entries: Vec<Json> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    for op in gridpnt::operations::OPERATIONS {
        let by = |actor: &str| {
            entries
                .iter()
                .any(|e| e["tool"] == op.tool && e["actor"].as_str().unwrap().starts_with(actor))
        };
        assert!(by("cli:"), "the command line's {} is not in the audit log", op.tool);
        if op.command_only.is_none() {
            assert!(by("mcp:"), "an agent's {} is not in the audit log", op.tool);
        }
    }
    assert!(
        !log.contains("no such table"),
        "a database error reached the audit log:\n{log}"
    );
}

/// `initialize` answers each version gridpnt speaks with that version
/// (IFACE-019).
#[test]
fn initialize_answers_each_version_it_speaks_with_that_version() {
    let dir = Dir::new("mcp-versions");
    for version in ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"] {
        let (_db, mut session, _) = sqlite_session(0, AgentPolicy::default(), &dir);
        let replies = exchange(
            &mut session,
            &[json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                     "params": { "protocolVersion": version, "capabilities": {} }})],
        );
        assert_eq!(replies[0]["result"]["protocolVersion"], version, "{}", replies[0]);
    }
}

/// The instructions say what gridpnt is, and name each power as granted
/// when it is (IFACE-029).
#[test]
fn the_instructions_say_what_gridpnt_is_and_which_powers_are_granted() {
    let dir = Dir::new("mcp-instructions");
    let instructions = |session: &mut AgentSession| -> String {
        let replies = exchange(
            session,
            &[json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                     "params": { "protocolVersion": "2025-11-25", "capabilities": {} }})],
        );
        replies[0]["result"]["instructions"].as_str().unwrap().to_string()
    };
    let every = gridpnt::config::Powers {
        content: true,
        queries: true,
        spend: true,
    };
    let (_db, session, _) = sqlite_session(0, AgentPolicy::granted(&every), &dir);
    let mut granted = session.with_spend(true);
    let text = instructions(&mut granted);
    assert!(text.starts_with("gridpnt is "), "{text}");
    for power in ["content granted", "queries granted", "spend granted"] {
        assert!(text.contains(power), "{text}");
    }
    assert!(!text.contains("not granted"), "{text}");

    let (_db, mut none, _) = sqlite_session(0, AgentPolicy::granted(&Default::default()), &dir);
    let text = instructions(&mut none);
    assert!(text.starts_with("gridpnt is "), "{text}");
    for power in ["content not granted", "queries not granted", "spend not granted"] {
        assert!(text.contains(power), "{text}");
    }
}

/// A cursor past the end of a list, carrying the list's own digest, is
/// refused rather than answered with an empty page, and the last page of a
/// search says so with `next_cursor: null` (IFACE-028, IFACE-005).
#[test]
fn a_cursor_past_the_end_is_refused_and_a_search_ends_with_null() {
    let dir = Dir::new("mcp-past-the-end");
    let (_db, mut session, _) = sqlite_session(0, AgentPolicy::default(), &dir);
    for (tool, args) in [
        ("list_catalog", json!({ "limit": 1 })),
        ("search_catalog", json!({ "pattern": "e", "limit": 1 })),
    ] {
        let (page, err) = call(&mut session, tool, args.clone());
        assert!(!err, "{page}");
        let cursor = page["next_cursor"].as_str().unwrap();
        let (_, digest) = cursor.split_once('.').unwrap();
        for start in ["999", "3"] {
            let mut past = args.clone();
            past["cursor"] = json!(format!("{start}.{digest}"));
            let (text, err) = call(&mut session, tool, past);
            assert!(err, "{tool}: a cursor at {start} gave {text}");
            assert!(text.as_str().unwrap().contains("does not belong"), "{text}");
        }
    }
    let (last, err) = call(&mut session, "search_catalog", json!({ "pattern": "e", "limit": 200 }));
    assert!(!err);
    assert!(!last["items"].as_array().unwrap().is_empty(), "{last}");
    assert_eq!(last.get("next_cursor"), Some(&Json::Null), "{last}");
    let (none, _) = call(&mut session, "search_catalog", json!({ "pattern": "zzz" }));
    assert_eq!(none.get("items"), Some(&json!([])), "{none}");
    assert_eq!(none.get("next_cursor"), Some(&Json::Null), "{none}");
}

/// Confirming never lets an agent write: `confirm: true` on a write is
/// refused as without it, with every power (IFACE-016).
#[test]
fn confirming_never_lets_an_agent_write() {
    let dir = Dir::new("mcp-confirm-write");
    let every = gridpnt::config::Powers {
        content: true,
        queries: true,
        spend: true,
    };
    let (db, session, _) = sqlite_session(0, AgentPolicy::granted(&every), &dir);
    let mut session = session.with_spend(true);
    let (text, err) = call(
        &mut session,
        "run_query",
        json!({ "sql": "DELETE FROM people", "confirm": true }),
    );
    assert!(
        err && text.as_str().unwrap().starts_with("refused (read-only)"),
        "{text}"
    );
    let conn = rusqlite::Connection::open(&db.path).unwrap();
    let count: i64 = conn.query_row("SELECT count(*) FROM people", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 3);
}
