//! Exercise the installed shell, including its own read-only and file-access rules.

#[path = "common/duckdb.rs"]
mod cli;

use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use gridpnt::backend::duckdb::{DuckDb, recognizes};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::exec::{self, LIMITS};
use gridpnt::lsp;
use serde_json::{Value as Json, json};

fn literal(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', "''"))
}

#[test]
fn catalog_and_lock_lifetime() {
    let Some(dir) = cli::workspace("catalog") else { return };
    // A DuckDB signature takes precedence even over a data file extension.
    let db = dir.0.join("catalog.csv");
    cli::setup(
        &db,
        r#"CREATE SCHEMA reports;
        CREATE TABLE parent ("key,1" INT, b INT, PRIMARY KEY ("key,1", b));
        CREATE TABLE "team's data" (id INTEGER PRIMARY KEY, x INT NOT NULL, y INT,
                                    FOREIGN KEY (x,y) REFERENCES parent ("key,1",b));
        CREATE VIEW reports."my ""view" AS SELECT id FROM "team's data";"#,
    );
    let mut backend = DuckDb::open(&db).unwrap();
    assert!(backend.cache_name().is_none());
    let schemas = backend.children(&[]).unwrap();
    assert_eq!(
        schemas.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["main", "reports"]
    );
    assert!(schemas.iter().all(|s| s.kind == NodeKind::Schema && s.has_children));
    let tables = backend.children(&["main".into()]).unwrap();
    assert_eq!(tables.len(), 2);
    assert!(tables.iter().all(|t| t.kind == NodeKind::Table));
    let cols = backend.children(&["main".into(), "team's data".into()]).unwrap();
    let details: Vec<_> = cols.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        details,
        [
            ("id", "integer pk not null"),
            ("x", "integer not null fk -> parent.key,1"),
            ("y", "integer fk -> parent.b")
        ]
    );
    let views = backend.children(&["reports".into()]).unwrap();
    assert_eq!((views[0].name.as_str(), views[0].kind), ("my \"view", NodeKind::View));
    let path = ["reports".into(), views[0].name.clone()];
    assert_eq!(
        backend.preview_sql(&path).unwrap(),
        r#"SELECT * FROM "reports"."my ""view""#
    );
    // An independent writer can open and update the file between backend calls.
    cli::setup(&db, r#"INSERT INTO "team's data" VALUES (17, 3, NULL)"#);
    assert_eq!(
        exec::preview(&mut backend, &path).unwrap().rows,
        [vec![Value::Integer(17)]]
    );
}

#[test]
fn csv_values_and_declared_types() {
    let Some(dir) = cli::workspace("values") else { return };
    let db = dir.0.join("values.any");
    cli::setup(&db, "CREATE TABLE seed(i INT)");
    assert!(recognizes(&db));
    let mut backend = DuckDb::open(&db).unwrap();
    let result = exec::run(
        &mut backend,
        r#"
        SELECT NULL::VARCHAR AS x, '' AS x, 'a,b"c' AS punctuation,
               '雪' || chr(13) || chr(10) || chr(0) || 'end' AS mixed,
               '12345678901234567890.123456789012345678'::DECIMAL(38,18) AS exact,
               '18446744073709551615'::UBIGINT AS u64max, '-9223372036854775809'::HUGEINT AS negative,
               '340282366920938463463374607431768211455'::UHUGEINT AS u128max, 42::HUGEINT AS small,
               list_value(1,2) AS items, struct_pack(x := 7) AS nested, from_hex('dead') AS bytes,
               'inf'::DOUBLE AS pos, '-inf'::FLOAT AS neg, 'nan'::DOUBLE AS special"#,
    )
    .unwrap();
    assert_eq!(&result.columns[..2], ["x", "x"]);
    assert_eq!(
        result.column_types,
        [
            "VARCHAR",
            "VARCHAR",
            "VARCHAR",
            "VARCHAR",
            "DECIMAL(38,18)",
            "UBIGINT",
            "HUGEINT",
            "UHUGEINT",
            "HUGEINT",
            "INTEGER[]",
            "STRUCT(x INTEGER)",
            "BLOB",
            "DOUBLE",
            "FLOAT",
            "DOUBLE"
        ]
    );
    let row = &result.rows[0];
    assert_eq!(
        &row[..14],
        [
            Value::Null,
            Value::Text("".into()),
            Value::Text("a,b\"c".into()),
            Value::Text("雪\r\n\0end".into()),
            Value::Decimal("12345678901234567890.123456789012345678".into()),
            Value::Decimal("18446744073709551615".into()),
            Value::Decimal("-9223372036854775809".into()),
            Value::Decimal("340282366920938463463374607431768211455".into()),
            Value::Integer(42),
            Value::Text("[1, 2]".into()),
            Value::Text("{'x': 7}".into()),
            Value::Text(r"\xDE\xAD".into()),
            Value::Real(f64::INFINITY),
            Value::Real(f64::NEG_INFINITY),
        ]
    );
    assert!(matches!(row[14], Value::Real(x) if x.is_nan()));
    let empty_row = exec::run(&mut backend, "SELECT '' AS s").unwrap();
    assert_eq!(empty_row.rows, [vec![Value::Text(String::new())]]);
    let empty = exec::run(&mut backend, "SELECT 1 AS a WHERE false").unwrap();
    assert!(empty.rows.is_empty() && !empty.truncated);
    assert_eq!(empty.columns, ["a"]);
    assert_eq!(empty.column_types, ["INTEGER"]);
    let plan = exec::run(&mut backend, "-- plan\n/* note */ ExPlAiN SELECT 1").unwrap();
    assert_eq!(plan.columns, ["plan"]);
    assert_eq!(plan.column_types, [""]);
    assert!(
        plan.rows
            .iter()
            .any(|row| matches!(&row[0], Value::Text(s) if s.contains("Projection")))
    );
}

fn other_file_is_refused(backend: &mut DuckDb, other: &Path) {
    let sql = format!("SELECT content FROM read_text({})", literal(other));
    let error = backend.query(&sql, &LIMITS).unwrap_err();
    assert!(error.starts_with("Permission Error:"), "{error}");
}

#[test]
fn engine_refuses_writes_and_external_reads() {
    let Some(dir) = cli::workspace("safety") else { return };
    let db = dir.0.join("test.db");
    cli::setup(&db, "CREATE TABLE people (id INT)");
    let mut backend = DuckDb::open(&db).unwrap();
    let other = dir.0.join("other.txt");
    fs::write(&other, "private test value").unwrap();
    other_file_is_refused(&mut backend, &other);
    let error = backend.query("INSERT INTO people VALUES (1)", &LIMITS).unwrap_err();
    assert!(error.contains("read-only"), "{error}");
    assert!(
        backend
            .query(".tables", &LIMITS)
            .unwrap_err()
            .contains("shell commands")
    );
    let settings = backend
        .query(
            "SELECT current_setting('enable_external_access'), current_setting('lock_configuration'),
        current_setting('autoload_known_extensions'), current_setting('autoinstall_known_extensions'),
        current_setting('allow_community_extensions')",
            &LIMITS,
        )
        .unwrap();
    assert_eq!(
        settings.rows[0],
        ["false", "true", "false", "false", "false"].map(|s| Value::Text(s.into()))
    );
    // DuckDB's own clock stops a query even if gridpnt is gone.
    let limit = backend
        .query("SELECT current_setting('max_execution_time')", &LIMITS)
        .unwrap();
    let millis: u128 = match &limit.rows[0][0] {
        Value::Integer(n) => *n as u128,
        Value::Text(text) => text.parse().unwrap(),
        other => panic!("unexpected {other:?}"),
    };
    assert!(millis > LIMITS.timeout.as_millis(), "{millis}");
    assert_eq!(
        exec::run(&mut backend, "SELECT count(*) FROM people").unwrap().rows,
        [vec![Value::Integer(0)]]
    );
}

#[test]
fn data_file_views_can_only_read_the_chosen_file() {
    let Some(dir) = cli::workspace("data-files") else {
        return;
    };
    let other = dir.0.join("other.txt");
    fs::write(&other, "private test value").unwrap();
    for (extension, content) in [
        ("CsV", "id,name\n7,Ada\n"),
        ("TSV", "id\tname\n7\tAda\n"),
        ("JsOn", r#"[{"id":7,"name":"Ada"}]"#),
        ("JSONL", r#"{"id":7,"name":"Ada"}"#),
        ("NdJsOn", r#"{"id":7,"name":"Ada"}"#),
        ("PARQUET", ""),
    ] {
        let stem = "team's data";
        let file = dir.0.join(format!("{stem}.{extension}"));
        if extension == "PARQUET" {
            cli::setup(
                Path::new(":memory:"),
                &format!(
                    "COPY (SELECT 7 AS id, 'Ada' AS name) TO {} (FORMAT PARQUET)",
                    literal(&file)
                ),
            );
        } else {
            fs::write(&file, content).unwrap();
        }
        assert!(recognizes(&file));
        let mut backend = DuckDb::open(&file).unwrap();
        let root = backend.children(&[]).unwrap();
        assert_eq!(root.len(), 1);
        assert_eq!(root[0].name, stem);
        assert_eq!(root[0].kind, NodeKind::View);
        let path = [stem.to_string()];
        let cols = backend.children(&path).unwrap();
        assert_eq!(cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "name"]);
        let preview = exec::preview(&mut backend, &path).unwrap();
        assert_eq!(preview.rows, [vec![Value::Integer(7), Value::Text("Ada".into())]]);
        other_file_is_refused(&mut backend, &other);
    }
}

#[test]
fn cap_cancel_timeout_and_failure_after_output() {
    let Some(dir) = cli::workspace("limits") else { return };
    let db = dir.0.join("test.db");
    cli::setup(&db, "CREATE TABLE seed (id INT)");
    let mut backend = DuckDb::open(&db).unwrap();
    let cap = Limits {
        row_cap: 3,
        timeout: Duration::from_secs(10),
    };
    // Finishing this stream would take far longer than the deadline.
    let capped = backend
        .query("SELECT i FROM range(1000000000000) AS t(i)", &cap)
        .unwrap();
    assert!(capped.truncated);
    assert_eq!(
        capped.rows,
        [
            vec![Value::Integer(0)],
            vec![Value::Integer(1)],
            vec![Value::Integer(2)]
        ]
    );
    assert!(!backend.query("SELECT * FROM range(3)", &cap).unwrap().truncated);
    let short = Limits {
        timeout: Duration::from_millis(150),
        ..cap
    };
    assert_eq!(backend.query(cli::SLOW, &short).unwrap_err(), "timed out after 0 s");
    let cancel = backend.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        cancel();
    });
    assert_eq!(backend.query(cli::SLOW, &cap).unwrap_err(), "cancelled");
    killer.join().unwrap();
    // Bypass the single-statement guard to make the real CLI flush a successful
    // result before the next statement fails. The caller must see only the error.
    let sql = "SELECT 1 AS n; SELECT CAST('bad value' AS INT) AS n";
    let error = backend.query(sql, &LIMITS).unwrap_err();
    assert!(
        error.starts_with("Conversion Error:") && error.contains("bad value"),
        "{error}"
    );
    let error = backend
        .query("SELECT error(repeat('x', 300000)) AS n", &cap)
        .unwrap_err();
    assert!(error.starts_with("Invalid Input Error:") && error.ends_with('…') && error.len() < 9000);
    assert_eq!(backend.query("SELECT 1", &cap).unwrap().rows, [vec![Value::Integer(1)]]);
}

#[cfg(windows)]
#[test]
fn oversized_windows_command_line_is_explained() {
    let Some(dir) = cli::workspace("windows-limit") else {
        return;
    };
    let db = dir.0.join("sample.db");
    cli::setup(&db, "CREATE TABLE seed(i INT)");
    let mut backend = DuckDb::open(&db).unwrap();
    let error = backend
        .query(&format!("SELECT '{}'", "a".repeat(33_000)), &LIMITS)
        .unwrap_err();
    assert!(error.contains("32,767"), "{error}");
}

fn stdio_server(dir: &Path, service: &str, target: &Path, input: &[u8]) -> Vec<u8> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gridpnt"))
        .arg(service)
        .arg(target)
        .current_dir(dir)
        .env("XDG_CONFIG_HOME", dir)
        .env("XDG_CACHE_HOME", dir)
        .env("XDG_STATE_HOME", dir)
        .env("APPDATA", dir)
        .env("LOCALAPPDATA", dir)
        .env("AI_AGENT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{service}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{service}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn mcp_and_lsp_open_paths_and_named_connections() {
    let Some(dir) = cli::workspace("stdio") else { return };
    let db = dir.0.join("unexpected.ext");
    cli::setup(&db, "CREATE TABLE people (id INT)");
    let csv = dir.0.join("people.csv");
    fs::write(&csv, "id\n17\n").unwrap();
    let config = dir.0.join("gridpnt");
    fs::create_dir(&config).unwrap();
    fs::write(
        config.join("connections.ini"),
        "[named-db]\ntype = duckdb\npath = unexpected.ext\n[named-csv]\ntype = duckdb\npath = people.csv\n",
    )
    .unwrap();

    let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
        "params":{"name":"run_query","arguments":{"sql":"SELECT id FROM people"}}});
    for (target, count, relation) in [
        (db.as_path(), 0, "main.people"),
        (Path::new("named-db"), 0, "main.people"),
        (csv.as_path(), 1, "people"),
        (Path::new("named-csv"), 1, "people"),
    ] {
        let output = stdio_server(&dir.0, "mcp", target, format!("{request}\n").as_bytes());
        let reply: Json = serde_json::from_slice(&output).unwrap();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let shape: Json = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(shape["row_count"], count);
        assert!(shape.get("rows").is_none());

        let document = json!({"uri":"file:///query.sql","text":format!("SELECT p. FROM {relation} p")});
        let mut input = Vec::new();
        lsp::write_message(
            &mut input,
            &json!({"jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":document}}),
        )
        .unwrap();
        lsp::write_message(
            &mut input,
            &json!({"jsonrpc":"2.0","id":1,"method":"textDocument/completion",
            "params":{"textDocument":{"uri":"file:///query.sql"},"position":{"line":0,"character":9}}}),
        )
        .unwrap();
        let output = stdio_server(&dir.0, "lsp", target, &input);
        let reply = lsp::read_message(&mut Cursor::new(output)).unwrap().unwrap();
        assert_eq!(reply["result"]["items"][0]["label"], "id", "{reply}");
    }
    assert!(!config.join("catalog-named-db.json").exists());
    assert!(!config.join("catalog-named-csv.json").exists());
}
