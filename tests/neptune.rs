//! Amazon Neptune against a loopback openCypher endpoint. (DB-035)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/neptune_mock.rs"]
mod neptune_mock;

use std::thread;
use std::time::{Duration, Instant};

use gridpnt::backend::cloud_auth::AwsCredentials;
use gridpnt::backend::neptune::{Credentials, Neptune};
use gridpnt::backend::sparql::Credentials as SparqlCredentials;
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use neptune_mock::FakeNeptune;

fn aws() -> Option<(AwsCredentials, String)> {
    let creds = AwsCredentials {
        access_key_id: "AKIDEXAMPLE".into(),
        secret_access_key: "not-a-real-secret".into(),
        session_token: Some("session".into()),
    };
    Some((creds, "us-east-1".into()))
}

fn open_with(server: &FakeNeptune, aws: Option<(AwsCredentials, String)>, pins: &[&str]) -> Neptune {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        aws,
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    Neptune::new("graph".into(), creds, &pins)
}

fn limits(row_cap: usize, timeout: Duration) -> Limits {
    Limits { row_cap, timeout }
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

#[test]
fn labels_come_from_the_summary_or_a_sample_and_properties_from_nodes() {
    let names = |nodes: Vec<gridpnt::backend::CatalogNode>| nodes.into_iter().map(|n| n.name).collect::<Vec<_>>();
    // Without statistics, a bounded sample finds the labels.
    let server = FakeNeptune::start();
    let mut graph = open_with(&server, None, &[]);
    assert_eq!(
        names(graph.children(&[]).unwrap()),
        ["Node labels", "Relationship types"]
    );
    let labels = graph.children(&path(&["Node labels"])).unwrap();
    assert!(labels.iter().all(|l| l.kind == NodeKind::Table));
    assert_eq!(names(labels), ["Person", "people", "vault"]);
    assert!(
        server
            .queries()
            .last()
            .unwrap()
            .contains("LIMIT 10000 UNWIND labels(n)")
    );
    let types = graph.children(&path(&["Relationship types"])).unwrap();
    assert_eq!((types[0].name.as_str(), types[0].kind), ("KNOWS", NodeKind::View));
    let properties = graph.children(&path(&["Node labels", "people"])).unwrap();
    let details: Vec<(&str, &str)> = properties
        .iter()
        .map(|p| (p.name.as_str(), p.detail.as_str()))
        .collect();
    assert_eq!(details, [("age", "integer"), ("name", "string"), ("tags", "array")]);
    let edges = graph.children(&path(&["Relationship types", "KNOWS"])).unwrap();
    assert_eq!(edges[0].name, "since");
    // With statistics, the graph summary answers without a query.
    let server = FakeNeptune::with_statistics();
    let mut graph = open_with(&server, None, &["people"]);
    assert_eq!(names(graph.children(&path(&["Node labels"])).unwrap()), ["people"]);
    assert!(server.queries().is_empty());
}

#[test]
fn queries_are_signed_carry_a_timeout_hint_and_keep_their_column_order() {
    let server = FakeNeptune::start();
    let mut graph = open_with(&server, aws(), &[]);
    let typed = "MATCH (t:typed) RETURN t.flag AS flag, t.name AS name, t.nested AS nested, t.nothing AS nothing, t.score AS score";
    let rs = exec::run_within(&mut graph, typed, &limits(100, Duration::from_secs(10))).unwrap();
    assert_eq!(rs.columns, ["flag", "name", "nested", "nothing", "score"]);
    assert_eq!(rs.rows[0][4], Value::Real(9.5));
    let request = server.requests().pop().unwrap();
    assert_eq!(
        request.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    let authorization = request.header("authorization").unwrap();
    assert!(
        authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/"),
        "{authorization}"
    );
    assert!(
        authorization.contains("/us-east-1/neptune-db/aws4_request"),
        "{authorization}"
    );
    assert!(
        authorization.contains("SignedHeaders=content-type;host"),
        "{authorization}"
    );
    assert_eq!(request.header("x-amz-security-token"), Some("session"));
    let sent = server.queries().pop().unwrap();
    let millis: u64 = sent
        .strip_prefix("USING QUERY:TIMEOUTMILLISECONDS ")
        .and_then(|rest| rest.split_once(' '))
        .map(|(ms, _)| ms.parse().unwrap())
        .unwrap();
    assert!((9000..=10_000).contains(&millis), "{sent}");
    // Without IAM, nothing is signed.
    let mut plain = open_with(&server, None, &[]);
    exec::run(&mut plain, "RETURN 1 AS one").unwrap();
    assert!(server.requests().pop().unwrap().header("authorization").is_none());
}

#[test]
fn results_are_read_only_to_one_row_past_the_cap() {
    let server = FakeNeptune::start();
    let mut graph = open_with(&server, None, &[]);
    let rs = exec::run_within(
        &mut graph,
        "MATCH (n:numbers) RETURN n.n AS n",
        &limits(5, Duration::from_secs(10)),
    )
    .unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
}

#[test]
fn errors_carry_neptunes_code() {
    let server = FakeNeptune::start();
    let mut graph = open_with(&server, None, &[]);
    let error = exec::run(&mut graph, "MATCH (n:broken) RETURN n").unwrap_err();
    assert!(
        error.starts_with("[Neptune MalformedQueryException] Unexpected token"),
        "{error}"
    );
}

#[test]
fn cancel_finds_the_one_query_with_this_text_and_cancels_it() {
    let server = FakeNeptune::start();
    let mut graph = open_with(&server, None, &[]);
    let cancel = graph.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(
        exec::run(&mut graph, "MATCH (s:slow) RETURN s").unwrap_err(),
        "cancelled"
    );
    killer.join().unwrap();
    assert!(http_mock::wait_until(|| server.cancelled() == 1), "no cancelQuery");
    assert!(exec::run(&mut graph, "RETURN 1 AS one").is_ok());
}

#[test]
fn a_timeout_stops_the_query_on_the_server_too() {
    let server = FakeNeptune::start();
    let mut graph = open_with(&server, None, &[]);
    let started = Instant::now();
    let error = exec::run_within(
        &mut graph,
        "MATCH (s:slow) RETURN s",
        &limits(10, Duration::from_millis(400)),
    )
    .unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn writes_are_refused_before_anything_is_sent() {
    let server = FakeNeptune::start();
    let mut graph = open_with(&server, None, &[]);
    for text in [
        "CREATE (n:Person {name: 'x'})",
        "MATCH (n) DETACH DELETE n",
        "MATCH (n) SET n.x = 1",
    ] {
        let error = exec::run(&mut graph, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        assert!(
            graph
                .query(text, &limits(5, Duration::from_secs(5)))
                .unwrap_err()
                .starts_with("refused (read-only)")
        );
    }
    assert!(server.requests().is_empty());
}

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok =
        parse("[g]\ntype = neptune\nhost = db.cluster-ro-x.us-east-1.neptune.amazonaws.com\nauth = none\n").unwrap();
    let config::Kind::Neptune(n) = &ok[0].kind else {
        panic!("not a Neptune connection")
    };
    assert!(!n.iam);
    let creds = Credentials::from_config(n).unwrap();
    assert_eq!(
        creds.base_url,
        "https://db.cluster-ro-x.us-east-1.neptune.amazonaws.com:8182"
    );
    let refused = |text: &str, expected: &str| {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    };
    refused(
        "[g]\ntype = neptune\nhost = h\naws_secret_access_key = x\n",
        "AWS credentials",
    );
    refused("[g]\ntype = neptune\nhost = h\nauth = password\n", "iam or none");
    refused("[g]\ntype = neptune\nhost = h\nwrite = on\n", "only reads");
}

/// The credentials for a Neptune connection of either type, or why not.
/// The profile exists nowhere, so a host refused before any credential is
/// read fails differently from one refused after. (SAFE-009)
fn neptune_credentials(ty: &str, host: &str, extra: &str) -> Result<(), String> {
    let text =
        format!("[g]\ntype = {ty}\nhost = {host}\nregion = us-east-1\nprofile = gridpnt-test-no-such-profile\n{extra}");
    let parsed = config::connections(&config::parse_ini(&text)).unwrap();
    match &parsed[0].kind {
        config::Kind::Neptune(cfg) => Credentials::from_config(cfg).map(|_| ()),
        config::Kind::Sparql(cfg) => SparqlCredentials::from_config(cfg).map(|_| ()),
        other => panic!("not a Neptune connection: {other:?}"),
    }
}

#[test]
fn iam_signing_goes_only_to_neptunes_own_hosts_checked_before_credentials() {
    for ty in ["neptune", "neptune-sparql"] {
        for (host, extra) in [
            ("https://graph.example.com", ""),
            ("https://db.cluster-x.us-east-1.neptune.amazonaws.com.evil.example", ""),
            (
                "http://db.cluster-x.us-east-1.neptune.amazonaws.com",
                "sslmode = disable\n",
            ),
        ] {
            let error = neptune_credentials(ty, host, extra).unwrap_err();
            assert!(
                error.starts_with("refusing to sign requests for") && error.contains("auth = none"),
                "{ty} {host}: {error}"
            );
        }
        // Without IAM nothing is signed, so any host will do.
        neptune_credentials(ty, "https://graph.example.com", "auth = none\n").unwrap();
    }
}

#[test]
fn both_neptune_types_sign_by_default_and_say_how_to_stop_without_credentials() {
    for ty in ["neptune", "neptune-sparql"] {
        let error = neptune_credentials(ty, "db.cluster-ro-x.us-east-1.neptune.amazonaws.com", "").unwrap_err();
        assert!(
            error.starts_with("Neptune IAM authentication needs AWS credentials: ") && error.contains("`auth = none`"),
            "{ty}: {error}"
        );
    }
}

#[test]
fn both_neptune_types_refuse_the_same_stored_credentials() {
    for ty in ["neptune", "neptune-sparql"] {
        for key in [
            "aws_access_key_id",
            "access_key_id",
            "aws_secret_access_key",
            "secret_access_key",
            "aws_session_token",
            "session_token",
            "bearer",
            "password",
            "token",
        ] {
            let text = format!("[g]\ntype = {ty}\nhost = h\n{key} = x\n");
            let error = config::connections(&config::parse_ini(&text)).unwrap_err();
            assert!(error.contains("must not store AWS credentials"), "{ty} {key}: {error}");
        }
    }
}
