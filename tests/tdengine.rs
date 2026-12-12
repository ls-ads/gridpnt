//! TDengine against a loopback REST interface. (DB-052)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/tdengine_mock.rs"]
mod tdengine_mock;

use std::time::Duration;

use gridpnt::backend::tdengine::{Credentials, Tdengine};
use gridpnt::backend::{Backend, CatalogNode, Limits, NodeKind, Value};
use gridpnt::{config, exec};
use tdengine_mock::{CELL_SECRET, FakeTdengine, SERVER_SECRET};

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn names(nodes: &[CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

#[test]
fn the_catalog_lists_databases_super_and_normal_tables_and_columns() {
    let server = FakeTdengine::start();
    let mut iot = server.backend(None);
    let databases = iot.children(&[]).unwrap();
    // TDengine's own databases are left out unless pinned.
    assert_eq!(names(&databases), ["power", "vaultdb"]);
    assert!(databases.iter().all(|n| n.kind == NodeKind::Schema));
    let tables = iot.children(&["power".into()]).unwrap();
    assert_eq!(
        names(&tables),
        ["meters", "five", "numbers", "people", "slow", "we\"ird"]
    );
    assert_eq!(tables[0].detail, "super table");
    assert_eq!(tables[1].detail, "table");
    let columns = iot.children(&["power".into(), "meters".into()]).unwrap();
    let typed: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        typed,
        [
            ("ts", "timestamp"),
            ("current", "float"),
            ("location", "varchar(24) tag"),
            ("groupid", "int tag")
        ]
    );
    let mut pinned = Tdengine::new("iot".into(), server.credentials(), None, &["information_schema".into()]);
    assert_eq!(names(&pinned.children(&[]).unwrap()), ["information_schema"]);
    assert_eq!(
        iot.preview_sql(&["power".into(), "meters".into()]).unwrap(),
        "SELECT * FROM `power`.`meters`"
    );
    // TDengine has no COUNT(DISTINCT ...), so profiling is off.
    assert!(!iot.supports_sql_profiling());
}

#[test]
fn selects_get_a_limit_and_every_reply_stops_one_past_the_cap() {
    let server = FakeTdengine::start();
    let mut iot = server.backend(None);
    let rs = exec::run_within(&mut iot, "SELECT n FROM numbers", &limits(5)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    assert_eq!(server.last_statement(), "SELECT n FROM numbers\nLIMIT 6");
    let own = exec::run_within(&mut iot, "SELECT n FROM numbers LIMIT 3", &limits(5)).unwrap();
    assert_eq!((own.rows.len(), own.truncated), (3, false));
    assert_eq!(server.last_statement(), "SELECT n FROM numbers LIMIT 3");
    // SHOW and DESCRIBE take no LIMIT; reading stops at the cap instead.
    let shown = exec::run_within(&mut iot, "SHOW DATABASES", &limits(1)).unwrap();
    assert_eq!((shown.rows.len(), shown.truncated), (1, true));
    assert_eq!(server.last_statement(), "SHOW DATABASES");
    // Typed by column_meta: binary by its size.
    let typed = exec::run_within(
        &mut iot,
        "SELECT id, name, score, photo, nothing FROM people WHERE id = 1",
        &limits(5),
    )
    .unwrap();
    assert_eq!(
        typed.rows,
        [[
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Blob(2),
            Value::Null
        ]]
    );
    assert_eq!(typed.column_types, ["INT", "VARCHAR", "DOUBLE", "VARBINARY", "VARCHAR"]);
}

#[test]
fn the_connections_database_is_named_in_the_path() {
    let server = FakeTdengine::start();
    let mut iot = server.backend(Some("power"));
    let rs = exec::run_within(&mut iot, "SELECT ts, current FROM meters", &limits(5)).unwrap();
    assert_eq!(rs.rows.len(), 1);
    assert_eq!(server.requests().last().unwrap().path, "/rest/sql/power");
    let mut bare = server.backend(None);
    let error = exec::run_within(&mut bare, "SELECT ts, current FROM meters", &limits(5)).unwrap_err();
    assert!(error.starts_with("[TDengine 0x2616] "), "{error}");
    assert_eq!(server.requests().last().unwrap().path, "/rest/sql");
}

#[test]
fn errors_carry_a_fixed_prefix() {
    let server = FakeTdengine::start();
    let mut iot = server.backend(None);
    let error = exec::run_within(&mut iot, "SELECT * FROM nosuch", &limits(5)).unwrap_err();
    assert!(error.starts_with("[TDengine 0x2603] "), "{error}");
    let error = exec::run_within(&mut iot, "SELECT nonsense FROM x", &limits(5)).unwrap_err();
    assert!(error.starts_with("[TDengine 0x2600] "), "{error}");
    assert!(
        error.contains(SERVER_SECRET),
        "the raw message is kept outside privacy mode"
    );
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some("Basic d3Jvbmc6d3Jvbmc=".into()),
        trust_server_certificate: false,
    };
    let mut stranger = Tdengine::new("x".into(), creds, None, &[]);
    let error = exec::run_within(&mut stranger, "SELECT 1", &limits(5)).unwrap_err();
    assert!(error.starts_with("[TDengine http_401] "), "{error}");
}

#[test]
fn refused_statements_never_reach_the_server() {
    let server = FakeTdengine::start();
    let mut iot = server.backend(None);
    for text in [
        "CREATE STREAM s INTO out AS SELECT * FROM meters",
        "CREATE TOPIC t AS SELECT * FROM meters",
        "INSERT INTO d1001 FILE '/tmp/x.csv'",
        "KILL QUERY '1:2'",
        "COMPACT DATABASE power",
        "BALANCE VGROUP",
        "DELETE FROM meters",
    ] {
        let error = exec::run_within(&mut iot, text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        let error = iot.query(text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_one_of_the_allowed_ones() {
    let server = FakeTdengine::start();
    let mut iot = server.backend(Some("power"));
    iot.children(&[]).unwrap();
    iot.children(&["power".into()]).unwrap();
    iot.children(&["power".into(), "people".into()]).unwrap();
    exec::run_within(&mut iot, "SELECT n FROM five", &limits(4)).unwrap();
    for request in server.requests() {
        assert_eq!(request.method, "POST");
        assert!(
            request.path == "/rest/sql" || request.path == "/rest/sql/power",
            "{}",
            request.path
        );
        assert!(request.header("authorization").is_some_and(|a| a.starts_with("Basic ")));
        for header in ["x-http-method-override", "x-method-override", "x-http-method"] {
            assert!(request.header(header).is_none());
        }
    }
}

#[test]
fn the_canary_in_a_row_is_only_in_its_cell() {
    let server = FakeTdengine::start();
    let mut iot = server.backend(None);
    let rs = exec::run_within(&mut iot, "SELECT * FROM vault", &limits(10)).unwrap();
    assert!(rs.columns.iter().all(|c| !c.contains(CELL_SECRET)));
    assert!(rs.rows.iter().flatten().any(|v| *v == Value::Text(CELL_SECRET.into())));
}

#[test]
fn connections_parse_and_refuse_secrets_writes_and_remote_plain_http() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[t]\ntype = tdengine\nhost = tdengine.example.com\ndatabase = power\npin = power\n").unwrap();
    let config::Kind::Tdengine(cfg) = &ok[0].kind else {
        panic!("not a TDengine connection")
    };
    assert_eq!(cfg.database.as_deref(), Some("power"));
    let creds = Credentials::from_config(cfg).unwrap();
    assert_eq!(creds.base_url, "https://tdengine.example.com:6041");
    assert!(creds.authorization.is_none());
    for (text, expected) in [
        ("[x]\ntype = tdengine\nhost = h\npassword = p\n", "TDENGINE_PASSWORD"),
        (
            "[x]\ntype = tdengine\nhost = h\nwrite = on\n",
            "only reads from TDengine",
        ),
        (
            "[x]\ntype = tdengine\nhost = h\ndatabase = a/b\n",
            "not a TDengine database name",
        ),
        ("[x]\ntype = tdengine\n", "needs `host"),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let remote = parse("[x]\ntype = tdengine\nhost = http://tdengine.example.com:6041\n").unwrap();
    let config::Kind::Tdengine(cfg) = &remote[0].kind else {
        panic!("not a TDengine connection")
    };
    let error = Credentials::from_config(cfg).err().unwrap();
    assert!(error.contains("plain HTTP"), "{error}");
}
