//! MySQL / MariaDB wire protocol v10 backend tests against an in-process
//! loopback server (no external database required for CI). (DB-006, D-028)

#[path = "common/dir.rs"]
mod dir;
#[path = "common/mysql_mock.rs"]
mod mysql_mock;

#[path = "common/isolated.rs"]
mod isolated;

use std::fs;
use std::io::Cursor;
use std::thread;
use std::time::Duration;

use dir::Dir;

use gridpnt::audit::AuditLog;
use gridpnt::backend::mysql::Mysql;
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::cache::CatalogCache;
use gridpnt::config::{AgentPolicy, Mysql as MysqlConfig, MysqlAuth, SslMode};
use gridpnt::privacy::AgentSession;
use gridpnt::{exec, mcp};
use mysql_mock::{FakeMysql, MockOptions, MysqlAuthMode};
use serde_json::{Value as Json, json};

fn connect_mock(
    port: u16,
    password: Option<&str>,
    sslmode: Option<SslMode>,
    pins: Vec<String>,
    writable: bool,
) -> Result<Mysql, String> {
    let cfg = MysqlConfig {
        host: "127.0.0.1".into(),
        port,
        database: Some("app".into()),
        user: Some("readonly".into()),
        auth: MysqlAuth::Standard,
        sslmode,
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls: Default::default(),
        pins,
    };
    Mysql::connect_with_options(
        "mytest".into(),
        &cfg,
        "readonly".into(),
        password.map(str::to_string),
        writable,
    )
}

#[test]
fn native_caching_sha2_auth_switch_and_legacy_readonly_fallback_work() {
    // 1. mysql_native_password + wrong password rejection + capability hygiene
    let native = FakeMysql::start("good-pw");
    let mut client = connect_mock(native.port, Some("good-pw"), Some(SslMode::Prefer), Vec::new(), false).unwrap();
    assert_eq!(client.label(), "mytest");
    assert!(
        !native.saw_multi_statements(),
        "CLIENT_MULTI_STATEMENTS must be omitted"
    );
    assert!(!native.saw_local_files(), "CLIENT_LOCAL_FILES must be omitted");
    assert_eq!(exec::run(&mut client, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);

    let err = connect_mock(native.port, Some("bad-pw"), Some(SslMode::Disable), Vec::new(), false)
        .err()
        .expect("wrong password must fail");
    assert!(err.contains("[MySQL 1045]"), "{err}");

    // 2. caching_sha2_password fast auth (0x01 0x03 -> OK)
    let sha2 = FakeMysql::start_with(MockOptions {
        auth_mode: MysqlAuthMode::CachingSha2Fast,
        password: "sha2-pw".into(),
        legacy_tx_read_only: false,
        vitess: false,
    });
    let mut c_sha2 = connect_mock(sha2.port, Some("sha2-pw"), Some(SslMode::Disable), Vec::new(), false).unwrap();
    assert_eq!(exec::run(&mut c_sha2, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);

    // 3. AuthSwitchRequest (caching_sha2_password -> mysql_native_password)
    let sw = FakeMysql::start_with(MockOptions {
        auth_mode: MysqlAuthMode::AuthSwitchToNative,
        password: "switch-pw".into(),
        legacy_tx_read_only: false,
        vitess: false,
    });
    let mut c_sw = connect_mock(sw.port, Some("switch-pw"), Some(SslMode::Disable), Vec::new(), false).unwrap();
    assert_eq!(exec::run(&mut c_sw, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);

    // 4. Legacy MySQL 5.6/early 5.7 fallback (`transaction_read_only` -> `tx_read_only`)
    let legacy = FakeMysql::start_with(MockOptions {
        auth_mode: MysqlAuthMode::NativePassword,
        password: "pw".into(),
        legacy_tx_read_only: true,
        vitess: false,
    });
    let mut c_legacy = connect_mock(legacy.port, Some("pw"), Some(SslMode::Disable), Vec::new(), false).unwrap();
    assert!(legacy.saw_tx_read_only_fallback());
    assert_eq!(
        exec::run(&mut c_legacy, "SELECT 1").unwrap().rows,
        [[Value::Integer(1)]]
    );
}

#[test]
fn refuses_cleartext_auth_on_plain_tcp_and_enforces_sslmode_require() {
    let clear = FakeMysql::start_with(MockOptions {
        auth_mode: MysqlAuthMode::ClearPassword,
        password: "tok".into(),
        legacy_tx_read_only: false,
        vitess: false,
    });
    let err = connect_mock(clear.port, Some("tok"), Some(SslMode::Disable), Vec::new(), false)
        .err()
        .expect("mysql_clear_password over plain TCP must be refused");
    assert!(err.contains("unencrypted TCP"), "{err}");

    let plain = FakeMysql::start("pw");
    let err = connect_mock(plain.port, Some("pw"), Some(SslMode::Require), Vec::new(), false)
        .err()
        .expect("sslmode = require must reject server without TLS");
    assert!(err.contains("does not support TLS"), "{err}");
}

/// A cloud token travels as the password, so a remote server must be
/// reached over TLS; this is refused before a token is minted, as for
/// PostgreSQL.
#[test]
fn token_logins_need_tls_and_are_refused_before_a_token_is_minted() {
    for auth in [MysqlAuth::Aws, MysqlAuth::Azure, MysqlAuth::Gcloud] {
        for sslmode in [Some(SslMode::Prefer), Some(SslMode::Disable)] {
            let cfg = MysqlConfig {
                host: "db.example.com".into(),
                port: 3306,
                database: Some("app".into()),
                user: Some("alice".into()),
                auth,
                sslmode,
                sslcert: None,
                sslkey: None,
                trust_server_certificate: false,
                tls: Default::default(),
                pins: Vec::new(),
            };
            let error = Mysql::connect("mytest".into(), &cfg).err().unwrap();
            assert!(error.contains("need TLS"), "{auth:?} {sslmode:?}: {error}");
        }
    }
}

#[cfg(unix)]
#[test]
fn unix_socket_supports_passwordless_auth_and_cleartext_tokens() {
    let sock_srv = FakeMysql::start_unix(MockOptions {
        auth_mode: MysqlAuthMode::UnixSocket,
        password: String::new(),
        legacy_tx_read_only: false,
        vitess: false,
    });
    let sock_str = sock_srv.socket_path.as_ref().unwrap().to_string_lossy().to_string();
    let cfg = MysqlConfig {
        host: sock_str,
        port: 3306,
        database: Some("app".into()),
        user: Some("root".into()),
        auth: MysqlAuth::Standard,
        sslmode: None,
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls: Default::default(),
        pins: Vec::new(),
    };
    let mut my = Mysql::connect_with_options("my-unix".into(), &cfg, "root".into(), None, false).unwrap();
    assert_eq!(exec::run(&mut my, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);

    // Unix domain sockets are local kernel-authenticated transports, so mysql_clear_password is allowed.
    let clear_srv = FakeMysql::start_unix(MockOptions {
        auth_mode: MysqlAuthMode::ClearPassword,
        password: "local-token".into(),
        legacy_tx_read_only: false,
        vitess: false,
    });
    let clear_cfg = MysqlConfig {
        host: clear_srv.socket_path.as_ref().unwrap().to_string_lossy().to_string(),
        ..cfg
    };
    let mut my_clear = Mysql::connect_with_options(
        "my-unix-clear".into(),
        &clear_cfg,
        "root".into(),
        Some("local-token".into()),
        false,
    )
    .unwrap();
    assert_eq!(
        exec::run(&mut my_clear, "SELECT 1").unwrap().rows,
        [[Value::Integer(1)]]
    );
}

#[test]
fn catalog_browsing_pk_fk_pins_and_backtick_quoting() {
    let server = FakeMysql::start("pw");
    let mut my = connect_mock(server.port, Some("pw"), Some(SslMode::Disable), Vec::new(), false).unwrap();

    let schemas = my.children(&[]).unwrap();
    let schema_names: Vec<&str> = schemas.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(schema_names, ["app", "billing"]);

    let relations = my.children(&["app".into()]).unwrap();
    let rels: Vec<(&str, NodeKind, &str)> = relations
        .iter()
        .map(|n| (n.name.as_str(), n.kind, n.detail.as_str()))
        .collect();
    assert_eq!(
        rels,
        [
            ("adults", NodeKind::View, ""),
            ("numbers", NodeKind::Table, ""),
            ("orders", NodeKind::Table, "Customer orders"),
            ("people", NodeKind::Table, "People table"),
        ]
    );

    let cols = my.children(&["app".into(), "orders".into()]).unwrap();
    let desc: Vec<(&str, &str)> = cols.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        desc,
        [
            ("id", "bigint unsigned pk not null"),
            ("person_id", "int not null fk -> people.id"),
            ("account_id", "int fk -> billing.accounts.id"),
            ("meta", "json"),
            ("loc", "point"),
        ]
    );
    // A column's comment follows its type (CAT-001).
    let people = my.children(&["app".into(), "people".into()]).unwrap();
    assert_eq!(people[1].detail, "varchar(100) not null -- Display name");

    // Backtick quoting escapes embedded backticks.
    assert_eq!(
        my.relation_sql(&["app".into(), "we`ird".into()]).as_deref(),
        Some("`app`.`we``ird`")
    );
    assert_eq!(my.quote_ident("col`name"), "`col``name`");

    // Non-comparable JSON / spatial columns are recognised without poisoning FK columns.
    assert!(!my.is_comparable_type("json"));
    assert!(!my.is_comparable_type("point"));
    assert!(!my.is_comparable_type("geometry not null"));
    assert!(my.is_comparable_type("int not null fk -> geo.point.id"));
    assert!(my.is_comparable_type("bigint unsigned pk not null"));

    // Pins restrict both schemas and tables.
    let mut pinned = connect_mock(
        server.port,
        Some("pw"),
        Some(SslMode::Disable),
        vec!["app.orders".into()],
        false,
    )
    .unwrap();
    assert_eq!(
        pinned
            .children(&[])
            .unwrap()
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["app"]
    );
    assert_eq!(
        pinned
            .children(&["app".into()])
            .unwrap()
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["orders"]
    );
}

#[test]
fn non_select_ok_packet_refused_in_query_and_guarded_writes_work() {
    let server = FakeMysql::start("pw");
    let mut ro = connect_mock(server.port, Some("pw"), Some(SslMode::Disable), Vec::new(), false).unwrap();
    let limits = Limits {
        row_cap: 100,
        timeout: Duration::from_secs(5),
    };

    // OK_Packet returned inside query() is refused (SAFE-004).
    let err = ro.query("SELECT ok_packet_probe", &limits).unwrap_err();
    assert!(err.contains("did not return a result set"), "{err}");
    // Session recovers cleanly.
    assert_eq!(exec::run(&mut ro, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);

    // execute_write fails closed when write = off.
    let err = ro
        .execute_write("UPDATE people SET name = 'x' WHERE id = 1", &limits)
        .unwrap_err();
    assert!(err.contains("read-only"), "{err}");

    // execute_write succeeds when write = on and returns affected rows.
    let mut rw = connect_mock(server.port, Some("pw"), Some(SslMode::Disable), Vec::new(), true).unwrap();
    let res = exec::run_confirmed_write(&mut rw, "UPDATE people SET name = 'x' WHERE id = 1").unwrap();
    assert_eq!(res.columns, ["status", "rows_affected"]);
    assert_eq!(res.rows, [[Value::Text("ok".into()), Value::Integer(2)]]);
    // Read-only default is restored afterwards.
    assert!(rw.query("DELETE FROM people", &limits).is_err());
    assert_eq!(exec::run(&mut rw, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);
}

#[test]
fn cancel_fires_out_of_band_kill_query_and_keeps_connection_healthy() {
    let server = FakeMysql::start("pw");
    let mut my = connect_mock(server.port, Some("pw"), Some(SslMode::Disable), Vec::new(), false).unwrap();

    let cancel = my.canceller();
    let handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        cancel();
    });
    let err = exec::run(&mut my, "SELECT slow_query").unwrap_err();
    handle.join().unwrap();
    assert_eq!(err, "cancelled");
    assert!(server.saw_kill_query(), "expected out-of-band KILL QUERY");
    assert_eq!(exec::run(&mut my, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);
}

#[test]
fn mcp_privacy_scrubs_mysql_errors_and_profiles_json_and_spatial_safely() {
    let server = FakeMysql::start("pw");
    let my = connect_mock(server.port, Some("pw"), Some(SslMode::Disable), Vec::new(), false).unwrap();
    let mut session = AgentSession::with_cache(
        Box::new(my),
        "mytest".into(),
        Some("prod".into()),
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    );

    let reqs = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"SELECT leak_error"}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"profile_table","arguments":{"path":["app","orders"]}}}),
    ];
    let input: String = reqs.iter().map(|v| format!("{v}\n")).collect();
    let mut output = Vec::new();
    mcp::serve(&mut session, Cursor::new(input.as_bytes()), &mut output).unwrap();
    let replies: Vec<Json> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();

    // Error with embedded cell value must be scrubbed to static CAST_INVALID_INPUT.
    let err_text = replies[1]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(err_text.contains("CAST_INVALID_INPUT"), "{err_text}");
    assert!(!err_text.contains("SECRET-SSN"), "cell value leaked: {err_text}");

    // profile_table skips COUNT(DISTINCT) for `json` and `point` columns.
    let prof: Json = serde_json::from_str(replies[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(prof["row_count"], 10);
    let cols = prof["columns"].as_array().unwrap();
    assert_eq!(cols.len(), 5);
    assert_eq!(cols[0]["distinct_count"], 10); // id
    assert!(cols[3]["distinct_count"].is_null()); // meta (json)
    assert!(cols[4]["distinct_count"].is_null()); // loc (point)
}

#[test]
fn vitess_lists_its_keyspaces_not_a_tablets_databases() {
    let server = FakeMysql::start_with(MockOptions {
        vitess: true,
        ..MockOptions::default()
    });
    let mut db = connect_mock(server.port, Some("pw"), Some(SslMode::Disable), Vec::new(), false).unwrap();
    let names: Vec<String> = db.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(names, ["app"]);
}

/// Without the `aws` program, an RDS IAM login says where a token can go
/// instead: MySQL's own MYSQL_PWD, not PostgreSQL's PGPASSWORD.
#[test]
fn an_rds_login_without_the_aws_program_names_mysql_pwd() {
    let dir = Dir::new("rds-login");
    let config_dir = dir.0.join("gridpnt");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("connections.ini"),
        "[rds]\ntype = mysql\nhost = 127.0.0.1\nuser = app\nauth = aws\n",
    )
    .unwrap();
    // A PATH with nothing on it, so no `aws` program is found.
    let nothing = dir.0.join("empty");
    fs::create_dir_all(&nothing).unwrap();
    let isolated = isolated::Isolated::new("mysql");
    let output = isolated
        .gridpnt()
        .args(["mcp", "rds"])
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("APPDATA", &dir.0)
        .env("PATH", &nothing)
        .env_remove("MYSQL_PWD")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("pass a token via MYSQL_PWD") && !stderr.contains("PGPASSWORD"),
        "{stderr}"
    );
}

/// Wide rows stop at the shared byte budget, and the rest are read and
/// dropped so the connection stays usable (PERF-003).
#[test]
fn wide_results_stop_at_the_byte_budget() {
    let server = FakeMysql::start("good-pw");
    let mut db = connect_mock(server.port, Some("good-pw"), Some(SslMode::Prefer), Vec::new(), false).unwrap();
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

// DB-006: a MariaDB 10.x-shaped server (`5.5.5-10.x-MariaDB` version, the
// CLIENT_MYSQL bit cleared, `mysql_native_password`, `tx_read_only` only)
// takes a read-only login, answers a query, refuses a write at the engine,
// and cancels with an out-of-band KILL QUERY.
#[test]
fn mariadb_logs_in_read_only_queries_and_cancels() {
    let server = FakeMysql::start_mariadb("pw");
    let mut maria = connect_mock(server.port, Some("pw"), Some(SslMode::Disable), Vec::new(), false).unwrap();
    assert!(
        server.saw_tx_read_only_fallback(),
        "MariaDB has no transaction_read_only before 11.1: the session must fall back to tx_read_only"
    );
    assert_eq!(exec::run(&mut maria, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);
    let limits = gridpnt::backend::Limits {
        row_cap: 10,
        timeout: Duration::from_secs(5),
    };
    assert!(
        maria.query("DELETE FROM people", &limits).is_err(),
        "a write must be refused by the read-only session itself"
    );

    let cancel = maria.canceller();
    let handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        cancel();
    });
    let err = exec::run(&mut maria, "SELECT slow_query").unwrap_err();
    handle.join().unwrap();
    assert_eq!(err, "cancelled");
    assert!(server.saw_kill_query(), "expected out-of-band KILL QUERY");
    assert_eq!(exec::run(&mut maria, "SELECT 1").unwrap().rows, [[Value::Integer(1)]]);
}

// DB-015: TiDB, StarRocks and Doris through the MySQL backend, against
// servers shaped like each: TiDB refuses READ ONLY as a no-op feature,
// StarRocks and Doris know no read-only variable and run reads outside a
// transaction. Each still logs in, answers, and has writes refused.
#[test]
fn tidb_starrocks_and_doris_log_in_and_answer_through_the_mysql_backend() {
    use mysql_mock::Flavor;
    for (ty, flavor) in [
        ("tidb", Flavor::TiDb),
        ("starrocks", Flavor::StarRocks),
        ("doris", Flavor::Doris),
    ] {
        let server = FakeMysql::start_as(flavor, "pw");
        let parsed = gridpnt::config::connections(&gridpnt::config::parse_ini(&format!(
            "[w]\ntype = {ty}\nhost = 127.0.0.1\nport = {}\ndatabase = app\nuser = readonly\nsslmode = disable\n",
            server.port
        )))
        .unwrap();
        let gridpnt::config::Kind::Mysql(cfg) = &parsed[0].kind else {
            panic!("{ty} is not a MySQL connection")
        };
        let mut db = Mysql::connect_with_password(ty.into(), cfg, Some("pw".into())).unwrap();
        assert_eq!(
            exec::run(&mut db, "SELECT 1").unwrap().rows,
            [[Value::Integer(1)]],
            "{ty}"
        );
        assert_eq!(
            exec::run(&mut db, "SELECT 1").unwrap().rows,
            [[Value::Integer(1)]],
            "{ty}"
        );
        let schemas = db.children(&[]).unwrap();
        assert!(schemas.iter().any(|n| n.name == "app"), "{ty}: {schemas:?}");
        assert!(
            exec::run(&mut db, "DELETE FROM people")
                .unwrap_err()
                .starts_with("refused"),
            "{ty}"
        );
    }
}

// DB-040: Dolt and OceanBase through the MySQL backend, against replies
// shaped like each: their version strings, Dolt's per-branch databases and
// OceanBase's own system databases, which browsing hides.
#[test]
fn dolt_and_oceanbase_browse_and_query_through_the_mysql_backend() {
    use mysql_mock::Flavor;
    // The handshake carries each engine's version string (see the mock).
    for (ty, flavor, schemas) in [
        ("dolt", Flavor::Dolt, &["app", "app/feature-x", "billing"][..]),
        ("oceanbase", Flavor::OceanBase, &["app", "billing"][..]),
    ] {
        let server = FakeMysql::start_as(flavor, "pw");
        let parsed = gridpnt::config::connections(&gridpnt::config::parse_ini(&format!(
            "[w]\ntype = {ty}\nhost = 127.0.0.1\nport = {}\ndatabase = app\nuser = readonly\nsslmode = disable\n",
            server.port
        )))
        .unwrap();
        let gridpnt::config::Kind::Mysql(cfg) = &parsed[0].kind else {
            panic!("{ty} is not a MySQL connection")
        };
        let mut db = Mysql::connect_with_password(ty.into(), cfg, Some("pw".into())).unwrap();
        let names: Vec<String> = db.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
        assert_eq!(names, schemas, "{ty}");
        let tables = db.children(&["app".into()]).unwrap();
        assert!(!tables.is_empty(), "{ty}");
        assert_eq!(
            exec::run(&mut db, "SELECT 1").unwrap().rows,
            [[Value::Integer(1)]],
            "{ty}"
        );
        assert!(
            exec::run(&mut db, "DELETE FROM people")
                .unwrap_err()
                .starts_with("refused"),
            "{ty}"
        );
    }
}
