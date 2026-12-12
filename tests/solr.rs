//! Apache Solr against a loopback Solr HTTP API. (DB-047)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/solr_mock.rs"]
mod solr_mock;

use std::time::Duration;

use gridpnt::backend::solr::{Credentials, NEEDS_COLLECTION, NO_SQL, Solr};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use serde_json::json;
use solr_mock::{FakeSolr, SERVER_SECRET, TOKEN, pairs, params};

fn open_with(server: &FakeSolr, collection: Option<&str>, pins: &[&str]) -> Solr {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some(TOKEN.to_string()),
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    Solr::new("search".into(), creds, collection.map(str::to_string), &pins)
}

fn open(server: &FakeSolr) -> Solr {
    open_with(server, Some("people"), &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn names(nodes: &[gridpnt::backend::CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

#[test]
fn the_catalog_lists_collections_and_their_fields() {
    let server = FakeSolr::start();
    let mut solr = open(&server);
    let collections = solr.children(&[]).unwrap();
    assert_eq!(names(&collections), ["five", "numbers", "people", "slow", "we\"ird"]);
    assert!(
        collections
            .iter()
            .all(|n| n.kind == NodeKind::Table && n.detail == "collection")
    );
    let fields = solr.children(&["people".into()]).unwrap();
    // Declared fields first, then one only the documents hold (a dynamic
    // field); Solr's own _version_ is left out.
    assert_eq!(names(&fields), ["id", "name", "score", "tags", "city_s"]);
    assert_eq!(fields[3].detail, "string[]");
    assert_eq!(fields[4].detail, "string");
    assert!(fields.iter().all(|n| n.kind == NodeKind::Column));
    let mut pinned = open_with(&server, None, &["people"]);
    assert_eq!(names(&pinned.children(&[]).unwrap()), ["people"]);
    assert_eq!(
        solr.preview_sql(&["people".into()]).unwrap(),
        r#"{"collection": "people", "query": "*:*"}"#
    );
    assert_eq!(
        solr.select_skeleton("\"people\"", &["\"id\"".into(), "\"name\"".into()]),
        r#"{"collection": "people", "query": "*:*", "fields": ["id", "name"]}"#
    );
}

#[test]
fn json_requests_return_documents_in_stored_order_one_past_the_cap() {
    let server = FakeSolr::start();
    let mut solr = open(&server);
    let rs = exec::run_within(&mut solr, r#"{"query": "*:*", "limit": 50}"#, &limits(2)).unwrap();
    assert_eq!(rs.columns, ["id", "name", "score", "tags", "_version_"]);
    assert_eq!(
        rs.rows[0],
        [
            Value::Text("1".into()),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Text("[\"a\",\"b\"]".into()),
            Value::Integer(11)
        ]
    );
    assert_eq!(rs.rows.len(), 2);
    assert!(rs.truncated);
    // The limit was lowered to one past the cap, the collection left out
    // of the body, and the search bounded in time with macros off.
    let request = server.last("/people/select");
    assert_eq!(request.method, "POST");
    assert_eq!(request.json(), json!({"query": "*:*", "limit": 3}));
    let sent = params(&request.path);
    assert!(sent.contains(&("expandMacros".into(), "false".into())), "{sent:?}");
    assert!(sent.iter().any(|(k, v)| k == "timeAllowed" && v == "10000"), "{sent:?}");
    // A lower limit of the user's own is kept, and is not a cut-off.
    let few = exec::run_within(&mut solr, r#"{"limit": 1}"#, &limits(5)).unwrap();
    assert_eq!((few.rows.len(), few.truncated), (1, false));
    assert_eq!(
        server.last("/people/select").json(),
        json!({"limit": 1, "query": "*:*"})
    );
    // A request may name another collection.
    let five = exec::run_within(&mut solr, r#"{"collection": "five"}"#, &limits(5)).unwrap();
    assert_eq!((five.rows.len(), five.truncated), (5, false));
}

#[test]
fn facets_become_rows_named_by_the_request() {
    let server = FakeSolr::start();
    let mut solr = open(&server);
    let text = r#"{"query": "*:*", "facet": {"by_tag": {"type": "terms", "field": "tags", "facet": {"avg_score": "avg(score)"}}, "max_score": "max(score)"}}"#;
    let rs = exec::run_within(&mut solr, text, &limits(10)).unwrap();
    assert_eq!(rs.columns, ["facet", "bucket", "count", "max_score", "avg_score"]);
    assert_eq!(rs.rows.len(), 3);
    assert_eq!(
        rs.rows[0][..4],
        [Value::Null, Value::Null, Value::Integer(3), Value::Real(9.5)]
    );
    assert_eq!(
        rs.rows[1],
        [
            Value::Text("by_tag".into()),
            Value::Text("b".into()),
            Value::Integer(2),
            Value::Null,
            Value::Real(8.375)
        ]
    );
    // With facets and no limit of the user's own, no documents are fetched.
    assert_eq!(server.last("/people/select").json()["limit"], 0);
}

#[test]
fn sql_goes_to_the_sql_handler_with_a_limit_and_its_columns() {
    let server = FakeSolr::start();
    // No collection on the connection: SQL goes through the first one listed.
    let mut solr = open_with(&server, None, &[]);
    let rs = exec::run_within(&mut solr, "SELECT n FROM numbers", &limits(4)).unwrap();
    assert_eq!(rs.columns, ["n"]);
    assert_eq!((rs.rows.len(), rs.truncated), (4, true));
    let request = server.last("/five/sql");
    let form = pairs(&String::from_utf8_lossy(&request.body));
    assert!(
        form.contains(&("stmt".into(), "SELECT n FROM numbers\nLIMIT 5".into())),
        "{form:?}"
    );
    assert!(form.contains(&("includeMetadata".into(), "true".into())), "{form:?}");
    assert_eq!(
        request.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    // A limit of the user's own is kept.
    let own = exec::run_within(&mut solr, "SELECT n FROM numbers LIMIT 3", &limits(4)).unwrap();
    assert_eq!((own.rows.len(), own.truncated), (3, false));
    // Labels name the columns.
    let named = exec::run_within(&mut solr, "SELECT name AS who FROM people", &limits(4)).unwrap();
    assert_eq!(named.columns, ["who"]);
    // A JSON request still needs a collection.
    let error = exec::run_within(&mut solr, r#"{"query": "*:*"}"#, &limits(4)).unwrap_err();
    assert_eq!(error, NEEDS_COLLECTION);
}

#[test]
fn a_standalone_server_lists_cores_and_has_no_sql() {
    let server = FakeSolr::standalone();
    let mut solr = open(&server);
    let cores = solr.children(&[]).unwrap();
    assert_eq!(names(&cores), ["numbers", "people"]);
    assert!(cores.iter().all(|n| n.detail == "core"));
    let before = server.requests().len();
    let error = exec::run_within(&mut solr, "SELECT n FROM numbers", &limits(4)).unwrap_err();
    assert_eq!(error, NO_SQL);
    assert_eq!(
        server.requests().len(),
        before,
        "SQL is not sent once the server is known standalone"
    );
    // Not yet known: the server's own answer says so.
    let mut fresh = open(&server);
    assert_eq!(
        exec::run_within(&mut fresh, "SELECT n FROM numbers", &limits(4)).unwrap_err(),
        NO_SQL
    );
    let rs = exec::run_within(&mut fresh, r#"{"query": "*:*"}"#, &limits(4)).unwrap();
    assert_eq!(rs.rows.len(), 3);
    // Solr 9 and later without the `sql` module say so in a class name.
    let cluster = FakeSolr::without_sql_module();
    let mut solr = open(&cluster);
    assert_eq!(
        exec::run_within(&mut solr, "SELECT n FROM numbers", &limits(4)).unwrap_err(),
        NO_SQL
    );
}

#[test]
fn errors_carry_a_fixed_prefix() {
    let server = FakeSolr::start();
    let mut solr = open(&server);
    let error = exec::run_within(&mut solr, r#"{"query": "name:("}"#, &limits(4)).unwrap_err();
    assert!(error.starts_with("[Solr SyntaxError] "), "{error}");
    let error = exec::run_within(&mut solr, "SELECT * FROM nope", &limits(4)).unwrap_err();
    assert!(error.starts_with("[Solr not_found] "), "{error}");
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        authorization: Some("Bearer wrong".into()),
        trust_server_certificate: false,
    };
    let mut stranger = Solr::new("x".into(), creds, Some("people".into()), &[]);
    let error = exec::run_within(&mut stranger, r#"{"query": "*:*"}"#, &limits(4)).unwrap_err();
    assert!(error.starts_with("[Solr http_401] "), "{error}");
}

#[test]
fn refused_requests_never_reach_the_server() {
    let server = FakeSolr::start();
    let mut solr = open(&server);
    for text in [
        r#"{"query": "*:*", "params": {"qt": "/update"}}"#,
        r#"{"delete": {"query": "*:*"}}"#,
        r#"{"query": "{!xmlparser}<a/>"}"#,
        "DELETE FROM people",
    ] {
        let error = exec::run_within(&mut solr, text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        let error = solr.query(text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_one_of_the_allowed_ones() {
    let server = FakeSolr::start();
    let mut solr = open_with(&server, None, &[]);
    solr.children(&[]).unwrap();
    solr.children(&["people".into()]).unwrap();
    exec::run_within(&mut solr, r#"{"collection": "people"}"#, &limits(4)).unwrap();
    exec::run_within(&mut solr, "SELECT n FROM numbers", &limits(4)).unwrap();
    for request in server.requests() {
        let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
        let allowed = match request.method.as_str() {
            "GET" => {
                path == "/solr/admin/collections" || path == "/solr/admin/cores" || path.ends_with("/schema/fields")
            }
            "POST" => path.ends_with("/select") || path.ends_with("/sql"),
            _ => false,
        };
        assert!(allowed, "{} {}", request.method, request.path);
        assert_eq!(request.header("authorization"), Some(TOKEN));
        for header in ["x-http-method-override", "x-method-override"] {
            assert!(request.header(header).is_none());
        }
    }
    let list = params(&server.last("/admin/collections").path);
    assert_eq!(list, [("action".into(), "LIST".into()), ("wt".into(), "json".into())]);
}

#[test]
fn the_canary_in_a_document_is_only_in_its_cell() {
    let server = FakeSolr::start();
    let mut solr = open(&server);
    let rs = exec::run_within(&mut solr, r#"{"query": "*:*"}"#, &limits(10)).unwrap();
    assert!(rs.columns.iter().all(|c| !c.contains(SERVER_SECRET)));
    assert!(
        rs.rows
            .iter()
            .flatten()
            .any(|v| *v == Value::Text(SERVER_SECRET.into()))
    );
}

#[test]
fn connections_parse_and_refuse_secrets_writes_and_remote_plain_http() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok =
        parse("[s]\ntype = solr\nhost = search.example.com\ncollection = products\npin = products, reviews\n").unwrap();
    let config::Kind::Solr(cfg) = &ok[0].kind else {
        panic!("not a Solr connection")
    };
    assert_eq!(cfg.collection.as_deref(), Some("products"));
    assert_eq!(cfg.pins, ["products", "reviews"]);
    let creds = Credentials::from_config(cfg).unwrap();
    assert_eq!(creds.base_url, "https://search.example.com:8983/solr");
    for (text, expected) in [
        ("[x]\ntype = solr\nhost = h\ntoken = t\n", "SOLR_TOKEN"),
        ("[x]\ntype = solr\nhost = h\npassword = p\n", "SOLR_PASSWORD"),
        ("[x]\ntype = solr\nhost = h\nwrite = on\n", "only reads from Solr"),
        (
            "[x]\ntype = solr\nhost = h\ncollection = ../admin\n",
            "not a Solr collection name",
        ),
        ("[x]\ntype = solr\n", "needs `host"),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let remote = parse("[x]\ntype = solr\nhost = http://search.example.com\n").unwrap();
    let config::Kind::Solr(cfg) = &remote[0].kind else {
        panic!("not a Solr connection")
    };
    let error = Credentials::from_config(cfg).err().unwrap();
    assert!(error.contains("plain HTTP"), "{error}");
}
