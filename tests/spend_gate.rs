//! Every service that bills each statement gridpnt sends it, by what the
//! statement reads or scans, asks an agent for the spend power and for
//! confirmation before each one: without the power nothing billed is sent,
//! with it but unconfirmed nothing is sent either, and confirmed it runs.
//! Each test drives a backend against its loopback mock through
//! `AgentSession`, the path every MCP tool and command takes. (SAFE-008,
//! IFACE-015)

#[path = "common/athena_mock.rs"]
mod athena_mock;
#[path = "common/azuretable_mock.rs"]
mod azuretable_mock;
#[path = "common/bigquery_mock.rs"]
mod bigquery_mock;
#[allow(dead_code)]
mod common;
#[path = "common/cosmos_mock.rs"]
mod cosmos_mock;
#[path = "common/d1_mock.rs"]
mod d1_mock;
#[path = "common/dynamodb_mock.rs"]
mod dynamodb_mock;
#[path = "common/firebase_mock.rs"]
mod firebase_mock;
#[path = "common/gcp_mock.rs"]
mod gcp_mock;
#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/redshift_mock.rs"]
mod redshift_mock;
#[path = "common/vector_mock.rs"]
mod vector_mock;

use gridpnt::audit::AuditLog;
use gridpnt::backend::Backend;
use gridpnt::backend::cloud_auth::{AwsCredentials, GcpTokenSource};
use gridpnt::cache::CatalogCache;
use gridpnt::config::{AgentPolicy, VectorEngine};
use gridpnt::privacy::AgentSession;

fn session(backend: Box<dyn Backend>, spend: bool) -> AgentSession {
    AgentSession::with_cache(
        backend,
        "billed".into(),
        None,
        AgentPolicy::default(),
        CatalogCache::default(),
        AuditLog::disabled(),
    )
    .with_spend(spend)
}

/// The three cases every billed service must pass. `open` makes a fresh
/// backend on the mock; `billed` counts the billed requests the mock has
/// seen so far.
fn assert_each_statement_is_gated(open: impl Fn() -> Box<dyn Backend>, statement: &str, billed: impl Fn() -> usize) {
    let backend = open();
    assert!(
        backend.statement_cost().is_some(),
        "the backend says its statements are billed"
    );

    // Without the spend power nothing billed runs, confirmed or not.
    let mut without = session(open(), false);
    for confirm in [false, true] {
        without.set_confirm(confirm);
        let refused = without.run_query(statement).unwrap_err();
        assert!(refused.as_str().contains("needs --allow-spend"), "{refused}");
    }
    assert_eq!(billed(), 0, "nothing billed was sent without the spend power");

    // With it, an unconfirmed statement is refused with the warning, and
    // repeating it is not confirming it.
    let mut with = session(open(), true);
    for _ in 0..2 {
        let refused = with.run_query(statement).unwrap_err();
        assert!(
            refused.as_str().contains("Nothing ran, since this costs money")
                && refused.as_str().contains("confirm: true"),
            "{refused}"
        );
    }
    assert_eq!(billed(), 0, "nothing billed was sent unconfirmed");

    // Confirmed, it runs.
    with.set_confirm(true);
    with.run_query(statement).unwrap();
    assert!(billed() >= 1, "the confirmed statement ran");
}

fn aws() -> AwsCredentials {
    AwsCredentials {
        access_key_id: "AKIDEXAMPLE".into(),
        secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
        session_token: None,
    }
}

fn athena(server: &athena_mock::FakeAthena) -> gridpnt::backend::athena::Athena {
    use gridpnt::backend::athena::{Athena, Credentials};
    let creds = Credentials {
        base_url: server.url.clone(),
        host_header: server.url.trim_start_matches("http://").to_string(),
        region: "us-east-1".into(),
        aws: aws(),
        catalog: Some("AwsDataCatalog".into()),
        database: Some("analytics".into()),
        workgroup: Some("primary".into()),
        output_location: Some("s3://my-results/athena/".into()),
    };
    Athena::new("athena".into(), creds, &[])
}

fn athena_queries(server: &athena_mock::FakeAthena) -> usize {
    let requests = server.requests.lock().unwrap();
    requests
        .iter()
        .filter(|r| r.target.as_deref().is_some_and(|t| t.ends_with("StartQueryExecution")))
        .count()
}

#[test]
fn athena_bills_each_statement() {
    let server = athena_mock::FakeAthena::start();
    assert_each_statement_is_gated(
        || Box::new(athena(&server)),
        "SELECT * FROM people",
        || athena_queries(&server),
    );
}

/// Profiling needs no power of its own, but its statements are billed like
/// any other, so they pass the same gate.
#[test]
fn athena_profiling_passes_the_same_gate() {
    let server = athena_mock::FakeAthena::start();
    let path: Vec<String> = ["AwsDataCatalog", "analytics", "people"].map(String::from).to_vec();

    let mut without = session(Box::new(athena(&server)), false);
    without.set_confirm(true);
    let refused = without.profile_table(&path, None).unwrap_err();
    assert!(refused.as_str().contains("needs --allow-spend"), "{refused}");
    let refused = without.check_duplicates(&path, &["name".into()]).unwrap_err();
    assert!(refused.as_str().contains("needs --allow-spend"), "{refused}");

    let mut unconfirmed = session(Box::new(athena(&server)), true);
    let refused = unconfirmed.profile_table(&path, None).unwrap_err();
    assert!(refused.as_str().contains("confirm: true"), "{refused}");
    let refused = unconfirmed.check_duplicates(&path, &["name".into()]).unwrap_err();
    assert!(refused.as_str().contains("confirm: true"), "{refused}");
    assert_eq!(athena_queries(&server), 0);

    unconfirmed.set_confirm(true);
    unconfirmed.profile_table(&path, None).unwrap();
    assert!(athena_queries(&server) >= 1);
}

#[test]
fn bigquery_bills_each_statement() {
    use gridpnt::backend::bigquery::{BigQuery, Credentials, DEFAULT_WARN_BYTES};
    let server = bigquery_mock::FakeBigQuery::start();
    let open = || {
        let creds = Credentials {
            base_url: server.url.clone(),
            project: "demo-proj".into(),
            location: Some("US".into()),
            max_bytes_billed: None,
            warn_bytes: DEFAULT_WARN_BYTES,
            source: GcpTokenSource::Bearer("bq-test-token".into()),
        };
        Box::new(BigQuery::new("bq".into(), creds, &[])) as Box<dyn Backend>
    };
    // Dry runs are free; only a job that runs is billed.
    let jobs = || {
        let requests = server.requests.lock().unwrap();
        requests
            .iter()
            .filter(|r| r.path.ends_with("/jobs"))
            .filter_map(|r| r.body.as_ref())
            .filter(|b| b["configuration"]["dryRun"] != serde_json::json!(true))
            .count()
    };
    assert_each_statement_is_gated(open, "SELECT 1", jobs);
}

#[test]
fn dynamodb_bills_each_statement() {
    use gridpnt::backend::dynamodb::{Credentials, DynamoDb};
    let server = dynamodb_mock::FakeDynamo::start();
    let open = || {
        let creds = Credentials {
            base_url: server.url.clone(),
            region: "us-east-1".into(),
            aws: aws(),
            trust_server_certificate: false,
        };
        Box::new(DynamoDb::new("ddb".into(), creds, &[])) as Box<dyn Backend>
    };
    assert_each_statement_is_gated(open, "SELECT * FROM \"people\"", || server.statements().len());
}

#[test]
fn firestore_bills_each_statement() {
    use gridpnt::backend::firestore::{Access, Auth, Firestore};
    let server = gcp_mock::FakeGcp::start();
    let open = || {
        let access = Access {
            base_url: server.url.clone(),
            auth: Auth::Emulator(Some("Bearer owner")),
            trust_server_certificate: false,
        };
        Box::new(Firestore::new("app".into(), access, "p", "(default)", &[]).unwrap()) as Box<dyn Backend>
    };
    assert_each_statement_is_gated(open, r#"{"collection": "typed"}"#, || server.requests().len());
}

#[test]
fn cosmos_bills_each_statement() {
    let server = cosmos_mock::FakeCosmos::start();
    let documents = || {
        server
            .requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path.ends_with("/docs"))
            .count()
    };
    assert_each_statement_is_gated(
        || Box::new(server.backend(None, None, &[])),
        "-- container: shop/people\nSELECT * FROM c",
        documents,
    );
}

#[test]
fn d1_bills_each_statement() {
    use gridpnt::backend::d1::{Credentials, D1};
    let server = d1_mock::FakeD1::start();
    let open = || {
        let creds = Credentials {
            database_url: server.database_url(),
            authorization: Some(format!("Bearer {}", d1_mock::TOKEN)),
            trust_server_certificate: false,
        };
        Box::new(D1::new("edge".into(), creds, &[])) as Box<dyn Backend>
    };
    assert_each_statement_is_gated(open, "SELECT typed_sample", || server.requests().len());
}

#[test]
fn redshift_serverless_bills_each_statement_and_a_cluster_does_not() {
    use gridpnt::backend::redshift::{Credentials, Redshift};
    let server = redshift_mock::FakeRedshift::start();
    let creds = |workgroup: Option<&str>, cluster: Option<&str>| Credentials {
        base_url: server.url.clone(),
        host_header: server.url.trim_start_matches("http://").to_string(),
        region: "us-east-1".into(),
        aws: aws(),
        database: "analytics_db".into(),
        workgroup: workgroup.map(String::from),
        cluster: cluster.map(String::from),
        db_user: cluster.map(|_| "analyst".to_string()),
        secret_arn: None,
    };
    let statements = || {
        let requests = server.requests.lock().unwrap();
        requests
            .iter()
            .filter(|r| r.target.ends_with("ExecuteStatement"))
            .count()
    };
    assert_each_statement_is_gated(
        || Box::new(Redshift::new("rs".into(), creds(Some("prod-wg"), None), &[])),
        "SELECT 1",
        statements,
    );
    let cluster = Redshift::new("rs".into(), creds(None, Some("prod-cluster")), &[]);
    assert_eq!(
        cluster.statement_cost(),
        None,
        "a provisioned cluster bills by the hour"
    );
}

#[test]
fn firebase_bills_each_statement() {
    use gridpnt::backend::firebase::{Auth, Credentials, Firebase};
    let server = firebase_mock::FakeFirebase::start();
    let open = || {
        let creds = Credentials {
            base_url: server.url(),
            namespace: Some(firebase_mock::NAMESPACE.into()),
            auth: Auth::Google(GcpTokenSource::Bearer(firebase_mock::TOKEN.into())),
            trust_server_certificate: false,
        };
        Box::new(Firebase::new("app".into(), creds, &[])) as Box<dyn Backend>
    };
    assert_each_statement_is_gated(open, r#"{"path": "people"}"#, || server.requests().len());
}

#[test]
fn azure_table_bills_each_statement() {
    let server = azuretable_mock::FakeTables::start();
    assert_each_statement_is_gated(
        || Box::new(server.backend(Some("people"))),
        "{}",
        || server.requests().len(),
    );
}

fn vector_store(server: &vector_mock::FakeVector, engine: VectorEngine) -> gridpnt::backend::vector::VectorStore {
    use gridpnt::backend::vector::{Credentials, VectorStore};
    let creds = Credentials {
        engine,
        base_url: server.url(),
        key: Some(vector_mock::KEY.into()),
        database: None,
        tenant: None,
        collection: None,
        trust_server_certificate: false,
    };
    VectorStore::new("vectors".into(), creds, &[])
}

#[test]
fn pinecone_bills_each_read() {
    let server = vector_mock::FakeVector::start();
    let reads = || server.requests().iter().filter(|r| r.path.ends_with("/query")).count();
    assert_each_statement_is_gated(
        || Box::new(vector_store(&server, VectorEngine::Pinecone)),
        r#"{"collection": "people", "vector": [0.1, 0.2, 0.3]}"#,
        reads,
    );
}

#[test]
fn zilliz_bills_each_read_and_a_store_of_ones_own_does_not() {
    let server = vector_mock::FakeVector::start();
    let reads = || {
        server
            .requests()
            .iter()
            .filter(|r| r.path.contains("/entities/"))
            .count()
    };
    assert_each_statement_is_gated(
        || Box::new(vector_store(&server, VectorEngine::Zilliz)),
        r#"{"collection": "people"}"#,
        reads,
    );
    for engine in [
        VectorEngine::Milvus,
        VectorEngine::Qdrant,
        VectorEngine::Weaviate,
        VectorEngine::Chroma,
    ] {
        assert_eq!(vector_store(&server, engine).statement_cost(), None, "{engine:?}");
    }
}

/// A database that bills nothing by the statement needs neither the power
/// nor confirmation.
#[test]
fn a_free_database_needs_neither() {
    let db = common::TempDb::new(1);
    let sqlite = gridpnt::backend::sqlite::Sqlite::open(&db.path).unwrap();
    assert_eq!(sqlite.statement_cost(), None);
    session(Box::new(sqlite), false).run_query("SELECT 1").unwrap();
}
