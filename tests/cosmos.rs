//! Azure Cosmos DB for NoSQL against a loopback server that checks every
//! request's signature. (DB-023)

#[path = "common/cosmos_mock.rs"]
mod cosmos_mock;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use cosmos_mock::{EXPIRED_TOKEN, FakeCosmos, GOOD_TOKEN, SERVER_SECRET};
use gridpnt::backend::cosmos::{Cosmos, GUIDANCE};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::exec;

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

fn names(cosmos: &mut Cosmos, at: &[&str]) -> Vec<(String, NodeKind, String)> {
    cosmos
        .children(&path(at))
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.kind, n.detail))
        .collect()
}

#[test]
fn catalog_lists_databases_containers_and_sampled_fields() {
    let server = FakeCosmos::start();
    let mut cosmos = server.backend(None, None, &[]);
    let databases: Vec<String> = names(&mut cosmos, &[]).into_iter().map(|(n, ..)| n).collect();
    // The account's databases arrive in two pages.
    assert_eq!(databases, ["archive", "sales.eu", "shop"]);
    let containers = names(&mut cosmos, &["sales.eu"]);
    assert_eq!(
        containers,
        [
            (
                "orders".to_string(),
                NodeKind::Table,
                "partition key /region".to_string()
            ),
            (
                "returns".to_string(),
                NodeKind::Table,
                "partition key /tenantId, /userId".to_string()
            ),
        ]
    );
    let fields = names(&mut cosmos, &["shop", "people"]);
    let fields: Vec<(&str, &str)> = fields.iter().map(|(n, _, d)| (n.as_str(), d.as_str())).collect();
    assert_eq!(
        fields,
        [
            ("id", "string"),
            ("name", "string"),
            ("age", "number"),
            ("score", "number"),
            ("tags", "array"),
            ("address", "object"),
            ("byUser", "object"),
            ("active", "boolean"),
            ("_rid", "string"),
            ("_self", "string"),
            ("_etag", "string"),
            ("_attachments", "string"),
            ("_ts", "number"),
        ]
    );
    // Every request was signed (the server checks), with the same headers.
    let requests = server.requests();
    assert!(requests.iter().all(|r| r.headers["x-ms-version"] == "2018-12-31"
        && r.headers["accept"] == "application/json"
        && r.headers["authorization"].starts_with("type%3Dmaster%26ver%3D1.0%26sig%3D")));
    let sample = requests.iter().find(|r| r.method == "POST").unwrap();
    assert_eq!(sample.path, "/dbs/shop/colls/people/docs");
    assert_eq!(sample.query.as_deref(), Some("SELECT * FROM c"));
}

#[test]
fn a_configured_database_is_shown_without_listing_the_account() {
    let server = FakeCosmos::start();
    let mut cosmos = server.backend(Some("shop"), None, &[]);
    let databases: Vec<String> = names(&mut cosmos, &[]).into_iter().map(|(n, ..)| n).collect();
    assert_eq!(databases, ["shop"]);
    assert!(server.requests().is_empty());
}

#[test]
fn pins_limit_the_listing_and_pinned_containers_are_read_one_by_one() {
    let server = FakeCosmos::start();
    let mut cosmos = server.backend(None, None, &["sales.eu.orders", "archive", "shop.nowhere"]);
    let databases: Vec<String> = names(&mut cosmos, &[]).into_iter().map(|(n, ..)| n).collect();
    assert_eq!(databases, ["archive", "sales.eu", "shop"]);
    let orders = names(&mut cosmos, &["sales.eu"]);
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].0, "orders");
    // A pinned container that does not exist is left out.
    assert!(names(&mut cosmos, &["shop"]).is_empty());
    assert_eq!(names(&mut cosmos, &["archive"])[0].0, "old");
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert!(paths.contains(&"/dbs/sales.eu/colls/orders".to_string()), "{paths:?}");
    assert!(!paths.contains(&"/dbs/sales.eu/colls".to_string()), "{paths:?}");
    assert!(paths.contains(&"/dbs/archive/colls".to_string()), "{paths:?}");
}

#[test]
fn queries_run_in_the_named_container_and_send_only_the_query() {
    let server = FakeCosmos::start();
    let mut cosmos = server.backend(None, None, &[]);
    let result = exec::run(&mut cosmos, "-- container: shop/people\nSELECT * FROM c").unwrap();
    assert_eq!(&result.columns[..4], ["id", "name", "age", "score"]);
    assert_eq!(result.columns.last().unwrap(), "_ts");
    assert_eq!(result.rows[0][1], Value::Text("Ada".into()));
    assert_eq!(result.rows[0][4], Value::Text(r#"["math","engines"]"#.into()));
    assert_eq!(
        result.rows[0][5],
        Value::Text(r#"{"zip":"02139","city":"Cambridge"}"#.into())
    );
    let sent = server.requests().pop().unwrap();
    assert_eq!(sent.path, "/dbs/shop/colls/people/docs");
    // The container line is gridpnt's: Cosmos DB gets the query alone.
    assert_eq!(sent.query.as_deref(), Some("SELECT * FROM c"));
    assert_eq!(sent.headers["content-type"], "application/query+json");
    assert_eq!(sent.headers["x-ms-documentdb-isquery"], "True");
    assert_eq!(sent.headers["x-ms-documentdb-query-enablecrosspartition"], "True");
    assert!(!sent.headers.contains_key("x-ms-continuation"));

    // The one-line form, and the connection's own container.
    let mut defaults = server.backend(Some("shop"), Some("people"), &[]);
    let counted = exec::run(&mut defaults, "SELECT VALUE COUNT(1) FROM c").unwrap();
    assert_eq!(
        (counted.columns.as_slice(), counted.rows.as_slice()),
        (&["value".to_string()][..], &[vec![Value::Integer(2)]][..])
    );
    let one_line = exec::run(&mut defaults, "/* container: archive/old */ SELECT * FROM c").unwrap();
    assert_eq!(one_line.rows.len(), 1);
    assert_eq!(server.requests().pop().unwrap().path, "/dbs/archive/colls/old/docs");
    let named = exec::run(
        &mut defaults,
        "-- container: people\nSELECT c.name FROM c WHERE c.age > 50",
    )
    .unwrap();
    assert_eq!(named.rows, [vec![Value::Text("Grace".into())]]);
}

#[test]
fn results_page_through_continuations_to_one_past_the_cap() {
    let server = FakeCosmos::start();
    let mut cosmos = server.backend(Some("shop"), None, &[]);
    let many = "-- container: many\nSELECT * FROM c";
    let capped = exec::run_within(&mut cosmos, many, &limits(5)).unwrap();
    assert_eq!(capped.rows.len(), 5);
    assert!(capped.truncated);
    // Pages of three (the server's own limit) ask for no more than wanted.
    let asked: Vec<(String, bool)> = server
        .requests()
        .iter()
        .map(|r| {
            (
                r.headers["x-ms-max-item-count"].clone(),
                r.headers.contains_key("x-ms-continuation"),
            )
        })
        .collect();
    assert_eq!(asked, [("6".to_string(), false), ("3".to_string(), true)]);
    let continued = &server.requests()[1].headers["x-ms-continuation"];
    assert!(
        continued.starts_with(r#"{"token":"+RID:~bW9jaw==#RT:1#TRC:3""#),
        "{continued}"
    );

    let all = exec::run_within(&mut cosmos, many, &limits(100)).unwrap();
    assert_eq!(all.rows.len(), 20);
    assert!(!all.truncated);
    assert_eq!(all.rows[19][1], Value::Integer(20));
    let exact = exec::run_within(&mut cosmos, "-- container: exact\nSELECT * FROM c", &limits(5)).unwrap();
    assert_eq!(exact.rows.len(), 5);
    assert!(!exact.truncated);
    // Empty pages from partitions with no match are followed.
    let sparse = exec::run(&mut cosmos, "-- container: sparse\nSELECT * FROM c").unwrap();
    assert_eq!(sparse.rows.len(), 2);
}

#[test]
fn an_oversized_page_still_stops_one_past_the_cap() {
    // The vNext emulator answers ORDER BY with every result in one page.
    let server = FakeCosmos::start();
    server.as_emulator();
    let mut cosmos = server.backend(Some("shop"), Some("many"), &[]);
    let result = exec::run_within(&mut cosmos, "SELECT * FROM c ORDER BY c.i", &limits(10)).unwrap();
    assert_eq!(result.rows.len(), 10);
    assert!(result.truncated);
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn the_gateway_refusing_a_cross_partition_query_is_explained() {
    let server = FakeCosmos::start();
    let mut cosmos = server.backend(Some("shop"), Some("many"), &[]);
    let error = exec::run(&mut cosmos, "SELECT * FROM c ORDER BY c.i").unwrap_err();
    assert!(
        error.starts_with("[Cosmos CrossPartitionQuery] Cosmos DB's gateway cannot run ORDER BY"),
        "{error}"
    );
    assert!(
        error.contains("partition key") && !error.contains(SERVER_SECRET),
        "{error}"
    );
}

#[test]
fn errors_carry_a_safe_code_from_either_reply_shape() {
    let server = FakeCosmos::start();
    let mut cosmos = server.backend(Some("shop"), Some("people"), &[]);
    let emulator_shape = exec::run(&mut cosmos, "SELECT nonsense FROM c").unwrap_err();
    assert!(
        emulator_shape.starts_with("[Cosmos SC1001] Syntax error"),
        "{emulator_shape}"
    );
    let service_shape = exec::run(&mut cosmos, "SELECT c.missing.field FROM c").unwrap_err();
    assert!(
        service_shape.starts_with("[Cosmos SC2001] Identifier"),
        "{service_shape}"
    );
    assert!(!service_shape.contains("ActivityId"), "{service_shape}");
    let missing = exec::run(&mut cosmos, "-- container: shop/nowhere\nSELECT * FROM c").unwrap_err();
    assert!(missing.starts_with("[Cosmos NotFound] Resource Not Found"), "{missing}");
    // A key the server does not know: the signature does not match.
    let cfg = server.settings(Some("shop"), Some("people"), &[]);
    let creds = gridpnt::backend::cosmos::Credentials::from_parts(&cfg, Some("d3Jvbmcga2V5")).unwrap();
    let mut wrong = Cosmos::new("wrong".into(), creds, &cfg);
    let refused = exec::run(&mut wrong, "SELECT * FROM c").unwrap_err();
    assert!(refused.starts_with("[Cosmos Unauthorized]"), "{refused}");
}

#[test]
fn entra_tokens_are_fetched_when_needed_and_again_once_when_turned_down() {
    let server = FakeCosmos::start();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let mut cosmos = server.backend_with_tokens(move || {
        // The first token the CLI hands out has expired by the time it is used.
        Ok(match counter.fetch_add(1, Ordering::SeqCst) {
            0 => EXPIRED_TOKEN.to_string(),
            _ => GOOD_TOKEN.to_string(),
        })
    });
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "no token is fetched before it is needed"
    );
    assert_eq!(exec::run(&mut cosmos, "SELECT * FROM c").unwrap().rows.len(), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(exec::run(&mut cosmos, "SELECT * FROM c").unwrap().rows.len(), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 2, "a good token is kept");
    let sent = server.requests().pop().unwrap();
    assert_eq!(
        sent.headers["authorization"],
        format!("type%3Daad%26ver%3D1.0%26sig%3D{GOOD_TOKEN}")
    );
    // A token source that fails says why, and nothing is sent.
    let server = FakeCosmos::start();
    let mut none = server.backend_with_tokens(|| Err("no Cosmos DB credentials: COSMOS_KEY is not set".into()));
    assert!(
        exec::run(&mut none, "SELECT * FROM c")
            .unwrap_err()
            .contains("COSMOS_KEY")
    );
    assert!(server.requests().is_empty());
}

#[test]
fn guarded_text_comments_and_a_missing_container_never_reach_the_server() {
    let server = FakeCosmos::start();
    let mut bare = server.backend(None, None, &[]);
    for text in [
        "DELETE FROM c",
        "-- container: shop/people\nDELETE FROM c",
        "-- container: shop/people\u{2028}DELETE FROM c",
        "-- container: shop/people\nSELECT * FROM c; DELETE FROM c",
        "SELECT * FROM c WHERE c['id'] = '1'",
    ] {
        assert!(
            exec::run(&mut bare, text)
                .unwrap_err()
                .starts_with("refused (read-only)"),
            "{text}"
        );
        assert!(
            bare.query(text, &limits(5))
                .unwrap_err()
                .starts_with("refused (read-only)"),
            "{text}"
        );
    }
    for (text, expected) in [
        ("SELECT * FROM c", GUIDANCE[0]),
        ("-- container: people\nSELECT * FROM c", GUIDANCE[1]),
        ("-- container: a/b/c\nSELECT * FROM c", GUIDANCE[2]),
        ("-- container: shop/people\nSELECT * FROM c -- note", GUIDANCE[4]),
    ] {
        assert_eq!(exec::run(&mut bare, text).unwrap_err(), expected, "{text}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn previews_and_skeletons_run_in_the_container() {
    let server = FakeCosmos::start();
    let mut cosmos = server.backend(None, None, &[]);
    let preview = exec::preview(&mut cosmos, &path(&["shop", "people"])).unwrap();
    assert_eq!(preview.rows.len(), 2);
    let awkward = exec::preview(&mut cosmos, &path(&["shop", "we\"ird"])).unwrap();
    assert_eq!(awkward.rows.len(), 1);
    assert_eq!(server.requests().pop().unwrap().path, "/dbs/shop/colls/we%22ird/docs");
    let skeleton = gridpnt::worker::select_skeleton(&mut cosmos, None, &path(&["shop", "people"])).unwrap();
    assert!(
        skeleton.starts_with("-- container: shop/people\nSELECT\n    c.id,\n    c.name,"),
        "{skeleton}"
    );
    assert_eq!(exec::run(&mut cosmos, &skeleton).unwrap().rows.len(), 2);
}

#[test]
fn cancel_and_timeout_return_at_once_and_the_next_query_works() {
    let server = FakeCosmos::start();
    let mut cosmos = server.backend(Some("shop"), Some("people"), &[]);
    let cancel = cosmos.canceller();
    let started = Instant::now();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        cancel();
    });
    let error = exec::run(&mut cosmos, "-- container: slow\nSELECT * FROM c").unwrap_err();
    killer.join().unwrap();
    assert_eq!(error, "cancelled");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(150),
    };
    let error = exec::run_within(&mut cosmos, "-- container: slow\nSELECT * FROM c", &short).unwrap_err();
    assert!(error.starts_with("timed out"), "{error}");
    assert_eq!(
        exec::run(&mut cosmos, "SELECT VALUE 1").unwrap().rows,
        [vec![Value::Integer(1)]]
    );
}
