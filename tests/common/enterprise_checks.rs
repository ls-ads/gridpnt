#[path = "isolated.rs"]
mod isolated;

use super::enterprise_mock::{Server, configured};
use gridpnt::audit::AuditLog;
use gridpnt::backend::{Backend, NodeKind, RowLimit, Value};
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::lsp::{self, LspServer};
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use gridpnt::{exec, guard, worker};
use serde_json::{Value as Json, json};
use std::io::Cursor;

pub fn catalog(kind: &str, server: &Server, bad_types: &[&str]) {
    let mut backend = configured(kind, server, "");
    assert_eq!(backend.cache_name().as_deref(), Some("test"));
    let root = backend.children(&[]).unwrap();
    assert_eq!(root.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["APP", "LAB"]);
    let rels = backend.children(&["APP".into()]).unwrap();
    assert_eq!(
        rels.iter().map(|n| (&*n.name, n.kind)).collect::<Vec<_>>(),
        [
            ("active_people", NodeKind::View),
            ("people", NodeKind::Table),
            ("we'ird", NodeKind::Table)
        ]
    );
    let cols = backend.children(&["APP".into(), "people".into()]).unwrap();
    assert_eq!(
        cols.iter().map(|c| c.detail.as_str()).collect::<Vec<_>>(),
        ["integer pk not null", "integer not null fk -> LAB.org.id", "blob"]
    );
    assert_eq!(
        backend.children(&["APP".into(), "we'ird".into()]).unwrap()[0].name,
        "mixedCase"
    );
    assert_eq!(
        backend.children(&["APP".into(), "active_people".into()]).unwrap()[0].name,
        "id"
    );
    assert!(
        backend.ident_needs_quoting("aBC") && backend.ident_needs_quoting("abc") && !backend.ident_needs_quoting("ABC")
    );
    for ty in bad_types {
        assert!(!backend.is_comparable_type(&format!("{ty} not null")), "{ty}");
    }
    assert!(backend.is_comparable_type("INTEGER fk -> schema.BLOB.id"));
    let mut pins = configured(kind, server, "pin=APP.people, LAB");
    assert_eq!(pins.children(&["APP".into()]).unwrap().len(), 1);
    assert_eq!(pins.children(&["LAB".into()]).unwrap()[0].name, "other");
    assert!(
        pins.children(&["APP".into(), "active_people".into()])
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        exec::run(&mut backend, "SELECT exact_decimal").unwrap().rows[0][0],
        Value::Decimal("12345678901234567890.123456789".into())
    );
    let write = "INSERT INTO APP.people VALUES(4,5,NULL)";
    assert!(backend.execute_write(write, &exec::LIMITS).is_err());
    let mut writable = configured(kind, server, "write=on");
    assert!(writable.query(write, &exec::LIMITS).is_err());
    assert!(writable.execute_write("BEGIN", &exec::LIMITS).is_err());
    assert_eq!(
        exec::run_confirmed_write(&mut writable, write).unwrap().rows[0][0],
        Value::Integer(1)
    );
    assert_eq!(
        exec::run(&mut writable, "SELECT COUNT(*) FROM APP.people")
            .unwrap()
            .rows[0][0],
        Value::Integer(4)
    );
}

/// The `Y` key's starting query for `APP.people`, built from the catalog
/// as the grid builds it: it reads only the first rows its dialect's own
/// way, `limit`, and passes the read-only check.
pub fn skeleton(kind: &str, server: &Server, limit: RowLimit) {
    let mut backend = configured(kind, server, "");
    assert_eq!(backend.row_limit(), limit, "{kind}");
    let sql = worker::select_skeleton(&mut backend, None, &["APP".into(), "people".into()]).unwrap();
    // Lower-case names are quoted, so they keep their case.
    let columns = ["\"id\"", "\"org_id\"", "\"payload\""].map(String::from);
    assert_eq!(sql, limit.select("\"APP\".\"people\"", &columns, 100), "{kind}");
    assert!(guard::classify(&sql).allowed_read_only(), "{kind}: {sql}");
}

pub fn mcp_lsp(kind: &str, server: &Server) {
    let backend = configured(kind, server, "");
    let mut session = AgentSession::with_cache(
        Box::new(backend),
        "test".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );
    let cmds = [
        ("run_query", json!({"sql":"SELECT error_canary"})),
        ("profile_table", json!({"path":["APP","people"]})),
        ("check_key", json!({"path":["APP","people"],"columns":["id"]})),
    ];
    let mut input = String::new();
    for (i, (name, args)) in cmds.into_iter().enumerate() {
        input.push_str(&format!(
            "{}\n",
            json!({"jsonrpc":"2.0","id":i,"method":"tools/call","params":{"name":name,"arguments":args}})
        ));
    }
    let mut out = Vec::new();
    mcp::serve(&mut session, Cursor::new(input), &mut out).unwrap();
    let output = String::from_utf8(out).unwrap();
    assert!(!output.contains("private_fixture"));
    let replies: Vec<Json> = output.lines().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert!(
        replies[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("TABLE_OR_VIEW_NOT_FOUND"),
        "{replies:?}"
    );
    let data =
        |i: usize| serde_json::from_str::<Json>(replies[i]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let profile = data(1);
    assert_eq!(profile["row_count"], 3);
    assert_eq!(profile["columns"][2]["non_null_count"], 1);
    assert!(profile["columns"][2]["distinct_count"].is_null());
    assert_eq!(data(2)["is_candidate_key"], true);
    let lsp_backend = configured(kind, server, "");
    let mut wire = Vec::new();
    lsp::write_message(&mut wire,&json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///q.sql","text":"SELECT p. FROM APP.people p"}}})).unwrap();
    lsp::write_message(&mut wire,&json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///q.sql"},"position":{"line":0,"character":9}}})).unwrap();
    let mut out = Vec::new();
    LspServer::new(Some(Box::new(lsp_backend)), CatalogCache::default())
        .serve(Cursor::new(wire), &mut out)
        .unwrap();
    let msg = lsp::read_message(&mut Cursor::new(out)).unwrap().unwrap();
    assert!(
        msg["result"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "id"),
        "{msg}"
    );
}

pub fn binary(kind: &str, server: &Server) {
    use std::io::Write;
    use std::process::Stdio;
    let dir = super::dir::Dir::new("mcp-env");
    let path = dir.0.join("gridpnt");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(
        path.join("connections.ini"),
        format!(
            "[wave]\ntype={kind}\nhost={}\nschema=app\nuser=reader\nwrite=on\nallow=queries\n",
            server.url
        ),
    )
    .unwrap();
    let isolated = isolated::Isolated::new("enterprise-checks");
    let mut cmd = isolated.gridpnt();
    // Exercise aliases without borrowing the test runner's own credentials.
    for key in [
        "ORACLE_PASSWORD",
        "ORA_PASSWORD",
        "ORACLE_TOKEN",
        "ORDS_TOKEN",
        "HDB_PASSWORD",
        "HANA_PASSWORD",
        "HANA_TOKEN",
        "HDB_TOKEN",
        "DB2_TOKEN",
        "DB2_PASSWORD",
    ] {
        cmd.env_remove(key);
    }
    let variable = match kind {
        "oracle" => "ORA_PASSWORD",
        "db2" => "DB2_TOKEN",
        _ => "HDB_TOKEN",
    };
    let mut child = cmd
        // The test folder stands in for the person's own, which only a
        // test build lets a test choose, so the agent may run queries.
        .args(["mcp", "wave", "--allow-queries"])
        .env("GRIDPNT_TEST_OWN_FOLDER", &path)
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("XDG_CACHE_HOME", &dir.0)
        .env("APPDATA", &dir.0)
        .env("LOCALAPPDATA", &dir.0)
        .env(variable, "fixture")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for sql in ["SELECT 1", "DELETE FROM APP.people"] {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":sql}}})
        )
        .unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let logs = server.requests.lock().unwrap();
    assert!(!logs.is_empty());
    let auth = if kind == "oracle" {
        "Basic cmVhZGVyOmZpeHR1cmU="
    } else {
        "Bearer fixture"
    };
    assert!(
        logs.iter()
            .all(|r| r.auth == auth && !r.body.to_string().contains("DELETE FROM"))
    );
    let replies = String::from_utf8(output.stdout).unwrap();
    assert!(replies.contains("refused") && !replies.contains("fixture"), "{replies}");
}
