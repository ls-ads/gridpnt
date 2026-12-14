//! Cassandra and ScyllaDB against a loopback CQL server. (DB-020)

#[path = "common/cql_mock.rs"]
mod cql_mock;
#[path = "common/dir.rs"]
mod dir;

#[path = "common/isolated.rs"]
mod isolated;

use std::thread;
use std::time::Duration;

use cql_mock::{FakeCql, SERVER_SECRET};
use gridpnt::backend::cassandra::Cassandra;
use gridpnt::backend::{Backend, Limits, NodeKind};
use gridpnt::config::{self, CqlFlavor};
use gridpnt::exec;

fn open(server: &FakeCql) -> Cassandra {
    Cassandra::plain("cql".into(), "127.0.0.1", server.port, None, None)
}

fn cap(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn settings(server: &FakeCql, pins: &[&str]) -> config::Cassandra {
    config::Cassandra {
        flavor: CqlFlavor::Cassandra,
        host: "127.0.0.1".into(),
        port: server.port,
        user: None,
        keyspace: None,
        sslmode: None,
        trust_server_certificate: false,
        tls: Default::default(),
        pins: pins.iter().map(|p| p.to_string()).collect(),
        aws: None,
    }
}

#[test]
fn catalog_hides_system_keyspaces_and_orders_key_columns() {
    let server = FakeCql::start();
    let mut cql = open(&server);
    let keyspaces: Vec<String> = cql.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(keyspaces, ["sales", "shop"]);
    let tables = cql.children(&["shop".into()]).unwrap();
    let tables: Vec<(&str, NodeKind, &str)> = tables
        .iter()
        .map(|n| (n.name.as_str(), n.kind, n.detail.as_str()))
        .collect();
    assert_eq!(
        tables,
        [
            ("people", NodeKind::Table, "who"),
            ("people_by_name", NodeKind::View, ""),
            ("we\"ird", NodeKind::Table, ""),
        ]
    );
    let columns = cql.children(&["shop".into(), "people".into()]).unwrap();
    let columns: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        columns,
        [
            ("id", "int partition key"),
            ("region", "text partition key"),
            ("joined", "timestamp clustering desc"),
            ("name", "text"),
            ("tags", "set<text> static"),
        ]
    );
    assert_eq!(
        cql.relation_sql(&["shop".into(), "people".into()]).unwrap(),
        "shop.people"
    );
    assert_eq!(
        cql.relation_sql(&["shop".into(), "Select".into()]).unwrap(),
        "shop.\"Select\""
    );
}

#[test]
fn pins_limit_keyspaces_and_tables() {
    let server = FakeCql::start();
    let mut cql = Cassandra::from_config("cql".into(), &settings(&server, &["shop.people", "sales"])).unwrap();
    let keyspaces: Vec<String> = cql.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(keyspaces, ["sales", "shop"]);
    let shop: Vec<String> = cql
        .children(&["shop".into()])
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(shop, ["people"]);
    let sales: Vec<String> = cql
        .children(&["sales".into()])
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(sales, ["orders"]);
}

#[test]
fn results_page_until_one_past_the_cap() {
    let server = FakeCql::start();
    let mut cql = open(&server);
    let result = exec::run_within(&mut cql, "SELECT twelve_thousand", &cap(10_000)).unwrap();
    assert_eq!((result.rows.len(), result.truncated), (10_000, true));
    let pages: Vec<(i32, bool)> = server
        .queries()
        .iter()
        .map(|q| (q.page_size, q.paging_state.is_some()))
        .collect();
    assert_eq!(pages, [(5000, false), (5000, true)]);
    let capped = exec::run_within(&mut cql, "SELECT many_rows", &cap(5)).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (5, true));
    let exact = exec::run_within(&mut cql, "SELECT exact_five", &cap(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));
    assert_eq!(exact.column_types, ["int"]);
}

#[test]
fn allow_filtering_asks_before_each_new_run() {
    let server = FakeCql::start();
    let mut cql = open(&server);
    let sql = "SELECT * FROM t WHERE v > 1 ALLOW FILTERING";
    let warning = exec::run(&mut cql, sql).unwrap_err();
    assert!(
        warning.contains("ALLOW FILTERING") && warning.ends_with("Run the query again to go ahead."),
        "{warning}"
    );
    assert!(server.queries().is_empty(), "the first run must not reach the server");
    assert_eq!(exec::run(&mut cql, sql).unwrap().rows.len(), 1);
    assert!(exec::run(&mut cql, sql).is_err(), "each new run asks again");
}

#[test]
fn passwords_go_as_sasl_plain_and_a_missing_one_is_explained() {
    let server = FakeCql::start();
    server.require_password("pw");
    let mut cql = Cassandra::plain("cql".into(), "127.0.0.1", server.port, Some("reader"), Some("pw"));
    exec::run(&mut cql, "SELECT 1").unwrap();
    assert_eq!(server.logins(), [b"\0reader\0pw".to_vec()]);
    let mut wrong = Cassandra::plain("cql".into(), "127.0.0.1", server.port, Some("reader"), Some("nope"));
    let error = exec::run(&mut wrong, "SELECT 1").unwrap_err();
    assert!(error.starts_with("[Cassandra 0100]"), "{error}");
    let mut missing = Cassandra::plain("cql".into(), "127.0.0.1", server.port, Some("reader"), None);
    let error = exec::run(&mut missing, "SELECT 1").unwrap_err();
    assert_eq!(error, "Cassandra asks for a password: set CASSANDRA_PASSWORD");
}

#[test]
fn server_errors_keep_the_connection_and_cancel_reconnects() {
    let server = FakeCql::start();
    let mut cql = open(&server);
    let error = exec::run(&mut cql, "SELECT nope").unwrap_err();
    assert_eq!(
        error,
        format!("[Cassandra 2200] Undefined column in [SELECT nope] near {SERVER_SECRET}")
    );
    exec::run(&mut cql, "SELECT 1").unwrap();
    assert_eq!(server.connections(), 1);
    let cancel = cql.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        cancel();
    });
    assert_eq!(exec::run(&mut cql, "SELECT slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    exec::run(&mut cql, "SELECT 1").unwrap();
    assert_eq!(server.connections(), 2, "a cancelled connection is replaced");
}

#[test]
fn the_backend_checks_cql_itself_and_never_sends_refused_statements() {
    let server = FakeCql::start();
    let mut cql = open(&server);
    for refused in [
        "INSERT INTO t (k) VALUES (1)",
        "USE shop",
        "SELECT 1; DELETE FROM t WHERE k = 1",
    ] {
        let error = cql.query(refused, &cap(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{refused}: {error}");
    }
    assert!(server.queries().is_empty());
}

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |body: &str| config::connections(&config::parse_ini(&format!("[c]\n{body}")));
    let parsed = parse("type = scylladb\nhost = 10.0.0.5\nkeyspace = shop\nuser = reader").unwrap();
    let config::Kind::Cassandra(cql) = &parsed[0].kind else {
        panic!("not a CQL connection: {:?}", parsed[0].kind);
    };
    assert_eq!(
        (cql.flavor, cql.port, cql.keyspace.as_deref(), cql.user.as_deref()),
        (CqlFlavor::ScyllaDb, 9042, Some("shop"), Some("reader"))
    );
    for (body, needle) in [
        ("type = cassandra\nhost = h\npassword = x", "CASSANDRA_PASSWORD"),
        ("type = scylla\nhost = h\npassword = x", "SCYLLA_PASSWORD"),
        ("type = cassandra\nhost = h\nwrite = on", "only reads"),
        ("type = cassandra\nhost = h\nport = big", "invalid `port`"),
        ("type = cassandra", "needs `host"),
    ] {
        let error = parse(body).unwrap_err();
        assert!(error.contains(needle), "{body}: {error}");
    }
}

/// A statement that only loads the server needs confirmation alone from an
/// agent, never the spend power: refused unconfirmed with nothing sent,
/// run once confirmed (IFACE-015).
#[test]
fn an_agent_confirms_allow_filtering_without_the_spend_power() {
    use gridpnt::audit::AuditLog;
    use gridpnt::cache::CatalogCache;
    use gridpnt::config::AgentPolicy;
    use gridpnt::privacy::AgentSession;
    let server = FakeCql::start();
    let mut session = AgentSession::with_cache(
        Box::new(open(&server)),
        "cql".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    )
    .with_spend(false);
    let sql = "SELECT * FROM t WHERE v > 1 ALLOW FILTERING";
    let refused = session.run_query(sql).unwrap_err();
    assert!(refused.as_str().contains("confirm: true"), "{refused}");
    assert!(!refused.as_str().contains("spend power"), "{refused}");
    assert!(server.queries().is_empty());
    session.set_confirm(true);
    session.run_query(sql).unwrap();
    assert_eq!(server.queries().len(), 1);
}

/// On the command line `--yes` is the confirmation: without it a statement
/// the database warns about does not run; with it, it runs (IFACE-015).
#[test]
fn the_command_line_confirms_with_yes() {
    let server = FakeCql::start();
    let home = std::env::temp_dir().join(format!("gridpnt-cql-yes-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("connections.ini"),
        format!("[cql]\ntype = cassandra\nhost = 127.0.0.1\nport = {}\n", server.port),
    )
    .unwrap();
    let run = |extra: &[&str]| {
        let isolated = isolated::Isolated::new("cassandra");
        isolated
            .gridpnt()
            .args(["query", "run", "cql", "SELECT * FROM t WHERE v > 1 ALLOW FILTERING"])
            .args(extra)
            .env("GRIDPNT_HOME", &home)
            .output()
            .unwrap()
    };
    let refused = run(&[]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--yes"));
    assert!(server.queries().is_empty());
    let ran = run(&["--yes"]);
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    assert_eq!(server.queries().len(), 1);
    let _ = std::fs::remove_dir_all(&home);
}

// DB-036: a `type = ycql` connection reaches YugabyteDB's YCQL through the
// CQL backend, against YugabyteDB-shaped replies (its release version and
// its own `system_platform` keyspace, hidden like Cassandra's system ones).
#[test]
fn yugabytedb_ycql_runs_through_the_cql_backend() {
    let server = FakeCql::start();
    server.as_yugabyte();
    let parsed = config::connections(&config::parse_ini(&format!(
        "[ycql]\ntype = ycql\nhost = 127.0.0.1\nport = {}\nsslmode = disable\n",
        server.port
    )))
    .unwrap();
    let config::Kind::Cassandra(cfg) = &parsed[0].kind else {
        panic!("ycql is not a CQL connection")
    };
    assert_eq!(cfg.flavor, CqlFlavor::Ycql);
    let mut ycql = Cassandra::from_config("ycql".into(), cfg).unwrap();
    let release = exec::run(&mut ycql, "SELECT release_version FROM system.local").unwrap();
    assert_eq!(release.rows[0][0], gridpnt::backend::Value::Text("3.9-SNAPSHOT".into()));
    let keyspaces: Vec<String> = ycql.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(keyspaces, ["sales", "shop"]);
    let tables = ycql.children(&["shop".into()]).unwrap();
    assert!(tables.iter().any(|n| n.name == "people"));
    assert!(exec::run(&mut ycql, "DELETE FROM shop.people WHERE id = 1").is_err());
}

/// Run one CQL query through `gridpnt mcp` against `port`, with `vars` as
/// the whole AWS environment, and return its reply.
fn mcp_query(port: u16, label: &str, settings: &str, vars: &[(&str, &str)], cql: &str) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let dir = dir::Dir::new(label);
    let cfg_dir = dir.0.join("gridpnt");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("connections.ini"),
        format!("[ks]\ntype=cassandra\nhost=127.0.0.1\nport={port}\nallow=queries\n{settings}\n"),
    )
    .unwrap();
    let isolated = isolated::Isolated::new("cassandra");
    let mut cmd = isolated.gridpnt();
    for var in [
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "HOME",
        "USERPROFILE",
    ] {
        cmd.env(var, &dir.0);
    }
    for var in [
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "AWS_PROFILE",
        "AWS_DEFAULT_PROFILE",
        "AWS_REGION",
        "AWS_DEFAULT_REGION",
        "CASSANDRA_PASSWORD",
    ] {
        cmd.env_remove(var);
    }
    let missing = dir.0.join("no-such-aws-file");
    cmd.env("AWS_SHARED_CREDENTIALS_FILE", &missing)
        .env("AWS_CONFIG_FILE", &missing);
    for (k, v) in vars {
        cmd.env(k, v);
    }
    let mut child = cmd
        .env("GRIDPNT_TEST_OWN_FOLDER", &cfg_dir)
        .args(["mcp", "ks", "--allow-queries"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":cql}}})
    )
    .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

// DB-041: Amazon Keyspaces' SigV4 login. The client asks for a nonce, signs
// it with the AWS environment's credentials for its region, and the mock,
// checking with its own SigV4 arithmetic, lets it in; wrong credentials are
// refused, and no password is ever sent.
#[test]
fn keyspaces_logs_in_with_a_sigv4_signed_nonce() {
    let server = FakeCql::start();
    server.require_sigv4("AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", "us-east-1");
    let settings = "auth=sigv4\nregion=us-east-1";
    let env = |secret: &'static str| [("AWS_ACCESS_KEY_ID", "AKIDEXAMPLE"), ("AWS_SECRET_ACCESS_KEY", secret)];
    let out = mcp_query(
        server.port,
        "keyspaces",
        settings,
        &env("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY"),
        "SELECT 1",
    );
    assert!(out.contains("row_count"), "{out}");
    assert_eq!(server.sigv4_checks(), [true]);
    assert!(server.logins().is_empty(), "no password login was tried");

    let out = mcp_query(
        server.port,
        "keyspaces-wrong",
        settings,
        &env("not-the-secret"),
        "SELECT 1",
    );
    assert!(!out.contains("row_count"), "{out}");
    assert_eq!(server.sigv4_checks(), [true, false]);

    // Settings: `auth = sigv4` takes its region and profile; others are refused.
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let parsed = parse("[k]\ntype = cassandra\nhost = cassandra.us-east-1.amazonaws.com\nport = 9142\nauth = sigv4\nregion = us-east-1\nprofile = ops\n").unwrap();
    let config::Kind::Cassandra(cfg) = &parsed[0].kind else {
        panic!("not a CQL connection")
    };
    assert_eq!(
        cfg.aws,
        Some(config::CqlAws {
            region: Some("us-east-1".into()),
            profile: Some("ops".into()),
        })
    );
    let error = parse("[k]\ntype = cassandra\nhost = h\nauth = kerberos\n").unwrap_err();
    assert!(error.contains("`password` or `sigv4`"), "{error}");
}
