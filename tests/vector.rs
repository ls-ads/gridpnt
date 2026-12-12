//! Qdrant, Weaviate, Chroma, Milvus and Pinecone against one loopback server
//! that answers as each does. (DB-037)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/vector_mock.rs"]
mod vector_mock;

use std::thread;
use std::time::{Duration, Instant};

use gridpnt::backend::vector::{Credentials, VectorStore};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config::{self, VectorEngine};
use gridpnt::exec;
use vector_mock::{FakeVector, KEY};

fn open(server: &FakeVector, engine: VectorEngine, key: &str) -> VectorStore {
    let creds = Credentials {
        tls: Default::default(),
        engine,
        base_url: server.url(),
        key: Some(key.into()),
        database: None,
        tenant: None,
        collection: None,
        trust_server_certificate: false,
    };
    VectorStore::new("vectors".into(), creds, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

/// The collection name each store uses for `name`.
fn named(engine: VectorEngine, name: &str) -> String {
    match engine {
        VectorEngine::Weaviate => {
            let mut chars = name.chars();
            chars.next().unwrap().to_ascii_uppercase().to_string() + chars.as_str()
        }
        _ => name.into(),
    }
}

const ENGINES: [VectorEngine; 5] = [
    VectorEngine::Qdrant,
    VectorEngine::Weaviate,
    VectorEngine::Chroma,
    VectorEngine::Milvus,
    VectorEngine::Pinecone,
];

#[test]
fn every_store_lists_collections_and_their_fields() {
    let server = FakeVector::start();
    for engine in ENGINES {
        let mut store = open(&server, engine, KEY);
        let collections = store.children(&[]).unwrap();
        let people = named(engine, "people");
        assert!(
            collections
                .iter()
                .any(|c| c.name == people && c.kind == NodeKind::Table),
            "{engine:?}: {collections:?}"
        );
        let fields = store.children(&[people]).unwrap();
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"name"), "{engine:?}: {names:?}");
        assert!(
            fields
                .iter()
                .all(|f| f.kind == NodeKind::Column && !f.detail.is_empty()),
            "{engine:?}: {fields:?}"
        );
    }
}

#[test]
fn scans_searches_and_fetches_become_rows_with_vectors_shown_compactly() {
    let server = FakeVector::start();
    for engine in ENGINES {
        let mut store = open(&server, engine, KEY);
        let people = named(engine, "people");
        let scan = exec::run_within(&mut store, &format!(r#"{{"collection": "{people}"}}"#), &limits(100)).unwrap();
        assert_eq!(scan.rows.len(), 2, "{engine:?}");
        assert!(
            scan.rows.iter().any(|row| row.contains(&Value::Text("Ada".into()))),
            "{engine:?}: {:?}",
            scan.rows
        );
        let search = format!(r#"{{"collection": "{people}", "vector": [0.1, 0.2, 0.3], "include_vectors": true}}"#);
        let found = exec::run_within(&mut store, &search, &limits(100)).unwrap();
        assert!(
            found.columns.iter().any(|c| c == "score" || c == "distance"),
            "{engine:?}: {:?}",
            found.columns
        );
        assert!(
            found.rows[0].contains(&Value::Text("<vector 3d>".into())),
            "{engine:?}: {:?}",
            found.rows[0]
        );
        let id = match engine {
            VectorEngine::Weaviate => r#""00000000-0000-0000-0000-000000000002""#,
            VectorEngine::Chroma | VectorEngine::Pinecone => r#""2""#,
            _ => "2",
        };
        let fetched = exec::run_within(
            &mut store,
            &format!(r#"{{"collection": "{people}", "ids": [{id}]}}"#),
            &limits(100),
        )
        .unwrap();
        assert_eq!(fetched.rows.len(), 1, "{engine:?}");
        assert!(
            fetched.rows[0].contains(&Value::Text("Grace".into())),
            "{engine:?}: {:?}",
            fetched.rows
        );
    }
}

#[test]
fn reads_stop_one_record_past_the_cap() {
    let server = FakeVector::start();
    for engine in ENGINES {
        let mut store = open(&server, engine, KEY);
        let numbers = named(engine, "numbers");
        let capped = exec::run_within(&mut store, &format!(r#"{{"collection": "{numbers}"}}"#), &limits(5)).unwrap();
        assert_eq!((capped.rows.len(), capped.truncated), (5, true), "{engine:?}");
        let exact = format!(r#"{{"collection": "{numbers}", "limit": 5}}"#);
        let exact = exec::run_within(&mut store, &exact, &limits(5)).unwrap();
        assert_eq!((exact.rows.len(), exact.truncated), (5, false), "{engine:?}");
    }
}

/// Weaviate answers at most 10,000 records at once, a Pinecone search
/// 10,000 and Milvus 16,384, so a reply that fills such a ceiling may not be
/// everything. Every other read asks for one record past the cap, as
/// `reads_stop_one_record_past_the_cap` shows for all five. (SAFE-005)
#[test]
fn a_reply_that_fills_a_stores_ceiling_counts_as_cut_off() {
    let server = FakeVector::start();
    let run = |engine: VectorEngine, text: &str, row_cap: usize| {
        let mut store = open(&server, engine, KEY);
        let result = exec::run_within(&mut store, text, &limits(row_cap)).unwrap();
        (result.rows.len(), result.truncated)
    };
    let search = r#""vector": [0.1, 0.2, 0.3]"#;
    for (engine, text) in [
        (VectorEngine::Weaviate, r#"{"collection": "Many"}"#.to_string()),
        (VectorEngine::Weaviate, format!(r#"{{"collection": "Many", {search}}}"#)),
        (VectorEngine::Pinecone, format!(r#"{{"collection": "many", {search}}}"#)),
    ] {
        assert_eq!(run(engine, &text, 10_000), (10_000, true), "{engine:?} {text}");
    }
    // A Pinecone scan lists and fetches page by page, so it can go one past
    // the cap, as most stores do.
    assert_eq!(
        run(VectorEngine::Pinecone, r#"{"collection": "many"}"#, 10_000),
        (10_000, true)
    );
    assert_eq!(
        run(VectorEngine::Milvus, r#"{"collection": "many"}"#, 20_000),
        (16_384, true)
    );
    // A query's own limit within the ceiling is all it asked for.
    let exact = r#"{"collection": "Many", "limit": 10000}"#;
    assert_eq!(run(VectorEngine::Weaviate, exact, 10_000), (10_000, false));
}

#[test]
fn filters_reach_each_store_in_its_own_form() {
    let server = FakeVector::start();
    let mut qdrant = open(&server, VectorEngine::Qdrant, KEY);
    let filter = r#"{"must": [{"key": "age", "range": {"gt": 30}}]}"#;
    exec::run(
        &mut qdrant,
        &format!(r#"{{"collection": "people", "filter": {filter}}}"#),
    )
    .unwrap();
    assert_eq!(server.last_body("/points/scroll")["filter"]["must"][0]["key"], "age");

    let mut weaviate = open(&server, VectorEngine::Weaviate, KEY);
    let filter = r#"{"path": ["age"], "operator": "GreaterThan", "valueInt": 30}"#;
    let search = format!(r#"{{"collection": "People", "vector": [0.1, 0.2, 0.3], "filter": {filter}}}"#);
    exec::run(&mut weaviate, &search).unwrap();
    let graphql = server.last_body("/v1/graphql")["query"].as_str().unwrap().to_string();
    assert!(
        graphql.contains("where: {operator: GreaterThan, path: [\"age\"], valueInt: 30}"),
        "{graphql}"
    );
    assert!(graphql.contains("nearVector: {vector: [0.1,0.2,0.3]}"), "{graphql}");
    let injected = r#"{"collection": "People", "filter": {"operator": "Equal) { x"}}"#;
    assert!(
        exec::run(&mut weaviate, injected)
            .unwrap_err()
            .contains("not a Weaviate name")
    );

    let mut milvus = open(&server, VectorEngine::Milvus, KEY);
    exec::run(&mut milvus, r#"{"collection": "people", "filter": "age > 30"}"#).unwrap();
    assert_eq!(server.last_body("/entities/query")["filter"], "age > 30");
    let error = exec::run(&mut milvus, r#"{"collection": "people", "filter": {"age": 1}}"#).unwrap_err();
    assert!(error.contains("expression"), "{error}");

    let mut chroma = open(&server, VectorEngine::Chroma, KEY);
    exec::run(
        &mut chroma,
        r#"{"collection": "people", "filter": {"age": {"$gt": 30}}}"#,
    )
    .unwrap();
    assert_eq!(server.last_body("/get")["where"]["age"]["$gt"], 30);

    let mut pinecone = open(&server, VectorEngine::Pinecone, KEY);
    let search =
        r#"{"collection": "people", "vector": [0.1, 0.2, 0.3], "namespace": "eu", "filter": {"age": {"$gt": 30}}}"#;
    exec::run(&mut pinecone, search).unwrap();
    let body = server.last_body("/query");
    assert_eq!(
        (body["namespace"].as_str(), body["filter"]["age"]["$gt"].as_i64()),
        (Some("eu"), Some(30))
    );
}

#[test]
fn errors_carry_each_stores_code() {
    let server = FakeVector::start();
    let expected = [
        (VectorEngine::Qdrant, "[Qdrant http_404]", "[Qdrant http_401]"),
        (VectorEngine::Weaviate, "[Weaviate http_404]", "[Weaviate http_401]"),
        (VectorEngine::Chroma, "[Chroma NotFoundError]", "[Chroma AuthError]"),
        (VectorEngine::Milvus, "[Milvus 100]", "[Milvus 1800]"),
        (
            VectorEngine::Pinecone,
            "[Pinecone NOT_FOUND]",
            "[Pinecone UNAUTHENTICATED]",
        ),
    ];
    for (engine, missing, login) in expected {
        let mut store = open(&server, engine, KEY);
        let error = exec::run(&mut store, r#"{"collection": "nosuch"}"#).unwrap_err();
        assert!(error.starts_with(missing), "{engine:?}: {error}");
        let mut wrong = open(&server, engine, "wrong");
        let error = exec::run(&mut wrong, r#"{"collection": "people"}"#).unwrap_err();
        assert!(error.starts_with(login), "{engine:?}: {error}");
    }
}

#[test]
fn anything_but_one_read_is_refused_before_anything_is_sent() {
    let server = FakeVector::start();
    for engine in ENGINES {
        let mut store = open(&server, engine, KEY);
        for text in [
            "SELECT * FROM people",
            r#"{"collection": "people", "upsert": [{"id": 9}]}"#,
            r#"{"collection": "people", "delete": true}"#,
            r#"{"collection": "people", "vector": [1], "ids": [1]}"#,
        ] {
            let error = exec::run(&mut store, text).unwrap_err();
            assert!(error.starts_with("refused (read-only)"), "{engine:?} {text}: {error}");
            assert!(
                store
                    .query(text, &limits(5))
                    .unwrap_err()
                    .starts_with("refused (read-only)")
            );
        }
        assert!(!backend_offers_sql(&store));
    }
    assert!(server.requests().is_empty());
}

fn backend_offers_sql(store: &VectorStore) -> bool {
    store.supports_sql_lsp() || store.supports_sql_profiling()
}

#[test]
fn a_query_without_a_collection_uses_the_connections() {
    let server = FakeVector::start();
    let creds = Credentials {
        tls: Default::default(),
        engine: VectorEngine::Qdrant,
        base_url: server.url(),
        key: Some(KEY.into()),
        database: None,
        tenant: None,
        collection: Some("people".into()),
        trust_server_certificate: false,
    };
    let mut store = VectorStore::new("v".into(), creds, &[]);
    assert_eq!(exec::run(&mut store, "{}").unwrap().rows.len(), 2);
    let error = exec::run(&mut open(&server, VectorEngine::Qdrant, KEY), "{}").unwrap_err();
    assert!(error.contains("which collection"), "{error}");
}

#[test]
fn pinecone_sends_its_key_only_to_trusted_index_hosts() {
    let server = FakeVector::start();
    let mut store = open(&server, VectorEngine::Pinecone, KEY);
    let error = exec::run(&mut store, r#"{"collection": "evil", "vector": [0.1, 0.2, 0.3]}"#).unwrap_err();
    assert!(error.contains("refusing to send the API key"), "{error}");
    assert!(!server.requests().iter().any(|r| r.path.contains("evil.example.com")));
}

#[test]
fn a_slow_read_is_cancelled_or_times_out() {
    let server = FakeVector::start();
    let mut store = open(&server, VectorEngine::Qdrant, KEY);
    let cancel = store.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(
        exec::run(&mut store, r#"{"collection": "slow"}"#).unwrap_err(),
        "cancelled"
    );
    killer.join().unwrap();
    let started = Instant::now();
    let short = Limits {
        row_cap: 5,
        timeout: Duration::from_millis(300),
    };
    let error = exec::run_within(&mut store, r#"{"collection": "slow"}"#, &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[p]\ntype = pinecone\ncollection = docs\n").unwrap();
    let config::Kind::Vector(v) = &ok[0].kind else {
        panic!("not a vector connection")
    };
    assert_eq!(
        (v.engine, v.host.as_str()),
        (VectorEngine::Pinecone, "https://api.pinecone.io")
    );
    let ok = parse("[q]\ntype = qdrant\nhost = localhost\n").unwrap();
    let config::Kind::Vector(v) = &ok[0].kind else {
        panic!("not a vector connection")
    };
    assert_eq!(Credentials::from_config(v).unwrap().base_url, "http://localhost:6333");
    let refused = |text: &str, expected: &str| {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    };
    refused("[q]\ntype = qdrant\nhost = h\napi_key = k\n", "QDRANT_API_KEY");
    refused("[m]\ntype = milvus\nhost = h\ntoken = t\n", "MILVUS_TOKEN");
    refused("[w]\ntype = weaviate\n", "host");
    refused("[c]\ntype = chroma\nhost = h\nwrite = on\n", "only reads");
}
