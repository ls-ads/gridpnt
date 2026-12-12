//! SurrealDB, ArangoDB and CouchDB against loopback HTTP APIs. (DB-035)

#[path = "common/arangodb_mock.rs"]
mod arangodb_mock;
#[path = "common/couchdb_mock.rs"]
mod couchdb_mock;
#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/surrealdb_mock.rs"]
mod surrealdb_mock;

use std::thread;
use std::time::{Duration, Instant};

use arangodb_mock::FakeArango;
use couchdb_mock::FakeCouch;
use gridpnt::backend::docstore::{Credentials, DocStore};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config::{self, DocumentStore, SurrealAuthLevel};
use gridpnt::exec;
use surrealdb_mock::FakeSurreal;

fn open(store: DocumentStore, url: String, auth: &str, pins: &[&str]) -> DocStore {
    let creds = Credentials {
        tls: Default::default(),
        store,
        base_url: url,
        namespace: (store == DocumentStore::SurrealDb).then(|| "test".into()),
        database: match store {
            DocumentStore::SurrealDb => Some("test".into()),
            DocumentStore::ArangoDb => Some("_system".into()),
            DocumentStore::CouchDb => None,
        },
        auth_level: SurrealAuthLevel::Root,
        authorization: Some(auth.into()),
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    DocStore::new("docs".into(), creds, &pins)
}

fn surreal(server: &FakeSurreal) -> DocStore {
    open(DocumentStore::SurrealDb, server.url(), surrealdb_mock::AUTH, &[])
}

fn arango(server: &FakeArango) -> DocStore {
    open(DocumentStore::ArangoDb, server.url(), arangodb_mock::AUTH, &[])
}

fn couch(server: &FakeCouch) -> DocStore {
    open(DocumentStore::CouchDb, server.url(), couchdb_mock::AUTH, &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn names_and_details(nodes: &[gridpnt::backend::CatalogNode]) -> Vec<(String, String)> {
    nodes.iter().map(|n| (n.name.clone(), n.detail.clone())).collect()
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

// --- SurrealDB --------------------------------------------------------------

#[test]
fn surrealdb_lists_tables_and_fields_from_info_for() {
    let server = FakeSurreal::start();
    let mut s = surreal(&server);
    let tables = s.children(&[]).unwrap();
    assert!(tables.iter().all(|t| t.kind == NodeKind::Table && t.has_children));
    assert_eq!(
        names_and_details(&tables),
        pairs(&[
            ("people", "schemaless"),
            ("typed", "schemafull"),
            ("vault", "schemaless"),
            ("we\"ird", "schemaless")
        ])
    );
    // A schemafull table's fields come from their definitions.
    let typed = s.children(&["typed".into()]).unwrap();
    assert_eq!(
        names_and_details(&typed),
        pairs(&[("id", "record"), ("n", "int"), ("name", "string")])
    );
    // A schemaless table's fields come from a sample of its records.
    let people = s.children(&["people".into()]).unwrap();
    assert_eq!(
        names_and_details(&people),
        pairs(&[
            ("id", "string"),
            ("age", "integer"),
            ("name", "string"),
            ("tags", "array")
        ])
    );
    assert!(
        server
            .statements()
            .contains(&"SELECT * FROM `people` LIMIT 50".to_string())
    );
    let pinned = open(
        DocumentStore::SurrealDb,
        server.url(),
        surrealdb_mock::AUTH,
        &["people"],
    )
    .children(&[])
    .unwrap();
    assert_eq!(pinned.len(), 1);
}

#[test]
fn surrealdb_sends_the_namespace_and_database_and_cuts_at_the_cap() {
    let server = FakeSurreal::start();
    let mut s = surreal(&server);
    let rs = exec::run_within(&mut s, "SELECT * FROM numbers", &limits(5)).unwrap();
    assert_eq!(rs.columns, ["id", "n"]);
    assert_eq!(rs.rows.len(), 5);
    assert!(rs.truncated);
    assert_eq!(rs.rows[0], [Value::Text("numbers:1".into()), Value::Integer(1)]);
    let request = server.requests().pop().unwrap();
    assert_eq!(request.header("surreal-ns"), Some("test"));
    assert_eq!(request.header("surreal-db"), Some("test"));
    assert_eq!(request.header("authorization"), Some(surrealdb_mock::AUTH));
    // The server stops the query when gridpnt would stop waiting.
    let sent = String::from_utf8(request.body).unwrap();
    let ms: u64 = sent
        .strip_prefix("SELECT * FROM numbers TIMEOUT ")
        .and_then(|rest| rest.strip_suffix("ms"))
        .unwrap()
        .parse()
        .unwrap();
    assert!((9000..=10_000).contains(&ms), "{sent}");
    // A list of plain values becomes one column.
    let names = exec::run(&mut s, "SELECT VALUE name FROM people").unwrap();
    assert_eq!(names.columns, ["value"]);
    assert_eq!(names.rows[1][0], Value::Text("Grace".into()));
}

#[test]
fn surrealdb_errors_are_named_by_kind() {
    let server = FakeSurreal::start();
    let mut s = surreal(&server);
    let error = exec::run(&mut s, "SELECT * FROM nosuch").unwrap_err();
    assert!(
        error.starts_with("[SurrealDB NotFound] The table 'nosuch' does not exist"),
        "{error}"
    );
    let error = exec::run(&mut s, "SELECT FROM").unwrap_err();
    assert!(error.starts_with("[SurrealDB PARSE] Parse error"), "{error}");
    assert!(!error.contains("-->"), "only the first line: {error}");
    // The error is about what the user wrote, not the TIMEOUT gridpnt adds.
    assert!(error.contains("end of file") && !error.contains("TIMEOUT"), "{error}");
    let sent = server.statements();
    assert_eq!(sent[sent.len() - 1], "SELECT FROM");
    assert!(sent[sent.len() - 2].starts_with("SELECT FROM TIMEOUT "), "{sent:?}");
    // A query that cannot take the clause still runs.
    let rs = exec::run(&mut s, "SELECT * FROM clauseless").unwrap();
    assert_eq!(rs.rows.len(), 1);
    let mut wrong = open(DocumentStore::SurrealDb, server.url(), "Basic eDp5", &[]);
    let error = exec::run(&mut wrong, "SELECT * FROM people").unwrap_err();
    assert!(error.starts_with("[SurrealDB AUTH]"), "{error}");
}

#[test]
fn surrealdb_password_logins_name_where_the_user_is_defined() {
    let server = FakeSurreal::start();
    let login = |auth: &str, auth_level| {
        let creds = Credentials {
            tls: Default::default(),
            store: DocumentStore::SurrealDb,
            base_url: server.url(),
            namespace: Some("test".into()),
            database: Some("test".into()),
            auth_level,
            authorization: Some(auth.into()),
            trust_server_certificate: false,
        };
        exec::run(&mut DocStore::new("s".into(), creds, &[]), "INFO FOR DB")
    };
    assert!(login(surrealdb_mock::READER_AUTH, SurrealAuthLevel::Database).is_ok());
    let request = server.requests().pop().unwrap();
    assert_eq!(request.header("surreal-auth-ns"), Some("test"));
    assert_eq!(request.header("surreal-auth-db"), Some("test"));
    // A root login sends neither, and a database user cannot sign in as root.
    assert!(login(surrealdb_mock::AUTH, SurrealAuthLevel::Root).is_ok());
    assert_eq!(server.requests().pop().unwrap().header("surreal-auth-ns"), None);
    let error = login(surrealdb_mock::READER_AUTH, SurrealAuthLevel::Root).unwrap_err();
    assert!(error.starts_with("[SurrealDB AUTH]"), "{error}");
    // A token carries its own level.
    assert!(login("Bearer abc", SurrealAuthLevel::Database).is_err());
    assert_eq!(server.requests().pop().unwrap().header("surreal-auth-db"), None);
}

#[test]
fn surrealdb_refuses_writes_before_sending_anything() {
    let server = FakeSurreal::start();
    let mut s = surreal(&server);
    for text in [
        "DELETE person",
        "SELECT * FROM (CREATE person)",
        "LET $x = 1",
        "SELECT * FROM a; DELETE b",
    ] {
        let error = exec::run(&mut s, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        // The backend checks again when called directly.
        assert!(
            s.query(text, &limits(5))
                .unwrap_err()
                .starts_with("refused (read-only)")
        );
    }
    assert!(server.requests().is_empty());
}

#[test]
fn surrealdb_stops_waiting_at_the_timeout() {
    let server = FakeSurreal::start();
    let mut s = surreal(&server);
    let started = Instant::now();
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(300),
    };
    let error = exec::run_within(&mut s, "SELECT * FROM slow", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(exec::run(&mut s, "INFO FOR DB").is_ok());
    assert_eq!(server.statements().last().unwrap(), "INFO FOR DB");
}

// --- ArangoDB ---------------------------------------------------------------

#[test]
fn arangodb_lists_collections_and_samples_their_fields() {
    let server = FakeArango::start();
    let mut a = arango(&server);
    let collections = a.children(&[]).unwrap();
    assert_eq!(
        names_and_details(&collections),
        pairs(&[
            ("knows", "edge"),
            ("people", "document"),
            ("vault", "document"),
            ("we\"ird", "document")
        ])
    );
    let fields = a.children(&["people".into()]).unwrap();
    assert_eq!(
        names_and_details(&fields),
        pairs(&[
            ("_id", "string"),
            ("_key", "string"),
            ("_rev", "string"),
            ("age", "integer"),
            ("name", "string"),
            ("tags", "array")
        ])
    );
    assert!(fields.iter().all(|f| f.kind == NodeKind::Column));
    // The collection name travels as a bind parameter, never in the text.
    let sample = server.cursors().pop().unwrap();
    assert_eq!(sample["bindVars"]["@c"], "people");
    assert!(
        sample["query"]
            .as_str()
            .unwrap()
            .ends_with("FOR d IN @@c LIMIT 50 RETURN d")
    );
    let pinned = open(DocumentStore::ArangoDb, server.url(), arangodb_mock::AUTH, &["vault"])
        .children(&[])
        .unwrap();
    assert_eq!(pinned.len(), 1);
}

#[test]
fn arangodb_reads_batches_only_to_one_row_past_the_cap() {
    let server = FakeArango::start();
    let mut a = arango(&server);
    // Batches of four: two are needed for eight rows; the cursor is then deleted.
    let rs = exec::run_within(&mut a, "FOR n IN numbers RETURN n", &limits(7)).unwrap();
    assert_eq!(rs.rows.len(), 7);
    assert!(rs.truncated);
    assert_eq!(rs.columns, ["_id", "_key", "n"]);
    let first = server.cursors().pop().unwrap();
    assert_eq!(first["batchSize"], 8);
    assert!(first["query"].as_str().unwrap().starts_with("/* gridpnt:"), "{first}");
    let runtime = first["options"]["maxRuntime"].as_f64().unwrap();
    assert!((9.0..=10.0).contains(&runtime), "{runtime}");
    let paths: Vec<String> = server
        .requests()
        .iter()
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    assert_eq!(paths.len(), 3, "{paths:?}");
    assert!(paths[1].starts_with("POST /_db/_system/_api/cursor/"), "{paths:?}");
    assert_eq!(server.deleted().len(), 1);
    // All rows fit: every batch is read and nothing is left to delete.
    let rs = exec::run_within(&mut a, "FOR n IN numbers RETURN n", &limits(20)).unwrap();
    assert_eq!(rs.rows.len(), 10);
    assert!(!rs.truncated);
    assert_eq!(server.deleted().len(), 1);
}

#[test]
fn arangodb_errors_carry_the_error_number() {
    let server = FakeArango::start();
    let mut a = arango(&server);
    let error = exec::run(&mut a, "FOR x IN nosuch RETURN x").unwrap_err();
    assert!(
        error.starts_with("[ArangoDB 1203] AQL: collection or view not found"),
        "{error}"
    );
    let error = exec::run(&mut a, "FOR u IN").unwrap_err();
    assert!(error.starts_with("[ArangoDB 1501] syntax error"), "{error}");
    let mut wrong = open(DocumentStore::ArangoDb, server.url(), "Basic eDp5", &[]);
    let error = exec::run(&mut wrong, "RETURN 1").unwrap_err();
    assert!(error.starts_with("[ArangoDB http_401]"), "{error}");
}

#[test]
fn arangodb_cancel_and_timeout_kill_the_query_on_the_server() {
    let server = FakeArango::start();
    let mut a = arango(&server);
    let cancel = a.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel();
    });
    assert_eq!(exec::run(&mut a, "FOR s IN slow RETURN s").unwrap_err(), "cancelled");
    killer.join().unwrap();
    assert!(http_mock::wait_until(|| server.killed() == 1), "no kill after cancel");
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(300),
    };
    let error = exec::run_within(&mut a, "FOR s IN slow RETURN s", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert!(http_mock::wait_until(|| server.killed() == 2), "no kill after timeout");
    assert!(exec::run(&mut a, "RETURN 1").is_ok());
}

#[test]
fn arangodb_refuses_data_modification_before_sending_anything() {
    let server = FakeArango::start();
    let mut a = arango(&server);
    for text in [
        "FOR u IN users REMOVE u IN users",
        "INSERT { a: 1 } INTO users",
        "SELECT * FROM users",
        "RETURN 1; RETURN 2",
    ] {
        let error = exec::run(&mut a, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        assert!(
            a.query(text, &limits(5))
                .unwrap_err()
                .starts_with("refused (read-only)")
        );
    }
    assert!(server.requests().is_empty());
}

// --- CouchDB ----------------------------------------------------------------

#[test]
fn couchdb_lists_databases_and_samples_their_fields() {
    let server = FakeCouch::start();
    let mut c = couch(&server);
    let databases: Vec<String> = c.children(&[]).unwrap().into_iter().map(|d| d.name).collect();
    assert_eq!(databases, ["numbers", "people", "slow", "typed", "vault", "we(ird)"]);
    let fields = c.children(&["people".into()]).unwrap();
    assert_eq!(
        names_and_details(&fields),
        pairs(&[
            ("_id", "string"),
            ("_rev", "string"),
            ("age", "integer"),
            ("name", "string")
        ])
    );
    let pinned = open(DocumentStore::CouchDb, server.url(), couchdb_mock::AUTH, &["people"])
        .children(&[])
        .unwrap();
    assert_eq!(pinned.len(), 1);
}

#[test]
fn couchdb_lists_the_configured_databases_for_a_user_who_is_not_an_admin() {
    let server = FakeCouch::start();
    let reader = |database: Option<&str>, pins: &[&str]| {
        let creds = Credentials {
            tls: Default::default(),
            store: DocumentStore::CouchDb,
            base_url: server.url(),
            namespace: None,
            database: database.map(str::to_string),
            auth_level: SurrealAuthLevel::Root,
            authorization: Some(couchdb_mock::READER_AUTH.into()),
            trust_server_certificate: false,
        };
        let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
        DocStore::new("couch".into(), creds, &pins)
    };
    let names = |nodes: Vec<gridpnt::backend::CatalogNode>| nodes.into_iter().map(|n| n.name).collect::<Vec<_>>();
    assert_eq!(names(reader(Some("people"), &[]).children(&[]).unwrap()), ["people"]);
    assert_eq!(
        names(reader(Some("people"), &["people", "orders"]).children(&[]).unwrap()),
        ["orders", "people"]
    );
    assert_eq!(names(reader(None, &["people"]).children(&[]).unwrap()), ["people"]);
    let error = reader(None, &[]).children(&[]).unwrap_err();
    assert!(
        error.starts_with("[CouchDB unauthorized]") && error.contains("`database`"),
        "{error}"
    );
    // A wrong password is not taken for a user who may not list databases.
    let creds = Credentials {
        tls: Default::default(),
        store: DocumentStore::CouchDb,
        base_url: server.url(),
        namespace: None,
        database: Some("people".into()),
        auth_level: SurrealAuthLevel::Root,
        authorization: Some("Basic eDp5".into()),
        trust_server_certificate: false,
    };
    let error = DocStore::new("couch".into(), creds, &[]).children(&[]).unwrap_err();
    assert_eq!(error, "[CouchDB unauthorized] Name or password is incorrect.");
    let fields = reader(Some("people"), &[]).children(&["people".into()]).unwrap();
    assert!(fields.iter().any(|f| f.name == "name"));
}

#[test]
fn couchdb_finds_ask_for_one_document_past_the_cap() {
    let server = FakeCouch::start();
    let mut c = couch(&server);
    let rs = exec::run_within(&mut c, r#"{"database": "numbers", "selector": {}}"#, &limits(5)).unwrap();
    assert_eq!(rs.rows.len(), 5);
    assert!(rs.truncated);
    let (path, body) = server.finds().pop().unwrap();
    assert_eq!(path, "/numbers/_find");
    // `database` is gridpnt's own key and is not sent.
    assert_eq!(body, serde_json::json!({"selector": {}, "limit": 6}));
    // A smaller limit of the query's own is kept.
    let rs = exec::run_within(
        &mut c,
        r#"{"database": "numbers", "selector": {}, "limit": 3}"#,
        &limits(5),
    )
    .unwrap();
    assert_eq!(rs.rows.len(), 3);
    assert!(!rs.truncated);
    assert_eq!(server.finds().pop().unwrap().1["limit"], 3);
}

#[test]
fn couchdb_uses_the_connection_database_when_the_find_names_none() {
    let server = FakeCouch::start();
    let mut c = couch(&server);
    let error = exec::run(&mut c, r#"{"selector": {}}"#).unwrap_err();
    assert!(error.contains("which database"), "{error}");
    let creds = Credentials {
        tls: Default::default(),
        store: DocumentStore::CouchDb,
        base_url: server.url(),
        namespace: None,
        database: Some("people".into()),
        auth_level: SurrealAuthLevel::Root,
        authorization: Some(couchdb_mock::AUTH.into()),
        trust_server_certificate: false,
    };
    let mut c = DocStore::new("couch".into(), creds, &[]);
    let rs = exec::run(&mut c, r#"{"selector": {"age": {"$gt": 1}}, "fields": ["name"]}"#).unwrap();
    assert_eq!(rs.columns, ["_id", "_rev", "age", "name"]);
    assert_eq!(server.finds().pop().unwrap().0, "/people/_find");
}

#[test]
fn couchdb_errors_carry_couchdbs_error_name() {
    let server = FakeCouch::start();
    let mut c = couch(&server);
    let error = exec::run(&mut c, r#"{"database": "nosuch", "selector": {}}"#).unwrap_err();
    assert!(
        error.starts_with("[CouchDB not_found] Database does not exist"),
        "{error}"
    );
    let mut wrong = open(DocumentStore::CouchDb, server.url(), "Basic eDp5", &[]);
    let error = exec::run(&mut wrong, r#"{"database": "people", "selector": {}}"#).unwrap_err();
    assert!(error.starts_with("[CouchDB unauthorized]"), "{error}");
}

#[test]
fn couchdb_refuses_anything_but_one_find_before_sending_anything() {
    let server = FakeCouch::start();
    let mut c = couch(&server);
    for text in [
        "SELECT * FROM people",
        r#"{"database": "people", "selector": {}, "docs": []}"#,
        r#"{"database": "../_users", "selector": {}}"#,
        r#"{"selector": {}} {"selector": {}}"#,
    ] {
        let error = exec::run(&mut c, text).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
    }
    assert!(server.requests().is_empty());
}

// --- Settings ---------------------------------------------------------------

#[test]
fn connections_parse_and_refuse_secrets_and_writes() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[s]\ntype = surrealdb\nhost = localhost\nnamespace = app\ndatabase = main\nuser = root\n").unwrap();
    let config::Kind::Documents(s) = &ok[0].kind else {
        panic!("not a document store")
    };
    assert_eq!(s.store, DocumentStore::SurrealDb);
    assert_eq!(
        (s.namespace.as_deref(), s.database.as_deref()),
        (Some("app"), Some("main"))
    );
    assert_eq!(s.auth_level, SurrealAuthLevel::Root);
    let ok = parse("[s]\ntype = surreal\nhost = h\nns = a\ndb = b\nuser = r\nauth_level = DB\n").unwrap();
    assert!(matches!(&ok[0].kind, config::Kind::Documents(s) if s.auth_level == SurrealAuthLevel::Database));
    let ok = parse("[a]\ntype = arangodb\nhost = localhost\n").unwrap();
    let config::Kind::Documents(a) = &ok[0].kind else {
        panic!("not a document store")
    };
    assert_eq!(a.database.as_deref(), Some("_system"));
    let ok = parse("[c]\ntype = couch\nhost = localhost\ndatabase = people\n").unwrap();
    assert!(matches!(&ok[0].kind, config::Kind::Documents(c) if c.store == DocumentStore::CouchDb));

    let refused = |text: &str, expected: &str| {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    };
    refused("[s]\ntype = surrealdb\nhost = h\ndatabase = d\n", "namespace");
    refused(
        "[s]\ntype = surrealdb\nhost = h\nnamespace = n\ndatabase = d\nauth_level = scope\n",
        "auth_level",
    );
    refused(
        "[a]\ntype = arangodb\nhost = h\nauth_level = database\n",
        "SurrealDB setting",
    );
    refused(
        "[s]\ntype = surrealdb\nhost = h\nnamespace = n\ndatabase = d\npassword = p\n",
        "SURREALDB_PASSWORD",
    );
    refused("[a]\ntype = arangodb\nhost = h\ntoken = t\n", "ARANGO_TOKEN");
    refused(
        "[c]\ntype = couchdb\nhost = h\ndatabase = Bad\n",
        "not a CouchDB database name",
    );
    refused("[c]\ntype = couchdb\nhost = h\nwrite = on\n", "only reads");
}

#[test]
fn plain_http_goes_only_to_this_machine() {
    let parse = |text: &str| config::connections(&config::parse_ini(text)).unwrap();
    let remote = parse("[a]\ntype = arangodb\nhost = http://arango.example.com\n");
    let config::Kind::Documents(cfg) = &remote[0].kind else {
        panic!("not a document store")
    };
    let error = DocStore::from_config("a".into(), cfg).err().unwrap();
    assert!(error.contains("sslmode"), "{error}");
    let local = parse("[a]\ntype = arangodb\nhost = http://127.0.0.1\n");
    let config::Kind::Documents(cfg) = &local[0].kind else {
        panic!("not a document store")
    };
    assert!(DocStore::from_config("a".into(), cfg).is_ok());
}

#[test]
fn document_stores_offer_neither_sql_completion_nor_sql_profiling() {
    use gridpnt::guard::QueryLanguage;
    for (store, language) in [
        (DocumentStore::SurrealDb, QueryLanguage::SurrealQl),
        (DocumentStore::ArangoDb, QueryLanguage::Aql),
        (DocumentStore::CouchDb, QueryLanguage::Mango),
    ] {
        let backend = open(store, "http://127.0.0.1:1".into(), "Basic eDp5", &[]);
        assert_eq!(backend.query_language(), language);
        assert!(!backend.supports_sql_lsp() && !backend.supports_sql_profiling());
    }
}
