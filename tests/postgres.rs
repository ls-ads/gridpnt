//! PostgreSQL wire protocol v3.0 backend tests against an in-process loopback
//! server (no external database required for CI). (DB-004, D-025)

#[path = "common/pg_mock.rs"]
mod pg_mock;

use std::io::Cursor;
use std::time::Duration;

use gridpnt::audit::AuditLog;
use gridpnt::backend::postgres::Postgres;
use gridpnt::backend::postgres::wire::{Client, ConnectConfig};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::cache::CatalogCache;
use gridpnt::config::{AgentPolicy, Postgres as PgConfig, PostgresAuth, SslMode};
use gridpnt::privacy::AgentSession;
use gridpnt::{exec, mcp};
use pg_mock::{AuthMode, FakePg};
use serde_json::{Value as Json, json};

fn connect_mock(port: u16, sslmode: Option<SslMode>, pins: Vec<String>) -> Result<Postgres, String> {
    let cfg = PgConfig {
        host: "127.0.0.1".into(),
        port,
        database: "app".into(),
        user: Some("alice".into()),
        sslmode,
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls: Default::default(),
        auth: PostgresAuth::Standard,
        spn: None,
        pins,
    };
    Postgres::connect("pgtest".into(), &cfg)
}

#[test]
fn startup_sets_read_only_and_authenticates_trust_cleartext_md5_and_scram() {
    for (mode, pw) in [
        (AuthMode::Trust, None),
        (AuthMode::Cleartext, Some("clear-pw")),
        (AuthMode::Md5, Some("md5-pw")),
        (AuthMode::ScramSha256, Some("scram-pw-2026")),
    ] {
        let server = FakePg::start(mode, pw.unwrap_or(""));
        let client = Client::connect(&ConnectConfig {
            host: "127.0.0.1".into(),
            port: server.port,
            database: "app".into(),
            user: "alice".into(),
            password: pw.map(str::to_string),
            sslmode: SslMode::Prefer,
            sslcert: None,
            sslkey: None,
            trust_server_certificate: false,
            tls: Default::default(),
            spn: None,
        })
        .expect("auth handshake should succeed");
        assert_eq!(client.backend_pid, 4242);

        let opts = server.received_options.lock().unwrap();
        assert!(
            opts.iter().any(|o| o.contains("default_transaction_read_only=on")),
            "missing read-only startup option: {opts:?}"
        );
    }

    // Wrong password fails cleanly for SCRAM-SHA-256.
    let server = FakePg::start(AuthMode::ScramSha256, "right-pw");
    let err = Client::connect(&ConnectConfig {
        host: "127.0.0.1".into(),
        port: server.port,
        database: "app".into(),
        user: "alice".into(),
        password: Some("wrong-pw".into()),
        sslmode: SslMode::Disable,
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls: Default::default(),
        spn: None,
    })
    .err()
    .expect("wrong SCRAM password must fail");
    assert!(err.contains("28P01"), "{err}");
}

#[test]
fn sslmode_require_refuses_plaintext_server_while_prefer_falls_back() {
    let server = FakePg::start(AuthMode::Trust, "");

    let err = connect_mock(server.port, Some(SslMode::Require), Vec::new())
        .err()
        .expect("sslmode = require must reject plaintext server");
    assert!(err.contains("does not support TLS"), "{err}");

    let pg = connect_mock(server.port, Some(SslMode::Prefer), Vec::new())
        .expect("sslmode = prefer should fall back to plaintext when server replies N");
    assert_eq!(pg.label(), "pgtest");
    // What was negotiated, not what was asked: plain text (DIST-003).
    assert_eq!(pg.negotiated_tls(), Some("off"));
}

#[test]
fn catalog_browsing_pins_and_identifier_quoting() {
    let server = FakePg::start(AuthMode::Trust, "");
    let mut pg = connect_mock(server.port, Some(SslMode::Disable), Vec::new()).unwrap();

    let schemas = pg.children(&[]).unwrap();
    assert_eq!(schemas.len(), 1);
    assert_eq!(schemas[0].name, "public");
    assert_eq!(schemas[0].kind, NodeKind::Schema);

    let tables = pg.children(&["public".into()]).unwrap();
    let names: Vec<(&str, NodeKind)> = tables.iter().map(|n| (n.name.as_str(), n.kind)).collect();
    assert_eq!(
        names,
        [
            ("adults", NodeKind::View),
            ("numbers", NodeKind::Table),
            ("people", NodeKind::Table)
        ]
    );

    let cols = pg.children(&["public".into(), "people".into()]).unwrap();
    assert_eq!(cols[0].name, "id");
    assert_eq!(cols[0].detail, "integer pk not null");
    // A column's comment follows its type, on one line (CAT-001).
    assert_eq!(cols[1].detail, "text not null -- Full name, as given");
    assert_eq!(cols[4].name, "raw_json");
    assert_eq!(cols[4].detail, "json");

    // Same-schema and cross-schema foreign keys are annotated on columns. (CAT-004)
    let order_cols = pg.children(&["public".into(), "orders".into()]).unwrap();
    let described: Vec<(&str, &str)> = order_cols
        .iter()
        .map(|c| (c.name.as_str(), c.detail.as_str()))
        .collect();
    assert_eq!(
        described,
        [
            ("id", "bigint pk not null"),
            ("person_id", "integer not null fk -> people.id"),
            ("account_id", "integer fk -> billing.accounts.id"),
        ]
    );

    // Awkward schema/table names are double-quoted cleanly.
    let preview = pg.preview_sql(&["my schema".into(), "we\"ird".into()]).unwrap();
    assert_eq!(preview, "SELECT * FROM \"my schema\".\"we\"\"ird\"");

    // Pinned schemas return directly without querying the server.
    let server2 = FakePg::start(AuthMode::Trust, "");
    let mut pinned = connect_mock(server2.port, Some(SslMode::Disable), vec!["public.people".into()]).unwrap();
    let root = pinned.children(&[]).unwrap();
    assert_eq!(root.len(), 1);
    assert_eq!(root[0].name, "public");
    assert!(server2.queries.lock().unwrap().is_empty());

    let filtered = pinned.children(&["public".into()]).unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].name, "people");
}

#[test]
fn errors_recover_transaction_and_mcp_scrubs_postgres_sqlstates() {
    let server = FakePg::start(AuthMode::Trust, "");
    let mut pg = connect_mock(server.port, Some(SslMode::Disable), Vec::new()).unwrap();

    // Error inside a query rolls back cleanly and leaves the session usable.
    let err = exec::run(&mut pg, "SELECT * FROM no_such_table").unwrap_err();
    assert!(err.contains("[42P01]"), "{err}");
    let ok = exec::run(&mut pg, "SELECT 1").unwrap();
    assert_eq!(ok.rows, [[Value::Integer(1)]]);

    // MCP privacy mode scrubs PostgreSQL errors and skips `json` (not `jsonb`) in profiling.
    let mut session = AgentSession::with_cache(
        Box::new(pg),
        "pgtest".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );
    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT trigger_cast_err"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT trigger_perm_err"}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["public","people"]}}}),
    ];
    let raw_in = requests.iter().map(Json::to_string).collect::<Vec<_>>().join("\n") + "\n";
    let mut raw_out = Vec::new();
    mcp::serve(&mut session, Cursor::new(raw_in), &mut raw_out).unwrap();
    let out_str = String::from_utf8(raw_out).unwrap();
    assert!(!out_str.contains("SECRET_PG_CANARY_99"), "PRIVACY LEAK:\n{out_str}");

    let replies: Vec<Json> = out_str.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(
        replies[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("CAST_INVALID_INPUT")
    );
    assert!(
        replies[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PERMISSION_DENIED")
    );
    let prof: Json = serde_json::from_str(replies[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    // `raw_json` (type `json`) has null distinct_count, while `meta` (`jsonb`) is profiled.
    assert!(prof["columns"][4]["distinct_count"].is_null());
    assert!(!prof["columns"][5]["distinct_count"].is_null());
}

#[test]
fn postgres_cancel_and_timeout_leave_connection_usable() {
    let server = FakePg::start(AuthMode::Trust, "");
    let mut pg = connect_mock(server.port, Some(SslMode::Disable), Vec::new()).unwrap();

    // Cancel via CancelRequest
    let cancel = pg.canceller();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        cancel();
    });
    let err = exec::run(&mut pg, "SELECT pg_sleep(10)").unwrap_err();
    t.join().unwrap();
    assert_eq!(err, "cancelled");
    assert!(exec::run(&mut pg, "SELECT 1").is_ok());

    // Timeout via statement_timeout
    let limits = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(100),
    };
    let err = exec::run_within(&mut pg, "SELECT pg_sleep(10)", &limits).unwrap_err();
    assert!(err.starts_with("timed out"), "{err}");
    assert!(exec::run(&mut pg, "SELECT 1").is_ok());
}

#[cfg(unix)]
#[test]
fn postgres_connects_over_unix_domain_socket() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    let dir = std::env::temp_dir().join(format!("gridpnt-pg-unix-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sock_path = dir.join(".s.PGSQL.5432");
    let listener = UnixListener::bind(&sock_path).unwrap();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf).unwrap();
        let len = i32::from_be_bytes(len_buf) as usize;
        let mut body = vec![0u8; len - 4];
        stream.read_exact(&mut body).unwrap();

        // AuthenticationOk + BackendKeyData + ReadyForQuery('I')
        stream.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 0]).unwrap();
        stream
            .write_all(&[b'K', 0, 0, 0, 12, 0, 0, 0x04, 0xd2, 0, 0, 0, 99])
            .unwrap();
        stream.write_all(&[b'Z', 0, 0, 0, 5, b'I']).unwrap();
        stream.flush().unwrap();

        // Read Terminate ('X') on drop
        let mut bye = [0u8; 5];
        let _ = stream.read_exact(&mut bye);
    });

    let client = Client::connect(&ConnectConfig {
        host: dir.to_string_lossy().into_owned(),
        port: 5432,
        database: "app".into(),
        user: "alice".into(),
        password: None,
        sslmode: SslMode::Disable,
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls: Default::default(),
        spn: None,
    })
    .expect("Unix socket startup should succeed");
    assert_eq!(client.backend_pid, 1234);
    drop(client);
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn token_logins_need_tls_and_are_refused_before_a_token_is_minted() {
    for auth in [PostgresAuth::Aws, PostgresAuth::Azure] {
        for sslmode in [Some(SslMode::Prefer), Some(SslMode::Disable)] {
            let cfg = PgConfig {
                host: "db.example.com".into(),
                port: 5432,
                database: "app".into(),
                user: Some("alice".into()),
                sslmode,
                sslcert: None,
                sslkey: None,
                trust_server_certificate: false,
                tls: Default::default(),
                auth,
                spn: None,
                pins: Vec::new(),
            };
            let error = Postgres::connect("pgtest".into(), &cfg).err().unwrap();
            assert!(error.contains("need TLS"), "{error}");
        }
    }
}

/// Wide rows stop at the shared byte budget, and the rest are read and
/// dropped so the connection stays usable (PERF-003).
#[test]
fn wide_results_stop_at_the_byte_budget() {
    let server = FakePg::start(AuthMode::Trust, "");
    let mut db = connect_mock(server.port, Some(SslMode::Disable), Vec::new()).unwrap();
    let wide = exec::run(&mut db, "SELECT w FROM wide_rows").unwrap();
    let most = gridpnt::backend::RESULT_BYTE_BUDGET / 60_000;
    assert!(wide.truncated);
    assert!(
        wide.rows.len() <= most && wide.rows.len() >= most - 1,
        "{} rows kept",
        wide.rows.len()
    );
    assert_eq!(exec::run(&mut db, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);
}

// DB-036: a `type = yugabytedb` connection reaches YSQL through the
// PostgreSQL backend: a YugabyteDB-shaped server (a `-YB-` server version,
// its own version() banner) takes the read-only login, browses and answers.
#[test]
fn yugabytedb_ysql_runs_through_the_postgresql_backend() {
    let server = FakePg::start_yugabyte(AuthMode::Trust, "");
    let parsed = gridpnt::config::connections(&gridpnt::config::parse_ini(&format!(
        "[yb]\ntype = yugabytedb\nhost = 127.0.0.1\nport = {}\ndatabase = yugabyte\nuser = yugabyte\nsslmode = disable\n",
        server.port
    )))
    .unwrap();
    let gridpnt::config::Kind::Postgres(cfg) = &parsed[0].kind else {
        panic!("yugabytedb is not a PostgreSQL connection")
    };
    let mut yb = Postgres::connect("yb".into(), cfg).unwrap();
    let banner = exec::run(&mut yb, "SELECT version()").unwrap();
    let Value::Text(text) = &banner.rows[0][0] else {
        panic!("version() is text: {banner:?}")
    };
    assert!(text.contains(pg_mock::YUGABYTE_VERSION), "{text}");
    assert_eq!(exec::run(&mut yb, "SELECT 1").unwrap().rows.len(), 1);
    let relations = yb.children(&["public".into()]).unwrap();
    assert!(relations.iter().any(|n| n.name == "people"), "{relations:?}");
    assert!(
        server
            .received_options
            .lock()
            .unwrap()
            .iter()
            .any(|o| o.contains("default_transaction_read_only=on")),
        "YSQL sessions start read-only too"
    );
    assert!(
        exec::run(&mut yb, "DELETE FROM people")
            .unwrap_err()
            .starts_with("refused")
    );
}

// DB-032: QuestDB through its PostgreSQL wire (`type = postgres`, port
// 8812): a QuestDB-shaped server without `format_type` still lists a
// table's columns with their type names, and answers a read-only query.
#[test]
fn questdb_runs_through_the_postgresql_backend() {
    let server = FakePg::start_questdb(AuthMode::Trust, "");
    let parsed = gridpnt::config::connections(&gridpnt::config::parse_ini(&format!(
        "[ticks]\ntype = postgres\nhost = 127.0.0.1\nport = {}\ndatabase = qdb\nuser = admin\nsslmode = disable\n",
        server.port
    )))
    .unwrap();
    let gridpnt::config::Kind::Postgres(cfg) = &parsed[0].kind else {
        panic!("not a PostgreSQL connection")
    };
    let mut qdb = Postgres::connect("ticks".into(), cfg).unwrap();
    let columns = qdb.children(&["public".into(), "trades".into()]).unwrap();
    let columns: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        columns,
        [("symbol", "varchar"), ("price", "float8"), ("ts", "timestamp")]
    );
    let rs = exec::run(&mut qdb, "SELECT symbol, price FROM trades").unwrap();
    assert_eq!(rs.rows.len(), 2);
    assert_eq!(rs.rows[0][0], Value::Text("BTC-USD".into()));
    assert_eq!(rs.rows[0][1], Value::Real(101.5));
    assert!(
        exec::run(&mut qdb, "DELETE FROM trades")
            .unwrap_err()
            .starts_with("refused")
    );
}

// DB-015: CockroachDB through the PostgreSQL backend, against a server
// shaped like it (version 13.0.0, `crdb_version`, its `crdb_internal` and
// `pg_extension` schemas, which browsing hides).
#[test]
fn cockroachdb_runs_through_the_postgresql_backend() {
    let server = FakePg::start_cockroach(AuthMode::Trust, "");
    let parsed = gridpnt::config::connections(&gridpnt::config::parse_ini(&format!(
        "[c]\ntype = cockroachdb\nhost = 127.0.0.1\nport = {}\ndatabase = app\nuser = reader\nsslmode = disable\n",
        server.port
    )))
    .unwrap();
    let gridpnt::config::Kind::Postgres(cfg) = &parsed[0].kind else {
        panic!("cockroachdb is not a PostgreSQL connection")
    };
    let mut crdb = Postgres::connect("crdb".into(), cfg).unwrap();
    let schemas: Vec<String> = crdb.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(schemas, ["public"]);
    assert!(
        crdb.children(&["public".into()])
            .unwrap()
            .iter()
            .any(|n| n.name == "people")
    );
    assert_eq!(exec::run(&mut crdb, "SELECT 1").unwrap().rows.len(), 1);
    assert!(
        exec::run(&mut crdb, "DELETE FROM people")
            .unwrap_err()
            .starts_with("refused")
    );
}

// DB-015: Amazon Redshift over its PostgreSQL 8.0 wire, against a server
// shaped like it: `SET LOCAL statement_timeout` and `= ANY(int2vector)` are
// refused, so the query falls back to a session timeout inside the same
// read-only transaction and columns are listed without key flags.
#[test]
fn redshift_runs_over_the_postgresql_wire() {
    let server = FakePg::start_redshift(AuthMode::Trust, "");
    let parsed = gridpnt::config::connections(&gridpnt::config::parse_ini(&format!(
        "[rs]\ntype = postgres\nhost = 127.0.0.1\nport = {}\ndatabase = dev\nuser = awsuser\nsslmode = disable\n",
        server.port
    )))
    .unwrap();
    let gridpnt::config::Kind::Postgres(cfg) = &parsed[0].kind else {
        panic!("not a PostgreSQL connection")
    };
    let mut rs = Postgres::connect("redshift".into(), cfg).unwrap();
    assert_eq!(exec::run(&mut rs, "SELECT 1").unwrap().rows.len(), 1);
    let columns = rs.children(&["public".into(), "people".into()]).unwrap();
    assert!(columns.iter().any(|c| c.name == "id"), "{columns:?}");
    assert!(
        exec::run(&mut rs, "DELETE FROM people")
            .unwrap_err()
            .starts_with("refused")
    );
}

/// Open `ty` against a server shaped like `shape`, through the config.
fn open_shaped(ty: &str, shape: pg_mock::Shape) -> (FakePg, Postgres) {
    let server = FakePg::start_shaped(AuthMode::Trust, "", shape);
    let parsed = gridpnt::config::connections(&gridpnt::config::parse_ini(&format!(
        "[e]\ntype = {ty}\nhost = 127.0.0.1\nport = {}\ndatabase = app\nuser = reader\nsslmode = disable\n",
        server.port
    )))
    .unwrap();
    let gridpnt::config::Kind::Postgres(cfg) = &parsed[0].kind else {
        panic!("{ty} is not a PostgreSQL connection")
    };
    let pg = Postgres::connect(ty.into(), cfg).unwrap();
    (server, pg)
}

fn schema_names(pg: &mut Postgres) -> Vec<String> {
    pg.children(&[]).unwrap().into_iter().map(|n| n.name).collect()
}

// DB-040: Materialize, RisingWave, CrateDB, ParadeDB and Apache AGE through
// the PostgreSQL backend, each against replies shaped like that engine: its
// version banner and its own catalog schemas, which browsing hides.
#[test]
fn postgresql_protocol_engines_browse_and_query_with_their_own_catalogs() {
    use pg_mock::Shape;
    for (ty, shape, banner, schemas, parent) in [
        (
            "materialize",
            Shape::Materialize,
            "Materialize v",
            &["public"][..],
            "public",
        ),
        ("risingwave", Shape::RisingWave, "RisingWave", &["public"][..], "public"),
        ("cratedb", Shape::CrateDb, "CrateDB", &["blob", "doc", "sys"][..], "doc"),
        (
            "paradedb",
            Shape::ParadeDb,
            "PostgreSQL 16.4",
            &["paradedb", "public"][..],
            "public",
        ),
        (
            "postgres",
            Shape::Age,
            "PostgreSQL 16.4",
            &["public", "social"][..],
            "public",
        ),
    ] {
        let (_server, mut pg) = open_shaped(ty, shape);
        let version = exec::run(&mut pg, "SELECT version()").unwrap();
        let Value::Text(text) = &version.rows[0][0] else {
            panic!("{ty}: version() is text")
        };
        assert!(text.contains(banner), "{ty}: {text}");
        assert_eq!(schema_names(&mut pg), schemas, "{shape:?}");
        let relations = pg.children(&[parent.into()]).unwrap();
        assert!(relations.iter().any(|n| n.name == "people"), "{shape:?}: {relations:?}");
        assert_eq!(exec::run(&mut pg, "SELECT 1").unwrap().rows.len(), 1, "{shape:?}");
        assert!(
            exec::run(&mut pg, "DELETE FROM people")
                .unwrap_err()
                .starts_with("refused"),
            "{shape:?}"
        );
    }
}

// DB-040: ParadeDB's `@@@` search is a read, and AGE's graph schema lists
// its label tables. AGE takes Cypher only as a dollar-quoted string, which
// the guard refuses (dollar quotes read differently across databases), so
// Cypher through `cypher()` is refused before it reaches the server, with
// one sentence saying gridpnt does not run AGE's graph queries.
#[test]
fn paradedb_search_and_age_cypher_are_reads() {
    let (_server, mut parade) = open_shaped("paradedb", pg_mock::Shape::ParadeDb);
    let rs = exec::run(&mut parade, "SELECT id, name FROM people WHERE name @@@ 'ada'").unwrap();
    assert_eq!(rs.rows[0][1], Value::Text("Ada".into()));

    let (_server, mut age) = open_shaped("postgres", pg_mock::Shape::Age);
    let labels: Vec<String> = age
        .children(&["social".into()])
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert!(labels.contains(&"Person".to_string()), "{labels:?}");
    let error = exec::run(
        &mut age,
        "SELECT * FROM cypher('social', $$ MATCH (n:Person) RETURN n $$) AS (n agtype)",
    )
    .unwrap_err();
    assert!(
        error.contains(
            "gridpnt runs Apache AGE for browsing and plain SQL only, and does not run cypher() graph queries"
        ),
        "{error}"
    );
    // A label's rows still read as plain SQL.
    assert_eq!(exec::run(&mut age, "SELECT 1").unwrap().rows.len(), 1);
}
