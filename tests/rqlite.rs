//! rqlite against a loopback HTTP API. (DB-052)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/rqlite_mock.rs"]
mod rqlite_mock;

use std::time::Duration;

use gridpnt::backend::rqlite::{Credentials, Rqlite};
use gridpnt::backend::{Backend, CatalogNode, Limits, NodeKind, Value};
use gridpnt::{config, exec};
use rqlite_mock::{CELL_SECRET, FakeRqlite, SERVER_SECRET};

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn names(nodes: &[CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

fn param<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

#[test]
fn the_catalog_lists_tables_views_and_columns_with_keys() {
    let server = FakeRqlite::start();
    let mut db = server.backend();
    let relations = db.children(&[]).unwrap();
    assert_eq!(
        names(&relations),
        [
            "adults", "five", "numbers", "people", "slow", "teams", "vault", "we\"ird"
        ]
    );
    assert_eq!(relations[0].kind, NodeKind::View);
    assert_eq!(relations[1].kind, NodeKind::Table);
    let columns = db.children(&["people".into()]).unwrap();
    let typed: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        typed,
        [
            ("id", "integer pk"),
            ("name", "text not null"),
            ("score", "real"),
            ("photo", "blob"),
            ("team_id", "integer fk -> teams.id")
        ]
    );
    let mut pinned = Rqlite::new("c".into(), server.credentials("none"), &["people".into()]);
    assert_eq!(names(&pinned.children(&[]).unwrap()), ["people"]);
    assert_eq!(
        db.preview_sql(&["we\"ird".into()]).unwrap(),
        "SELECT * FROM \"we\"\"ird\""
    );
}

#[test]
fn queries_go_to_the_query_endpoint_with_a_limit_and_stop_one_past_the_cap() {
    let server = FakeRqlite::start();
    let mut db = server.backend();
    let rs = exec::run_within(&mut db, "SELECT n FROM numbers", &limits(5)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    let sent = server.last_params();
    assert_eq!(param(&sent, "q"), Some("SELECT n FROM numbers\nLIMIT 6"));
    assert_eq!(param(&sent, "level"), Some("none"));
    assert!(param(&sent, "associative").is_none() && param(&sent, "timings").is_none());
    let own = exec::run_within(&mut db, "SELECT n FROM numbers LIMIT 3", &limits(5)).unwrap();
    assert_eq!((own.rows.len(), own.truncated), (3, false));
    let five = exec::run_within(&mut db, "SELECT n FROM five", &limits(5)).unwrap();
    assert_eq!((five.rows.len(), five.truncated), (5, false));
    let typed = exec::run_within(
        &mut db,
        "SELECT id, name, score, photo, NULL FROM people WHERE id = 1",
        &limits(5),
    )
    .unwrap();
    assert_eq!(typed.columns, ["id", "name", "score", "photo", "NULL"]);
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
    // The configured consistency level is sent.
    let mut strong = Rqlite::new("c".into(), server.credentials("strong"), &[]);
    exec::run_within(&mut strong, "SELECT 1", &limits(5)).unwrap();
    assert_eq!(param(&server.last_params(), "level"), Some("strong"));
}

#[test]
fn errors_carry_a_fixed_prefix() {
    let server = FakeRqlite::start();
    let mut db = server.backend();
    let error = exec::run_within(&mut db, "SELECT * FROM nosuch", &limits(5)).unwrap_err();
    assert!(error.starts_with("[rqlite no_such_table] "), "{error}");
    let error = exec::run_within(&mut db, "SELECT oops FROM", &limits(5)).unwrap_err();
    assert!(error.starts_with("[rqlite syntax_error] "), "{error}");
    assert!(
        error.contains(SERVER_SECRET),
        "the raw message is kept outside privacy mode"
    );
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some("Basic d3Jvbmc6d3Jvbmc=".into()),
        level: "none".into(),
        trust_server_certificate: false,
    };
    let mut stranger = Rqlite::new("x".into(), creds, &[]);
    let error = exec::run_within(&mut stranger, "SELECT 1", &limits(5)).unwrap_err();
    assert_eq!(error, "[rqlite http_401]");
}

#[test]
fn refused_statements_never_reach_the_server() {
    let server = FakeRqlite::start();
    let mut db = server.backend();
    for text in [
        "DELETE FROM people",
        "INSERT INTO people VALUES (1)",
        "PRAGMA writable_schema = 1",
        "ATTACH 'x.db' AS x",
        "SELECT 1; DELETE FROM people",
        "VACUUM INTO '/tmp/copy.db'",
    ] {
        let error = exec::run_within(&mut db, text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        let error = db.query(text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_one_of_the_allowed_ones() {
    let server = FakeRqlite::start();
    let mut db = server.backend();
    db.children(&[]).unwrap();
    db.children(&["people".into()]).unwrap();
    exec::run_within(&mut db, "SELECT n FROM five", &limits(4)).unwrap();
    for request in server.requests() {
        assert_eq!(request.method, "GET");
        let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
        assert_eq!(path, "/db/query");
        assert!(request.header("authorization").is_some_and(|a| a.starts_with("Basic ")));
        for header in ["x-http-method-override", "x-method-override", "x-http-method"] {
            assert!(request.header(header).is_none());
        }
    }
}

#[test]
fn the_canary_in_a_row_is_only_in_its_cell() {
    let server = FakeRqlite::start();
    let mut db = server.backend();
    let rs = exec::run_within(&mut db, "SELECT * FROM vault", &limits(10)).unwrap();
    assert!(rs.columns.iter().all(|c| !c.contains(CELL_SECRET)));
    assert!(rs.rows.iter().flatten().any(|v| *v == Value::Text(CELL_SECRET.into())));
}

#[test]
fn connections_parse_and_refuse_secrets_writes_bad_levels_and_remote_plain_http() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[r]\ntype = rqlite\nhost = rqlite.example.com\nlevel = Strong\n").unwrap();
    let config::Kind::Rqlite(cfg) = &ok[0].kind else {
        panic!("not an rqlite connection")
    };
    assert_eq!(cfg.level, "strong");
    let creds = Credentials::from_config(cfg).unwrap();
    assert_eq!(creds.base_url, "https://rqlite.example.com:4001");
    let default = parse("[r]\ntype = rqlite\nhost = localhost\n").unwrap();
    let config::Kind::Rqlite(cfg) = &default[0].kind else {
        panic!("not an rqlite connection")
    };
    assert_eq!(cfg.level, "none");
    assert_eq!(Credentials::from_config(cfg).unwrap().base_url, "http://localhost:4001");
    for (text, expected) in [
        ("[x]\ntype = rqlite\nhost = h\npassword = p\n", "RQLITE_PASSWORD"),
        ("[x]\ntype = rqlite\nhost = h\nwrite = on\n", "only reads from rqlite"),
        ("[x]\ntype = rqlite\nhost = h\nlevel = eventual\n", "invalid `level`"),
        ("[x]\ntype = rqlite\n", "needs `host"),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let remote = parse("[x]\ntype = rqlite\nhost = http://rqlite.example.com:4001\n").unwrap();
    let config::Kind::Rqlite(cfg) = &remote[0].kind else {
        panic!("not an rqlite connection")
    };
    let error = Credentials::from_config(cfg).err().unwrap();
    assert!(error.contains("plain HTTP"), "{error}");
}
