//! SPARQL 1.1 endpoints against a loopback endpoint. (DB-053)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/sparql_mock.rs"]
mod sparql_mock;

use std::time::Duration;

use gridpnt::backend::sparql::{Credentials, Sparql};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use sparql_mock::{FakeSparql, TOKEN};

fn open(server: &FakeSparql) -> Sparql {
    let creds = Credentials {
        tls: Default::default(),
        endpoint: server.endpoint(),
        authorization: Some(format!("Bearer {TOKEN}")),
        aws: None,
        trust_server_certificate: false,
    };
    Sparql::new("kg".into(), creds, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn selects_are_typed_and_get_a_limit_when_they_have_none() {
    let server = FakeSparql::start();
    let mut kg = open(&server);
    let rs = exec::run_within(
        &mut kg,
        "SELECT ?id ?name ?score ?photo ?nothing WHERE { ?p ?x ?id }",
        &limits(10),
    )
    .unwrap();
    assert_eq!(rs.columns, ["id", "name", "score", "photo", "nothing"]);
    assert_eq!(
        rs.rows[0],
        [
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Null,
            Value::Null
        ]
    );
    let rs = exec::run_within(&mut kg, "SELECT ?n WHERE { ?s ?x ?n } # numbered", &limits(3)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (3, true));
    assert!(
        server.last_query().ends_with("# numbered\nLIMIT 4"),
        "{}",
        server.last_query()
    );
    // A limit of the query's own is kept, and is no cut-off.
    let rs = exec::run_within(&mut kg, "SELECT ?n WHERE { ?s ?x ?n } LIMIT 2", &limits(3)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (2, false));
    // Only the query operation is ever sent, as a form.
    for request in server.requests() {
        let body = String::from_utf8_lossy(&request.body).to_string();
        assert!(body.starts_with("query=") && !body.contains("update="), "{body}");
        assert!(request.header("x-http-method-override").is_none());
    }
}

#[test]
fn ask_and_construct_have_their_own_shapes() {
    let server = FakeSparql::start();
    let mut kg = open(&server);
    let rs = exec::run_within(&mut kg, "ASK { ?s ?p ?o }", &limits(10)).unwrap();
    assert_eq!(
        (rs.columns.as_slice(), rs.rows.as_slice()),
        (
            ["ask".to_string()].as_slice(),
            [vec![Value::Text("true".into())]].as_slice()
        )
    );
    assert!(!server.last_query().contains("LIMIT"), "ASK takes no limit");
    let rs = exec::run_within(&mut kg, "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }", &limits(10)).unwrap();
    assert_eq!(rs.columns, ["subject", "predicate", "object"]);
    assert_eq!(rs.rows[1][2], Value::Integer(36));
    assert_eq!(rs.rows[2][0], Value::Text("_:b0".into()));
}

#[test]
fn the_catalog_lists_classes_and_their_predicates() {
    let server = FakeSparql::start();
    let mut kg = open(&server);
    let classes = kg.children(&[]).unwrap();
    let names: Vec<&str> = classes.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        ["people", "numbers", "vault"],
        "a name that cannot be an IRI is left out"
    );
    assert!(classes.iter().all(|c| c.kind == NodeKind::Table));
    let predicates = kg.children(&["people".into()]).unwrap();
    assert_eq!(predicates.len(), 3);
    assert!(
        predicates
            .iter()
            .all(|p| p.kind == NodeKind::Column && p.detail == "predicate")
    );
    assert!(kg.children(&["not an iri".into()]).is_err());
    assert_eq!(
        kg.preview_sql(&["http://ex.org/Person".into()]).unwrap(),
        "SELECT ?s ?p ?o WHERE { ?s a <http://ex.org/Person> ; ?p ?o }"
    );
    assert_eq!(
        kg.select_skeleton("<http://ex.org/Person>", &["<http://ex.org/name>".into()]),
        "SELECT ?s ?v1 WHERE {\n  ?s a <http://ex.org/Person> .\n  OPTIONAL { ?s <http://ex.org/name> ?v1 }\n}"
    );
}

#[test]
fn updates_never_reach_the_endpoint_and_errors_carry_a_prefix() {
    let server = FakeSparql::start();
    let mut kg = open(&server);
    for text in [
        "INSERT DATA { <http://a> <http://b> <http://c> }",
        "DROP ALL",
        "SELECT * WHERE { SERVICE <http://evil.example/sparql> { ?s ?p ?o } }",
    ] {
        let error = exec::run_within(&mut kg, text, &limits(5)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        assert!(kg.query(text, &limits(5)).is_err());
    }
    assert!(server.requests().is_empty());
    let error = exec::run_within(&mut kg, "SELECT ?bad WHERE { ?s ?p ?bad }", &limits(5)).unwrap_err();
    assert!(error.starts_with("[SPARQL http_400] Parse error"), "{error}");
}

#[test]
fn presets_build_each_stores_endpoint() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let endpoint = |text: &str| {
        let parsed = parse(text).unwrap();
        let config::Kind::Sparql(cfg) = &parsed[0].kind else {
            panic!("not a SPARQL connection")
        };
        Credentials::from_config(cfg).unwrap().endpoint
    };
    assert_eq!(
        endpoint("[k]\ntype = fuseki\nhost = localhost\ndataset = ds\n"),
        "http://localhost:3030/ds/sparql"
    );
    assert_eq!(
        endpoint("[k]\ntype = graphdb\nhost = localhost\nrepository = kg\n"),
        "http://localhost:7200/repositories/kg"
    );
    assert_eq!(
        endpoint("[k]\ntype = stardog\nhost = https://kg.example.com\ndatabase = films\n"),
        "https://kg.example.com/films/query"
    );
    assert_eq!(
        endpoint("[k]\ntype = oxigraph\nhost = 127.0.0.1\n"),
        "http://127.0.0.1:7878/query"
    );
    // AllegroGraph names its repository in the path (DB-053).
    assert_eq!(
        endpoint("[k]\ntype = allegrograph\nhost = localhost\nrepository = kg\n"),
        "http://localhost:10035/repositories/kg"
    );
    // QLever answers on its own port at the root path, which the URL
    // carries as no path at all (DB-053).
    assert_eq!(
        endpoint("[k]\ntype = qlever\nhost = localhost\n"),
        "http://localhost:7001"
    );
    assert_eq!(
        endpoint("[k]\ntype = sparql\nendpoint = https://query.example.org/sparql\n"),
        "https://query.example.org/sparql"
    );
    for (text, expected) in [
        ("[x]\ntype = fuseki\nhost = localhost\n", "dataset"),
        (
            "[x]\ntype = fuseki\nhost = localhost\ndataset = ../admin\n",
            "invalid `dataset`",
        ),
        ("[x]\ntype = sparql\n", "endpoint"),
        (
            "[x]\ntype = sparql\nendpoint = https://q.example.org/sparql\ntoken = t\n",
            "SPARQL_TOKEN",
        ),
        (
            "[x]\ntype = sparql\nendpoint = https://q.example.org/sparql\nwrite = on\n",
            "never updates",
        ),
        // Every value the parser takes, and no other.
        (
            "[x]\ntype = sparql\nendpoint = https://q.example.org/sparql\nauth = kerberos\n",
            "unknown `auth = kerberos` (use iam, aws, basic, token or none)",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    for value in ["iam", "aws", "basic", "token", "none", "IAM"] {
        parse(&format!(
            "[k]\ntype = sparql\nendpoint = https://q.example.org/sparql\nauth = {value}\n"
        ))
        .unwrap();
    }
    // IAM signing goes only to Neptune's own hosts.
    let parsed = parse("[k]\ntype = sparql\nendpoint = https://kg.example.com/sparql\nauth = iam\n").unwrap();
    let config::Kind::Sparql(cfg) = &parsed[0].kind else {
        panic!("not a SPARQL connection")
    };
    assert!(
        Credentials::from_config(cfg)
            .err()
            .unwrap()
            .contains("refusing to sign")
    );
}

/// `neptune-sparql` signs with IAM unless `auth = none` says otherwise, as
/// `type = neptune` does; other stores sign only when asked.
#[test]
fn neptune_sparql_signs_with_iam_unless_told_not_to() {
    let parse = |text: &str| {
        let parsed = config::connections(&config::parse_ini(text)).unwrap();
        let config::Kind::Sparql(cfg) = &parsed[0].kind else {
            panic!("not a SPARQL connection")
        };
        cfg.clone()
    };
    let host = "db.cluster-ro-x.us-east-1.neptune.amazonaws.com";
    assert!(parse(&format!("[k]\ntype = neptune-sparql\nhost = {host}\n")).iam);
    assert!(parse(&format!("[k]\ntype = neptune-sparql\nhost = {host}\nauth = iam\n")).iam);
    let unsigned = parse(&format!("[k]\ntype = neptune-sparql\nhost = {host}\nauth = none\n"));
    assert!(!unsigned.iam);
    let creds = Credentials::from_config(&unsigned).unwrap();
    assert!(creds.aws.is_none());
    assert_eq!(creds.endpoint, format!("https://{host}:8182/sparql"));
    assert!(!parse("[k]\ntype = sparql\nendpoint = https://q.example.org/sparql\n").iam);
    assert!(!parse("[k]\ntype = fuseki\nhost = localhost\ndataset = ds\n").iam);
}

/// Virtuoso refuses a sorted LIMIT above 10,000, so its appended limit stops
/// there and a full reply of 10,000 counts as cut off.
#[test]
fn virtuoso_limits_stop_at_its_ceiling() {
    let server = FakeSparql::public();
    let text = format!("[k]\ntype = virtuoso\nendpoint = {}\n", server.endpoint());
    let parsed = config::connections(&config::parse_ini(&text)).unwrap();
    let config::Kind::Sparql(cfg) = &parsed[0].kind else {
        panic!("not a SPARQL connection")
    };
    let mut kg = Sparql::from_config("v".into(), cfg).unwrap();
    let rs = exec::run_within(
        &mut kg,
        "SELECT ?many WHERE { ?s ?p ?many } ORDER BY ?many",
        &limits(15_000),
    )
    .unwrap();
    assert!(
        server.last_query().ends_with("\nLIMIT 10000"),
        "{}",
        server.last_query()
    );
    assert_eq!((rs.rows.len(), rs.truncated), (10_000, true));
    let rs = exec::run_within(&mut kg, "SELECT ?n WHERE { ?s ?p ?n }", &limits(15_000)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (12, false));
}
