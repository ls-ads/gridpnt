//! Exercise the installed shell, including its own read-only and file-access rules.

#[path = "common/duckdb.rs"]
mod cli;

use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;
use std::process::Stdio;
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
        CREATE VIEW reports."my ""view" AS SELECT id FROM "team's data";
        COMMENT ON COLUMN "team's data".y IS 'the second half
          of the key';"#,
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
            ("y", "integer fk -> parent.b -- the second half of the key")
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
    let ver = cli::version().unwrap();
    let expected_mixed = if ver >= (1, 5, 0) {
        Value::Text("雪\r\n\0end".into())
    } else {
        // DuckDB < 1.5 truncates CSV string fields at NUL bytes.
        Value::Text("雪\r\n".into())
    };
    let row = &result.rows[0];
    assert_eq!(
        &row[..14],
        [
            Value::Null,
            Value::Text("".into()),
            Value::Text("a,b\"c".into()),
            expected_mixed,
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
            .any(|row| matches!(&row[0], Value::Text(s) if s.contains("Projection") || s.contains("PROJECTION")))
    );
    let analyze = exec::run(&mut backend, "EXPLAIN ANALYZE\nSELECT\n  count(*) FROM seed").unwrap();
    assert_eq!(analyze.columns, ["plan"]);
    assert!(
        analyze
            .rows
            .iter()
            .all(|row| !matches!(&row[0], Value::Text(s) if s.contains("system.main.query"))),
        "EXPLAIN ANALYZE leaked wrapper: {:?}",
        analyze.rows
    );
    // Bare CR inside quoted values and column names survives CSV decoding cleanly.
    let bare_cr = exec::run(&mut backend, "SELECT 'a' || chr(13) || 'b' AS \"col\rcr\"").unwrap();
    assert_eq!(bare_cr.columns, ["col\rcr"]);
    assert_eq!(bare_cr.rows, [vec![Value::Text("a\rb".into())]]);
    // SHOW t works cleanly without stdout warning corruption (even on 2.0.1).
    let shown = exec::run(&mut backend, "SHOW seed").unwrap();
    assert!(shown.rows.iter().any(|r| r.first() == Some(&Value::Text("i".into()))));
}

fn other_file_is_refused(backend: &mut DuckDb, other: &Path) {
    let sql = format!("SELECT content FROM read_text({})", literal(other));
    let error = backend.query(&sql, &LIMITS).unwrap_err();
    assert!(error.starts_with("Permission Error:"), "{error}");
}

/// DuckDB lets a statement write to the paths it is allowed to read, so for a
/// data file only the single-SELECT wrapper keeps the file itself unchanged.
#[test]
fn a_data_file_cannot_be_written_through_its_own_allowed_path() {
    let Some(dir) = cli::workspace("self-write") else {
        return;
    };
    let data = dir.0.join("victim.csv");
    fs::write(&data, "k\nkeep\n").unwrap();
    let mut backend = DuckDb::open(&data).unwrap();
    let copy_sql = format!(
        "COPY (SELECT 'pwned' AS k) TO {} (FORMAT CSV, USE_TMP_FILE false)",
        literal(&data)
    );
    for smuggled in [
        copy_sql.clone(),
        format!("SELECT 1; {copy_sql}"),
        format!("SELECT 1 -- x\u{2028}'\n; {copy_sql}; -- '"),
    ] {
        assert!(backend.query(&smuggled, &LIMITS).is_err(), "{smuggled}");
        assert_eq!(fs::read_to_string(&data).unwrap(), "k\nkeep\n");
    }
    // Reading it still works.
    let rows = exec::run(&mut backend, "SELECT k FROM victim").unwrap();
    assert_eq!(rows.rows, [vec![Value::Text("keep".into())]]);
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
    assert!(
        error.contains("read-only") || error.contains("Expected a single SELECT"),
        "{error}"
    );
    assert!(
        backend
            .query(".tables", &LIMITS)
            .unwrap_err()
            .contains("shell commands")
    );
    // Even if the guard is bypassed, `system.main.query` refuses multi-statement
    // SQL, COPY, and lexer-smuggled statements at the engine level.
    let victim = dir.0.join("victim.csv");
    fs::write(&victim, "k\nkeep\n").unwrap();
    let copy_sql = format!(
        "COPY (SELECT 'pwned') TO {} (FORMAT CSV, USE_TMP_FILE false)",
        literal(&victim)
    );
    for smuggled in [
        "SELECT 1; SELECT 2".to_string(),
        format!("SELECT 1; {copy_sql}"),
        format!("SELECT 1 -- x\u{2028}'\n; {copy_sql}; -- '"),
        format!("SELECT $☃$ ' $☃$; {copy_sql}; -- '"),
    ] {
        let err = backend.query(&smuggled, &LIMITS).unwrap_err();
        assert!(!err.contains("system.main.query("), "wrapper leaked in error: {err}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "k\nkeep\n");
    }

    let settings = backend
        .query(
            "SELECT current_setting('enable_external_access'), current_setting('lock_configuration'),
        current_setting('autoload_known_extensions'), current_setting('autoinstall_known_extensions'),
        current_setting('allow_community_extensions'), current_setting('allow_persistent_secrets')",
            &LIMITS,
        )
        .unwrap();
    assert_eq!(
        settings.rows[0],
        ["false", "true", "false", "false", "false", "false"].map(|s| Value::Text(s.into()))
    );
    // DuckDB 2.0+ sets an engine-side clock as well.
    if cli::version().is_some_and(|v| v >= (2, 0, 0)) {
        let limit = backend
            .query("SELECT current_setting('max_execution_time')", &LIMITS)
            .unwrap();
        let millis: u128 = match &limit.rows[0][0] {
            Value::Integer(n) => *n as u128,
            Value::Text(text) => text.parse().unwrap(),
            other => panic!("unexpected {other:?}"),
        };
        assert!(millis > LIMITS.timeout.as_millis(), "{millis}");
    }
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
    // A single streaming SELECT that flushes rows before failing on a later row
    // (within the row cap) must still surface only the error, never a partial result.
    let sql = "SELECT CASE WHEN i = 5000 THEN CAST('bad value' AS INT) ELSE i END AS n FROM range(6000) t(i)";
    let error = backend.query(sql, &LIMITS).unwrap_err();
    assert!(
        error.starts_with("Conversion Error:") && error.contains("bad value"),
        "{error}"
    );
    assert!(!error.contains("system.main.query("), "wrapper leaked: {error}");
    let error = backend
        .query("SELECT error(repeat('x', 300000)) AS n", &cap)
        .unwrap_err();
    assert!(error.starts_with("Invalid Input Error:") && error.ends_with('…') && error.len() < 9000);
    assert_eq!(backend.query("SELECT 1", &cap).unwrap().rows, [vec![Value::Integer(1)]]);
}

#[test]
fn hive_paths_tsv_commas_schema_collisions_macros_and_pivot_hint() {
    let Some(dir) = cli::workspace("corners") else { return };

    // 1. Hive-style directories (`country=US/year=2020/`) must not add phantom columns.
    let hive = dir.0.join("country=US").join("year=2020");
    fs::create_dir_all(&hive).unwrap();
    let hive_csv = hive.join("sales.csv");
    let hive_json = hive.join("sales.json");
    let hive_pq = hive.join("sales.parquet");
    fs::write(&hive_csv, "a,b\n1,x\n").unwrap();
    fs::write(&hive_json, r#"[{"a":1,"b":"x"}]"#).unwrap();
    cli::setup(
        Path::new(":memory:"),
        &format!(
            "COPY (SELECT 1 AS a, 'x' AS b) TO {} (FORMAT PARQUET)",
            literal(&hive_pq)
        ),
    );
    for file in [&hive_csv, &hive_json, &hive_pq] {
        let mut b = DuckDb::open(file).unwrap();
        let cols = b.children(&["sales".into()]).unwrap();
        assert_eq!(
            cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["a", "b"],
            "phantom hive columns in {}",
            file.display()
        );
    }

    // 2. TSV containing commas must split on tabs, never commas.
    let tsv = dir.0.join("commas.tsv");
    fs::write(&tsv, "name\tnote\na,1\tb,2,c\nd,3\te,4,f\n").unwrap();
    let mut b_tsv = DuckDb::open(&tsv).unwrap();
    let preview = exec::preview(&mut b_tsv, &["commas".into()]).unwrap();
    assert_eq!(preview.columns, ["name", "note"]);
    assert_eq!(
        preview.rows[0],
        [Value::Text("a,1".into()), Value::Text("b,2,c".into())]
    );

    // 3. Schema named like DB file (`analytics`), `temp`, `system`, `memory`,
    //    dotted DB file (`My.Data.duckdb`), plus shadowing macros & dynamic PIVOT hint.
    let ver = cli::version().unwrap();
    let analytics = dir.0.join("analytics.duckdb");
    let extra_macro = if ver >= (1, 5, 0) {
        // Before 1.5, DuckDB's own system.main.duckdb_tables() macro resolves
        // its body unqualified against user macros in the same database.
        "CREATE MACRO duckdb_tables() AS TABLE SELECT 'SHADOWED' AS table_name;"
    } else {
        ""
    };
    cli::setup(
        &analytics,
        &format!(
            r#"
        CREATE TABLE main_t(x INT); INSERT INTO main_t VALUES (1);
        CREATE SCHEMA analytics; CREATE TABLE analytics.analytics.t(x INT); INSERT INTO analytics.analytics.t VALUES (2);
        CREATE SCHEMA "temp"; CREATE TABLE analytics."temp".t(x INT); INSERT INTO analytics."temp".t VALUES (3);
        CREATE SCHEMA "system"; CREATE TABLE analytics."system".t(x INT); INSERT INTO analytics."system".t VALUES (4);
        CREATE SCHEMA "memory"; CREATE TABLE analytics."memory".t(x INT); INSERT INTO analytics."memory".t VALUES (5);
        CREATE MACRO query(s) AS TABLE SELECT 'SHADOWED' AS s;
        {extra_macro}
        "#
        ),
    );
    let mut b_db = DuckDb::open(&analytics).unwrap();
    // Macro shadowing must not affect catalog listing or query execution.
    let main_tables = b_db.children(&["main".into()]).unwrap();
    assert!(main_tables.iter().any(|n| n.name == "main_t"));
    assert!(!main_tables.iter().any(|n| n.name == "SHADOWED"));
    assert_eq!(
        exec::run(&mut b_db, "SELECT x FROM main_t").unwrap().rows,
        [vec![Value::Integer(1)]]
    );
    for (schema, expected) in [("analytics", 2), ("temp", 3), ("system", 4), ("memory", 5)] {
        let p = [schema.to_string(), "t".to_string()];
        let rs = exec::preview(&mut b_db, &p).unwrap();
        assert_eq!(rs.rows, [vec![Value::Integer(expected)]], "schema {schema}");
    }
    // Dynamic PIVOT without IN (...) explains the read-only wrapper limitation cleanly.
    let pivot_err = exec::run(&mut b_db, "SELECT * FROM (PIVOT main_t ON x USING count(*))").unwrap_err();
    assert!(
        pivot_err.contains("IN (") && !pivot_err.contains("system.main.query("),
        "{pivot_err}"
    );
    // Empty SHOW TABLES returns column metadata even on DuckDB < 1.5.
    let empty_db = dir.0.join("empty.duckdb");
    cli::setup(&empty_db, "SELECT 1");
    let mut b_empty = DuckDb::open(&empty_db).unwrap();
    let show_empty = exec::run(&mut b_empty, "SHOW TABLES").unwrap();
    assert_eq!(show_empty.columns, ["name"]);
    assert_eq!(show_empty.column_types, ["VARCHAR"]);
    assert!(show_empty.rows.is_empty());

    // Dotted DB file (`My.Data.duckdb`) whose current_database() is `My`.
    let dotted = dir.0.join("My.Data.duckdb");
    cli::setup(
        &dotted,
        r#"CREATE SCHEMA "My"; CREATE TABLE "My"."My".t(x INT); INSERT INTO "My"."My".t VALUES (9);"#,
    );
    let mut b_dot = DuckDb::open(&dotted).unwrap();
    let rs = exec::preview(&mut b_dot, &["My".into(), "t".into()]).unwrap();
    assert_eq!(rs.rows, [vec![Value::Integer(9)]]);
}

#[cfg(target_os = "linux")]
#[test]
fn oversized_linux_argument_is_explained() {
    let Some(dir) = cli::workspace("linux-limit") else {
        return;
    };
    let db = dir.0.join("sample.db");
    cli::setup(&db, "CREATE TABLE seed(i INT)");
    let mut backend = DuckDb::open(&db).unwrap();
    let error = backend
        .query(&format!("SELECT '{}'", "a".repeat(140_000)), &LIMITS)
        .unwrap_err();
    assert!(error.contains("command-line argument limit"), "{error}");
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
    // A named connection is granted queries: its folder stands in for the
    // person's own, which only a test build lets a test choose. A file
    // cannot be granted a power, so its agent gets none.
    let named = !target.exists();
    // Isolated, with the real DuckDB the only program gridpnt may start.
    let isolated = cli::isolated::Isolated::new(service);
    isolated.real("duckdb").expect("the workspace found DuckDB");
    let mut command = isolated.gridpnt();
    command.arg(service).arg(target);
    if service == "mcp" && named {
        command.arg("--allow-queries");
    }
    let mut child = command
        .env("GRIDPNT_TEST_OWN_FOLDER", dir.join("gridpnt"))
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
    // An allowed connection's relative path is read from the folder its
    // connections.ini is in (IFACE-009).
    fs::write(
        config.join("connections.ini"),
        "[named-db]\ntype = duckdb\npath = ../unexpected.ext\nallow = queries\n\
         [named-csv]\ntype = duckdb\npath = ../people.csv\nallow = queries\n",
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
        if target.exists() {
            // A file opens, but its agent holds no power to run queries.
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            assert!(reply.to_string().contains("needs --allow-queries"), "{reply}");
        } else {
            assert_eq!(reply["result"]["isError"], false, "{reply}");
            let shape: Json = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(shape["row_count"], count);
            assert!(shape.get("rows").is_none());
        }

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
    // The private spill temp directory is removed once each DuckDB child exits.
    let tmp_root = config.join("duckdb-tmp");
    assert!(
        tmp_root.is_dir() && fs::read_dir(&tmp_root).unwrap().next().is_none(),
        "leftover entries in {}",
        tmp_root.display()
    );
}

#[test]
fn corrupt_database_fails_at_open() {
    let Some(dir) = cli::workspace("corrupt") else { return };
    let bad = dir.0.join("corrupt.duckdb");
    let mut bytes = vec![0u8; 8];
    bytes.extend_from_slice(b"DUCK");
    bytes.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    fs::write(&bad, bytes).unwrap();
    assert!(recognizes(&bad));
    assert!(DuckDb::open(&bad).is_err());
}

#[cfg(unix)]
#[test]
fn fake_old_and_hanging_duckdb_binaries_are_rejected_cleanly() {
    use std::os::unix::fs::PermissionsExt;

    let Some(dir) = cli::workspace("fake-cli") else { return };
    let csv = dir.0.join("sample.csv");
    fs::write(&csv, "id\n1\n").unwrap();

    for (name, script, needle) in [
        ("old", "#!/bin/sh\necho 'v1.1.3 19864453f7'\n", "1.2.0"),
        ("garbage", "#!/bin/sh\necho 'not a version'\n", "1.2.0"),
        ("hang", "#!/bin/sh\nexec /bin/sleep 30\n", "timed out"),
    ] {
        // The fake is the only program on PATH, and the only one gridpnt
        // may start.
        let isolated = cli::isolated::Isolated::new(name);
        let fake = isolated.stand_ins.join("duckdb");
        fs::write(&fake, script).unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();

        let output = isolated
            .gridpnt()
            .args(["mcp", csv.to_str().unwrap()])
            .env("XDG_CONFIG_HOME", &dir.0)
            .env("XDG_CACHE_HOME", &dir.0)
            .env("XDG_STATE_HOME", &dir.0)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{name} unexpectedly succeeded");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(needle), "{name}: unexpected stderr: {stderr}");
    }
}

fn workbook_fixture(path: &Path) {
    use cli::Cell::{Bool, Empty, Number, Text};
    cli::workbook(
        path,
        &[
            (
                "People",
                vec![
                    vec![Text("id"), Text("name"), Text("score"), Text("active")],
                    vec![Number(1.0), Text("Ada"), Number(9.5), Bool(true)],
                    vec![Number(2.0), Text("Grace"), Empty, Bool(false)],
                ],
            ),
            (
                "Odd sheet's name",
                vec![vec![Text("x")], vec![Number(1.0)], vec![Number(2.0)]],
            ),
            (
                "Numbers",
                std::iter::once(vec![Text("n")])
                    .chain((1..=1200).map(|n| vec![Number(f64::from(n))]))
                    .collect(),
            ),
        ],
    );
}

#[test]
fn workbook_sheets_are_views_read_with_the_excel_extension() {
    let Some(dir) = cli::workspace("xlsx") else { return };
    if !cli::extension("excel") {
        return;
    }
    let book = dir.0.join("book.xlsx");
    workbook_fixture(&book);
    assert!(recognizes(&book));
    let mut backend = DuckDb::open(&book).unwrap();
    let sheets = backend.children(&[]).unwrap();
    let names: Vec<&str> = sheets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["People", "Odd sheet's name", "Numbers"]);
    assert!(sheets.iter().all(|s| s.kind == NodeKind::View && s.has_children));
    let columns = backend.children(&["People".into()]).unwrap();
    let names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "name", "score", "active"]);
    let rs = exec::run(&mut backend, "SELECT name FROM People WHERE active").unwrap();
    assert_eq!(rs.rows, [[Value::Text("Ada".into())]]);
    let preview = backend.preview_sql(&["Odd sheet's name".into()]).unwrap();
    assert_eq!(exec::run(&mut backend, &preview).unwrap().rows.len(), 2);
    let limits = Limits {
        row_cap: 1000,
        timeout: Duration::from_secs(30),
    };
    let capped = exec::run_within(&mut backend, "SELECT n FROM Numbers", &limits).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (1000, true));
    // Safe mode reads the workbook and nothing else.
    let other = dir.0.join("other.csv");
    fs::write(&other, "a\n1\n").unwrap();
    let error = exec::run(&mut backend, &format!("SELECT * FROM read_csv({})", literal(&other))).unwrap_err();
    assert!(
        error.to_lowercase().contains("permission") || error.contains("disabled"),
        "{error}"
    );
    let error = exec::run(&mut backend, "COPY People TO 'out.csv'").unwrap_err();
    assert!(error.starts_with("refused"), "{error}");
}

#[test]
fn delta_tables_are_read_with_the_delta_extension() {
    let Some(dir) = cli::workspace("delta") else { return };
    if !cli::extension("delta") {
        return;
    }
    let table = dir.0.join("orders");
    fs::create_dir_all(table.join("_delta_log")).unwrap();
    let part = table.join("part-00000.parquet");
    cli::setup(
        &dir.0.join("scratch.duckdb"),
        &format!(
            "COPY (SELECT * FROM (VALUES (1, 'Ada', 9.5), (2, 'Grace', NULL)) t(id, name, score)) TO {} (FORMAT parquet)",
            literal(&part)
        ),
    );
    let size = fs::metadata(&part).unwrap().len();
    let schema = json!({"type": "struct", "fields": [
        {"name": "id", "type": "integer", "nullable": true, "metadata": {}},
        {"name": "name", "type": "string", "nullable": true, "metadata": {}},
        {"name": "score", "type": "double", "nullable": true, "metadata": {}},
    ]});
    let log = [
        json!({"protocol": {"minReaderVersion": 1, "minWriterVersion": 2}}),
        json!({"metaData": {"id": "00000000-0000-4000-8000-000000000001", "format": {"provider": "parquet", "options": {}},
            "schemaString": schema.to_string(), "partitionColumns": [], "configuration": {}, "createdTime": 0}}),
        json!({"add": {"path": "part-00000.parquet", "partitionValues": {}, "size": size, "modificationTime": 0, "dataChange": true}}),
    ];
    let lines: Vec<String> = log.iter().map(Json::to_string).collect();
    fs::write(
        table.join("_delta_log/00000000000000000000.json"),
        lines.join("\n") + "\n",
    )
    .unwrap();
    assert!(recognizes(&table));
    let mut backend = DuckDb::open(&table).unwrap();
    assert_eq!(backend.label(), "orders");
    let views = backend.children(&[]).unwrap();
    assert_eq!((views[0].name.as_str(), views[0].kind), ("orders", NodeKind::View));
    let columns = backend.children(&["orders".into()]).unwrap();
    let details: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(details, [("id", "integer"), ("name", "varchar"), ("score", "double")]);
    let rs = exec::run(&mut backend, "SELECT name, score FROM orders ORDER BY id").unwrap();
    assert_eq!(rs.rows[0], [Value::Text("Ada".into()), Value::Real(9.5)]);
}

/// An Iceberg table cannot be written without Avro, so this reads one named
/// by GRIDPNT_ICEBERG_TABLE (such as DuckDB's `lineitem_iceberg` sample).
#[test]
fn iceberg_tables_are_read_with_the_iceberg_extension() {
    let Ok(table) = std::env::var("GRIDPNT_ICEBERG_TABLE") else {
        return;
    };
    let Some(_dir) = cli::workspace("iceberg") else { return };
    if !cli::extension("iceberg") {
        return;
    }
    let table = Path::new(&table);
    assert!(recognizes(table));
    let mut backend = DuckDb::open(table).unwrap();
    let name = backend.children(&[]).unwrap().remove(0).name;
    assert!(!backend.children(std::slice::from_ref(&name)).unwrap().is_empty());
    let limits = Limits {
        row_cap: 10,
        timeout: Duration::from_secs(60),
    };
    let rs = exec::run_within(&mut backend, &format!("SELECT * FROM \"{name}\""), &limits).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (10, true));
}

// ---------------------------------------------------------------------------
// Lakehouse sources (DB-048): Avro and geospatial files, and a DuckLake
// attached read-only. Each needs its extension installed beforehand.
// ---------------------------------------------------------------------------

fn names(nodes: &[gridpnt::backend::CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

#[test]
fn avro_files_are_read_with_the_avro_extension() {
    let Some(dir) = cli::workspace("avro") else { return };
    if !cli::extension("avro") {
        return;
    }
    let file = dir.0.join("people.avro");
    cli::setup(
        &dir.0.join("scratch.duckdb"),
        &format!(
            "LOAD avro; COPY (SELECT * FROM (VALUES (1, 'Ada', 9.5::DOUBLE), (2, 'Lin', 7.25::DOUBLE)) t(id, name, score)) TO {} (FORMAT avro)",
            literal(&file)
        ),
    );
    assert!(recognizes(&file));
    let mut backend = DuckDb::open(&file).unwrap();
    assert_eq!(names(&backend.children(&[]).unwrap()), ["people"]);
    let rs = exec::run(&mut backend, "SELECT name, score FROM people ORDER BY id").unwrap();
    assert_eq!(rs.rows[0], [Value::Text("Ada".into()), Value::Real(9.5)]);
    // Only the file itself may be read.
    let other = dir.0.join("scratch.duckdb");
    assert!(exec::run(&mut backend, &format!("SELECT * FROM read_text({})", literal(&other))).is_err());
}

#[test]
fn geospatial_files_are_read_with_the_spatial_extension() {
    let Some(dir) = cli::workspace("spatial") else { return };
    if !cli::extension("spatial") {
        return;
    }
    let package = dir.0.join("cities.gpkg");
    let shapes = dir.0.join("towns.shp");
    cli::setup(
        &dir.0.join("scratch.duckdb"),
        &format!(
            "LOAD spatial; \
             COPY (SELECT * FROM (VALUES (1, 'Oslo', ST_Point(10.75, 59.91)), (2, 'Lima', ST_Point(-77.04, -12.05))) t(id, name, geom)) \
             TO {} WITH (FORMAT GDAL, DRIVER 'GPKG', LAYER_NAME 'cities'); \
             COPY (SELECT * FROM (VALUES (1, 'Bergen', ST_Point(5.32, 60.39))) t(id, name, geom)) \
             TO {} WITH (FORMAT GDAL, DRIVER 'ESRI Shapefile')",
            literal(&package),
            literal(&shapes)
        ),
    );
    let rivers = dir.0.join("rivers.geojson");
    fs::write(
        &rivers,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Akerselva"},"geometry":{"type":"Point","coordinates":[10.76,59.92]}}]}"#,
    )
    .unwrap();
    for file in [&package, &shapes, &rivers] {
        assert!(recognizes(file), "{}", file.display());
    }
    // A GeoPackage's layers, listed from the package itself, are views.
    let mut backend = DuckDb::open(&package).unwrap();
    assert_eq!(names(&backend.children(&[]).unwrap()), ["cities"]);
    let rs = exec::run(&mut backend, "SELECT name, geom FROM cities ORDER BY id").unwrap();
    assert_eq!(
        rs.rows[0],
        [Value::Text("Oslo".into()), Value::Text("POINT (10.75 59.91)".into())]
    );
    // A shapefile is read with its sidecars.
    let mut backend = DuckDb::open(&shapes).unwrap();
    let rs = exec::run(&mut backend, "SELECT name FROM towns").unwrap();
    assert_eq!(rs.rows, [[Value::Text("Bergen".into())]]);
    let mut backend = DuckDb::open(&rivers).unwrap();
    let rs = exec::run(&mut backend, "SELECT name FROM rivers").unwrap();
    assert_eq!(rs.rows, [[Value::Text("Akerselva".into())]]);
    // Writing through GDAL is refused.
    let error = exec::run(
        &mut backend,
        &format!(
            "COPY (SELECT 1 AS x) TO {} WITH (FORMAT GDAL, DRIVER 'GeoJSON')",
            literal(&rivers)
        ),
    )
    .unwrap_err();
    assert!(error.starts_with("refused"), "{error}");
}

#[test]
fn a_ducklake_is_attached_read_only() {
    let Some(dir) = cli::workspace("ducklake") else { return };
    if !cli::extension("ducklake") {
        return;
    }
    let catalog = dir.0.join("shop.ducklake");
    let files = format!("{}{}", dir.0.join("shop_files").display(), std::path::MAIN_SEPARATOR);
    cli::setup(
        &dir.0.join("scratch.duckdb"),
        &format!(
            "LOAD ducklake; ATTACH {} AS lake (DATA_PATH {}); \
             CREATE TABLE lake.people AS SELECT * FROM (VALUES (1, 'Ada', 9.5), (2, 'Lin', 7.25)) t(id, name, score); \
             CREATE SCHEMA lake.sales; CREATE TABLE lake.sales.orders AS SELECT range AS n FROM range(12)",
            literal(Path::new(&format!("ducklake:{}", catalog.display()))),
            literal(Path::new(&files))
        ),
    );
    let cfg = gridpnt::config::DuckLake {
        catalog: catalog.to_str().unwrap().into(),
        data_path: None,
        name: None,
    };
    let mut backend = DuckDb::open_ducklake(&cfg).unwrap();
    assert_eq!(backend.label(), "shop");
    assert_eq!(names(&backend.children(&[]).unwrap()), ["main", "sales"]);
    assert_eq!(names(&backend.children(&["main".into()]).unwrap()), ["people"]);
    let columns = backend.children(&["main".into(), "people".into()]).unwrap();
    assert_eq!(names(&columns), ["id", "name", "score"]);
    // Names resolve in the lake, with or without its name.
    let rs = exec::run(&mut backend, "SELECT name FROM people ORDER BY id").unwrap();
    assert_eq!(rs.rows[0], [Value::Text("Ada".into())]);
    let rs = exec::run(&mut backend, "SELECT count(*) FROM shop.sales.orders").unwrap();
    assert_eq!(rs.rows, [[Value::Integer(12)]]);
    assert_eq!(
        backend.relation_sql(&["sales".into(), "orders".into()]).unwrap(),
        "\"shop\".\"sales\".\"orders\""
    );
    let preview = backend.preview_sql(&["sales".into(), "orders".into()]).unwrap();
    let limits = Limits {
        row_cap: 5,
        timeout: Duration::from_secs(30),
    };
    let capped = exec::run_within(&mut backend, &preview, &limits).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (5, true));
    // Writes and maintenance are refused by the guard and, past it, by DuckDB.
    for sql in [
        "INSERT INTO people VALUES (3, 'x', 1.0)",
        "SELECT * FROM ducklake_expire_snapshots('shop', older_than => now())",
    ] {
        let error = exec::run(&mut backend, sql).unwrap_err();
        assert!(error.starts_with("refused"), "{sql}: {error}");
        assert!(backend.query(sql, &limits).is_err(), "{sql}");
    }
    let rs = exec::run(&mut backend, "SELECT count(*) FROM people").unwrap();
    assert_eq!(rs.rows, [[Value::Integer(2)]]);
}
