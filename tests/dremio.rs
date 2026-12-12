//! Dremio against a loopback REST API. (DB-028)

#[path = "common/dremio_mock.rs"]
mod dremio_mock;
#[path = "common/http_mock.rs"]
mod http_mock;

use std::thread;
use std::time::Duration;

use dremio_mock::{FakeDremio, PASSWORD, PAT, PROJECT, USER};
use gridpnt::backend::dremio::{Credentials, Dremio};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;

fn credentials(server: &FakeDremio) -> Credentials {
    Credentials {
        tls: Default::default(),
        base_url: server.url(),
        project_id: None,
        token: Some(PAT.into()),
        login: None,
        trust_server_certificate: false,
    }
}

fn open(server: &FakeDremio) -> Dremio {
    Dremio::new("lake".into(), credentials(server), &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

#[test]
fn the_catalog_nests_sources_spaces_folders_and_datasets() {
    let server = FakeDremio::start();
    let mut dremio = open(&server);
    let roots = dremio.children(&[]).unwrap();
    let names: Vec<(&str, &str)> = roots.iter().map(|n| (n.name.as_str(), n.detail.as_str())).collect();
    assert_eq!(names, [("@analyst", "home"), ("Samples", "source"), ("lake", "space")]);
    assert!(roots.iter().all(|n| n.kind == NodeKind::Catalog));
    let lake = dremio.children(&path(&["lake"])).unwrap();
    let kinds: Vec<(&str, NodeKind)> = lake.iter().map(|n| (n.name.as_str(), n.kind)).collect();
    assert_eq!(
        kinds,
        [
            ("people", NodeKind::Table),
            ("adults", NodeKind::View),
            ("we\"ird", NodeKind::Table),
            ("vault", NodeKind::Table),
            ("raw", NodeKind::Schema),
        ],
        "a file that is not a dataset yet is left out"
    );
    let columns = dremio.children(&path(&["lake", "people"])).unwrap();
    let details: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        details,
        [("id", "bigint"), ("name", "varchar"), ("amount", "decimal(10,2)")]
    );
    // Listings decide what is a relation.
    assert!(dremio.relation_sql(&path(&["lake", "raw"])).is_none());
    assert_eq!(
        dremio.relation_sql(&path(&["lake", "people"])).unwrap(),
        "\"lake\".\"people\""
    );
    assert!(dremio.relation_sql(&path(&["lake"])).is_none());
}

#[test]
fn an_unseen_path_is_looked_up_before_a_preview() {
    let server = FakeDremio::start();
    let mut dremio = open(&server);
    let folder = path(&["lake", "raw"]);
    dremio.prepare_relation(&folder).unwrap();
    assert!(dremio.relation_sql(&folder).is_none());
    assert_eq!(
        exec::preview(&mut dremio, &folder).unwrap_err(),
        "nothing to preview here"
    );
    let people = path(&["lake", "people"]);
    dremio.prepare_relation(&people).unwrap();
    assert!(dremio.relation_sql(&people).is_some());
}

#[test]
fn results_are_read_in_pages_of_500_and_only_one_row_past_the_cap() {
    let server = FakeDremio::start();
    let mut dremio = open(&server);
    let rs = exec::run_within(&mut dremio, "SELECT many_rows", &limits(1000)).unwrap();
    assert_eq!(rs.rows.len(), 1000);
    assert!(rs.truncated);
    assert_eq!(rs.rows[999][0], Value::Integer(1000));
    let pages: Vec<String> = server
        .requests()
        .iter()
        .filter(|r| r.path.contains("/results?"))
        .map(|r| r.path.split_once('?').unwrap().1.to_string())
        .collect();
    assert_eq!(
        pages,
        ["offset=0&limit=500", "offset=500&limit=500", "offset=1000&limit=1"]
    );
    let empty = exec::run(&mut dremio, "SELECT nothing_at_all").unwrap();
    assert_eq!(empty.columns, ["n"]);
    assert!(empty.rows.is_empty() && !empty.truncated);
    let typed = exec::run(&mut dremio, "SELECT typed_sample").unwrap();
    assert_eq!(typed.rows[0][3], Value::Blob(2));
    assert_eq!(typed.column_types[0], "BIGINT");
}

#[test]
fn a_failed_job_is_an_error_with_a_fixed_prefix() {
    let server = FakeDremio::start();
    let mut dremio = open(&server);
    let error = exec::run(&mut dremio, "SELECT * FROM nosuch").unwrap_err();
    assert!(
        error.starts_with("[Dremio NOT_FOUND] Table 'nosuch' not found"),
        "{error}"
    );
}

#[test]
fn a_login_is_reused_and_renewed_once_when_it_expires() {
    let server = FakeDremio::start();
    let creds = Credentials {
        token: None,
        login: Some((USER.into(), PASSWORD.into())),
        ..credentials(&server)
    };
    let mut dremio = Dremio::new("lake".into(), creds, &[]);
    exec::run(&mut dremio, "SELECT 1").unwrap();
    exec::run(&mut dremio, "SELECT 1").unwrap();
    assert_eq!(server.logins(), 1);
    server.expire_sessions();
    exec::run(&mut dremio, "SELECT 1").unwrap();
    assert_eq!(server.logins(), 2);
    let session = server
        .requests()
        .last()
        .unwrap()
        .header("authorization")
        .unwrap()
        .to_string();
    assert_eq!(session, "_dremiotok2");
    let wrong = Credentials {
        token: None,
        login: Some((USER.into(), "nope".into())),
        ..credentials(&server)
    };
    let error = exec::run(&mut Dremio::new("x".into(), wrong, &[]), "SELECT 1").unwrap_err();
    assert!(error.starts_with("[Dremio http_401]"), "{error}");
}

#[test]
fn dremio_cloud_projects_use_their_own_paths() {
    let server = FakeDremio::start();
    let creds = Credentials {
        project_id: Some(PROJECT.into()),
        ..credentials(&server)
    };
    let mut dremio = Dremio::new("cloud".into(), creds, &[]);
    assert!(exec::run(&mut dremio, "SELECT 1").is_ok());
    assert!(
        server
            .requests()
            .iter()
            .all(|r| r.path.starts_with("/v0/projects/proj-1/"))
    );
}

#[test]
fn cancel_cancels_the_job() {
    let server = FakeDremio::start();
    let mut dremio = open(&server);
    let cancel = dremio.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(exec::run(&mut dremio, "SELECT slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    let stopped = (0..200).any(|_| {
        thread::sleep(Duration::from_millis(10));
        !server.cancelled().is_empty()
    });
    assert!(stopped, "the job was not cancelled");
    assert!(exec::run(&mut dremio, "SELECT 1").is_ok());
}

#[test]
fn pins_limit_the_top_level() {
    let server = FakeDremio::start();
    let mut dremio = Dremio::new("lake".into(), credentials(&server), &["lake".into()]);
    let roots = dremio.children(&[]).unwrap();
    assert_eq!(roots.len(), 1);
    assert!(dremio.children(&path(&["Samples"])).unwrap().is_empty());
}

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[lake]\ntype = dremio\nhost = https://api.dremio.cloud\nproject_id = 0f1e-2d3c\n").unwrap();
    let config::Kind::Dremio(d) = &ok[0].kind else {
        panic!("not a Dremio connection")
    };
    assert_eq!(d.project_id.as_deref(), Some("0f1e-2d3c"));
    assert!(
        parse("[x]\ntype = dremio\nhost = h\npat = p\n")
            .unwrap_err()
            .contains("DREMIO_TOKEN")
    );
    assert!(
        parse("[x]\ntype = dremio\nhost = h\nproject_id = ../admin\n")
            .unwrap_err()
            .contains("project_id")
    );
    assert!(
        parse("[x]\ntype = dremio\nhost = h\nwrite = on\n")
            .unwrap_err()
            .contains("only reads")
    );
}
