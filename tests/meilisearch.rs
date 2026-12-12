//! Meilisearch against a loopback API. (DB-052)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/meilisearch_mock.rs"]
mod meilisearch_mock;

use std::time::Duration;

use gridpnt::backend::meilisearch::{Credentials, Meilisearch, NEEDS_INDEX};
use gridpnt::backend::{Backend, CatalogNode, Limits, NodeKind, Value};
use gridpnt::{config, exec};
use meilisearch_mock::{CELL_SECRET, FakeMeili, SERVER_SECRET};
use serde_json::json;

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn names(nodes: &[CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

fn details(nodes: &[CatalogNode]) -> Vec<(&str, &str)> {
    nodes.iter().map(|n| (n.name.as_str(), n.detail.as_str())).collect()
}

#[test]
fn the_catalog_lists_indexes_and_their_fields() {
    let server = FakeMeili::start();
    let mut search = server.backend(None);
    let indexes = search.children(&[]).unwrap();
    assert_eq!(
        names(&indexes),
        [
            "capped", "five", "movies", "numbers", "people", "slow", "typed", "vault"
        ]
    );
    assert!(indexes.iter().all(|n| n.kind == NodeKind::Table && n.detail == "index"));
    let fields = search.children(&["movies".into()]).unwrap();
    assert_eq!(
        details(&fields),
        [
            ("id", "integer primary key"),
            ("title", "string"),
            ("genres", "array filterable"),
            ("year", "integer filterable sortable")
        ]
    );
    assert!(fields.iter().all(|f| f.kind == NodeKind::Column));
    // Filterable attributes in the granular form of Meilisearch 1.14.
    let people = search.children(&["people".into()]).unwrap();
    assert_eq!(
        details(&people),
        [("id", "integer primary key"), ("name", "string filterable")]
    );
    // The fields come from a sample of 20 documents.
    assert_eq!(server.last_search("movies"), json!({"q": "", "limit": 20}));
    let before = server.requests().len();
    let mut pinned = Meilisearch::new("s".into(), server.credentials(), None, &["movies".into()]);
    assert_eq!(names(&pinned.children(&[]).unwrap()), ["movies"]);
    assert_eq!(server.requests().len(), before);
    assert_eq!(
        search.preview_sql(&["movies".into()]).unwrap(),
        r#"{"index": "movies"}"#
    );
    assert_eq!(
        search.select_skeleton("\"movies\"", &["\"title\"".into()]),
        r#"{"index": "movies", "q": "", "attributesToRetrieve": ["title"], "limit": 100}"#
    );
}

#[test]
fn the_index_list_is_read_a_page_at_a_time() {
    let server = FakeMeili::many();
    let mut search = server.backend(None);
    let indexes = search.children(&[]).unwrap();
    assert_eq!(indexes.len(), 158);
    let pages: Vec<String> = server
        .requests()
        .iter()
        .filter(|r| r.path.starts_with("/indexes?"))
        .map(|r| r.path.clone())
        .collect();
    assert_eq!(pages, ["/indexes?offset=0&limit=100", "/indexes?offset=100&limit=100"]);
}

#[test]
fn a_search_only_key_still_lists_its_index_and_sampled_fields() {
    let server = FakeMeili::search_only();
    let mut search = server.backend(Some("movies"));
    assert_eq!(names(&search.children(&[]).unwrap()), ["movies"]);
    let fields = search.children(&["movies".into()]).unwrap();
    assert_eq!(
        details(&fields),
        [
            ("id", "integer"),
            ("title", "string"),
            ("genres", "array"),
            ("year", "integer")
        ]
    );
    let mut bare = server.backend(None);
    let error = bare.children(&[]).unwrap_err();
    assert!(error.starts_with("[Meilisearch invalid_api_key] "), "{error}");
}

#[test]
fn hits_become_rows_one_past_the_cap() {
    let server = FakeMeili::start();
    let mut search = server.backend(Some("movies"));
    let rs = exec::run_within(&mut search, r#"{"q": ""}"#, &limits(10)).unwrap();
    assert_eq!(rs.columns, ["id", "title", "genres", "year"]);
    assert_eq!(
        rs.rows[1],
        [
            Value::Integer(2),
            Value::Text("Heat".into()),
            Value::Text("[\"Crime\",\"Drama\"]".into()),
            Value::Integer(1995)
        ]
    );
    assert_eq!(server.last_search("movies"), json!({"q": "", "limit": 11}));
    let rs = exec::run_within(&mut search, r#"{"index": "numbers"}"#, &limits(5)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    assert_eq!(server.last_search("numbers")["limit"], 6);
    // A lower limit of the user's own is kept, and is not a cut-off.
    let own = exec::run_within(
        &mut search,
        r#"{"index": "numbers", "limit": 3, "offset": 2}"#,
        &limits(5),
    )
    .unwrap();
    assert_eq!((own.rows.len(), own.truncated), (3, false));
    assert_eq!(own.rows[0], [Value::Integer(2)]);
    let five = exec::run_within(&mut search, r#"{"index": "five"}"#, &limits(5)).unwrap();
    assert_eq!((five.rows.len(), five.truncated), (5, false));
    // Past maxTotalHits, fewer hits than asked for while more matched.
    let capped = exec::run_within(&mut search, r#"{"index": "capped"}"#, &limits(20)).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (10, true));
    let fields = exec::run_within(
        &mut search,
        r#"{"q": "heat", "attributesToRetrieve": ["title", "year"]}"#,
        &limits(5),
    )
    .unwrap();
    assert_eq!(fields.columns, ["title", "year"]);
    assert_eq!(fields.rows, [[Value::Text("Heat".into()), Value::Integer(1995)]]);
    let mut bare = server.backend(None);
    assert_eq!(
        exec::run_within(&mut bare, r#"{"q": "x"}"#, &limits(5)).unwrap_err(),
        NEEDS_INDEX
    );
}

#[test]
fn facets_become_rows_named_by_gridpnt() {
    let server = FakeMeili::start();
    let mut search = server.backend(Some("movies"));
    let rs = exec::run_within(&mut search, r#"{"facets": ["genres", "year"]}"#, &limits(20)).unwrap();
    assert_eq!(rs.columns, ["facet", "value", "count", "min", "max"]);
    assert_eq!(
        rs.rows[0][..3],
        [
            Value::Text("genres".into()),
            Value::Text("Action".into()),
            Value::Integer(1)
        ]
    );
    assert!(rs.rows.contains(&vec![
        Value::Text("genres".into()),
        Value::Text("Drama".into()),
        Value::Integer(2),
        Value::Null,
        Value::Null
    ]));
    let stats = rs.rows.last().unwrap();
    assert_eq!(stats[..3], [Value::Text("year".into()), Value::Null, Value::Null]);
    assert_eq!(stats[3..], [Value::Real(1989.0), Value::Real(2009.0)]);
    // With facets and no limit of the user's own, no hits are fetched.
    assert_eq!(server.last_search("movies")["limit"], 0);
}

#[test]
fn errors_carry_a_fixed_prefix() {
    let server = FakeMeili::start();
    let mut search = server.backend(Some("movies"));
    let error = exec::run_within(&mut search, r#"{"index": "nosuch"}"#, &limits(5)).unwrap_err();
    assert!(error.starts_with("[Meilisearch index_not_found] "), "{error}");
    let error = exec::run_within(&mut search, r#"{"filter": "bad = 1"}"#, &limits(5)).unwrap_err();
    assert!(error.starts_with("[Meilisearch invalid_search_filter] "), "{error}");
    assert!(
        error.contains(SERVER_SECRET),
        "the raw message is kept outside privacy mode"
    );
    let wrong = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        api_key: Some("wrong".into()),
        trust_server_certificate: false,
    };
    let mut stranger = Meilisearch::new("x".into(), wrong, Some("movies".into()), &[]);
    let error = exec::run_within(&mut stranger, "{}", &limits(5)).unwrap_err();
    assert!(error.starts_with("[Meilisearch invalid_api_key] "), "{error}");
    let anonymous = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        api_key: None,
        trust_server_certificate: false,
    };
    let mut anonymous = Meilisearch::new("x".into(), anonymous, Some("movies".into()), &[]);
    let error = exec::run_within(&mut anonymous, "{}", &limits(5)).unwrap_err();
    assert!(
        error.starts_with("[Meilisearch missing_authorization_header] "),
        "{error}"
    );
}

#[test]
fn refused_searches_never_reach_the_server() {
    let server = FakeMeili::start();
    let mut search = server.backend(Some("movies"));
    for text in [
        r#"{"documents": [{"id": 9}]}"#,
        r#"{"hybrid": {"embedder": "default", "semanticRatio": 0.5}}"#,
        r#"{"page": 2, "hitsPerPage": 10}"#,
        r#"{"index": "../keys"}"#,
        "DELETE FROM movies",
    ] {
        let error = exec::run_within(&mut search, text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        let error = search.query(text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_one_of_the_allowed_ones() {
    let server = FakeMeili::start();
    let mut search = server.backend(None);
    search.children(&[]).unwrap();
    search.children(&["movies".into()]).unwrap();
    exec::run_within(&mut search, r#"{"index": "people", "q": "ada"}"#, &limits(4)).unwrap();
    for request in server.requests() {
        let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let allowed = matches!(
            (request.method.as_str(), parts.as_slice()),
            ("GET", ["indexes"])
                | ("GET", ["indexes", _])
                | ("GET", ["indexes", _, "settings"])
                | ("POST", ["indexes", _, "search"])
        );
        assert!(allowed, "{} {}", request.method, request.path);
        assert_eq!(request.header("authorization"), Some("Bearer test-key"));
        for header in ["x-http-method-override", "x-method-override", "x-http-method"] {
            assert!(request.header(header).is_none());
        }
    }
}

#[test]
fn the_canary_in_a_document_is_only_in_its_cell() {
    let server = FakeMeili::start();
    let mut search = server.backend(None);
    let rs = exec::run_within(&mut search, r#"{"index": "vault"}"#, &limits(10)).unwrap();
    assert!(rs.columns.iter().all(|c| !c.contains(CELL_SECRET)));
    assert!(rs.rows.iter().flatten().any(|v| *v == Value::Text(CELL_SECRET.into())));
}

#[test]
fn connections_parse_and_refuse_secrets_writes_and_remote_plain_http() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok =
        parse("[m]\ntype = meilisearch\nhost = search.example.com\nindex = movies\npin = movies, books\n").unwrap();
    let config::Kind::Meilisearch(cfg) = &ok[0].kind else {
        panic!("not a Meilisearch connection")
    };
    assert_eq!(cfg.index.as_deref(), Some("movies"));
    assert_eq!(cfg.pins, ["movies", "books"]);
    let creds = Credentials::from_config(cfg).unwrap();
    assert_eq!(creds.base_url, "https://search.example.com:7700");
    for (text, expected) in [
        (
            "[x]\ntype = meilisearch\nhost = h\napi_key = k\n",
            "MEILISEARCH_API_KEY",
        ),
        (
            "[x]\ntype = meilisearch\nhost = h\nmaster_key = k\n",
            "MEILISEARCH_API_KEY",
        ),
        ("[x]\ntype = meilisearch\nhost = h\nkey = k\n", "MEILISEARCH_API_KEY"),
        (
            "[x]\ntype = meilisearch\nhost = h\nwrite = on\n",
            "only reads from Meilisearch",
        ),
        (
            "[x]\ntype = meilisearch\nhost = h\nindex = a/b\n",
            "not a Meilisearch index name",
        ),
        ("[x]\ntype = meilisearch\n", "needs `host"),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let remote = parse("[x]\ntype = meili\nhost = http://search.example.com:7700\n").unwrap();
    let config::Kind::Meilisearch(cfg) = &remote[0].kind else {
        panic!("not a Meilisearch connection")
    };
    let error = Credentials::from_config(cfg).err().unwrap();
    assert!(error.contains("plain HTTP"), "{error}");
}
