//! Delta Sharing against a loopback sharing server and file store, the
//! files read by the real DuckDB CLI through `httpfs`. (DB-048)

#[path = "common/duckdb.rs"]
mod cli;
#[path = "common/deltasharing_mock.rs"]
mod deltasharing_mock;
#[path = "common/http_mock.rs"]
mod http_mock;

use std::collections::HashMap;
use std::fs;
use std::time::Duration;

use deltasharing_mock::{FakeSharing, SERVER_SECRET, SIGNATURE, TOKEN};
use gridpnt::backend::deltasharing::{Credentials, DeltaSharing};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;

fn literal(path: &std::path::Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', "''"))
}

/// The sharing server and its files, when DuckDB and `httpfs` are installed.
/// The workspace is kept (as an opaque value) so its files outlive the test.
fn start(test: &str) -> Option<(Box<dyn std::any::Any>, std::path::PathBuf, FakeSharing)> {
    let dir = cli::workspace(&format!("deltasharing-{test}"))?;
    if !cli::extension("httpfs") {
        return None;
    }
    let mut files = HashMap::new();
    for (name, rows) in [
        ("people", "(VALUES (1::BIGINT, 'Ada'), (2::BIGINT, 'Lin')) t(id, name)"),
        ("events1", "(VALUES (1::BIGINT), (2::BIGINT)) t(id)"),
        ("events2", "(VALUES (3::BIGINT)) t(id)"),
    ] {
        let file = dir.0.join(format!("{name}.parquet"));
        cli::setup(
            &dir.0.join("scratch.duckdb"),
            &format!("COPY (SELECT * FROM {rows}) TO {} (FORMAT parquet)", literal(&file)),
        );
        files.insert(name.to_string(), fs::read(&file).unwrap());
    }
    let server = FakeSharing::start(files);
    let root = dir.0.clone();
    Some((Box::new(dir), root, server))
}

fn open(server: &FakeSharing, root: &std::path::Path) -> DeltaSharing {
    let profile = format!(
        r#"{{"shareCredentialsVersion": 1, "endpoint": "{}", "bearerToken": "{TOKEN}"}}"#,
        server.endpoint()
    );
    let path = root.join("sales.share");
    fs::write(&path, profile).unwrap();
    let cfg = config::DeltaSharing {
        tls: Default::default(),
        profile: Some(path),
        endpoint: None,
        share: "sales".into(),
        sslmode: None,
    };
    DeltaSharing::new("shared".into(), Credentials::from_config(&cfg).unwrap())
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(30),
    }
}

fn names(nodes: &[gridpnt::backend::CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

#[test]
fn the_catalog_lists_schemas_tables_and_columns() {
    let Some((_dir, root, server)) = start("catalog") else {
        return;
    };
    let mut share = open(&server, &root);
    let schemas = share.children(&[]).unwrap();
    assert_eq!(names(&schemas), ["default", "archive"], "both pages");
    assert!(schemas.iter().all(|n| n.kind == NodeKind::Schema));
    assert_eq!(
        names(&share.children(&["default".into()]).unwrap()),
        ["people", "events", "empty", "broken"]
    );
    let columns = share.children(&["default".into(), "events".into()]).unwrap();
    let details: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(details, [("id", "long"), ("day", "date")]);
    // `people` is in two schemas, so its views carry the schema's name.
    assert_eq!(
        share.relation_sql(&["archive".into(), "people".into()]).unwrap(),
        "\"archive_people\""
    );
    assert_eq!(
        share.relation_sql(&["default".into(), "events".into()]).unwrap(),
        "\"events\""
    );
}

#[test]
fn queries_read_only_the_tables_they_name_through_duckdb() {
    let Some((_dir, root, server)) = start("queries") else {
        return;
    };
    let mut share = open(&server, &root);
    let rs = exec::run_within(
        &mut share,
        "SELECT id, name FROM default_people ORDER BY id",
        &limits(10),
    )
    .unwrap();
    assert_eq!(
        rs.rows,
        [
            [Value::Integer(1), Value::Text("Ada".into())],
            [Value::Integer(2), Value::Text("Lin".into())]
        ]
    );
    let asked: Vec<String> = server
        .requests()
        .iter()
        .filter(|r| r.method == "POST")
        .map(|r| r.path.clone())
        .collect();
    assert_eq!(
        asked,
        ["/delta-sharing/shares/sales/schemas/default/tables/people/query"]
    );
    let body = server
        .requests()
        .into_iter()
        .rfind(|r| r.method == "POST")
        .unwrap()
        .json();
    assert_eq!(body["limitHint"], 11);
    // Partition values become columns.
    let rs = exec::run_within(
        &mut share,
        "SELECT day, count(*) FROM events GROUP BY day ORDER BY day",
        &limits(10),
    )
    .unwrap();
    assert_eq!(rs.rows.len(), 2);
    assert_eq!(rs.rows[0][1], Value::Integer(2));
    // A table without files is empty with its columns.
    let rs = exec::run_within(&mut share, "SELECT * FROM empty", &limits(10)).unwrap();
    assert_eq!((rs.columns.len(), rs.rows.len()), (2, 0));
    // The cap holds.
    let rs = exec::run_within(&mut share, "SELECT * FROM events", &limits(2)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (2, true));
}

#[test]
fn presigned_urls_never_show_and_nothing_else_is_read() {
    let Some((_dir, root, server)) = start("presigned") else {
        return;
    };
    let mut share = open(&server, &root);
    let error = exec::run_within(&mut share, "SELECT * FROM broken", &limits(10)).unwrap_err();
    assert!(!error.contains(SIGNATURE), "{error}");
    for sql in ["DELETE FROM events", "COPY events TO 'x.csv'"] {
        let error = exec::run_within(&mut share, sql, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{sql}: {error}");
    }
    let error = exec::run_within(&mut share, "SELECT * FROM read_text('/etc/hostname')", &limits(10)).unwrap_err();
    assert!(error.contains("Permission") || error.contains("disabled"), "{error}");
}

#[test]
fn errors_carry_the_servers_error_code() {
    let Some((_dir, _root, server)) = start("errors") else {
        return;
    };
    let creds = Credentials {
        tls: Default::default(),
        endpoint: server.endpoint(),
        authorization: "Bearer wrong".into(),
        share: "sales".into(),
    };
    let mut share = DeltaSharing::new("x".into(), creds);
    let error = share.children(&[]).unwrap_err();
    assert!(error.starts_with("[DeltaSharing UNAUTHENTICATED] "), "{error}");
    assert!(
        error.contains(SERVER_SECRET),
        "the message is kept outside privacy mode"
    );
}

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[s]\ntype = deltasharing\nprofile = /tmp/sales.share\nshare = sales\n").unwrap();
    let config::Kind::DeltaSharing(cfg) = &ok[0].kind else {
        panic!("not a Delta Sharing connection")
    };
    assert_eq!(cfg.share, "sales");
    for (text, expected) in [
        (
            "[x]\ntype = deltasharing\nprofile = /a.share\nshare = s\nbearer_token = t\n",
            "DELTA_SHARING_TOKEN",
        ),
        ("[x]\ntype = deltasharing\nshare = s\n", "profile"),
        (
            "[x]\ntype = deltasharing\nprofile = /a.share\nendpoint = https://x\nshare = s\n",
            "either",
        ),
        ("[x]\ntype = deltasharing\nprofile = /a.share\n", "share"),
        (
            "[x]\ntype = deltasharing\nprofile = /a.share\nshare = s\nwrite = on\n",
            "only reads",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
}
