//! `gridpnt status` and the MCP tool `status`: where a connection stands,
//! from gridpnt's own files, never asking the database (IFACE-024).

mod common;

#[path = "common/dir.rs"]
mod dir;
#[path = "common/pg_mock.rs"]
mod pg_mock;

use std::fs;
use std::io::Cursor;
use std::process::Command;
use std::time::{Duration, Instant};

use common::TempDb;
use dir::Dir;
use gridpnt::audit::AuditLog;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::mcp;
use gridpnt::privacy::AgentSession;
use serde_json::{Value as Json, json};

fn gridpnt(dir: &Dir, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_gridpnt"))
        .args(args)
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("XDG_CACHE_HOME", &dir.0)
        .env("XDG_STATE_HOME", &dir.0)
        .env("APPDATA", &dir.0)
        .env("LOCALAPPDATA", &dir.0)
        .output()
        .unwrap()
}

#[test]
fn status_never_opens_the_connection() {
    let dir = Dir::new("status-cli");
    let config = dir.0.join("gridpnt");
    fs::create_dir_all(&config).unwrap();
    // 192.0.2.1 is reserved for documentation: nothing there answers, so
    // opening this connection would hang until it timed out.
    fs::write(
        config.join("connections.ini"),
        "[warehouse]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\nenv = prod\nwrite = on\n",
    )
    .unwrap();

    let started = Instant::now();
    let out = gridpnt(&dir, &["status", "warehouse", "--json"]);
    assert!(started.elapsed() < Duration::from_secs(5), "status must not connect");
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let status: Json = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status["connection"], "warehouse");
    assert_eq!(status["env"], "prod");
    assert_eq!(
        (status["network"].clone(), status["writes"].clone()),
        (json!(true), json!(true))
    );
    assert_eq!(
        status["proposals"],
        json!({ "pending": 0, "executed": 0, "rejected": 0 })
    );

    // Without a target, every connection.
    let all = gridpnt(&dir, &["status", "--json"]);
    let all: Json = serde_json::from_slice(&all.stdout).unwrap();
    assert_eq!(all["connections"][0]["connection"], "warehouse");
}

#[test]
fn an_agent_starts_with_status_and_sees_its_own_powers() {
    let dir = Dir::new("status-mcp");
    let db = TempDb::new(0);
    let mut session = AgentSession::with_cache(
        Box::new(Sqlite::open(&db.path).unwrap()),
        "testdb".into(),
        None,
        AgentPolicy::granted(&gridpnt::config::Powers::default()),
        CatalogCache::default(),
        AuditLog::at(dir.0.join("audit.jsonl")),
    );
    let input = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
               "params": { "protocolVersion": "2025-06-18", "capabilities": {} }}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
               "params": { "name": "status", "arguments": {} }}),
    ]
    .iter()
    .map(|r| format!("{r}\n"))
    .collect::<String>();
    let mut out = Vec::new();
    mcp::serve(&mut session, Cursor::new(input), &mut out).unwrap();
    let replies: Vec<Json> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        replies[0]["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Start with status")
    );
    let status: Json = serde_json::from_str(replies[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(status["connection"], "testdb");
    assert_eq!(status["network"], false);
    assert_eq!(
        status["powers"],
        json!({ "content": false, "queries": false, "spend": false })
    );
}

/// When a query found that the server refused gridpnt's read-only mode,
/// `status` says so without connecting (SAFE-004).
#[test]
fn status_says_when_the_server_refused_read_only() {
    let dir = Dir::new("status-read-only-off");
    let config = dir.0.join("gridpnt");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("connections.ini"),
        "[lake]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\n",
    )
    .unwrap();
    let out = gridpnt(&dir, &["status", "lake", "--json"]);
    let status: Json = serde_json::from_slice(&out.stdout).unwrap();
    assert!(status.get("server_read_only").is_none(), "{status}");

    CatalogCache::unread(config.join("catalog-lake.json"))
        .record_server_read_only_off(Some("the server refused START TRANSACTION READ ONLY"));
    let out = gridpnt(&dir, &["status", "lake", "--json"]);
    let status: Json = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        status["server_read_only"],
        json!({ "in_force": false, "reason": "the server refused START TRANSACTION READ ONLY" })
    );
}

/// status says how a network connection is protected: off (plain text, or
/// TLS not required on this machine), unverified (trust_server_certificate)
/// or verified (DIST-003).
#[test]
fn status_says_whether_certificates_are_checked() {
    let dir = Dir::new("status-tls");
    let config = dir.0.join("gridpnt");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("connections.ini"),
        "[lake]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\n\
         [test]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\ntrust_server_certificate = on\n\
         [plain]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\nsslmode = disable\n\
         [local]\ntype = postgres\nhost = localhost\ndatabase = app\n\
         [ch]\ntype = clickhouse\nhost = http://192.0.2.1:8123\nsslmode = disable\n",
    )
    .unwrap();
    let status =
        |name: &str| -> Json { serde_json::from_slice(&gridpnt(&dir, &["status", name, "--json"]).stdout).unwrap() };
    assert_eq!(status("lake")["tls"], json!("verified"));
    assert_eq!(status("test")["tls"], json!("unverified"));
    // Plain text, or TLS not required, is reported as such: never verified.
    assert_eq!(status("plain")["tls"], json!("off"));
    assert_eq!(status("local")["tls"], json!("off"));
    assert_eq!(status("ch")["tls"], json!("off"));
}

/// `sslmode = prefer` lets PostgreSQL, MySQL and SQL Server carry on in
/// plain text when the server offers no TLS, so until a connection has been
/// made status cannot say TLS is on: it says `may be off`. Where `prefer`
/// still requires TLS away from this machine (Cassandra), it is verified.
/// (DIST-003)
#[test]
fn status_says_tls_may_be_off_where_prefer_can_fall_back() {
    let dir = Dir::new("status-tls-prefer");
    let config = dir.0.join("gridpnt");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("connections.ini"),
        "[pg]\ntype = postgres\nhost = 192.0.2.1\ndatabase = app\nsslmode = prefer\n\
         [my]\ntype = mysql\nhost = 192.0.2.1\nsslmode = prefer\n\
         [ms]\ntype = mssql\nhost = 192.0.2.1\ndatabase = app\nsslmode = prefer\n\
         [cql]\ntype = cassandra\nhost = 192.0.2.1\nsslmode = prefer\n",
    )
    .unwrap();
    let status =
        |name: &str| -> Json { serde_json::from_slice(&gridpnt(&dir, &["status", name, "--json"]).stdout).unwrap() };
    for name in ["pg", "my", "ms"] {
        assert_eq!(status(name)["tls"], json!("may be off"), "{name}");
    }
    assert_eq!(status("cql")["tls"], json!("verified"));

    // A connection made since says what was negotiated, in a note beside
    // the catalog, which status reads without connecting.
    let note = |name: &str, tls: &str| {
        CatalogCache::unread(config.join(format!("catalog-{name}.json"))).record_negotiated_tls(tls);
    };
    note("pg", "off");
    note("my", "verified");
    assert_eq!(status("pg")["tls"], json!("off"));
    assert_eq!(status("my")["tls"], json!("verified"));
    note("pg", "verified");
    assert_eq!(status("pg")["tls"], json!("verified"));
    // Where the definition settles it, a note says nothing.
    note("cql", "off");
    assert_eq!(status("cql")["tls"], json!("verified"));
}

/// An agent's status reports what its open connection negotiated: with
/// `sslmode = prefer`, a server offering no TLS means plain text. (DIST-003)
#[test]
fn an_agents_status_reports_the_tls_its_connection_negotiated() {
    use gridpnt::backend::postgres::Postgres;
    use gridpnt::config::SslMode;
    let server = pg_mock::FakePg::start(pg_mock::AuthMode::Trust, "");
    let settings = gridpnt::config::Postgres {
        host: "127.0.0.1".into(),
        port: server.port,
        database: "app".into(),
        user: Some("alice".into()),
        sslmode: Some(SslMode::Prefer),
        sslcert: None,
        sslkey: None,
        trust_server_certificate: false,
        tls: Default::default(),
        auth: gridpnt::config::PostgresAuth::Standard,
        spn: None,
        pins: Vec::new(),
    };
    let pg = Postgres::connect("pg".into(), &settings).unwrap();
    let session = AgentSession::with_cache(
        Box::new(pg),
        "pg".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    )
    .with_network(true)
    .with_tls(gridpnt::config::TLS_MAY_BE_OFF);
    assert_eq!(session.status()["tls"], json!("off"));
}

/// `status` says whether each connection's statements are billed: `yes` for
/// a recognised billed service or `billed = on`, `no` for one's own host,
/// `billed = off` or a type no billed service speaks, and `unknown` for a
/// type a billed service speaks on a remote host it does not recognise.
/// CloudWatch Logs Insights warns before every query and Snowflake before
/// starting a warehouse, whatever `billed` says, and `status` says so.
/// Nothing is opened to say so. (SAFE-008, IFACE-015, IFACE-024)
#[test]
fn status_says_whether_each_connection_is_billed() {
    let dir = Dir::new("status-billed");
    let config = dir.0.join("gridpnt");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("connections.ini"),
        "[own]\ntype = postgres\nhost = 10.0.0.5\ndatabase = app\n\
         [remote]\ntype = postgres\nhost = db.example.com\ndatabase = app\n\
         [serverless]\ntype = postgres\nhost = wg.123456789012.eu-west-1.redshift-serverless.amazonaws.com\ndatabase = dev\n\
         [marked_off]\ntype = mysql\nhost = db.example.com\nbilled = off\n\
         [marked_on]\ntype = redis\nhost = 10.0.0.6\nbilled = on\n\
         [cache]\ntype = redis\nhost = cache.example.com\n\
         [file]\ntype = sqlite\npath = /nowhere/app.db\n\
         [logs]\ntype = cloudwatchlogs\nregion = us-east-1\nbilled = off\n\
         [warehouse]\ntype = snowflake\naccount = acct\nwarehouse = WH\n",
    )
    .unwrap();
    let out = gridpnt(&dir, &["status", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let all: Json = serde_json::from_slice(&out.stdout).unwrap();
    let billed = |name: &str| {
        all["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["connection"] == name)
            .map(|c| c["billed"].clone())
            .unwrap()
    };
    for (name, expected) in [
        ("own", "no"),
        ("remote", "unknown"),
        ("serverless", "yes"),
        ("marked_off", "no"),
        ("marked_on", "yes"),
        ("cache", "unknown"),
        ("file", "no"),
        ("logs", "yes"),
        ("warehouse", "when a warehouse starts"),
    ] {
        assert_eq!(billed(name), json!(expected), "{name}");
    }
    let text = gridpnt(&dir, &["status", "remote"]);
    assert!(
        String::from_utf8_lossy(&text.stdout).contains("billed: unknown"),
        "{}",
        String::from_utf8_lossy(&text.stdout)
    );
}

/// `billed` is always one of the listed values (`BilledStatus::ALL`), for
/// every kind of connection and every `billed` setting, and each listed
/// value is one some connection gets. Nothing is opened; the run is kept
/// to the test's own folder, with no program on PATH. (SAFE-008, IFACE-024)
#[test]
fn status_billed_is_only_ever_a_listed_value() {
    use gridpnt::backend::billing::BilledStatus;
    let dir = Dir::new("status-billed-values");
    let config = dir.0.join("gridpnt");
    let empty_path = dir.0.join("bin");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&empty_path).unwrap();
    let kinds = [
        "type = postgres\nhost = 10.0.0.5\ndatabase = app",
        "type = postgres\nhost = db.example.com\ndatabase = app",
        "type = postgres\nhost = abc.dsql.us-east-1.on.aws\ndatabase = app",
        "type = mysql\nhost = db.example.com",
        "type = mssql\nhost = ws-ondemand.sql.azuresynapse.net\ndatabase = d",
        "type = redis\nhost = cache.example.com",
        "type = mongodb\nhost = db.example.com",
        "type = cassandra\nhost = cassandra.us-east-1.amazonaws.com",
        "type = libsql\nhost = mydb-org.turso.io",
        "type = sqlite\npath = /nowhere/app.db",
        "type = cloudwatchlogs\nregion = us-east-1",
        "type = snowflake\naccount = acct\nwarehouse = WH",
        "type = databricks\nhost = https://adb-1.azuredatabricks.net\nwarehouse = wh1",
        "type = bigquery\nproject = p",
        "type = athena\nregion = us-east-1",
        "type = clickhouse\nhost = https://ch.example.com",
        "type = trino\nhost = https://trino.example.com",
    ];
    let mut ini = String::new();
    for (n, kind) in kinds.iter().enumerate() {
        for (m, billed) in ["", "billed = on\n", "billed = off\n"].iter().enumerate() {
            ini.push_str(&format!("[c{n}_{m}]\n{kind}\n{billed}"));
        }
    }
    fs::write(config.join("connections.ini"), ini).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_gridpnt"));
    command.env_clear();
    // Windows needs its own folder named to start a program at all.
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    let out = command
        .args(["status", "--json"])
        .env("PATH", &empty_path)
        .env("HOME", &dir.0)
        .env("USERPROFILE", &dir.0)
        .env("APPDATA", &dir.0)
        .env("LOCALAPPDATA", &dir.0)
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("XDG_CACHE_HOME", &dir.0)
        .env("XDG_STATE_HOME", &dir.0)
        .env("XDG_DATA_HOME", &dir.0)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let all: Json = serde_json::from_slice(&out.stdout).unwrap();
    let listed: Vec<&str> = BilledStatus::ALL.iter().map(|s| s.as_str()).collect();
    let mut seen = std::collections::BTreeSet::new();
    let connections = all["connections"].as_array().unwrap();
    assert_eq!(connections.len(), kinds.len() * 3, "{all}");
    for connection in connections {
        let billed = connection["billed"].as_str().unwrap_or_else(|| panic!("{connection}"));
        assert!(
            listed.contains(&billed),
            "`billed: {billed}` is not a listed value: {connection}"
        );
        seen.insert(billed);
    }
    for value in listed {
        assert!(seen.contains(value), "no connection says `billed: {value}`");
    }
}
