//! InfluxDB (InfluxQL and InfluxDB 3 SQL) against a loopback server. (DB-031)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/influxdb_mock.rs"]
mod influxdb_mock;

use std::time::Duration;

use gridpnt::backend::influxdb::{Credentials, InfluxDb};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use influxdb_mock::{AUTH, FakeInflux};

fn open(server: &FakeInflux, sql: bool) -> InfluxDb {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(AUTH.into()),
        trust_server_certificate: false,
    };
    InfluxDb::new("metrics".into(), creds, sql, Some("telegraf".into()), &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn the_influxql_catalog_is_databases_measurements_tags_and_fields() {
    let server = FakeInflux::start();
    let mut influx = open(&server, false);
    let databases = influx.children(&[]).unwrap();
    assert!(databases.iter().all(|d| d.kind == NodeKind::Schema));
    let measurements = influx.children(&["telegraf".into()]).unwrap();
    assert_eq!(measurements.len(), 4);
    let columns = influx.children(&["telegraf".into(), "people".into()]).unwrap();
    let details: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        details,
        [
            ("time", "timestamp"),
            ("host", "tag"),
            ("id", "integer field"),
            ("name", "string field")
        ]
    );
}

#[test]
fn influxql_replies_are_read_in_chunks_up_to_the_cap() {
    let server = FakeInflux::start();
    let mut influx = open(&server, false);
    let rs = exec::run_within(&mut influx, "SELECT many_rows", &limits(5)).unwrap();
    assert_eq!(rs.rows.len(), 5);
    assert!(rs.truncated);
    let params = server.last_params("/query");
    assert_eq!(params["chunked"], "true");
    assert_eq!(params["chunk_size"], "6");
    assert_eq!(params["db"], "telegraf");
    let grouped = exec::run(&mut influx, "SELECT mean(usage) FROM cpu GROUP BY host").unwrap();
    assert_eq!(grouped.columns, ["host", "time", "mean"]);
    assert_eq!(grouped.rows[1][0], Value::Text("b".into()));
}

#[test]
fn influxql_errors_carry_a_kind_and_writes_never_reach_the_server() {
    let server = FakeInflux::start();
    let mut influx = open(&server, false);
    let error = exec::run(&mut influx, "SELECT FROM").unwrap_err();
    assert!(error.starts_with("[InfluxDB PARSE] error parsing query"), "{error}");
    let error = exec::run(&mut influx, "SELECT * FROM nosuch").unwrap_err();
    assert!(error.starts_with("[InfluxDB DATABASE_NOT_FOUND]"), "{error}");
    let before = server.requests().len();
    for bad in [
        "SELECT * INTO copy FROM cpu",
        "DROP DATABASE telegraf",
        "SELECT 1; DROP DATABASE x",
    ] {
        let error = influx.query(bad, &limits(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{bad}: {error}");
    }
    assert_eq!(server.requests().len(), before);
}

#[test]
fn sql_reads_json_lines_and_the_information_schema() {
    let server = FakeInflux::start();
    let mut influx = open(&server, true);
    let tables = influx.children(&[]).unwrap();
    let names: Vec<&str> = tables.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["cpu", "people"]);
    let columns = influx.children(&["people".into()]).unwrap();
    assert_eq!(columns[2].detail, "timestamp(nanosecond, none) not null");
    let rs = exec::run(&mut influx, "SELECT * FROM people").unwrap();
    assert_eq!(rs.columns, ["host", "id", "time"]);
    assert_eq!(rs.rows[1][0], Value::Null);
    assert_eq!(server.last_params("/api/v3/query_sql")["format"], "jsonl");
    let error = exec::run(&mut influx, "SELECT * FROM nosuch").unwrap_err();
    assert!(
        error.starts_with("[InfluxDB NOT_FOUND] Error during planning"),
        "{error}"
    );
    assert_eq!(influx.relation_sql(&["we\"ird".into()]).unwrap(), "\"we\"\"ird\"");
}

#[test]
fn a_wrong_token_is_an_authentication_error() {
    let server = FakeInflux::start();
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some("Token wrong".into()),
        trust_server_certificate: false,
    };
    let mut influx = InfluxDb::new("m".into(), creds, false, None, &[]);
    let error = exec::run(&mut influx, "SHOW DATABASES").unwrap_err();
    assert!(error.starts_with("[InfluxDB AUTH]"), "{error}");
}

#[test]
fn connections_pick_a_language_per_version() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let v3 = parse("[m]\ntype = influxdb\nversion = 3\nhost = h\ndatabase = d\n").unwrap();
    let config::Kind::InfluxDb(i) = &v3[0].kind else {
        panic!("not InfluxDB")
    };
    assert!(i.sql);
    let v3_influxql =
        parse("[m]\ntype = influxdb\nversion = 3\nhost = h\ndatabase = d\nlanguage = influxql\n").unwrap();
    let config::Kind::InfluxDb(i) = &v3_influxql[0].kind else {
        panic!("not InfluxDB")
    };
    assert!(!i.sql);
    let v1 = parse("[m]\ntype = influxdb\nhost = h\n").unwrap();
    let config::Kind::InfluxDb(i) = &v1[0].kind else {
        panic!("not InfluxDB")
    };
    assert_eq!(i.version, config::InfluxVersion::V1);
    assert!(
        parse("[m]\ntype = influxdb\nhost = h\nlanguage = sql\n")
            .unwrap_err()
            .contains("only InfluxDB 3")
    );
    assert!(
        parse("[m]\ntype = influxdb\nversion = 3\nhost = h\n")
            .unwrap_err()
            .contains("database")
    );
    assert!(parse("[m]\ntype = influxdb\nversion = 4\nhost = h\n").is_err());
    assert!(
        parse("[m]\ntype = influxdb\nhost = h\ntoken = t\n")
            .unwrap_err()
            .contains("INFLUX_TOKEN")
    );
    assert!(
        parse("[m]\ntype = influxdb\nhost = h\nwrite = on\n")
            .unwrap_err()
            .contains("only reads")
    );
}
