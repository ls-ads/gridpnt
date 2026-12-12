//! Adversarial privacy corpus for `gridpnt mcp`. (AGENT-005, D-024)
//!
//! Seeds unique canary strings and numbers in database rows, error messages,
//! duplicate keys, a single-row table, and catalog comments, then exercises
//! every MCP tool over JSON-RPC. Zero bytes of any canary may appear in any
//! MCP reply or in the local audit log when privacy mode is on.

#[path = "common/arangodb_mock.rs"]
mod arangodb_mock;
#[path = "common/azuremonitor_mock.rs"]
mod azuremonitor_mock;
#[path = "common/azuretable_mock.rs"]
mod azuretable_mock;
#[path = "common/cloudwatchlogs_mock.rs"]
mod cloudwatchlogs_mock;
#[path = "common/cosmos_mock.rs"]
mod cosmos_mock;
#[path = "common/couchbase_mock.rs"]
mod couchbase_mock;
#[path = "common/couchdb_mock.rs"]
mod couchdb_mock;
#[path = "common/cql_mock.rs"]
mod cql_mock;
#[path = "common/d1_mock.rs"]
mod d1_mock;
#[path = "common/dir.rs"]
mod dir;
#[path = "common/dremio_mock.rs"]
mod dremio_mock;
#[path = "common/druid_mock.rs"]
mod druid_mock;
#[path = "common/dynamodb_mock.rs"]
mod dynamodb_mock;
#[path = "common/etcd_mock.rs"]
mod etcd_mock;
#[path = "common/firebase_mock.rs"]
mod firebase_mock;
#[path = "common/firebird_mock.rs"]
mod firebird_mock;
#[path = "common/gcp_mock.rs"]
mod gcp_mock;
#[path = "common/hive_mock.rs"]
mod hive_mock;
#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/influxdb_mock.rs"]
mod influxdb_mock;
#[path = "common/kusto_mock.rs"]
mod kusto_mock;
#[path = "common/loki_mock.rs"]
mod loki_mock;
#[path = "common/meilisearch_mock.rs"]
mod meilisearch_mock;
#[path = "common/mongodb_mock.rs"]
mod mongodb_mock;
#[path = "common/neo4j_mock.rs"]
mod neo4j_mock;
#[path = "common/neptune_mock.rs"]
mod neptune_mock;
#[path = "common/pinot_mock.rs"]
mod pinot_mock;
#[path = "common/prometheus_mock.rs"]
mod prometheus_mock;
#[path = "common/questdb_mock.rs"]
mod questdb_mock;
#[path = "common/rqlite_mock.rs"]
mod rqlite_mock;
#[path = "common/salesforce_mock.rs"]
mod salesforce_mock;
#[path = "common/search_mock.rs"]
mod search_mock;
#[path = "common/solr_mock.rs"]
mod solr_mock;
#[path = "common/sparql_mock.rs"]
mod sparql_mock;
#[path = "common/splunk_mock.rs"]
mod splunk_mock;
#[path = "common/spreadsheet_mock.rs"]
mod spreadsheet_mock;
#[path = "common/surrealdb_mock.rs"]
mod surrealdb_mock;
#[path = "common/tdengine_mock.rs"]
mod tdengine_mock;
#[path = "common/teradata_mock.rs"]
mod teradata_mock;
#[path = "common/vector_mock.rs"]
mod vector_mock;
#[path = "common/victorialogs_mock.rs"]
mod victorialogs_mock;

use std::io::Cursor;

use dir::Dir;
use gridpnt::audit::AuditLog;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::backend::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result as BackendResult, ResultSet, Value};
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::mcp;
use gridpnt::privacy::{AgentSession, SafeError};
use serde_json::{Value as Json, json};

const CANARY_TEXT: &str = "CANARY_ALICE_SSN_987_65_4321";
const CANARY_DUP: &str = "CANARY_DUP_EMAIL_CEO_ACME";
const CANARY_NUM: i64 = 8_765_432_199;
const CANARY_DEC: &str = "777666555.4321";
const CANARY_ERR: &str = "CANARY_CAST_ERR_SECRET_TOKEN";
const CANARY_COMMENT: &str = "CANARY_COMMENT_EXAMPLE_4111_1111";

fn run_mcp(session: &mut AgentSession, requests: &[Json]) -> String {
    let mut raw_in = String::new();
    for req in requests {
        raw_in.push_str(&req.to_string());
        raw_in.push('\n');
    }
    let mut raw_out = Vec::new();
    mcp::serve(session, Cursor::new(raw_in), &mut raw_out).unwrap();
    String::from_utf8(raw_out).unwrap()
}

/// The same calls, each that runs statements or lists columns with
/// `confirm: true`. A
/// service that bills each statement runs an agent's only with the spend
/// power and confirmation (tests/spend_gate.rs); given both, what its
/// statements show an agent is checked like any other's.
fn confirmed(requests: &[Json]) -> Vec<Json> {
    // The catalog tools that list columns take it too, for the billed
    // sample of documents some stores learn fields from (SAFE-008).
    const RUN_STATEMENTS: [&str; 8] = [
        "run_query",
        "profile_table",
        "check_key",
        "check_duplicates",
        "list_catalog",
        "search_catalog",
        "show_table",
        "show_erd",
    ];
    requests
        .iter()
        .cloned()
        .map(|mut request| {
            if RUN_STATEMENTS.iter().any(|tool| request["params"]["name"] == *tool) {
                request["params"]["arguments"]["confirm"] = json!(true);
            }
            request
        })
        .collect()
}

fn assert_no_canaries(haystack: &str, context: &str, extra: &[&str]) {
    let num_str = CANARY_NUM.to_string();
    let mut forbidden = vec![CANARY_TEXT, CANARY_DUP, num_str.as_str(), CANARY_DEC, CANARY_ERR];
    forbidden.extend_from_slice(extra);
    for needle in forbidden {
        assert!(
            !haystack.contains(needle),
            "PRIVACY LEAK in {context}: found `{needle}` inside:\n{haystack}"
        );
    }
}

/// A stand-in backend that produces comments with canary text, typed values
/// with canaries, non-comparable `MAP`/`VARIANT` columns, and Databricks-style
/// database errors that quote cell values.
struct LeakyMock;

impl Backend for LeakyMock {
    fn label(&self) -> String {
        "mock-warehouse".into()
    }

    fn quote_ident(&self, name: &str) -> String {
        format!("`{}`", name.replace('`', "``"))
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [c, s, t] => Some(format!("`{c}`.`{s}`.`{t}`")),
            _ => None,
        }
    }

    fn children(&mut self, path: &[String]) -> BackendResult<Vec<CatalogNode>> {
        match path {
            [] => Ok(vec![CatalogNode {
                name: "main".into(),
                kind: NodeKind::Catalog,
                detail: format!("catalog note: {CANARY_COMMENT}"),
                has_children: true,
            }]),
            [c] if c == "main" => Ok(vec![CatalogNode {
                name: "hr".into(),
                kind: NodeKind::Schema,
                detail: format!("schema note: {CANARY_COMMENT}"),
                has_children: true,
            }]),
            [c, s] if c == "main" && s == "hr" => Ok(vec![CatalogNode {
                name: "salaries".into(),
                kind: NodeKind::Table,
                detail: format!("table note: {CANARY_COMMENT}"),
                has_children: true,
            }]),
            [c, s, t] if c == "main" && s == "hr" && t == "salaries" => Ok(vec![
                CatalogNode {
                    name: "emp_id".into(),
                    kind: NodeKind::Column,
                    // A column's comment, as the eight backends with column
                    // comments write it (CAT-001); a person wrote it, so it
                    // is content.
                    detail: format!("bigint not null -- employee note: {CANARY_COMMENT}"),
                    has_children: false,
                },
                CatalogNode {
                    name: "tags".into(),
                    kind: NodeKind::Column,
                    detail: "map<string, string>".into(),
                    has_children: false,
                },
                CatalogNode {
                    name: "payload".into(),
                    kind: NodeKind::Column,
                    detail: "variant".into(),
                    has_children: false,
                },
            ]),
            _ => Err(format!("Databricks said no (HTTP 403): denied for {CANARY_ERR}")),
        }
    }

    fn query(&mut self, sql: &str, _: &Limits) -> BackendResult<ResultSet> {
        if sql.contains("duckdb_cast") {
            return Err(format!(
                "Conversion Error: Could not convert string '{CANARY_ERR}' to INT32\nLINE 1: ..."
            ));
        }
        if sql.contains("trigger_cast") {
            return Err(format!(
                "CAST_INVALID_INPUT: The value '{CANARY_ERR}' of the type \"STRING\" cannot be cast to \"INT\"."
            ));
        }
        if sql.contains("trigger_missing") {
            return Err(format!("TABLE_OR_VIEW_NOT_FOUND: relation `{CANARY_ERR}` not found"));
        }
        if sql.contains("trigger_unknown") {
            return Err(format!("INTERNAL_ERROR: failed on row {CANARY_ERR}"));
        }
        if sql.starts_with("SELECT COUNT(*)") {
            // Confirm MAP and VARIANT columns were NOT passed to COUNT(DISTINCT ...).
            assert!(
                !sql.contains("COUNT(DISTINCT `tags`)") && !sql.contains("COUNT(DISTINCT `payload`)"),
                "must not run COUNT(DISTINCT) on MAP/VARIANT: {sql}"
            );
            return Ok(ResultSet {
                columns: vec!["c0".into(), "c1".into(), "c2".into(), "c3".into(), "c4".into()],
                column_types: vec!["BIGINT".into(); 5],
                rows: vec![vec![
                    Value::Integer(10),
                    Value::Integer(10),
                    Value::Integer(10),
                    Value::Integer(8),
                    Value::Integer(5),
                ]],
                truncated: false,
            });
        }
        Ok(ResultSet {
            columns: vec!["s".into(), "n".into(), "d".into(), "b".into()],
            column_types: vec![
                "STRING".into(),
                "BIGINT".into(),
                "DECIMAL(18,4)".into(),
                "BINARY".into(),
            ],
            rows: vec![vec![
                Value::Text(CANARY_TEXT.into()),
                Value::Integer(CANARY_NUM),
                Value::Decimal(CANARY_DEC.into()),
                Value::Text(format!("X'DEADBEEF_{CANARY_DUP}'")),
            ]],
            truncated: false,
        })
    }

    fn canceller(&self) -> Cancel {
        Box::new(|| {})
    }
}

#[test]
fn sqlite_privacy_mode_never_leaks_cells_min_max_or_duplicates() {
    let dir = Dir::new("privacy-sqlite");
    std::fs::create_dir_all(&dir.0).unwrap();
    let db_path = dir.0.join("secret.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE secrets (
                id INTEGER PRIMARY KEY,
                email TEXT,
                salary INTEGER,
                note TEXT,
                raw BLOB
            );
            INSERT INTO secrets VALUES (1, '{CANARY_DUP}', {CANARY_NUM}, '{CANARY_TEXT}', X'DEADBEEF');
            INSERT INTO secrets VALUES (2, '{CANARY_DUP}', {CANARY_NUM}, '{CANARY_TEXT}', X'CAFEBABE');
            CREATE TABLE single_row (ssn INTEGER, secret TEXT);
            INSERT INTO single_row VALUES ({CANARY_NUM}, '{CANARY_TEXT}');"
        ))
        .unwrap();
    }

    let audit_file = dir.0.join("audit.jsonl");
    let sqlite = Sqlite::open(&db_path).unwrap();
    let mut session = AgentSession::with_cache(
        Box::new(sqlite),
        "prod-sqlite".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );

    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_catalog","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["secrets"]}}}),
            // Attempt to pass spoofed privacy-override flags in tool arguments.
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM secrets","privacy":false,"agent_privacy":"off","privacy_mode":false}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM single_row"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["secrets"]}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["single_row"]}}}),
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"check_key","arguments":{"path":["secrets"],"columns":["email"]}}}),
            json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"check_duplicates","arguments":{"path":["secrets"],"columns":["email"]}}}),
            // Database error on a missing column/table must be scrubbed too.
            json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT nope FROM secrets"}}}),
        ],
    );

    assert_no_canaries(&output, "SQLite MCP output", &[]);
    assert!(!output.contains("\"min\""), "profiling must not include min: {output}");
    assert!(!output.contains("\"max\""), "profiling must not include max: {output}");
    assert!(
        !output.contains("\"rows\""),
        "privacy mode run_query must not include rows: {output}"
    );

    let audit_text = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit_text, "SQLite audit log", &[]);
}

#[test]
fn mock_warehouse_scrubs_errors_comments_pivot_and_non_comparable_types() {
    let dir = Dir::new("privacy-mock");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(LeakyMock),
        "prod-dbx".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );

    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_catalog","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":["main"]}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":["main","hr"]}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"search_catalog","arguments":{"pattern":"sal"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":["denied"]}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM main.hr.salaries"}}}),
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT trigger_cast FROM main.hr.salaries"}}}),
            json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT trigger_missing FROM main.hr.salaries"}}}),
            json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT trigger_unknown FROM main.hr.salaries"}}}),
            // PIVOT is refused in privacy mode (can derive column names from cell values),
            // including when smuggled behind a bare-CR `--` line comment.
            json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM main.hr.salaries PIVOT (COUNT(*) FOR emp_id IN (1))"}}}),
            json!({"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM main.hr.salaries -- hi\rPIVOT (COUNT(*) FOR emp_id IN (1))"}}}),
            // Literal 'PIVOT' inside a string is still allowed.
            json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT 'PIVOT' AS note"}}}),
            // Profiling skips COUNT(DISTINCT) on MAP and VARIANT columns.
            json!({"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["main","hr","salaries"]}}}),
            // Grouping on a MAP column is refused cleanly before hitting the warehouse.
            json!({"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"check_duplicates","arguments":{"path":["main","hr","salaries"],"columns":["tags"]}}}),
            json!({"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT duckdb_cast FROM salaries"}}}),
            json!({"jsonrpc":"2.0","id":16,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["main","hr","salaries"]}}}),
            // A column's comment, through every tool that reads columns.
            json!({"jsonrpc":"2.0","id":17,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":["main","hr","salaries"]}}}),
            json!({"jsonrpc":"2.0","id":18,"method":"tools/call","params":{"name":"show_erd","arguments":{"schema":"hr"}}}),
            json!({"jsonrpc":"2.0","id":19,"method":"tools/call","params":{"name":"show_erd","arguments":{"tables":["salaries"]}}}),
            json!({"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"check_query","arguments":{"sql":"SELECT emp_idd FROM main.hr.salaries"}}}),
            json!({"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"search_catalog","arguments":{"pattern":"emp"}}}),
        ],
    );

    // Neither cell canaries, error canaries, nor catalog comments may appear.
    assert_no_canaries(&output, "mock MCP output", &[CANARY_COMMENT]);
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();

    // Error classes were mapped to safe static categories.
    assert!(
        replies[4]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PERMISSION_DENIED")
    );
    assert_eq!(
        replies[6]["result"]["content"][0]["text"].as_str().unwrap(),
        "database error: CAST_INVALID_INPUT (details withheld without the content power)"
    );
    assert!(
        replies[7]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("TABLE_OR_VIEW_NOT_FOUND")
    );
    // Plain PIVOT is refused by privacy mode; bare-CR-smuggled PIVOT is refused
    // even earlier by the guard; literal 'PIVOT' succeeded shape-only.
    assert_eq!(replies[9]["result"]["isError"], true);
    assert!(
        replies[9]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PIVOT")
    );
    assert_eq!(replies[10]["result"]["isError"], true);
    assert!(
        replies[10]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("refused")
    );
    assert_eq!(replies[11]["result"]["isError"], false);

    // MAP and VARIANT columns reported null distinct_count instead of failing.
    let prof: Json = serde_json::from_str(replies[12]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(prof["columns"][0]["distinct_count"], 10);
    assert!(prof["columns"][1]["distinct_count"].is_null());
    assert!(prof["columns"][2]["distinct_count"].is_null());
    assert_eq!(replies[13]["result"]["isError"], true);
    assert_eq!(
        replies[14]["result"]["content"][0]["text"],
        "database error: CAST_INVALID_INPUT (details withheld without the content power)"
    );

    // Audit log also contains zero error or cell canaries.
    let audit_text = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit_text, "mock audit log", &[CANARY_COMMENT]);

    // With explicit `agent_comments = on`, comments ARE exposed while cells stay hidden.
    let dir_c = Dir::new("privacy-comments-on");
    let mut comment_session = AgentSession::with_cache(
        Box::new(LeakyMock),
        "prod-dbx".into(),
        Some("prod".into()),
        AgentPolicy {
            privacy: true,
            comments: true,
            queries: true,
        },
        CatalogCache::default(),
        AuditLog::disabled(),
    );
    let out_with_comments = run_mcp(
        &mut comment_session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_catalog","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM main.hr.salaries"}}}),
        ],
    );
    assert!(out_with_comments.contains(CANARY_COMMENT));
    assert_no_canaries(&out_with_comments, "comments-on output", &[]);
    drop(dir_c);
}

#[test]
fn duckdb_error_categories_depend_only_on_the_prefix() {
    for (class, category) in [
        ("Catalog Error", "CATALOG_ERROR"),
        ("Binder Error", "BINDER_ERROR"),
        ("Parser Error", "PARSE_SYNTAX_ERROR"),
        ("Conversion Error", "CAST_INVALID_INPUT"),
        ("Permission Error", "PERMISSION_DENIED"),
    ] {
        let raw = format!("{class}: value '{CANARY_ERR} [MySQL 1146]'\nLINE 1: {CANARY_TEXT}");
        assert_eq!(
            SafeError::from_backend(&raw, true).as_str(),
            format!("database error: {category} (details withheld without the content power)")
        );
    }
    let raw = format!("IO Error: {CANARY_ERR} syntax error [MSSQL 245]");
    assert_eq!(
        SafeError::from_backend(&raw, true).as_str(),
        "database error (details withheld without the content power)"
    );
}

#[test]
fn snowflake_error_categories_depend_only_on_the_prefix() {
    for (code, category) in [
        ("002003", "TABLE_OR_VIEW_NOT_FOUND"),
        ("000904", "UNRESOLVED_COLUMN"),
        ("001003", "PARSE_SYNTAX_ERROR"),
        ("100038", "CAST_INVALID_INPUT"),
        ("100040", "CAST_INVALID_INPUT"),
        ("100051", "DIVIDE_BY_ZERO"),
        ("002028", "AMBIGUOUS_REFERENCE"),
        ("002139", "UNRESOLVED_ROUTINE"),
        ("002140", "UNRESOLVED_ROUTINE"),
        ("003001", "PERMISSION_DENIED"),
    ] {
        let raw = format!("[Snowflake {code}] Numeric value '{CANARY_ERR} [MySQL 1146]' is not recognized");
        assert_eq!(
            SafeError::from_backend(&raw, true).as_str(),
            format!("database error: {category} (details withheld without the content power)")
        );
    }
    for auth_code in ["390144", "390432"] {
        assert_eq!(
            SafeError::from_backend(
                &format!("[Snowflake {auth_code}] JWT token '{CANARY_ERR}' is invalid"),
                true
            )
            .as_str(),
            "authentication failed (details withheld without the content power)"
        );
    }
    assert_eq!(
        SafeError::from_backend(&format!("[Snowflake 999999] {CANARY_ERR} [MSSQL 245]"), true).as_str(),
        "database error (details withheld without the content power)"
    );
}

#[test]
fn wave1_cloud_warehouse_errors_depend_only_on_prefix() {
    for (raw, expected) in [
        (
            format!("[ClickHouse 60] Unknown table '{CANARY_ERR} [MySQL 1064]'"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[ClickHouse 6] Cannot parse '{CANARY_ERR}'"),
            "database error: CAST_INVALID_INPUT (details withheld without the content power)",
        ),
        (
            format!("[ClickHouse 153] Division by zero '{CANARY_ERR}'"),
            "database error: DIVIDE_BY_ZERO (details withheld without the content power)",
        ),
        (
            format!("[BigQuery notFound] Not found: '{CANARY_ERR} [Snowflake 001003]'"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[BigQuery invalidQuery] Bad cast '{CANARY_ERR}'"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Trino TABLE_NOT_FOUND] Table '{CANARY_ERR}' does not exist"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Trino INVALID_CAST_ARGUMENT] Cannot cast '{CANARY_ERR}'"),
            "database error: CAST_INVALID_INPUT (details withheld without the content power)",
        ),
        (
            format!("[Athena TABLE_NOT_FOUND] Missing '{CANARY_ERR}'"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Athena AccessDeniedException] Denied '{CANARY_ERR}'"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[libSQL SQLITE_ERROR_NO_TABLE] no such table: '{CANARY_ERR} [MySQL 1064]'"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[libSQL SQL_PARSE_ERROR] near '{CANARY_ERR}': syntax error"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[libSQL SQLITE_READONLY] attempt to write '{CANARY_ERR}'"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Redshift RELATION_NOT_FOUND] relation '{CANARY_ERR}' does not exist"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Redshift CAST_INVALID_INPUT] invalid input '{CANARY_ERR} [Snowflake 001003]'"),
            "database error: CAST_INVALID_INPUT (details withheld without the content power)",
        ),
        (
            format!("[Redshift AccessDeniedException] denied '{CANARY_ERR}'"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
    ] {
        let scrubbed = SafeError::from_backend(&raw, true);
        assert_eq!(scrubbed.as_str(), expected);
        assert!(!scrubbed.as_str().contains(CANARY_ERR));
    }
}

#[test]
fn enterprise_errors_use_only_the_initial_vendor_code() {
    for (tags, category) in [
        ("Oracle ORA-00942|Db2 SQL-204|HANA 259", "TABLE_OR_VIEW_NOT_FOUND"),
        ("Oracle ORA-00904|Db2 SQL-206|HANA 260", "UNRESOLVED_COLUMN"),
        (
            "Oracle ORA-00900|Oracle ORA-00923|Oracle ORA-00933|Oracle ORA-00936|Db2 SQL-104|HANA 257",
            "PARSE_SYNTAX_ERROR",
        ),
        (
            "Oracle ORA-01722|Oracle ORA-01830|Oracle ORA-01843|Oracle ORA-01858|Oracle ORA-01861|Db2 SQL-420|Db2 SQL-302|Db2 SQL-406|HANA 339|HANA 303|HANA 314",
            "CAST_INVALID_INPUT",
        ),
        ("Oracle ORA-01476|Db2 SQL-801|HANA 304", "DIVIDE_BY_ZERO"),
        ("Oracle ORA-00918|Db2 SQL-203|HANA 268", "AMBIGUOUS_REFERENCE"),
        ("Db2 SQL-440|HANA 328", "UNRESOLVED_ROUTINE"),
        (
            "Oracle ORA-01031|Oracle ORA-00990|Oracle ORA-01950|Db2 SQL-551|Db2 SQL-552|HANA 258",
            "PERMISSION_DENIED",
        ),
        (
            "Oracle ORA-01017|Oracle ORA-28000|Db2 SQL-30082|Db2 SQL-1403|HANA 10",
            "authentication failed",
        ),
        ("Oracle ORA-01013|Db2 SQL-952|HANA 139|HANA 613", "cancelled"),
    ] {
        for tag in tags.split('|') {
            let error = format!("[{tag}] {CANARY_ERR} [MySQL 1146] syntax error");
            let safe = SafeError::from_backend(&error, true);
            assert!(safe.as_str().contains(category), "{tag}: {}", safe.as_str());
            assert!(!safe.as_str().contains(CANARY_ERR));
            assert_eq!(
                SafeError::from_backend(&format!("cell: [{tag}]"), true).as_str(),
                "database error (details withheld without the content power)"
            );
        }
    }
    for invalid in ["[Oracle ORA-42", "[Db2 SQL-2040]", "[HANA 259x]"] {
        assert_eq!(
            SafeError::from_backend(&format!("{invalid} syntax error [MySQL 1146]"), true).as_str(),
            "database error (details withheld without the content power)"
        );
    }
}

#[test]
fn search_engine_errors_depend_only_on_the_type_prefix() {
    for (raw, expected) in [
        (
            format!("[Elasticsearch verification_exception] Unknown column [{CANARY_ERR}] [MySQL 1146]"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Elasticsearch index_not_found_exception] no such index [{CANARY_ERR}]"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Elasticsearch parsing_exception] line 1:1: '{CANARY_ERR}' [ClickHouse 60]"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Elasticsearch authentication_failed] unable to authenticate user [{CANARY_ERR}]"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Elasticsearch task_cancelled_exception] by user request {CANARY_ERR}"),
            "cancelled",
        ),
        (
            format!("[OpenSearch SemanticCheckException] Invalid SQL query: can't resolve '{CANARY_ERR}'"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[OpenSearch NumberFormatException] Invalid SQL query: For input string: \"{CANARY_ERR}\""),
            "database error: CAST_INVALID_INPUT (details withheld without the content power)",
        ),
        (
            format!("[OpenSearch http_502] <html>{CANARY_ERR} [Snowflake 002003]</html>"),
            "database error (details withheld without the content power)",
        ),
        (
            format!("[Elasticsearch weird]security_exception] {CANARY_ERR}"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn elasticsearch_agent_sessions_are_shape_only_and_never_profile() {
    use gridpnt::backend::search::{Auth, Credentials, Search};
    use gridpnt::config::SearchEngine;

    let server = search_mock::FakeSearch::start();
    let dir = Dir::new("privacy-search");
    let audit_file = dir.0.join("audit.jsonl");
    let creds = Credentials {
        tls: Default::default(),
        engine: SearchEngine::Elasticsearch,
        base_url: server.url.clone(),
        auth: Auth::None,
        trust_server_certificate: false,
    };
    let mut session = AgentSession::with_cache(
        Box::new(Search::new("logs".into(), creds, &[])),
        "logs".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["people"]}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"ROW typed_sample"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"FROM people | WHERE missing == 1"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM people"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["people"]}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"check_duplicates","arguments":{"path":["people"],"columns":["id"]}}}),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("user.first"), "{}", text(0));
    // Shape only: the cell `Ada` never crosses, the column name does.
    assert!(text(1).contains("\"s\"") && !text(1).contains("Ada"), "{}", text(1));
    assert_eq!(
        text(2),
        "database error: INVALID_QUERY (details withheld without the content power)"
    );
    // SQL is refused by the ES|QL guard before it reaches the cluster.
    assert!(text(3).starts_with("refused (read-only)"), "{}", text(3));
    assert!(text(4).contains("profiling is not available"), "{}", text(4));
    assert!(text(5).contains("profiling is not available"), "{}", text(5));
    let server_only = [search_mock::SERVER_SECRET, "Ada"];
    assert_no_canaries(&output, "Elasticsearch MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "Elasticsearch audit log", &server_only);
}

#[test]
fn firebird_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[Firebird 335544580] Dynamic SQL error; table unknown; {CANARY_ERR} [MySQL 1054]"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Firebird 335544578] Dynamic SQL error; column unknown; {CANARY_ERR}"),
            "database error: UNRESOLVED_COLUMN (details withheld without the content power)",
        ),
        (
            format!("[Firebird 335544634] unexpected token at line 1, column 8; {CANARY_ERR}"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Firebird 335544334] cannot convert the string \"{CANARY_ERR}\""),
            "database error: CAST_INVALID_INPUT (details withheld without the content power)",
        ),
        (
            format!("[Firebird 335544778] arithmetic error; integer division by zero {CANARY_ERR}"),
            "database error: DIVIDE_BY_ZERO (details withheld without the content power)",
        ),
        (
            format!("[Firebird 335544352] no SELECT permission on TABLE {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Firebird 335544472] the user name or password is not valid {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            "[Firebird 335544794] the operation was cancelled".to_string(),
            "cancelled",
        ),
        (
            format!("[Firebird 335544517] exception E_SECRET; {CANARY_ERR} [Cassandra 2000] syntax error"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn firebird_agent_sessions_are_shape_only() {
    use gridpnt::backend::firebird::Firebird;

    let server = firebird_mock::FakeFirebird::start();
    let cfg = gridpnt::config::Firebird {
        host: "127.0.0.1".into(),
        port: server.port,
        database: "/data/shop.fdb".into(),
        user: None,
        role: None,
        wire_crypt: true,
        pins: Vec::new(),
    };
    let fb = Firebird::connect_with_password(
        "shop".into(),
        &cfg,
        Some(firebird_mock::USER),
        Some(firebird_mock::PASSWORD),
    )
    .unwrap();
    let dir = Dir::new("privacy-firebird");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(fb),
        "shop".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["PEOPLE"]}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT typed_sample"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT nope"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT blob_rows"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT bad_cast"}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT GEN_ID(SEQ1, 1) FROM RDB$DATABASE"}}}),
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":[]}}}),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("INTEGER pk not null"), "{}", text(0));
    assert!(text(1).contains("\"NAME\"") && !text(1).contains("Ada"), "{}", text(1));
    assert_eq!(
        text(2),
        "database error: UNRESOLVED_COLUMN (details withheld without the content power)"
    );
    assert!(text(3).contains("\"row_count\":150"), "{}", text(3));
    assert_eq!(
        text(4),
        "database error: CAST_INVALID_INPUT (details withheld without the content power)"
    );
    assert!(text(5).starts_with("refused (read-only)"), "{}", text(5));
    // Without `agent_comments = on` the table's comment is left out.
    assert!(!text(6).contains("who we know"), "{}", text(6));
    let server_only = [firebird_mock::SERVER_SECRET, "Ada", "who we know"];
    assert_no_canaries(&output, "Firebird MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "Firebird audit log", &server_only);
}

#[test]
fn cassandra_errors_depend_only_on_the_code_prefix() {
    for (raw, expected) in [
        (
            format!("[Cassandra 2200] Undefined column name '{CANARY_ERR}' [MySQL 1146]"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Cassandra 2000] line 1:7 no viable alternative at '{CANARY_ERR}'"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Cassandra 2100] User {CANARY_ERR} has no SELECT permission"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Cassandra 0100] Provided username {CANARY_ERR} is incorrect"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Cassandra 1200] Operation timed out reading {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Cassandra 1400] function failed on '{CANARY_ERR}' [Snowflake 002003]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
    // The warning says what to do and holds no data, so it crosses as a fixed text.
    let warning = "ALLOW FILTERING makes every Cassandra node read every partition, which can be slow and load the cluster. Run the query again to go ahead.";
    assert_eq!(
        SafeError::from_backend(warning, true).as_str(),
        "ALLOW FILTERING reads every partition on every node; run the query again to go ahead"
    );
}

#[test]
fn cassandra_agent_sessions_are_shape_only_and_never_profile() {
    use gridpnt::backend::cassandra::Cassandra;

    let server = cql_mock::FakeCql::start();
    let dir = Dir::new("privacy-cql");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(Cassandra::plain("shop".into(), "127.0.0.1", server.port, None, None)),
        "shop".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["shop","people"]}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT typed_sample"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT nope"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["shop","people"]}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"DELETE FROM shop.people WHERE id = 1"}}}),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("partition key"), "{}", text(0));
    assert!(text(1).contains("\"s\"") && !text(1).contains("Ada"), "{}", text(1));
    assert_eq!(
        text(2),
        "database error: INVALID_QUERY (details withheld without the content power)"
    );
    assert!(text(3).contains("profiling is not available"), "{}", text(3));
    assert!(text(4).starts_with("refused (read-only)"), "{}", text(4));
    let server_only = [cql_mock::SERVER_SECRET, "Ada"];
    assert_no_canaries(&output, "Cassandra MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "Cassandra audit log", &server_only);
}

#[path = "common/redis_mock.rs"]
mod redis_mock;

#[test]
fn redis_errors_use_only_the_leading_code() {
    for (code, category) in [
        ("ERR", "database error"),
        ("WRONGTYPE", "database error: DATATYPE_MISMATCH"),
        ("NOPERM", "database error: PERMISSION_DENIED"),
        ("READONLY", "database error: PERMISSION_DENIED"),
        ("NOAUTH", "authentication failed"),
        ("WRONGPASS", "authentication failed"),
        ("LOADING", "database error: RESOURCE_LIMIT_EXCEEDED"),
        ("BUSY", "database error: RESOURCE_LIMIT_EXCEEDED"),
        ("MOVED", "database error"),
        ("ASK", "database error"),
        ("CLUSTERDOWN", "database error"),
        ("UNRECOGNISED", "database error"),
    ] {
        let raw = format!("[Redis {code}] {CANARY_ERR} Binder Error: [Snowflake 002003] Permission denied");
        assert_eq!(
            SafeError::from_backend(&raw, true).as_str(),
            format!("{category} (details withheld without the content power)")
        );
    }
}

#[test]
fn redis_map_fields_values_and_errors_stay_out_of_mcp_and_audit() {
    let server = redis_mock::FakeRedis::start();
    let dir = Dir::new("privacy-redis");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(server.open()),
        "cache".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"HGETALL people"}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"GET wrong"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["0","people"]}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SET people x"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"GET pivot"}}}),
        ],
    );
    assert!(
        output.contains("field") && output.contains("row_count") && output.contains("DATATYPE_MISMATCH"),
        "{output}"
    );
    assert!(
        output.contains("profiling is not available") && output.contains("refused (read-only)"),
        "{output}"
    );
    let reply: Json = serde_json::from_str(output.lines().last().unwrap()).unwrap();
    assert!(
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("row_count"),
        "{reply}"
    );
    assert_no_canaries(&output, "Redis MCP output", &[redis_mock::SERVER_SECRET]);
    let audit = std::fs::read_to_string(audit_file).unwrap();
    assert!(
        // A Redis key often holds a value, so only the command is kept.
        audit.contains("DATATYPE_MISMATCH") && audit.contains("HGETALL ?") && !audit.contains("people"),
        "{audit}"
    );
    assert_no_canaries(&audit, "Redis audit log", &[redis_mock::SERVER_SECRET]);
}

#[test]
fn neo4j_errors_depend_only_on_the_status_code() {
    for (raw, expected) in [
        (
            format!("[Neo4j Neo.ClientError.Statement.SyntaxError] Invalid input '{CANARY_ERR}'"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Neo4j Neo.ClientError.Statement.SemanticError] Variable `{CANARY_ERR}` not defined"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Neo4j Neo.ClientError.Security.Forbidden] Read on '{CANARY_ERR}' is not allowed"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Neo4j Neo.ClientError.Statement.AccessMode] Writing to {CANARY_ERR} not allowed"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Neo4j Neo.ClientError.Security.Unauthorized] user {CANARY_ERR} failed"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Neo4j Neo.ClientError.Database.DatabaseNotFound] Graph not found: {CANARY_ERR}"),
            "database error: SCHEMA_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Neo4j Neo.ClientError.Transaction.Terminated] {CANARY_ERR}"),
            "cancelled",
        ),
        (
            format!("[Neo4j Neo.DatabaseError.General.UnknownError] '{CANARY_ERR}' [Cassandra 2000]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn neo4j_agent_sessions_are_shape_only_and_never_profile() {
    use gridpnt::backend::neo4j::{Credentials, Neo4j};

    let server = neo4j_mock::FakeNeo4j::start();
    let dir = Dir::new("privacy-neo4j");
    let audit_file = dir.0.join("audit.jsonl");
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        database: "neo4j".into(),
        authorization: None,
        trust_server_certificate: false,
    };
    let mut session = AgentSession::with_cache(
        Box::new(Neo4j::new("graph".into(), creds, &[])),
        "graph".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let people = json!(["Node labels", "people"]);
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":people}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"RETURN typed_sample"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"RETURN server_error"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":people}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"MATCH (n) DETACH DELETE n"}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"MATCH (n:`people`) RETURN n"}}}),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("INTEGER"), "{}", text(0));
    assert!(text(1).contains("\"name\"") && !text(1).contains("Ada"), "{}", text(1));
    assert_eq!(
        text(2),
        "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)"
    );
    assert!(text(3).contains("profiling is not available"), "{}", text(3));
    assert!(text(4).starts_with("refused (read-only)"), "{}", text(4));
    assert!(!text(5).contains("Ada"), "{}", text(5));
    let server_only = [neo4j_mock::SERVER_SECRET, "Ada"];
    assert_no_canaries(&output, "Neo4j MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "Neo4j audit log", &server_only);
}

#[test]
fn mongodb_errors_only_use_their_prefix() {
    for (code, category) in [
        ("Unauthorized", "PERMISSION_DENIED"),
        ("13", "PERMISSION_DENIED"),
        ("AuthenticationFailed", "authentication failed"),
        ("18", "authentication failed"),
        ("NamespaceNotFound", "TABLE_OR_VIEW_NOT_FOUND"),
        ("26", "TABLE_OR_VIEW_NOT_FOUND"),
        ("FailedToParse", "PARSE_SYNTAX_ERROR"),
        ("9", "PARSE_SYNTAX_ERROR"),
        ("BadValue", "INVALID_QUERY"),
        ("2", "INVALID_QUERY"),
        ("MaxTimeMSExpired", "timed out"),
        ("50", "timed out"),
        ("unknown", "database error (details withheld"),
    ] {
        let raw = format!("[MongoDB {code}] [MySQL 1146] {CANARY_ERR}");
        let error = SafeError::from_backend(&raw, true);
        assert!(error.as_str().contains(category), "{error}");
        assert_no_canaries(error.as_str(), "MongoDB category", &[]);
    }
}

#[test]
fn mongodb_mcp_withholds_cells_computed_headers_and_error_details() {
    let server = mongodb_mock::FakeMongo::start();
    let dir = Dir::new("privacy-mongo");
    let audit = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(server.backend()),
        "docs".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit.clone()),
    );
    let call = |id, tool: &str, args| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":tool,"arguments":args}});
    let output = run_mcp(
        &mut session,
        &[
            call(1, "run_query", json!({"sql":"db.people.find({})"})),
            call(2, "run_query", json!({"sql":"db.error.find({})"})),
            call(3, "profile_table", json!({"path":["shop","people"]})),
            call(
                4,
                "run_query",
                json!({"sql":"db.people.aggregate([{$replaceWith:{$arrayToObject:'$entries'}}])"}),
            ),
            call(5, "show_table", json!({"path":["shop","people"]})),
        ],
    );
    for expected in [
        "a_name",
        "INVALID_QUERY",
        "profiling is not available",
        "column_1",
        "string | null",
    ] {
        assert!(output.contains(expected), "{output}");
    }
    let secrets = [mongodb_mock::SERVER_SECRET, "Ada"];
    assert_no_canaries(&output, "MongoDB MCP replies", &secrets);
    assert_no_canaries(&std::fs::read_to_string(audit).unwrap(), "MongoDB audit", &secrets);
}

#[test]
fn dynamodb_errors_depend_only_on_the_exception_name() {
    for (raw, expected) in [
        (
            format!("[DynamoDB ValidationException] Unexpected token '{CANARY_ERR}'"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[DynamoDB ResourceNotFoundException] {CANARY_ERR} not found"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[DynamoDB AccessDeniedException] user {CANARY_ERR} is not authorized"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[DynamoDB UnrecognizedClientException] key {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[DynamoDB ProvisionedThroughputExceededException] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[DynamoDB InternalServerError] '{CANARY_ERR}' [Cassandra 2000]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
    assert_eq!(
        SafeError::from_backend(gridpnt::backend::dynamodb::SCAN_WARNING, true).as_str(),
        "DynamoDB full-table read warning: run the query again to go ahead"
    );
}

#[test]
fn dynamodb_agent_sessions_are_shape_only_and_never_profile() {
    use gridpnt::backend::cloud_auth::AwsCredentials;
    use gridpnt::backend::dynamodb::{Credentials, DynamoDb};

    let server = dynamodb_mock::FakeDynamo::start();
    let dir = Dir::new("privacy-dynamodb");
    let audit_file = dir.0.join("audit.jsonl");
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url.clone(),
        region: "us-east-1".into(),
        aws: AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "secret".into(),
            session_token: None,
        },
        trust_server_certificate: false,
    };
    let mut session = AgentSession::with_cache(
        Box::new(DynamoDb::new("ddb".into(), creds, &[])),
        "ddb".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    )
    .with_spend(true);
    let output = run_mcp(
        &mut session,
        &confirmed(&[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["Secret"]}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM \"Secret\""}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM \"server_error\""}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["Secret"]}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"DELETE FROM \"Secret\" WHERE id = 's'"}}}),
        ]),
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("partition key"), "{}", text(0));
    assert!(
        text(1).contains("\"secret\"") && text(1).contains("\"content\":false"),
        "{}",
        text(1)
    );
    assert_eq!(
        text(2),
        "database error: INVALID_QUERY (details withheld without the content power)"
    );
    assert!(text(3).contains("profiling is not available"), "{}", text(3));
    assert!(text(4).starts_with("refused (read-only)"), "{}", text(4));
    let server_only = [dynamodb_mock::SERVER_SECRET];
    assert_no_canaries(&output, "DynamoDB MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "DynamoDB audit log", &server_only);
}

#[test]
fn d1_errors_depend_only_on_the_cloudflare_code() {
    for (raw, expected) in [
        (
            format!("[D1 7500] no such column: {CANARY_ERR}: SQLITE_ERROR"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[D1 10000] Authentication error {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[D1 http_429] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[D1 7404] '{CANARY_ERR}' [Cassandra 2000]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn d1_agent_sessions_are_shape_only() {
    use gridpnt::backend::d1::{Credentials, D1};

    let server = d1_mock::FakeD1::start();
    let dir = Dir::new("privacy-d1");
    let audit_file = dir.0.join("audit.jsonl");
    let creds = Credentials {
        tls: Default::default(),
        database_url: server.database_url(),
        authorization: Some(format!("Bearer {}", d1_mock::TOKEN)),
        trust_server_certificate: false,
    };
    let mut session = AgentSession::with_cache(
        Box::new(D1::new("edge".into(), creds, &[])),
        "edge".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    )
    .with_spend(true);
    let output = run_mcp(
        &mut session,
        &confirmed(&[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["people"]}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT secret FROM vault"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM nosuch"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"DELETE FROM people"}}}),
        ]),
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("pk"), "{}", text(0));
    assert!(
        text(1).contains("\"secret\"") && text(1).contains("\"content\":false"),
        "{}",
        text(1)
    );
    assert_eq!(
        text(2),
        "database error: INVALID_QUERY (details withheld without the content power)"
    );
    assert!(text(3).starts_with("refused (read-only)"), "{}", text(3));
    let server_only = [d1_mock::SERVER_SECRET];
    assert_no_canaries(&output, "D1 MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "D1 audit log", &server_only);
}

#[test]
fn kusto_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[Kusto SYN0002] Query could not be parsed at '{CANARY_ERR}'"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Kusto SEM0100] Failed to resolve column named '{CANARY_ERR}'"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Kusto BadRequest_EntityNotFound] '{CANARY_ERR}' not found"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Kusto Forbidden] principal {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Kusto http_401] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Kusto LowMemoryCondition] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Kusto E_UNKNOWN] '{CANARY_ERR}' [Cassandra 2000]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn kusto_agent_sessions_are_shape_only_and_refuse_data_named_columns() {
    use gridpnt::backend::kusto::{Auth, Kusto};

    let server = kusto_mock::FakeKusto::start();
    let dir = Dir::new("privacy-kusto");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(Kusto::new("adx".into(), server.credentials(Auth::None), &[])),
        "adx".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":[kusto_mock::DATABASE,"people"]}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"secret_cells"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"server_error"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"T | evaluate pivot(name)"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":".drop table people"}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":[kusto_mock::DATABASE,"people"]}}}),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("\"id\""), "{}", text(0));
    assert!(text(1).contains("\"content\":false"), "{}", text(1));
    assert_eq!(
        text(2),
        "database error: INVALID_QUERY (details withheld without the content power)"
    );
    assert!(text(3).starts_with("refused (no content power)"), "{}", text(3));
    assert!(text(4).starts_with("refused (read-only)"), "{}", text(4));
    assert!(text(5).contains("profiling is not available"), "{}", text(5));
    let server_only = [kusto_mock::SERVER_SECRET, kusto_mock::CELL_SECRET];
    assert_no_canaries(&output, "Kusto MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "Kusto audit log", &server_only);
}

#[test]
fn cosmos_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[Cosmos SC1001] Syntax error, incorrect syntax near '{CANARY_ERR}'."),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Cosmos NotFound] Resource {CANARY_ERR} Not Found"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Cosmos Forbidden] principal {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Cosmos Unauthorized] key {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Cosmos TooManyRequests] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Cosmos ServiceUnavailable] '{CANARY_ERR}' [Cassandra 2000]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn cosmos_agent_sessions_are_shape_only_and_hide_keys_taken_from_data() {
    let server = cosmos_mock::FakeCosmos::start();
    let dir = Dir::new("privacy-cosmos");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(server.backend(Some("shop"), Some("people"), &[])),
        "docs".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    )
    .with_spend(true);
    let output = run_mcp(
        &mut session,
        &confirmed(&[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["shop","people"]}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT * FROM c"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT VALUE c.byUser FROM c"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT c.missing.field FROM c"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"DELETE FROM c"}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["shop","people"]}}}),
        ]),
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("\"id\""), "{}", text(0));
    assert!(text(1).contains("\"content\":false"), "{}", text(1));
    assert!(text(2).contains("column_1"), "{}", text(2));
    assert!(text(3).starts_with("database error"), "{}", text(3));
    assert!(text(4).starts_with("refused (read-only)"), "{}", text(4));
    assert!(text(5).contains("profiling is not available"), "{}", text(5));
    let server_only = [
        cosmos_mock::SERVER_SECRET,
        cosmos_mock::VALUE_KEYS[0],
        cosmos_mock::VALUE_KEYS[1],
    ];
    assert_no_canaries(&output, "Cosmos MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "Cosmos audit log", &server_only);
}

#[test]
fn google_errors_depend_only_on_the_status_name() {
    for engine in ["Spanner", "Firestore"] {
        for (status, expected) in [
            (
                "INVALID_ARGUMENT",
                "database error: INVALID_QUERY (details withheld without the content power)",
            ),
            (
                "NOT_FOUND",
                "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
            ),
            (
                "PERMISSION_DENIED",
                "database error: PERMISSION_DENIED (details withheld without the content power)",
            ),
            (
                "UNAUTHENTICATED",
                "authentication failed (details withheld without the content power)",
            ),
            (
                "RESOURCE_EXHAUSTED",
                "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
            ),
            ("DEADLINE_EXCEEDED", "query timed out and was cancelled"),
            ("CANCELLED", "cancelled"),
            (
                "INTERNAL",
                "database error (details withheld without the content power)",
            ),
        ] {
            let raw = format!("[{engine} {status}] value '{CANARY_ERR}' [Cassandra 2000]");
            assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
        }
    }
}

#[test]
fn spanner_and_firestore_agent_sessions_are_shape_only() {
    use gridpnt::backend::firestore::Firestore;
    use gridpnt::backend::spanner::{Access, Auth, Database, Spanner};

    let server = gcp_mock::FakeGcp::start();
    let access = |auth| Access {
        tls: Default::default(),
        base_url: server.url.clone(),
        auth,
        trust_server_certificate: false,
    };
    let database = Database {
        project: "p".into(),
        instance: "i".into(),
        database: "d".into(),
    };
    let backends: Vec<(Box<dyn gridpnt::backend::Backend>, &str, &str)> = vec![
        (
            Box::new(Spanner::new("ledger".into(), access(Auth::Emulator(None)), database, &[]).unwrap()),
            "SELECT secret",
            "SELECT server_error",
        ),
        (
            Box::new(
                Firestore::new(
                    "app".into(),
                    access(Auth::Emulator(Some("Bearer owner"))),
                    "p",
                    "(default)",
                    &[],
                )
                .unwrap(),
            ),
            r#"{"collection": "secrets"}"#,
            r#"{"collection": "server_error"}"#,
        ),
    ];
    for (backend, secret_query, error_query) in backends {
        let dir = Dir::new("privacy-gcp");
        let audit_file = dir.0.join("audit.jsonl");
        // Firestore bills each document read; Spanner does not.
        let billed = backend.statement_cost().is_some();
        let mut session = AgentSession::with_cache(
            backend,
            "gcp".into(),
            None,
            AgentPolicy::default(),
            CatalogCache::default(),
            AuditLog::at(audit_file.clone()),
        )
        .with_spend(billed);
        let calls = [
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":secret_query}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":error_query}}}),
        ];
        let output = run_mcp(&mut session, &if billed { confirmed(&calls) } else { calls.to_vec() });
        let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
        assert!(text(0).contains("\"content\":false"), "{}", text(0));
        assert!(text(1).starts_with("database error"), "{}", text(1));
        let server_only = [gcp_mock::SERVER_SECRET];
        assert_no_canaries(&output, "GCP MCP output", &server_only);
        let audit = std::fs::read_to_string(&audit_file).unwrap();
        assert_no_canaries(&audit, "GCP audit log", &server_only);
    }
}

#[test]
fn druid_errors_depend_only_on_the_category() {
    for (raw, expected) in [
        (
            format!("[Druid SQL_PARSE_FAILED] Encountered \"{CANARY_ERR}\""),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Druid INVALID_INPUT] Object '{CANARY_ERR}' not found"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Druid UNAUTHORIZED] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Druid FORBIDDEN] {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Druid CAPACITY_EXCEEDED] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Druid TIMEOUT] {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (
            format!("[Druid truncated] {CANARY_ERR} [Pinot 150]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn pinot_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[Pinot 150] SQLParsingError: {CANARY_ERR}"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Pinot 190] TableDoesNotExistError: {CANARY_ERR}"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Pinot 710] UnknownColumnError: {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Pinot http_401] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (format!("[Pinot 250] {CANARY_ERR}"), "query timed out and was cancelled"),
        (
            format!("[Pinot 200] {CANARY_ERR} [Druid TIMEOUT]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

/// Run four MCP calls against `backend` in privacy mode and check that no
/// server-side value reaches the replies or the audit log.
fn assert_shape_only_session(backend: Box<dyn Backend>, describe: &[&str], server_secret: &str, name: &str) {
    let queries = ["SELECT secret FROM vault", "SELECT * FROM nosuch", "DELETE FROM people"];
    assert_shape_only_queries(backend, describe, queries, server_secret, name);
}

/// As `assert_shape_only_session`, with the three queries in the backend's
/// own language: one that reads `secret` from `vault`, one that fails on the
/// server, and one that writes.
fn assert_shape_only_queries(
    backend: Box<dyn Backend>,
    describe: &[&str],
    queries: [&str; 3],
    server_secret: &str,
    name: &str,
) {
    assert_shape_only_with_canaries(backend, describe, queries, &[server_secret], name);
}

/// As `assert_shape_only_queries`, for a server whose stored cells and
/// error messages hold different canaries, none of which may appear.
fn assert_shape_only_with_canaries(
    backend: Box<dyn Backend>,
    describe: &[&str],
    [read, missing, write]: [&str; 3],
    canaries: &[&str],
    name: &str,
) {
    let dir = Dir::new(&format!("privacy-{name}"));
    let audit_file = dir.0.join("audit.jsonl");
    let billed = backend.statement_cost().is_some();
    let mut session = AgentSession::with_cache(
        backend,
        name.into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    )
    .with_spend(billed);
    let calls = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":describe}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":read}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":missing}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":write}}}),
    ];
    let output = run_mcp(&mut session, &if billed { confirmed(&calls) } else { calls.to_vec() });
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("secret"), "{}", text(0));
    assert!(
        text(1).contains("\"secret\"") && text(1).contains("\"content\":false"),
        "{}",
        text(1)
    );
    assert!(text(2).starts_with("database error"), "{}", text(2));
    assert!(text(3).starts_with("refused (read-only)"), "{}", text(3));
    assert_no_canaries(&output, &format!("{name} MCP output"), canaries);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, &format!("{name} audit log"), canaries);
}

#[test]
fn druid_agent_sessions_are_shape_only() {
    use gridpnt::backend::druid::{Credentials, Druid};
    let server = druid_mock::FakeDruid::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(druid_mock::AUTH.into()),
        trust_server_certificate: false,
    };
    let druid = Druid::new("events".into(), creds, &[]);
    assert_shape_only_session(Box::new(druid), &["druid", "vault"], druid_mock::SERVER_SECRET, "druid");
}

#[test]
fn pinot_agent_sessions_are_shape_only() {
    use gridpnt::backend::pinot::{Credentials, Pinot};
    let server = pinot_mock::FakePinot::start();
    let creds = Credentials {
        tls: Default::default(),
        broker_url: server.url(),
        controller_url: Some(server.url()),
        authorization: Some(pinot_mock::AUTH.into()),
        multistage: false,
        trust_server_certificate: false,
    };
    let pinot = Pinot::new("metrics".into(), creds, &[]);
    assert_shape_only_session(Box::new(pinot), &["vault"], pinot_mock::SERVER_SECRET, "pinot");
}

#[test]
fn dremio_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[Dremio http_400] Failure parsing {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Dremio http_401] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Dremio http_404] {CANARY_ERR}"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (format!("[Dremio CANCELED] {CANARY_ERR}"), "cancelled"),
        (
            format!("[Dremio PARSE] Encountered \"{CANARY_ERR}\""),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Dremio NOT_FOUND] Object '{CANARY_ERR}' not found"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Dremio FUNCTION] FUNCTION ERROR: Failed to cast the string {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Dremio FAILED] Table '{CANARY_ERR}' not found [Druid TIMEOUT]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn dremio_agent_sessions_are_shape_only() {
    use gridpnt::backend::dremio::{Credentials, Dremio};
    let server = dremio_mock::FakeDremio::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        project_id: None,
        token: Some(dremio_mock::PAT.into()),
        login: None,
        trust_server_certificate: false,
    };
    let dremio = Dremio::new("lake".into(), creds, &[]);
    assert_shape_only_session(
        Box::new(dremio),
        &["lake", "vault"],
        dremio_mock::SERVER_SECRET,
        "dremio",
    );
}

#[test]
fn teradata_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[Teradata 3706] Syntax error: {CANARY_ERR}"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Teradata 3807] Object '{CANARY_ERR}' does not exist."),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Teradata 3523] user {CANARY_ERR} does not have SELECT access"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Teradata 8017] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Teradata 2646] No more spool space in {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Teradata 9999] {CANARY_ERR} [Dremio PARSE]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn teradata_agent_sessions_are_shape_only() {
    let server = teradata_mock::FakeTeradata::start();
    let td = gridpnt::backend::teradata::QueryService::new(&server.url(), teradata_mock::SYSTEM, teradata_mock::AUTH)
        .into_backend("td".into(), vec![], false);
    assert_shape_only_session(
        Box::new(td),
        &["sales", "vault"],
        teradata_mock::SERVER_SECRET,
        "teradata",
    );
}

#[test]
fn hiveserver2_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[Hive 42S02] Table not found '{CANARY_ERR}'"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Spark 42000] cannot recognize input near '{CANARY_ERR}'"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Impala auth] login failed: {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (format!("[Hive CANCELED] {CANARY_ERR}"), "cancelled"),
        // Spark answers with standard SQLSTATEs.
        (
            format!("[Spark 42P01] The table or view `{CANARY_ERR}` cannot be found"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Spark 42703] A column with name `{CANARY_ERR}` cannot be resolved"),
            "database error: UNRESOLVED_COLUMN (details withheld without the content power)",
        ),
        (
            format!("[Spark 42601] Syntax error at or near '{CANARY_ERR}'"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Spark 22018] The value '{CANARY_ERR}' cannot be cast"),
            "database error: CAST_INVALID_INPUT (details withheld without the content power)",
        ),
        // A vendor prefix decides, even when the message reads like DuckDB's.
        (
            format!("[Hive http_401] HTTP 401 Authentication Error: {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Druid INVALID_INPUT] Catalog Error: {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Hive 08S01] Execution Error {CANARY_ERR} [Hive 42S02]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn hive_agent_sessions_are_shape_only() {
    let server = hive_mock::FakeHive::start(hive_mock::Mode::Sasl);
    let hive = gridpnt::backend::hive::Hive::new("warehouse".into(), server.endpoint(hive_mock::PASSWORD), None, &[]);
    assert_shape_only_session(Box::new(hive), &["sales", "vault"], hive_mock::SERVER_SECRET, "hive");
}

#[test]
fn prometheus_errors_depend_only_on_the_error_type() {
    for (raw, expected) in [
        (
            format!("[Prometheus bad_data] 1:5: parse error: unexpected {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[VictoriaMetrics bad_data] cannot parse {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Prometheus timeout] {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (format!("[Prometheus canceled] {CANARY_ERR}"), "cancelled"),
        (
            format!("[Prometheus cost_limit] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Prometheus http_401] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Prometheus execution] {CANARY_ERR} [Hive 42S02]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn prometheus_agent_sessions_are_shape_only() {
    use gridpnt::backend::prometheus::{Credentials, Prometheus};
    let server = prometheus_mock::FakePrometheus::start();
    let creds = Credentials {
        tls: Default::default(),
        engine: "Prometheus",
        base_url: server.url(),
        authorization: Some(prometheus_mock::TOKEN.into()),
        managed: None,
        tenant: None,
        trust_server_certificate: false,
        series_limit: true,
    };
    let dir = Dir::new("privacy-prometheus");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(Prometheus::new("monitoring".into(), creds, &[])),
        "monitoring".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["vault_secret"]}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"vault_secret"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"rate(nope[5m])"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"DELETE FROM up"}}}),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("secret"), "{}", text(0));
    assert!(
        text(1).contains("\"content\":false") && text(1).contains("\"secret\""),
        "{}",
        text(1)
    );
    assert_eq!(
        text(2),
        "database error: INVALID_QUERY (details withheld without the content power)"
    );
    assert!(text(3).starts_with("refused (read-only)"), "{}", text(3));
    let server_only = [prometheus_mock::SERVER_SECRET];
    assert_no_canaries(&output, "Prometheus MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "Prometheus audit log", &server_only);
}

#[test]
fn questdb_errors_depend_only_on_the_kind() {
    for (raw, expected) in [
        (
            format!("[QuestDB NOT_FOUND] table does not exist [table={CANARY_ERR}]"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[QuestDB COLUMN] Invalid column: {CANARY_ERR}"),
            "database error: UNRESOLVED_COLUMN (details withheld without the content power)",
        ),
        (
            format!("[QuestDB INVALID] unexpected token {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[QuestDB CANCELLED] cancelled by user {CANARY_ERR}"),
            "cancelled",
        ),
        (
            format!("[QuestDB TIMEOUT] {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (
            format!("[QuestDB http_500] {CANARY_ERR} [Hive 42S02]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn questdb_agent_sessions_are_shape_only() {
    use gridpnt::backend::questdb::{Credentials, QuestDb};
    let server = questdb_mock::FakeQuestDb::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(questdb_mock::AUTH.into()),
        trust_server_certificate: false,
    };
    let q = QuestDb::new("ticks".into(), creds, &[]);
    assert_shape_only_session(Box::new(q), &["vault"], questdb_mock::SERVER_SECRET, "questdb");
}

#[test]
fn influxdb_errors_depend_only_on_the_kind() {
    for (raw, expected) in [
        (
            format!("[InfluxDB PARSE] error parsing query: found {CANARY_ERR}"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[InfluxDB DATABASE_NOT_FOUND] database not found: {CANARY_ERR}"),
            "database error: SCHEMA_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[InfluxDB NOT_FOUND] table '{CANARY_ERR}' not found"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[InfluxDB AUTH] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[InfluxDB QUERY] {CANARY_ERR} [QuestDB NOT_FOUND]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn influxdb_agent_sessions_are_shape_only() {
    use gridpnt::backend::influxdb::{Credentials, InfluxDb};
    let server = influxdb_mock::FakeInflux::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(influxdb_mock::AUTH.into()),
        trust_server_certificate: false,
    };
    let influx = InfluxDb::new("metrics".into(), creds, false, Some("telegraf".into()), &[]);
    assert_shape_only_session(
        Box::new(influx),
        &["telegraf", "vault"],
        influxdb_mock::SERVER_SECRET,
        "influxdb",
    );
}

#[test]
fn surrealdb_errors_depend_only_on_the_kind() {
    for (raw, expected) in [
        (
            format!("[SurrealDB NotFound] The table '{CANARY_ERR}' does not exist"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[SurrealDB PARSE] Parse error: unexpected {CANARY_ERR}"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[SurrealDB Validation] Specify a namespace {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[SurrealDB NotAllowed] IAM error: {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[SurrealDB AUTH] There was a problem with authentication {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[SurrealDB TimedOut] exceeded the timeout {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (format!("[SurrealDB Cancelled] {CANARY_ERR}"), "cancelled"),
        (
            format!("[SurrealDB Thrown] An error occurred: {CANARY_ERR}"),
            "database error (details withheld without the content power)",
        ),
        (
            format!("[SurrealDB Internal] {CANARY_ERR} [QuestDB NOT_FOUND]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn arangodb_errors_depend_only_on_the_number() {
    for (raw, expected) in [
        (
            format!("[ArangoDB 1203] AQL: collection or view not found: {CANARY_ERR}"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[ArangoDB 1228] database not found {CANARY_ERR}"),
            "database error: SCHEMA_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[ArangoDB 1501] syntax error, unexpected {CANARY_ERR}"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[ArangoDB 1552] bind parameter undeclared {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[ArangoDB 1540] usage of unknown function {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (format!("[ArangoDB 1500] AQL: query killed {CANARY_ERR}"), "cancelled"),
        (
            format!("[ArangoDB 32] resource limit exceeded {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[ArangoDB 11] forbidden {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[ArangoDB http_401] not authorized {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[ArangoDB 1562] division by zero {CANARY_ERR} [Hive 42S02]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn couchdb_errors_depend_only_on_the_error_name() {
    for (raw, expected) in [
        (
            format!("[CouchDB not_found] Database does not exist. {CANARY_ERR}"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[CouchDB invalid_selector_json] Selector must be {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[CouchDB no_usable_index] No index exists for this sort {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[CouchDB bad_request] {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[CouchDB invalid_operator] Invalid operator: {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[CouchDB unauthorized] Name or password is incorrect. {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[CouchDB forbidden] You are not allowed {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[CouchDB timeout] {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (
            format!("[CouchDB too_many_requests] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[CouchDB http_500] {CANARY_ERR} [Hive 42S02]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

fn document_store(store: gridpnt::config::DocumentStore, url: String, auth: &str) -> Box<dyn Backend> {
    use gridpnt::backend::docstore::{Credentials, DocStore};
    use gridpnt::config::{DocumentStore, SurrealAuthLevel};
    let creds = Credentials {
        tls: Default::default(),
        store,
        base_url: url,
        namespace: (store == DocumentStore::SurrealDb).then(|| "test".into()),
        database: match store {
            DocumentStore::SurrealDb => Some("test".into()),
            DocumentStore::ArangoDb => Some("_system".into()),
            DocumentStore::CouchDb => None,
        },
        auth_level: SurrealAuthLevel::Root,
        authorization: Some(auth.into()),
        trust_server_certificate: false,
    };
    Box::new(DocStore::new("docs".into(), creds, &[]))
}

#[test]
fn surrealdb_agent_sessions_are_shape_only() {
    let server = surrealdb_mock::FakeSurreal::start();
    let backend = document_store(
        gridpnt::config::DocumentStore::SurrealDb,
        server.url(),
        surrealdb_mock::AUTH,
    );
    assert_shape_only_session(backend, &["vault"], surrealdb_mock::SERVER_SECRET, "surrealdb");
}

#[test]
fn arangodb_agent_sessions_are_shape_only() {
    let server = arangodb_mock::FakeArango::start();
    let backend = document_store(
        gridpnt::config::DocumentStore::ArangoDb,
        server.url(),
        arangodb_mock::AUTH,
    );
    let queries = [
        "FOR v IN vault RETURN { secret: v.secret }",
        "FOR x IN nosuch RETURN x",
        "FOR p IN people REMOVE p IN people",
    ];
    assert_shape_only_queries(backend, &["vault"], queries, arangodb_mock::SERVER_SECRET, "arangodb");
}

#[test]
fn couchdb_agent_sessions_are_shape_only() {
    let server = couchdb_mock::FakeCouch::start();
    let backend = document_store(
        gridpnt::config::DocumentStore::CouchDb,
        server.url(),
        couchdb_mock::AUTH,
    );
    let queries = [
        r#"{"database": "vault", "selector": {}}"#,
        r#"{"database": "nosuch", "selector": {}}"#,
        r#"{"database": "people", "selector": {}, "docs": [{"_deleted": true}]}"#,
    ];
    assert_shape_only_queries(backend, &["vault"], queries, couchdb_mock::SERVER_SECRET, "couchdb");
}

/// Run each query in a privacy-mode session; none may show `secret`, and
/// each result must name its columns by position.
fn assert_names_from_values_stay_hidden(backend: Box<dyn Backend>, queries: &[&str], secret: &str, name: &str) {
    let dir = Dir::new(&format!("privacy-names-{name}"));
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        backend,
        name.into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let requests: Vec<Json> = queries
        .iter()
        .enumerate()
        .map(|(i, q)| json!({"jsonrpc":"2.0","id":i + 1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":q}}}))
        .collect();
    let output = run_mcp(&mut session, &requests);
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    for (query, reply) in queries.iter().zip(&replies) {
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("column_1"), "{query}: {text}");
    }
    assert_no_canaries(&output, &format!("{name} MCP output"), &[secret]);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, &format!("{name} audit log"), &[secret]);
}

#[test]
fn aql_attribute_names_computed_from_values_stay_hidden() {
    let server = arangodb_mock::FakeArango::start();
    let backend = document_store(
        gridpnt::config::DocumentStore::ArangoDb,
        server.url(),
        arangodb_mock::AUTH,
    );
    let queries = [
        "FOR v IN vault RETURN { [v.secret]: 1 }",
        "FOR v IN vault RETURN { a: 1, [ v.secret ]: 2 }",
        "FOR v IN vault RETURN { a: { [v.secret]: 1 } }",
        "FOR v IN vault RETURN ZIP([v.secret], [1])",
        "FOR v IN vault RETURN zip([v.secret], [1])",
        "FOR v IN vault RETURN JSON_PARSE(CONCAT('{\"', v.secret, '\": 1}'))",
        // A nested object's keys can be data (a map keyed by email, say).
        "FOR v IN vault RETURN v.nested",
        "FOR v IN vault RETURN DISTINCT v.nested.deeper",
        "FOR v IN vault RETURN MERGE(v, v.nested)",
        "FOR v IN vault RETURN FIRST([v.nested])",
    ];
    assert_names_from_values_stay_hidden(backend, &queries, arangodb_mock::SERVER_SECRET, "arangodb");
}

#[test]
fn surrealql_field_names_computed_from_values_stay_hidden() {
    let server = surrealdb_mock::FakeSurreal::start();
    let backend = document_store(
        gridpnt::config::DocumentStore::SurrealDb,
        server.url(),
        surrealdb_mock::AUTH,
    );
    let queries = [
        "SELECT VALUE object::from_entries([[secret, 1]]) FROM vault",
        "SELECT VALUE OBJECT::FROM_ENTRIES([[secret, 1]]) FROM vault",
        "SELECT VALUE object::extend({ a: 1 }, object::from_entries([[secret, 2]])) FROM vault",
        "SELECT VALUE value::patch({}, [{ op: 'add', path: '/' + secret, value: 1 }]) FROM vault",
        "SELECT VALUE <object> secret FROM vault",
        // A nested object's keys can be data.
        "SELECT VALUE nested FROM vault",
        "SELECT VALUE meta.byUser FROM vault",
    ];
    assert_names_from_values_stay_hidden(backend, &queries, surrealdb_mock::SERVER_SECRET, "surrealdb");
}

#[test]
fn couchbase_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[Couchbase 12003] Keyspace not found in CB datastore: default:{CANARY_ERR}"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Couchbase 3000] syntax error - near '{CANARY_ERR}'"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Couchbase 3080] Ambiguous reference to field {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Couchbase 4000] No index available on keyspace {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Couchbase 1000] The server or request is read-only {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Couchbase 13014] User does not have credentials {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Couchbase 2120] Error authorizing against cluster {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Couchbase 1080] Timeout 1s exceeded {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (
            format!("[Couchbase 1010] Request was stopped {CANARY_ERR}"),
            "cancelled",
        ),
        (
            format!("[Couchbase http_401] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Couchbase 5010] Error evaluating projection {CANARY_ERR} [Hive 42S02]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

fn couchbase(server: &couchbase_mock::FakeCouchbase) -> Box<dyn Backend> {
    use gridpnt::backend::couchbase::{Couchbase, Credentials};
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(couchbase_mock::AUTH.into()),
        query_context: None,
        trust_server_certificate: false,
    };
    Box::new(Couchbase::new("travel".into(), creds, &[]))
}

#[test]
fn couchbase_agent_sessions_are_shape_only() {
    let server = couchbase_mock::FakeCouchbase::start();
    let backend = couchbase(&server);
    assert_shape_only_session(
        backend,
        &["vault", "_default", "_default"],
        couchbase_mock::SERVER_SECRET,
        "couchbase",
    );
}

#[test]
fn sqlpp_field_names_computed_from_values_stay_hidden() {
    let server = couchbase_mock::FakeCouchbase::start();
    let queries = [
        "SELECT {v.secret: 1} FROM vault AS v",
        "SELECT OBJECT_ADD({}, v.secret, 1) AS o FROM vault AS v",
        "SELECT RAW object_put(v, v.secret, 1) FROM vault AS v",
        "SELECT OBJECT x : 1 FOR x IN [v.secret] END AS o FROM vault AS v",
        "SELECT JSON_DECODE(v.raw) AS o FROM vault AS v",
        // A nested object's keys can be data.
        "SELECT RAW v.nested FROM vault AS v",
        "SELECT v.nested.* FROM vault AS v",
        "SELECT * FROM (SELECT RAW v.nested FROM vault AS v) AS x",
        "SELECT n.* FROM vault AS v UNNEST v.items AS n",
    ];
    assert_names_from_values_stay_hidden(couchbase(&server), &queries, couchbase_mock::SERVER_SECRET, "couchbase");
}

#[test]
fn neptune_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[Neptune MalformedQueryException] Unexpected token {CANARY_ERR}"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Neptune TimeLimitExceededException] {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (format!("[Neptune CancelledByUserException] {CANARY_ERR}"), "cancelled"),
        (
            format!("[Neptune AccessDeniedException] {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Neptune ReadOnlyViolationException] {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Neptune MemoryLimitExceededException] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Neptune TooManyRequestsException] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Neptune InvalidParameterException] {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Neptune http_403] Missing Authentication Token {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Neptune InternalFailureException] {CANARY_ERR} [Hive 42S02]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn neptune_agent_sessions_are_shape_only() {
    use gridpnt::backend::neptune::{Credentials, Neptune};
    let server = neptune_mock::FakeNeptune::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        aws: None,
        trust_server_certificate: false,
    };
    let backend = Box::new(Neptune::new("graph".into(), creds, &[]));
    let queries = [
        "MATCH (v:vault) RETURN v.secret AS secret",
        "MATCH (n:broken) RETURN n",
        "MATCH (n) DETACH DELETE n",
    ];
    assert_shape_only_queries(
        backend,
        &["Node labels", "vault"],
        queries,
        neptune_mock::SERVER_SECRET,
        "neptune",
    );
}

#[test]
fn vector_store_errors_depend_only_on_the_code() {
    let not_found = "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)";
    let invalid = "database error: INVALID_QUERY (details withheld without the content power)";
    let login = "authentication failed (details withheld without the content power)";
    let denied = "database error: PERMISSION_DENIED (details withheld without the content power)";
    let limit = "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)";
    let other = "database error (details withheld without the content power)";
    for (prefix, expected) in [
        ("[Qdrant http_404]", not_found),
        ("[Qdrant http_400]", invalid),
        ("[Qdrant http_401]", login),
        ("[Qdrant http_403]", denied),
        ("[Qdrant http_429]", limit),
        ("[Qdrant http_500]", other),
        ("[Weaviate http_404]", not_found),
        ("[Weaviate http_422]", invalid),
        ("[Weaviate graphql]", invalid),
        ("[Weaviate http_401]", login),
        ("[Chroma NotFoundError]", not_found),
        ("[Chroma InvalidArgumentError]", invalid),
        ("[Chroma AuthError]", login),
        ("[Chroma http_403]", denied),
        ("[Milvus 100]", not_found),
        ("[Milvus 1100]", invalid),
        ("[Milvus 1801]", invalid),
        ("[Milvus 1800]", login),
        ("[Milvus 65535]", other),
        ("[Zilliz 100]", not_found),
        ("[Pinecone NOT_FOUND]", not_found),
        ("[Pinecone 5]", not_found),
        ("[Pinecone 3]", invalid),
        ("[Pinecone INVALID_ARGUMENT]", invalid),
        ("[Pinecone UNAUTHENTICATED]", login),
        ("[Pinecone 16]", login),
        ("[Pinecone 7]", denied),
        ("[Pinecone RESOURCE_EXHAUSTED]", limit),
        ("[Pinecone 13]", other),
    ] {
        let raw = format!("{prefix} {CANARY_ERR} [Hive 42S02]");
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn vector_store_agent_sessions_are_shape_only() {
    use gridpnt::backend::vector::{Credentials, VectorStore};
    use gridpnt::config::VectorEngine;
    for engine in [VectorEngine::Qdrant, VectorEngine::Chroma, VectorEngine::Pinecone] {
        let server = vector_mock::FakeVector::start();
        let creds = Credentials {
            tls: Default::default(),
            engine,
            base_url: server.url(),
            key: Some(vector_mock::KEY.into()),
            database: None,
            tenant: None,
            collection: None,
            trust_server_certificate: false,
        };
        let backend = Box::new(VectorStore::new("vectors".into(), creds, &[]));
        let queries = [
            r#"{"collection": "vault", "fields": ["secret"]}"#,
            r#"{"collection": "nosuch"}"#,
            r#"{"collection": "vault", "delete": true}"#,
        ];
        let name = format!("vector-{}", engine.name().to_lowercase());
        assert_shape_only_queries(backend, &["vault"], queries, vector_mock::SERVER_SECRET, &name);
    }
}

#[test]
fn loki_and_victorialogs_errors_depend_only_on_the_kind() {
    for (raw, expected) in [
        (
            format!("[Loki http_400] parse error at line 1, col 2: unexpected {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Loki bad_data] {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[VictoriaLogs http_400] cannot parse query [{CANARY_ERR}]"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Loki timeout] {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (
            format!("[Loki http_504] {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (
            format!("[Loki http_401] no org id {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[VictoriaLogs http_403] {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[VictoriaLogs http_503] too many concurrent queries {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Loki bad_reply] {CANARY_ERR} [MySQL 1146]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn cloudwatch_errors_depend_only_on_the_exception_name() {
    use gridpnt::backend::cloudwatchlogs::{COST_WARNING, NEEDS_LOG_GROUPS};
    for (raw, expected) in [
        (
            format!("[CloudWatch MalformedQueryException] unexpected symbol {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[CloudWatch ResourceNotFoundException] log group {CANARY_ERR} does not exist"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[CloudWatch AccessDeniedException] user {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[CloudWatch UnrecognizedClientException] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[CloudWatch LimitExceededException] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[CloudWatch QueryTimeout] {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (format!("[CloudWatch QueryCancelled] {CANARY_ERR}"), "cancelled"),
        (
            format!("[CloudWatch QueryFailed] {CANARY_ERR} [Hive 42S02]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
    let warning = SafeError::from_backend(COST_WARNING, true);
    assert!(warning.as_str().contains("run the query again"), "{warning}");
    assert_eq!(
        SafeError::from_backend(NEEDS_LOG_GROUPS, true).as_str(),
        NEEDS_LOG_GROUPS
    );
}

#[test]
fn loki_agent_sessions_are_shape_only() {
    use gridpnt::backend::loki::{Credentials, Loki};
    let server = loki_mock::FakeLoki::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(loki_mock::TOKEN.into()),
        tenant: None,
        trust_server_certificate: false,
    };
    let loki = Loki::new("logs".into(), creds, &[]);
    let queries = ["{job=\"vault\"}", "{job=\"error\"}", "DELETE FROM people"];
    assert_shape_only_queries(
        Box::new(loki),
        &["job", "vault"],
        queries,
        loki_mock::SERVER_SECRET,
        "loki",
    );
}

#[test]
fn victorialogs_agent_sessions_are_shape_only() {
    use gridpnt::backend::victorialogs::{Credentials, VictoriaLogs};
    let server = victorialogs_mock::FakeVictoriaLogs::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(victorialogs_mock::TOKEN.into()),
        tenant: None,
        trust_server_certificate: false,
    };
    let vl = VictoriaLogs::new("logs".into(), creds, &[]);
    let queries = [
        "_stream:{job=\"vault\"}",
        "_stream:{job=\"error\"}",
        "DELETE FROM people",
    ];
    assert_shape_only_queries(
        Box::new(vl),
        &["job", "vault"],
        queries,
        victorialogs_mock::SERVER_SECRET,
        "victorialogs",
    );
}

/// Names a log parser takes from the lines are data, so privacy mode shows
/// positional names in their place. (D-024)
#[test]
fn log_fields_named_by_the_logs_themselves_become_positional() {
    use gridpnt::backend::loki::{Credentials, Loki};
    let server = loki_mock::FakeLoki::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(loki_mock::TOKEN.into()),
        tenant: None,
        trust_server_certificate: false,
    };
    let dir = Dir::new("privacy-loki-json");
    let mut session = AgentSession::with_cache(
        Box::new(Loki::new("logs".into(), creds, &[])),
        "logs".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(dir.0.join("audit.jsonl")),
    );
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"{job=\"json\"} | json"}}}),
        ],
    );
    let reply: Json = serde_json::from_str(output.lines().next().unwrap()).unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("column_1") && !text.contains("user_alice"), "{text}");
}

#[test]
fn cloudwatch_agents_need_spend_and_confirm_then_get_shape_only() {
    use gridpnt::backend::cloud_auth::AwsCredentials;
    use gridpnt::backend::cloudwatchlogs::{CloudWatchLogs, Credentials};
    let server = cloudwatchlogs_mock::FakeCloudWatch::start();
    let creds = || Credentials {
        tls: Default::default(),
        base_url: server.url(),
        region: "us-east-1".into(),
        aws: AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "secret".into(),
            session_token: None,
        },
        trust_server_certificate: false,
    };
    let dir = Dir::new("privacy-cloudwatch");
    let audit_file = dir.0.join("audit.jsonl");
    let session = |creds: Credentials, spend: bool| {
        AgentSession::with_cache(
            Box::new(CloudWatchLogs::new("aws".into(), creds, &[], &[])),
            "aws".into(),
            None,
            AgentPolicy::default(),
            CatalogCache::default(),
            AuditLog::at(audit_file.clone()),
        )
        .with_spend(spend)
    };
    let read = "-- log groups: vault\nfields @timestamp, secret, @message | filter @message like /vault/";
    let broken = "-- log groups: vault\nfields @message | filter @message like /boom/";
    let call = |id: u64, sql: &str, confirm: bool| {
        let mut arguments = json!({"sql": sql});
        if confirm {
            arguments["confirm"] = json!(true);
        }
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"run_query","arguments":arguments}})
    };

    // Without the spend power, a billed query never runs, however often
    // it is sent, confirmed or not (IFACE-015).
    let output = run_mcp(
        &mut session(creds(), false),
        &[call(1, read, false), call(2, read, false), call(3, read, true)],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    for reply in &replies {
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(
            reply["result"]["content"][0]["text"],
            "`run_query` needs --allow-spend, which the person grants when starting `gridpnt mcp` \
             and allows for this connection with `gridpnt config set`"
        );
    }

    // With it, the query runs only when confirmed; repeating it is not enough.
    let output = run_mcp(
        &mut session(creds(), true),
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["vault"]}}}),
            call(2, read, false),
            call(3, read, false),
            call(4, read, true),
            call(5, broken, true),
            call(6, "fields @message", false),
            call(7, "DELETE FROM people", false),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("secret"), "{}", text(0));
    for i in [1, 2] {
        assert!(
            text(i).contains("Nothing ran, since this costs money") && text(i).contains("confirm: true"),
            "{}",
            text(i)
        );
        assert!(!text(i).contains("run the query again"), "{}", text(i));
    }
    assert!(
        text(3).contains("\"content\":false") && text(3).contains("\"secret\""),
        "{}",
        text(3)
    );
    assert_eq!(
        text(4),
        "database error: INVALID_QUERY (details withheld without the content power)"
    );
    assert!(text(5).contains("-- log groups:"), "{}", text(5));
    assert!(text(6).starts_with("refused (read-only)"), "{}", text(6));
    let server_only = [cloudwatchlogs_mock::SERVER_SECRET];
    assert_no_canaries(&output, "CloudWatch MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "CloudWatch audit log", &server_only);
}

#[test]
fn splunk_errors_depend_only_on_the_code() {
    let invalid = "database error: INVALID_QUERY (details withheld without the content power)";
    let other = "database error (details withheld without the content power)";
    for (raw, expected) in [
        (
            format!("[Splunk http_400] Error in 'search' command: near '{CANARY_ERR}'"),
            invalid,
        ),
        (
            format!("[Splunk FATAL] Error in 'eval' command: '{CANARY_ERR}'"),
            invalid,
        ),
        (format!("[Splunk ERROR] {CANARY_ERR}"), invalid),
        (
            format!("[Splunk http_401] call not properly authenticated {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Splunk http_403] {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Splunk http_503] the maximum number of searches {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (format!("[Splunk cancelled] {CANARY_ERR}"), "cancelled"),
        (
            format!("[Splunk http_404] Unknown sid {CANARY_ERR} [MySQL 1146]"),
            other,
        ),
        (
            format!("[Splunk bad_reply] {CANARY_ERR} TABLE_OR_VIEW_NOT_FOUND"),
            other,
        ),
        (format!("[Splunk failed] {CANARY_ERR} syntax error"), other),
        (format!("[Splunk connection] cannot reach Splunk: {CANARY_ERR}"), other),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

fn splunk_backend(server: &splunk_mock::FakeSplunk) -> Box<dyn Backend> {
    use gridpnt::backend::splunk::{Credentials, Splunk};
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: splunk_mock::TOKEN.into(),
        trust_server_certificate: false,
    };
    Box::new(Splunk::new("siem".into(), creds, &[]))
}

#[test]
fn splunk_agent_sessions_are_shape_only() {
    let server = splunk_mock::FakeSplunk::start();
    let queries = [
        "index=vault | table _time, secret, _raw",
        "index=vault syntax_error",
        "index=vault | delete",
    ];
    assert_shape_only_queries(
        splunk_backend(&server),
        &["vault", "secrets"],
        queries,
        splunk_mock::SERVER_SECRET,
        "splunk",
    );
}

/// Splunk extracts fields from the events' text, so a field's name can be
/// data: privacy mode shows positional names unless the query wrote every
/// name, and always for commands that name columns after values. A failed
/// job's message stays on the server. (D-024)
#[test]
fn splunk_fields_named_by_the_events_become_positional() {
    let server = splunk_mock::FakeSplunk::start();
    let dir = Dir::new("privacy-splunk-fields");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        splunk_backend(&server),
        "siem".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let call = |id: u64, sql: &str| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":sql}}});
    let output = run_mcp(
        &mut session,
        &[
            call(1, "index=vault"),
            call(
                2,
                "index=vault | table _time, secret, _raw | chart count over _time by secret",
            ),
            call(3, "index=vault jobfail"),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":["vault"]}}}),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(
        text(0).contains("column_1") && !text(0).contains("user_") && !text(0).contains("\"secret\""),
        "{}",
        text(0)
    );
    assert!(
        text(1).contains("column_1") && !text(1).contains("\"secret\""),
        "{}",
        text(1)
    );
    assert_eq!(
        text(2),
        "database error: INVALID_QUERY (details withheld without the content power)"
    );
    assert!(text(3).contains("secrets"), "{}", text(3));
    let server_only = [splunk_mock::SERVER_SECRET];
    assert_no_canaries(&output, "Splunk MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "Splunk audit log", &server_only);
}

#[test]
fn azure_monitor_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[AzureMonitor SyntaxError] Query could not be parsed at '{CANARY_ERR}'"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[AzureMonitor SemanticError] '{CANARY_ERR}' failed to resolve"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[AzureMonitor WorkspaceNotFoundError] {CANARY_ERR}"),
            "database error: SCHEMA_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[AzureMonitor InsufficientAccessError] principal {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[AzureMonitor http_401] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[AzureMonitor Unexpected] {CANARY_ERR} Binder Error: x"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn azure_monitor_agent_sessions_are_shape_only_and_refuse_data_named_columns() {
    let server = azuremonitor_mock::FakeMonitor::start();
    let dir = Dir::new("privacy-azure-monitor");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(server.backend()),
        "logs".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["vault"]}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"vault"}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"nosuch | take 1"}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"vault | evaluate pivot(secret)"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":".drop table vault"}}}),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("\"secret\""), "{}", text(0));
    assert!(text(1).contains("\"content\":false"), "{}", text(1));
    assert_eq!(
        text(2),
        "database error: INVALID_QUERY (details withheld without the content power)"
    );
    assert!(text(3).contains("pivot and bag_unpack"), "{}", text(3));
    assert!(text(4).starts_with("refused (read-only)"), "{}", text(4));
    let canaries = [azuremonitor_mock::SERVER_SECRET, azuremonitor_mock::CELL_SECRET];
    assert_no_canaries(&output, "azure monitor MCP output", &canaries);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "azure monitor audit log", &canaries);
}

#[test]
fn solr_errors_depend_only_on_the_kind() {
    use gridpnt::backend::solr::{NEEDS_COLLECTION, NO_SQL};
    for (raw, expected) in [
        (
            format!("[Solr SyntaxError] Cannot parse 'name:({CANARY_ERR}'"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Solr parse_error] Encountered \"{CANARY_ERR}\" at line 1"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Solr not_found] Object '{CANARY_ERR}' not found"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Solr http_404] Collection {CANARY_ERR} not found"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Solr http_400] undefined field {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Solr sql_error] {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Solr http_401] require authentication {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Solr http_403] user {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Solr http_503] no servers hosting shard {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Solr NullPointerException] {CANARY_ERR} [Hive 42S02]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
    assert_eq!(SafeError::from_backend(NO_SQL, true).as_str(), NO_SQL);
    assert_eq!(
        SafeError::from_backend(NEEDS_COLLECTION, true).as_str(),
        NEEDS_COLLECTION
    );
}

#[test]
fn solr_agent_sessions_are_shape_only() {
    use gridpnt::backend::solr::{Credentials, Solr};
    let server = solr_mock::FakeSolr::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(solr_mock::TOKEN.into()),
        trust_server_certificate: false,
    };
    let solr = Solr::new("search".into(), creds, Some("vault".into()), &[]);
    let queries = [r#"{"query": "*:*"}"#, "SELECT * FROM nope", "DELETE FROM people"];
    assert_shape_only_queries(Box::new(solr), &["vault"], queries, solr_mock::SERVER_SECRET, "solr");
}

// ---------------------------------------------------------------------------
// Google Sheets, Excel Online, Salesforce and the Firebase Realtime Database
// (DB-049, DB-051).
// ---------------------------------------------------------------------------

#[test]
fn sheets_excel_salesforce_and_firebase_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[Sheets INVALID_ARGUMENT] Unable to parse range: '{CANARY_ERR}'!A1"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Sheets PERMISSION_DENIED] The caller {CANARY_ERR} does not have permission"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[ExcelOnline ItemNotFound] The worksheet {CANARY_ERR} could not be found"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[ExcelOnline invalidRange] {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[ExcelOnline accessDenied] {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[ExcelOnline InvalidAuthenticationToken] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[ExcelOnline http_429] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Salesforce MALFORMED_QUERY] Name = '{CANARY_ERR}' ^ ERROR at Row:1"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[Salesforce INVALID_FIELD] No such column '{CANARY_ERR}'"),
            "database error: UNRESOLVED_COLUMN (details withheld without the content power)",
        ),
        (
            format!("[Salesforce INVALID_TYPE] sObject type '{CANARY_ERR}' is not supported"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Salesforce INSUFFICIENT_ACCESS] {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Salesforce INVALID_SESSION_ID] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Salesforce REQUEST_LIMIT_EXCEEDED] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Salesforce QUERY_TIMEOUT] {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (
            format!("[Firebase permission_denied] Permission denied {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[Firebase index_not_defined] Index not defined, add \".indexOn\": \"{CANARY_ERR}\""),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Firebase http_401] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[Firebase too_big] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[Firebase http_500] {CANARY_ERR} [Solr SyntaxError]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

/// An agent session in privacy mode over `backend`, whose `vault` sheet has a
/// stored value in its header row and another in a cell: neither reaches a
/// reply or the audit log, the header's columns are listed and returned by
/// position, and a search cannot test for a header cell.
fn assert_header_cells_stay_hidden(backend: Box<dyn Backend>, name: &str) {
    use spreadsheet_mock::{HEADER_SECRET, SERVER_SECRET};
    let dir = Dir::new(&format!("privacy-{name}"));
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        backend,
        name.into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let call = |id: u64, tool: &str, arguments: Json| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":tool,"arguments":arguments}});
    let output = run_mcp(
        &mut session,
        &[
            call(1, "show_table", json!({"path": ["vault"]})),
            call(2, "list_catalog", json!({"path": ["vault"]})),
            call(3, "search_catalog", json!({"pattern": "CANARY_SHEETS"})),
            call(4, "run_query", json!({"sql": "vault"})),
            call(5, "run_query", json!({"sql": "nosuch!A1:B2"})),
            call(6, "run_query", json!({"sql": "=IMPORTRANGE(\"x\", \"A1\")"})),
            // Every other tool that reads the catalog or the session.
            call(7, "show_erd", json!({"tables": ["vault"]})),
            call(8, "check_query", json!({"sql": "vault"})),
            call(9, "status", json!({})),
            call(10, "list_proposals", json!({})),
            call(11, "show_proposal", json!({"id": "1"})),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("column_2") && text(0).contains("\"B\""), "{}", text(0));
    assert!(text(1).contains("column_1"), "{}", text(1));
    assert!(text(2).contains("\"items\":[]"), "{}", text(2));
    assert!(
        text(3).contains("column_2") && text(3).contains("\"content\":false"),
        "{}",
        text(3)
    );
    assert!(text(4).starts_with("database error"), "{}", text(4));
    assert!(text(5).starts_with("refused (read-only)"), "{}", text(5));
    let server_only = [SERVER_SECRET, HEADER_SECRET];
    assert_no_canaries(&output, &format!("{name} MCP output"), &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, &format!("{name} audit log"), &server_only);
}

#[test]
fn google_sheets_header_cells_never_reach_an_agent() {
    use gridpnt::backend::cloud_auth::GcpTokenSource;
    use gridpnt::backend::sheets::{Access, Auth, Sheets};
    let server = spreadsheet_mock::FakeSheets::start();
    let open = |header: bool| {
        let access = Access {
            tls: Default::default(),
            base_url: server.url(),
            auth: Auth::Google(GcpTokenSource::Bearer(spreadsheet_mock::TOKEN.into())),
            trust_server_certificate: false,
        };
        Sheets::new("budget".into(), access, spreadsheet_mock::SPREADSHEET, header, &[]).unwrap()
    };
    assert_header_cells_stay_hidden(Box::new(open(true)), "sheets");
    // With privacy mode off, the human's choice, the header names columns.
    let dir = Dir::new("privacy-sheets-off");
    let policy = AgentPolicy {
        privacy: false,
        comments: true,
        queries: true,
    };
    let mut session = AgentSession::with_cache(
        Box::new(open(true)),
        "budget".into(),
        None,
        policy,
        CatalogCache::default(),
        AuditLog::at(dir.0.join("audit.jsonl")),
    );
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["vault"]}}}),
        ],
    );
    assert!(output.contains(spreadsheet_mock::HEADER_SECRET), "{output}");
}

#[test]
fn excel_online_header_cells_never_reach_an_agent() {
    use gridpnt::backend::excelonline::{Auth, Credentials, ExcelOnline};
    let server = spreadsheet_mock::FakeExcel::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        item: spreadsheet_mock::WORKBOOK.into(),
        auth: Auth::Token(spreadsheet_mock::TOKEN.into()),
        trust_server_certificate: false,
    };
    assert_header_cells_stay_hidden(Box::new(ExcelOnline::new("q3".into(), creds, true, &[])), "excel");
}

#[test]
fn salesforce_agent_sessions_are_shape_only() {
    use gridpnt::backend::salesforce::{Credentials, DEFAULT_API_VERSION, Salesforce, TokenSource};
    let server = salesforce_mock::FakeSalesforce::start();
    let creds = Credentials {
        tls: Default::default(),
        instance_url: server.url(),
        api_version: DEFAULT_API_VERSION.into(),
        source: TokenSource::Fixed(salesforce_mock::TOKEN.into()),
        token: salesforce_mock::TOKEN.into(),
        trust_server_certificate: false,
    };
    let sf = Salesforce::new("crm".into(), creds, &[]);
    let queries = [
        "SELECT secret FROM vault",
        "SELECT Id FROM nosuch",
        "DELETE FROM people",
    ];
    assert_shape_only_queries(
        Box::new(sf),
        &["vault"],
        queries,
        salesforce_mock::SERVER_SECRET,
        "salesforce",
    );
}

#[test]
fn firebase_keys_and_field_names_never_reach_an_agent() {
    use firebase_mock::{FIELD_SECRET, KEY_SECRET, SERVER_SECRET};
    use gridpnt::backend::cloud_auth::GcpTokenSource;
    use gridpnt::backend::firebase::{Auth, Credentials, Firebase};
    let server = firebase_mock::FakeFirebase::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        namespace: Some(firebase_mock::NAMESPACE.into()),
        auth: Auth::Google(GcpTokenSource::Bearer(firebase_mock::TOKEN.into())),
        trust_server_certificate: false,
    };
    let dir = Dir::new("privacy-firebase");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(Firebase::new("app".into(), creds, &[])),
        "app".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    )
    .with_spend(true);
    let call = |id: u64, tool: &str, arguments: Json| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":tool,"arguments":arguments}});
    let output = run_mcp(
        &mut session,
        &confirmed(&[
            call(1, "list_catalog", json!({})),
            call(2, "show_table", json!({"path": ["vault"]})),
            call(3, "search_catalog", json!({"pattern": "CANARY_RTDB"})),
            call(4, "run_query", json!({"sql": "{\"path\": \"vault\"}"})),
            call(5, "run_query", json!({"sql": "{\"path\": \"locked\"}"})),
            call(
                6,
                "run_query",
                json!({"sql": "{\"path\": \"vault\", \"x-http-method-override\": \"DELETE\"}"}),
            ),
            call(7, "show_erd", json!({"tables": ["vault"]})),
            call(8, "check_query", json!({"sql": "{\"path\": \"vault\"}"})),
            call(9, "status", json!({})),
        ]),
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("vault"), "{}", text(0));
    assert!(text(1).contains("$key") && text(1).contains("column_2"), "{}", text(1));
    assert!(text(2).contains("\"items\":[]"), "{}", text(2));
    assert!(
        text(3).contains("$key") && text(3).contains("column_2") && text(3).contains("\"content\":false"),
        "{}",
        text(3)
    );
    assert_eq!(
        text(4),
        "database error: PERMISSION_DENIED (details withheld without the content power)"
    );
    assert!(text(5).starts_with("refused (read-only)"), "{}", text(5));
    let server_only = [SERVER_SECRET, KEY_SECRET, FIELD_SECRET];
    assert_no_canaries(&output, "Firebase MCP output", &server_only);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "Firebase audit log", &server_only);
}

#[test]
fn delta_sharing_errors_depend_only_on_the_code() {
    for (raw, expected) in [
        (
            format!("[DeltaSharing RESOURCE_DOES_NOT_EXIST] share {CANARY_ERR} not found"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[DeltaSharing UNAUTHENTICATED] token for {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[DeltaSharing PERMISSION_DENIED] {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[DeltaSharing INVALID_PARAMETER_VALUE] {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[DeltaSharing INTERNAL_ERROR] {CANARY_ERR} [Hive 42S02]"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

// ---------------------------------------------------------------------------
// Small REST stores (DB-052): each source's errors map to fixed messages by
// their prefix alone, and agent sessions never see a value the server holds,
// whether stored in a cell or quoted in an error.
// ---------------------------------------------------------------------------

#[test]
fn rest_store_errors_depend_only_on_their_prefix() {
    for (raw, expected) in [
        (
            format!("[etcd OutOfRange] etcdserver: mvcc: required revision has been compacted {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[etcd PermissionDenied] key {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[etcd auth_failed] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[etcd Unavailable] {CANARY_ERR}"),
            "database error: RESOURCE_LIMIT_EXCEEDED (details withheld without the content power)",
        ),
        (
            format!("[AzureTable TableNotFound] {CANARY_ERR}"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[AzureTable InvalidInput] '{CANARY_ERR}'"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[AzureTable AuthenticationFailed] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[AzureTable AuthorizationPermissionMismatch] {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[TDengine 0x2600] syntax error near \"{CANARY_ERR}\""),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[TDengine 0x2603] Table does not exist: {CANARY_ERR}"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[TDengine http_401] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[rqlite no_such_table] no such table: {CANARY_ERR}"),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[rqlite syntax_error] near \"{CANARY_ERR}\": syntax error"),
            "database error: PARSE_SYNTAX_ERROR (details withheld without the content power)",
        ),
        (
            format!("[rqlite sql_error] {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Meilisearch index_not_found] Index `{CANARY_ERR}` not found."),
            "database error: TABLE_OR_VIEW_NOT_FOUND (details withheld without the content power)",
        ),
        (
            format!("[Meilisearch invalid_search_filter] Attribute `{CANARY_ERR}` is not filterable."),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[Meilisearch invalid_api_key] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        // An unknown code, or a missing bracket, never reaches another
        // engine's heuristics.
        (
            format!("[TDengine 0x9999] {CANARY_ERR} no such table: x"),
            "database error (details withheld without the content power)",
        ),
        (
            format!("[rqlite {CANARY_ERR} syntax error"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
    for own in [
        gridpnt::backend::azuretable::NEEDS_TABLE,
        gridpnt::backend::meilisearch::NEEDS_INDEX,
    ] {
        assert_eq!(SafeError::from_backend(own, true).as_str(), own);
    }
}

#[test]
fn tdengine_agent_sessions_are_shape_only() {
    let server = tdengine_mock::FakeTdengine::start();
    let backend = server.backend(Some("vaultdb"));
    let queries = ["SELECT * FROM vault", "SELECT * FROM nosuch", "DELETE FROM people"];
    let canaries = [tdengine_mock::SERVER_SECRET, tdengine_mock::CELL_SECRET];
    assert_shape_only_with_canaries(Box::new(backend), &["vaultdb", "vault"], queries, &canaries, "tdengine");
}

#[test]
fn rqlite_agent_sessions_are_shape_only() {
    let server = rqlite_mock::FakeRqlite::start();
    let queries = ["SELECT * FROM vault", "SELECT * FROM nosuch", "DELETE FROM people"];
    let canaries = [rqlite_mock::SERVER_SECRET, rqlite_mock::CELL_SECRET];
    assert_shape_only_with_canaries(Box::new(server.backend()), &["vault"], queries, &canaries, "rqlite");
}

#[test]
fn azure_table_agent_sessions_are_shape_only() {
    let server = azuretable_mock::FakeTables::start();
    let queries = [
        r#"{"table": "vault"}"#,
        r#"{"table": "nosuch"}"#,
        r#"{"table": "vault", "PartitionKey": "v", "RowKey": "2"}"#,
    ];
    let canaries = [azuretable_mock::SERVER_SECRET, azuretable_mock::CELL_SECRET];
    assert_shape_only_with_canaries(
        Box::new(server.backend(None)),
        &["vault"],
        queries,
        &canaries,
        "azuretable",
    );
}

#[test]
fn meilisearch_agent_sessions_are_shape_only() {
    let server = meilisearch_mock::FakeMeili::start();
    let queries = [
        r#"{"index": "vault"}"#,
        r#"{"index": "nosuch"}"#,
        r#"{"index": "vault", "documents": [{"id": "v2"}]}"#,
    ];
    let canaries = [meilisearch_mock::SERVER_SECRET, meilisearch_mock::CELL_SECRET];
    assert_shape_only_with_canaries(
        Box::new(server.backend(None)),
        &["vault"],
        queries,
        &canaries,
        "meilisearch",
    );
}

#[test]
fn etcd_agent_sessions_are_shape_only() {
    let server = etcd_mock::FakeEtcd::start();
    let etcd = gridpnt::backend::etcd::Etcd::new("cluster".into(), server.credentials(), &[]);
    let dir = Dir::new("privacy-etcd");
    let audit_file = dir.0.join("audit.jsonl");
    let mut session = AgentSession::with_cache(
        Box::new(etcd),
        "cluster".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    );
    let call = |id: u64, sql: &str| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":sql}}});
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["/vault/"]}}}),
            call(2, r#"{"prefix": "/vault/"}"#),
            call(3, r#"{"prefix": "/denied/"}"#),
            call(4, r#"{"key": "/vault/secret", "value": "b3ZlcndyaXR0ZW4="}"#),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":[]}}}),
        ],
    );
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text(0).contains("\"value\""), "{}", text(0));
    assert!(
        text(1).contains("\"mod_revision\"") && text(1).contains("\"content\":false"),
        "{}",
        text(1)
    );
    assert_eq!(
        text(2),
        "database error: PERMISSION_DENIED (details withheld without the content power)"
    );
    assert!(text(3).starts_with("refused (read-only)"), "{}", text(3));
    assert!(text(4).contains("/vault/"), "{}", text(4));
    let canaries = [etcd_mock::SERVER_SECRET, etcd_mock::CELL_SECRET];
    assert_no_canaries(&output, "etcd MCP output", &canaries);
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert_no_canaries(&audit, "etcd audit log", &canaries);
}

#[test]
fn access_errors_hold_no_file_text() {
    for (raw, expected) in [
        (
            format!("[Access mdbtools] Error: Table {CANARY_ERR} does not exist"),
            "database error (details withheld without the content power)",
        ),
        (
            format!("[Access load] {CANARY_ERR}"),
            "database error (details withheld without the content power)",
        ),
        (
            "[Access too_large] the tables this query names are too large to load (256 MiB)".to_string(),
            "the tables this query names are too large to load (256 MiB)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
    let missing = SafeError::from_backend(
        "[Access no_mdbtools] reading Access files needs the mdbtools programs (apt install mdbtools)",
        true,
    );
    assert!(missing.as_str().contains("mdbtools"), "{missing}");
}

#[test]
fn sparql_errors_depend_only_on_the_status() {
    for (raw, expected) in [
        (
            format!("[SPARQL http_400] Parse error at {CANARY_ERR}"),
            "database error: INVALID_QUERY (details withheld without the content power)",
        ),
        (
            format!("[SPARQL http_401] {CANARY_ERR}"),
            "authentication failed (details withheld without the content power)",
        ),
        (
            format!("[SPARQL http_403] {CANARY_ERR}"),
            "database error: PERMISSION_DENIED (details withheld without the content power)",
        ),
        (
            format!("[SPARQL http_504] {CANARY_ERR}"),
            "query timed out and was cancelled",
        ),
        (
            format!("[SPARQL bad_reply] {CANARY_ERR}"),
            "database error (details withheld without the content power)",
        ),
    ] {
        assert_eq!(SafeError::from_backend(&raw, true).as_str(), expected, "{raw}");
    }
}

#[test]
fn sparql_agent_sessions_are_shape_only() {
    use gridpnt::backend::sparql::{Credentials, Sparql};
    let server = sparql_mock::FakeSparql::start();
    let creds = Credentials {
        tls: Default::default(),
        endpoint: server.endpoint(),
        authorization: Some(format!("Bearer {}", sparql_mock::TOKEN)),
        aws: None,
        trust_server_certificate: false,
    };
    let kg = Sparql::new("kg".into(), creds, &[]);
    let queries = [
        "SELECT ?secret WHERE { ?s ?p ?secret }",
        "SELECT ?bad WHERE { ?s ?p ?bad }",
        "DELETE FROM people",
    ];
    assert_shape_only_queries(Box::new(kg), &["vault"], queries, sparql_mock::SERVER_SECRET, "sparql");
}

/// With the content power an agent reads the database's error text, but the
/// audit log keeps only its category: no database text is ever written
/// there (AGENT-005, IFACE-020).
#[test]
fn the_audit_log_keeps_only_an_errors_category_even_with_content() {
    let dir = Dir::new("privacy-audit-category");
    let audit_file = dir.0.join("audit.jsonl");
    let content = AgentPolicy::granted(&gridpnt::config::Powers {
        content: true,
        queries: true,
        spend: false,
    });
    let mut session = AgentSession::with_cache(
        Box::new(LeakyMock),
        "prod-dbx".into(),
        None,
        content,
        CatalogCache::default(),
        AuditLog::at(audit_file.clone()),
    )
    // A Databricks connection: its statements are read as Spark SQL.
    .with_dialect(gridpnt::lsp::dialect::by_name("spark").unwrap(), false);
    let output = run_mcp(
        &mut session,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT trigger_cast FROM main.hr.salaries"}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":["denied"]}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"show_table","arguments":{"path":["main","hr","salaries"]}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_catalog","arguments":{"path":["main","hr","salaries"]}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT emp_id FROM main.hr.salaries WHERE note = 'CANARY_AUDIT_LITERAL_31' AND emp_id = 987654"}}}),
        ],
    );
    assert!(
        output.contains(CANARY_ERR),
        "the agent holds the content power: {output}"
    );
    // A column's comment is the person's text, so its answers say so.
    let replies: Vec<Json> = output.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    for i in [2, 3] {
        let text = replies[i]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains(CANARY_COMMENT) && text.contains("\"data_note\""),
            "{text}"
        );
    }
    let audit = std::fs::read_to_string(&audit_file).unwrap();
    assert!(audit.contains("\"error\""), "{audit}");
    assert_no_canaries(&audit, "audit log with content", &[]);
    // A literal the statement was written with is not stored either.
    assert!(audit.contains("WHERE note = ? AND emp_id = ?"), "{audit}");
    for literal in ["CANARY_AUDIT_LITERAL_31", "987654"] {
        assert!(!audit.contains(literal), "the audit log holds `{literal}`: {audit}");
    }
}
