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
#[path = "common/redis_mock.rs"]
mod redis_mock;
#[path = "common/redshift_mock.rs"]
mod redshift_mock;
#[path = "common/vector_mock.rs"]
mod vector_mock;

#[path = "common/isolated.rs"]
mod isolated;

use gridpnt::audit::AuditLog;
use gridpnt::backend::Backend;
use gridpnt::backend::billing::{self, Cost};
use gridpnt::backend::cloud_auth::{AwsCredentials, GcpTokenSource};
use gridpnt::cache::CatalogCache;
use gridpnt::config::{AgentPolicy, Billed, VectorEngine};
use gridpnt::operations;
use gridpnt::privacy::{AgentSession, UNSAMPLED_NOTE};
use serde_json::{Value as Json, json};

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

/// A session whose catalog cache already holds the listings at `paths`,
/// as the person's own earlier listings leave it: on a billed connection
/// an agent's first listing of a path is gated, a cached one is not.
fn session_listed(mut backend: Box<dyn Backend>, spend: bool, paths: &[&[&str]]) -> AgentSession {
    let mut cache = CatalogCache::default();
    for path in paths {
        let owned: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        let nodes = backend.children(&owned).unwrap();
        cache.put(&owned, &nodes);
    }
    AgentSession::with_cache(
        backend,
        "billed".into(),
        None,
        AgentPolicy::default(),
        cache,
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
        assert!(refused.as_str().contains("needs the spend power"), "{refused}");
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
        tls: Default::default(),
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
    assert!(refused.as_str().contains("needs the spend power"), "{refused}");
    let refused = without.check_duplicates(&path, &["name".into()]).unwrap_err();
    assert!(refused.as_str().contains("needs the spend power"), "{refused}");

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
            tls: Default::default(),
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
            tls: Default::default(),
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
            tls: Default::default(),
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
            tls: Default::default(),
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
        tls: Default::default(),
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
            tls: Default::default(),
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
        tls: Default::default(),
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

#[test]
fn elasticache_serverless_bills_each_command() {
    use gridpnt::backend::redis::Redis;
    let server = redis_mock::FakeRedis::start();
    let gets = || server.commands().iter().filter(|args| args[0] == b"GET").count();
    // The mock answers on a loopback address, which no host name of
    // ElastiCache Serverless or Upstash reaches; the connection's own
    // `serverless = on` marks it instead. Hosts are checked in `billing`.
    let open = || {
        let mut settings = server.settings();
        settings.serverless = true;
        Box::new(Redis::from_config("cache".into(), &settings)) as Box<dyn Backend>
    };
    assert_each_statement_is_gated(open, "GET greeting", gets);
    assert_eq!(
        server.open().statement_cost(),
        None,
        "a Redis of one's own bills nothing"
    );
}

/// Listing the catalog sends commands too: a Redis key scan alone can be
/// a thousand of them. The cached listing costs nothing, but on a billed
/// or may-be-billed connection a refresh needs the spend power and
/// confirmation, as a billed statement does, over every catalog tool that
/// refreshes; nothing is sent until both are given. (The first listing is
/// gated too: the_first_listing_of_a_billed_connection_needs_spend_and_confirm.)
/// `billed = off` lifts it, and the person at the command line is asked
/// only for a recognised billed service. (SAFE-008, IFACE-015)
#[test]
fn refreshing_the_catalog_of_a_billed_connection_needs_spend_and_confirm() {
    use gridpnt::backend::redis::Redis;
    let server = redis_mock::FakeRedis::start();
    let open = || {
        let mut settings = server.settings();
        settings.serverless = true;
        Box::new(Redis::from_config("cache".into(), &settings)) as Box<dyn Backend>
    };
    let refresh_at = |tool: &str, path: &[&str], session: &mut AgentSession, confirm: bool| {
        let args = json!({ "path": path, "refresh": true, "confirm": confirm });
        let op = operations::by_tool(tool).unwrap();
        operations::check_arguments(op, &args).unwrap();
        operations::run(session, op, &args)
    };
    let refresh = |tool: &str, session: &mut AgentSession, confirm: bool| refresh_at(tool, &[], session, confirm);
    let gated = |refused: gridpnt::privacy::SafeError, what: &str| {
        let text = refused.as_str();
        assert!(
            text.contains("the spend power") || text.contains("confirm: true"),
            "{what}: {text}"
        );
    };
    for (spend, confirm) in [(false, false), (false, true), (true, false)] {
        let what = format!("spend {spend}, confirm {confirm}");
        // Listed before: the cached listing is not gated.
        let mut agent = session_listed(open(), spend, &[&[]]);
        call(&mut agent, "list_catalog", json!({}));
        let sent = server.commands().len();
        gated(refresh("list_catalog", &mut agent, confirm).unwrap_err(), &what);
        assert_eq!(server.commands().len(), sent, "{what}: nothing sent");

        // `show_table` refreshes too.
        let (_db, billed) = priced(Some(Cost::Billed(billing::REDSHIFT_SERVERLESS)));
        let mut agent = session_listed(billed, spend, &[&["people"]]);
        call(&mut agent, "show_table", json!({ "path": ["people"] }));
        gated(
            refresh_at("show_table", &["people"], &mut agent, confirm).unwrap_err(),
            &what,
        );
    }
    // With both, the refresh is sent.
    let mut agent = session_listed(open(), true, &[&[]]);
    let sent = server.commands().len();
    refresh("list_catalog", &mut agent, true).unwrap();
    assert!(server.commands().len() > sent, "the confirmed refresh was sent");

    // `billed = off` lifts it.
    let mut unbilled = session(open(), false).with_billed(Billed::Off);
    call(&mut unbilled, "list_catalog", json!({}));
    refresh("list_catalog", &mut unbilled, false).unwrap();

    // A host gridpnt does not recognise stops an agent, not the person.
    let (_db, maybe) = priced(Some(Cost::MayBe(billing::MAY_BE_POSTGRES)));
    let mut agent = session_listed(maybe, false, &[&[]]);
    assert!(refresh("list_catalog", &mut agent, true).is_err());
    let (_db, maybe) = priced(Some(Cost::MayBe(billing::MAY_BE_POSTGRES)));
    let mut person = session(maybe, false).as_the_person();
    call(&mut person, "list_catalog", json!({}));
    refresh("list_catalog", &mut person, false).unwrap();
    // A free database refreshes freely.
    let (_db, free) = priced(None);
    let mut agent = session(free, false);
    call(&mut agent, "list_catalog", json!({}));
    refresh("list_catalog", &mut agent, false).unwrap();
}

/// One catalog operation, called as an MCP client calls it: its arguments
/// checked against the tool's schema, then run.
fn call(session: &mut AgentSession, tool: &str, args: Json) -> Json {
    let op = operations::by_tool(tool).unwrap();
    operations::check_arguments(op, &args).unwrap_or_else(|e| panic!("{tool}: {e}"));
    operations::run(session, op, &args).unwrap_or_else(|e| panic!("{tool}: {e}"))
}

/// How many columns `show_table` gives for `path`, and its note on fields
/// left unsampled.
fn shown_columns(session: &mut AgentSession, path: &[&str], extra: Json) -> (usize, Option<String>) {
    let mut args = json!({ "path": path });
    if let (Some(args), Some(extra)) = (args.as_object_mut(), extra.as_object()) {
        args.extend(extra.clone());
    }
    let shown = call(session, "show_table", args);
    let columns = shown["columns"].as_array().map_or(0, Vec::len);
    (columns, shown["fields_note"].as_str().map(String::from))
}

/// The cases every document store that samples billed documents to learn
/// a table's fields must pass, over the MCP tools that list columns.
/// `declared` is how many fields it knows without a billed read; `samples`
/// counts the sample reads the mock has seen so far.
fn assert_sampling_is_gated(
    open: impl Fn() -> Box<dyn Backend>,
    path: &[&str],
    declared: usize,
    samples: impl Fn() -> usize,
) {
    let owned: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    assert!(
        open().sampling_cost(&owned).is_some(),
        "the backend says listing the table's fields is billed"
    );
    let (_, parent) = path.split_last().unwrap();
    // The person listed the tables before: the first listing of a path is
    // gated on a billed connection, and this is about the fields.
    let above: Vec<&[&str]> = (0..path.len()).map(|depth| &path[..depth]).collect();

    // Without the spend power, confirmed or not, and with it unconfirmed,
    // nothing billed is read: the answer is what needs no billed read, and
    // says the fields were not sampled.
    for (spend, confirm) in [(false, false), (false, true), (true, false)] {
        let mut gated = session_listed(open(), spend, &above);
        let extra = json!({ "confirm": confirm });
        let (columns, note) = shown_columns(&mut gated, path, extra.clone());
        assert_eq!(columns, declared, "spend {spend}, confirm {confirm}");
        assert_eq!(
            note.as_deref(),
            Some(UNSAMPLED_NOTE),
            "spend {spend}, confirm {confirm}"
        );

        let mut args = json!({ "path": path, "refresh": true });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let listed = call(&mut gated, "list_catalog", args);
        assert_eq!(listed["items"].as_array().unwrap().len(), declared);
        assert_eq!(listed["fields_note"], json!(UNSAMPLED_NOTE));

        let mut args = json!({ "pattern": "e", "path": path });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let found = call(&mut gated, "search_catalog", args);
        assert_eq!(found["fields_note"], json!(UNSAMPLED_NOTE));

        // The tables themselves are listed as before, with no note.
        let tables = call(&mut gated, "list_catalog", json!({ "path": parent }));
        assert!(tables.get("fields_note").is_none(), "{tables}");
    }
    assert_eq!(samples(), 0, "no sample was read without the spend power and confirm");

    // With both, the sample is read and its fields appear.
    let mut allowed = session_listed(open(), true, &above);
    let (columns, note) = shown_columns(&mut allowed, path, json!({ "confirm": true }));
    assert!(columns > declared, "{columns} columns, sampled");
    assert_eq!(note, None);
    let read = samples();
    assert!(read >= 1, "the confirmed sample was read");

    // Once sampled, the fields are remembered and cost nothing to show
    // again, confirmed or not.
    let (again, note) = shown_columns(&mut allowed, path, json!({}));
    assert_eq!((again, note), (columns, None));
    assert_eq!(samples(), read, "the remembered fields read nothing billed");
}

#[test]
fn firestore_samples_fields_only_with_spend_and_confirm() {
    use gridpnt::backend::firestore::{Access, Auth, Firestore};
    let server = gcp_mock::FakeGcp::start();
    let open = || {
        let access = Access {
            tls: Default::default(),
            base_url: server.url.clone(),
            auth: Auth::Emulator(Some("Bearer owner")),
            trust_server_certificate: false,
        };
        Box::new(Firestore::new("app".into(), access, "p", "(default)", &[]).unwrap()) as Box<dyn Backend>
    };
    let samples = || {
        server
            .requests()
            .iter()
            .filter(|r| r.path.ends_with(":runQuery"))
            .count()
    };
    assert_sampling_is_gated(open, &["people"], 0, samples);
}

#[test]
fn cosmos_samples_fields_only_with_spend_and_confirm() {
    let server = cosmos_mock::FakeCosmos::start();
    let samples = || {
        server
            .requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path.ends_with("/docs"))
            .count()
    };
    assert_sampling_is_gated(
        || Box::new(server.backend(None, None, &[])),
        &["shop", "people"],
        0,
        samples,
    );
}

#[test]
fn dynamodb_samples_attributes_only_with_spend_and_confirm() {
    use gridpnt::backend::dynamodb::{Credentials, DynamoDb};
    let server = dynamodb_mock::FakeDynamo::start();
    let open = || {
        let creds = Credentials {
            tls: Default::default(),
            base_url: server.url.clone(),
            region: "us-east-1".into(),
            aws: aws(),
            trust_server_certificate: false,
        };
        Box::new(DynamoDb::new("ddb".into(), creds, &[])) as Box<dyn Backend>
    };
    // The keys and index keys come from DescribeTable, which is free.
    assert_sampling_is_gated(open, &["people"], 3, || server.statements().len());
}

#[test]
fn azure_table_samples_properties_only_with_spend_and_confirm() {
    let server = azuretable_mock::FakeTables::start();
    let samples = || {
        server
            .requests()
            .iter()
            .filter(|r| r.path.contains("/people()"))
            .count()
    };
    // PartitionKey, RowKey and Timestamp: every entity has them.
    assert_sampling_is_gated(|| Box::new(server.backend(None)), &["people"], 3, samples);
}

#[test]
fn firebase_samples_fields_only_with_spend_and_confirm() {
    use gridpnt::backend::firebase::{Auth, Credentials, Firebase};
    let server = firebase_mock::FakeFirebase::start();
    let open = || {
        let creds = Credentials {
            tls: Default::default(),
            base_url: server.url(),
            namespace: Some(firebase_mock::NAMESPACE.into()),
            auth: Auth::Google(GcpTokenSource::Bearer(firebase_mock::TOKEN.into())),
            trust_server_certificate: false,
        };
        Box::new(Firebase::new("app".into(), creds, &[])) as Box<dyn Backend>
    };
    let samples = || {
        server
            .requests()
            .iter()
            .filter(|r| r.path.contains("limitToFirst"))
            .count()
    };
    // `$key` is every child's own.
    assert_sampling_is_gated(open, &["people"], 1, samples);
}

/// Refused for want of the spend power before anything is sent: the gate
/// is asked first, so a host nothing answers at is never reached.
fn assert_refused_unsent(backend: Box<dyn Backend>, statement: &str) {
    assert!(backend.statement_cost().is_some(), "may be billed");
    let refused = session(backend, false).run_query(statement).unwrap_err();
    assert!(refused.as_str().contains("needs the spend power"), "{refused}");
}

/// A connection whose type a billed service speaks, at a host that is not
/// recognised as one of one's own, may be that service under another name
/// (a FIPS or VPC endpoint, a custom domain), so its statements are gated
/// until the person marks it `billed = off`. A host on this machine or a
/// private network bills nothing. (SAFE-008, IFACE-015)
#[test]
fn a_type_a_billed_service_speaks_is_gated_unless_its_host_is_ones_own() {
    use gridpnt::backend::cassandra::Cassandra;
    use gridpnt::backend::libsql::{Credentials, LibSql};
    use gridpnt::backend::redis::Redis;
    use gridpnt::config::{Cassandra as CqlSettings, CqlFlavor};

    let server = redis_mock::FakeRedis::start();
    for host in ["cache.example.com", "redis.internal.example.net"] {
        let mut settings = server.settings();
        settings.host = host.into();
        assert_refused_unsent(Box::new(Redis::from_config("cache".into(), &settings)), "GET k");
    }
    for host in ["127.0.0.1", "localhost", "10.0.0.5", "192.168.1.20", "redis"] {
        let mut settings = server.settings();
        settings.host = host.into();
        assert_eq!(
            Redis::from_config("cache".into(), &settings).statement_cost(),
            None,
            "{host}"
        );
    }

    let cql = |host: &str| CqlSettings {
        flavor: CqlFlavor::Cassandra,
        host: host.into(),
        port: 9142,
        user: None,
        keyspace: None,
        sslmode: None,
        trust_server_certificate: false,
        tls: Default::default(),
        pins: Vec::new(),
        aws: None,
    };
    for host in [
        "cassandra-fips.us-east-1.amazonaws.com",
        "vpce-0abc.cassandra.us-east-1.vpce.amazonaws.com",
        "acct.cassandra.cosmos.azure.com",
        "cql.example.com",
    ] {
        let backend = Cassandra::from_config("cql".into(), &cql(host)).unwrap();
        assert_refused_unsent(Box::new(backend), "SELECT * FROM ks.t");
    }
    assert_eq!(
        Cassandra::from_config("cql".into(), &cql("10.1.2.3"))
            .unwrap()
            .statement_cost(),
        None
    );

    let libsql = |url: &str| {
        let creds = Credentials {
            tls: Default::default(),
            base_url: url.into(),
            auth_token: None,
            trust_server_certificate: false,
        };
        LibSql::new("db".into(), creds, &[])
    };
    assert_refused_unsent(Box::new(libsql("https://db.example.com")), "SELECT 1");
    assert_eq!(libsql("http://127.0.0.1:8080").statement_cost(), None);
}

/// `billed = off`, the person's word that a connection bills nothing by
/// the statement, lifts the spend gate: statements and samples run without
/// the spend power or confirmation. (SAFE-008, IFACE-015)
#[test]
fn billed_off_lifts_the_gate() {
    use gridpnt::backend::redis::Redis;
    let server = redis_mock::FakeRedis::start();
    let mut settings = server.settings();
    settings.serverless = true;
    let backend = Redis::from_config("cache".into(), &settings);
    assert!(backend.statement_cost().is_some());
    let mut unbilled = session(Box::new(backend), false).with_billed(Billed::Off);
    unbilled.run_query("GET greeting").unwrap();
    assert_eq!(server.commands().iter().filter(|a| a[0] == b"GET").count(), 1);

    // Samples too: Firestore learns fields from its documents unasked.
    use gridpnt::backend::firestore::{Access, Auth, Firestore};
    let server = gcp_mock::FakeGcp::start();
    let access = Access {
        tls: Default::default(),
        base_url: server.url.clone(),
        auth: Auth::Emulator(Some("Bearer owner")),
        trust_server_certificate: false,
    };
    let firestore = Firestore::new("app".into(), access, "p", "(default)", &[]).unwrap();
    let mut unbilled = session(Box::new(firestore), false).with_billed(Billed::Off);
    let (columns, note) = shown_columns(&mut unbilled, &["people"], json!({}));
    assert!(columns > 0 && note.is_none(), "sampled without spend or confirm");
}

/// A SQLite database that says its statements cost `cost`: a stand-in for
/// a connection on a remote host, which no loopback mock can be.
struct Priced {
    inner: gridpnt::backend::sqlite::Sqlite,
    cost: Option<Cost>,
}

impl Backend for Priced {
    fn label(&self) -> String {
        self.inner.label()
    }
    fn children(&mut self, path: &[String]) -> gridpnt::backend::Result<Vec<gridpnt::backend::CatalogNode>> {
        self.inner.children(path)
    }
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        self.inner.relation_sql(path)
    }
    fn query(
        &mut self,
        sql: &str,
        limits: &gridpnt::backend::Limits,
    ) -> gridpnt::backend::Result<gridpnt::backend::ResultSet> {
        self.inner.query(sql, limits)
    }
    fn canceller(&self) -> gridpnt::backend::Cancel {
        self.inner.canceller()
    }
    fn statement_cost(&self) -> Option<Cost> {
        self.cost
    }
}

fn priced(cost: Option<Cost>) -> (common::TempDb, Box<dyn Backend>) {
    let db = common::TempDb::new(1);
    let inner = gridpnt::backend::sqlite::Sqlite::open(&db.path).unwrap();
    (db, Box::new(Priced { inner, cost }))
}

/// At the command line only a recognised billed service asks for `--yes`:
/// a type a billed service speaks, on a remote host gridpnt does not
/// recognise, runs without asking there; an agent is still gated.
/// (SAFE-008, IFACE-015)
#[test]
fn the_command_line_asks_only_for_a_recognised_billed_service() {
    let (_db, unrecognised) = priced(Some(Cost::MayBe(billing::MAY_BE_POSTGRES)));
    session(unrecognised, false)
        .as_the_person()
        .run_query("SELECT 1")
        .unwrap();
    // An agent with the spend power goes ahead once it confirms.
    let (_db, unrecognised) = priced(Some(Cost::MayBe(billing::MAY_BE_POSTGRES)));
    let mut agent = session(unrecognised, true);
    assert!(agent.run_query("SELECT 1").is_err());
    agent.set_confirm(true);
    agent.run_query("SELECT 1").unwrap();

    let (_db, recognised) = priced(Some(Cost::Billed(billing::REDSHIFT_SERVERLESS)));
    let mut person = session(recognised, false).as_the_person();
    let refused = person.run_query("SELECT 1").unwrap_err();
    assert!(refused.as_str().contains("--yes"), "{refused}");
    person.set_confirm(true);
    person.run_query("SELECT 1").unwrap();
}

/// Over MCP an unrecognised remote host is refused in one sentence naming
/// the command that marks the connection `billed = off`. (SAFE-008)
#[test]
fn an_agent_is_told_the_command_that_marks_a_connection_unbilled() {
    use gridpnt::backend::redis::Redis;
    let server = redis_mock::FakeRedis::start();
    let mut settings = server.settings();
    settings.host = "cache.example.com".into();
    for spend in [false, true] {
        let backend = Redis::from_config("cache".into(), &settings);
        let mut agent = AgentSession::with_cache(
            Box::new(backend),
            "cache".into(),
            None,
            AgentPolicy::default(),
            CatalogCache::default(),
            AuditLog::disabled(),
        )
        .with_spend(spend);
        let refused = agent.run_query("GET k").unwrap_err();
        let text = refused.as_str();
        assert!(text.contains("`gridpnt config set cache --billed off`"), "{text}");
        assert!(!text.contains("  "), "no run of spaces: {text}");
        assert!(!text.trim_end_matches('.').contains(". "), "one sentence: {text}");
    }
    assert!(server.commands().iter().all(|a| a[0] != b"GET"));
}

/// `billed = on` makes any connection a billed service to the session,
/// and makes an unrecognised host a known one, so the person is asked too;
/// `billed = off` lifts both. (SAFE-008, IFACE-015)
#[test]
fn billed_on_makes_a_known_cost_of_any_connection() {
    for cost in [None, Some(Cost::MayBe(billing::MAY_BE_POSTGRES))] {
        let (_db, backend) = priced(cost);
        let refused = session(backend, false)
            .with_billed(Billed::On)
            .run_query("SELECT 1")
            .unwrap_err();
        assert!(refused.as_str().contains("needs the spend power"), "{refused}");
        let (_db, backend) = priced(cost);
        let refused = session(backend, false)
            .as_the_person()
            .with_billed(Billed::On)
            .run_query("SELECT 1")
            .unwrap_err();
        assert!(refused.as_str().contains("--yes"), "{refused}");
        let (_db, backend) = priced(cost);
        session(backend, false)
            .with_billed(Billed::Off)
            .run_query("SELECT 1")
            .unwrap();
    }
}

/// `billed = on` marks a connection as a billed service whatever its host,
/// so one reached by a private address is gated: `--yes` at the command
/// line. (SAFE-008, IFACE-015)
#[test]
fn billed_on_gates_a_connection_on_ones_own_host_at_the_command_line() {
    let db = common::TempDb::new(1);
    let home = std::env::temp_dir().join(format!("gridpnt-billed-on-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("connections.ini"),
        format!("[local]\ntype = sqlite\npath = {}\nbilled = on\n", db.path.display()).replace('\\', "/"),
    )
    .unwrap();
    let run = |extra: &[&str]| {
        let isolated = isolated::Isolated::new("spend-gate");
        isolated
            .gridpnt()
            .args(["query", "run", "local", "SELECT 1"])
            .args(extra)
            .env("GRIDPNT_HOME", &home)
            .output()
            .unwrap()
    };
    let refused = run(&[]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--yes"));
    let ran = run(&["--yes"]);
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    let _ = std::fs::remove_dir_all(&home);
}

/// The first listing of a path never cached sends the listing's commands,
/// so an agent could list paths it has not opened, one after another, for
/// free: on a billed connection it is asked for as a refresh is. An agent
/// needs the spend power and confirmation, and nothing is sent until it
/// has both; the person, `--yes`, for a recognised billed service only;
/// a host gridpnt does not recognise stops an agent alone; `billed = off`
/// lifts it, and a listing already cached costs nothing. (SAFE-008,
/// IFACE-015)
#[test]
fn the_first_listing_of_a_billed_connection_needs_spend_and_confirm() {
    use gridpnt::backend::redis::Redis;
    let server = redis_mock::FakeRedis::start();
    let open = || {
        let mut settings = server.settings();
        settings.serverless = true;
        Box::new(Redis::from_config("cache".into(), &settings)) as Box<dyn Backend>
    };
    let list = |session: &mut AgentSession, tool: &str, args: Json| {
        let op = operations::by_tool(tool).unwrap();
        operations::check_arguments(op, &args).unwrap();
        operations::run(session, op, &args)
    };
    let calls = [
        ("list_catalog", json!({})),
        ("search_catalog", json!({ "pattern": "greeting" })),
    ];
    for (tool, args) in &calls {
        for (spend, confirm) in [(false, false), (false, true), (true, false)] {
            let what = format!("{tool}: spend {spend}, confirm {confirm}");
            let mut agent = session(open(), spend);
            let sent = server.commands().len();
            let mut args = args.clone();
            args["confirm"] = json!(confirm);
            let refused = list(&mut agent, tool, args).unwrap_err();
            let text = refused.as_str();
            assert!(
                text.contains("the spend power") || text.contains("confirm: true"),
                "{what}: {text}"
            );
            assert_eq!(server.commands().len(), sent, "{what}: nothing sent");
        }
        // With both, it goes; once cached, it costs nothing to read again.
        let mut agent = session(open(), true);
        let mut confirmed = args.clone();
        confirmed["confirm"] = json!(true);
        let sent = server.commands().len();
        list(&mut agent, tool, confirmed).unwrap();
        assert!(server.commands().len() > sent, "{tool}: the confirmed listing was sent");
        list(&mut agent, "list_catalog", json!({})).unwrap();
    }

    // `show_table` on a path never listed is gated too.
    let (_db, billed) = priced(Some(Cost::Billed(billing::REDSHIFT_SERVERLESS)));
    let mut agent = session(billed, false);
    let refused = list(&mut agent, "show_table", json!({ "path": ["people"] })).unwrap_err();
    assert!(refused.as_str().contains("the spend power"), "{refused}");

    // `billed = off` lifts it.
    let mut unbilled = session(open(), false).with_billed(Billed::Off);
    list(&mut unbilled, "list_catalog", json!({})).unwrap();

    // The person: `--yes` for a recognised billed service, nothing for a
    // host gridpnt does not recognise, which stops an agent.
    let mut person = session(open(), false).as_the_person();
    let refused = list(&mut person, "list_catalog", json!({})).unwrap_err();
    assert!(refused.as_str().contains("--yes"), "{refused}");
    list(&mut person, "list_catalog", json!({ "confirm": true })).unwrap();
    let (_db, maybe) = priced(Some(Cost::MayBe(billing::MAY_BE_POSTGRES)));
    let mut person = session(maybe, false).as_the_person();
    list(&mut person, "list_catalog", json!({})).unwrap();
    let (_db, maybe) = priced(Some(Cost::MayBe(billing::MAY_BE_POSTGRES)));
    let mut agent = session(maybe, false);
    assert!(list(&mut agent, "list_catalog", json!({})).is_err());
    // A free database lists freely.
    let (_db, free) = priced(None);
    list(&mut session(free, false), "list_catalog", json!({})).unwrap();
}
