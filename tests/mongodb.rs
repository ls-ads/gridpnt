//! MongoDB wire, catalog and transport contract tests. (DB-008)
#[path = "common/dir.rs"]
mod dir;
#[path = "common/mongodb_mock.rs"]
mod mongodb_mock;

#[path = "common/isolated.rs"]
mod isolated;

use gridpnt::{
    backend::{Backend, Limits, NodeKind, Value, mongodb::MongoDb},
    config, exec, worker,
};
use mongodb_mock::{FakeMongo, Options};
use serde_json::{Value as Json, json};
use std::{fs, process::Stdio, time::Duration};

fn cap(n: usize) -> Limits {
    Limits {
        row_cap: n,
        timeout: Duration::from_secs(5),
    }
}

#[test]
fn queries_are_checked_again_before_opening_a_socket() {
    let server = FakeMongo::start();
    let mut db = server.backend();
    for text in ["db.people.drop()", r#"{"delete":"t"}"#, "db.a.aggregate([{$out:'b'}])"] {
        assert!(db.query(text, &cap(5)).unwrap_err().starts_with("refused (read-only)"));
    }
    assert_eq!(server.connections(), 0);
    assert!(!db.supports_sql_lsp() && !db.supports_sql_profiling());
}
#[test]
fn reads_send_typed_bson_with_client_owned_limits() {
    let server = FakeMongo::start();
    let mut db = server.backend();
    let q = "db.many.find({id:ObjectId('00112233445566778899aabb'),t:Timestamp(42,1),d:ISODate('1970-01-01'),s:/ab\\/c/i}).sort({id:1}).projection({id:1}).skip(1).limit(8)";
    let result = exec::run_within(&mut db, q, &cap(5)).unwrap();
    assert_eq!(result.rows.len(), 5);
    assert!(result.truncated);
    let log = server.requests();
    let find = &log.iter().find(|(op, _)| op == "find").unwrap().1;
    assert_eq!(find["batchSize"], 6);
    assert_eq!(find["$db"], "shop");
    assert_eq!(find["$readPreference"]["mode"], "secondaryPreferred");
    assert_eq!(find["readConcern"]["level"], "local");
    assert!((1..=5000).contains(&find["maxTimeMS"].as_i64().unwrap()));
    assert_eq!(find["skip"], 1);
    assert_eq!(find["limit"], 8);
    assert_eq!(find["projection"]["id"], 1);
    assert_eq!(find["filter"]["t"], json!({"$time":42,"$inc":1}));
    assert_eq!(find["filter"]["d"]["$date"], 0);
    assert_eq!(find["filter"]["s"]["$regex"], "ab/c");
    assert_eq!(find["filter"]["id"]["$oid"][1], 17);
    let more: Vec<_> = log
        .iter()
        .filter(|(n, _)| n == "getMore")
        .map(|(_, c)| c["batchSize"].as_i64().unwrap())
        .collect();
    assert_eq!(more, [4, 2]);
    assert_eq!(log.last().unwrap().0, "killCursors");
    assert_eq!(log.last().unwrap().1["cursors"][0], 99);
    let exact = exec::run_within(&mut db, "db.exact.find()", &cap(5)).unwrap();
    assert_eq!(exact.rows.len(), 5);
    assert!(!exact.truncated);
    assert_eq!(server.requests().last().unwrap().1["batchSize"], 1);
    for (q, truncated) in [("db.empty.find()", false), ("db.people.find()", true)] {
        let zero = exec::run_within(&mut db, q, &cap(0)).unwrap();
        assert!(zero.rows.is_empty());
        assert_eq!(zero.truncated, truncated);
    }
}
#[test]
fn heterogeneous_rows_counts_and_stats() {
    let server = FakeMongo::start();
    let mut db = server.backend();
    let r = exec::run(&mut db, "db.sparse.find()").unwrap();
    assert_eq!(r.columns, ["_id", "x", "alpha"]);
    assert_eq!(r.column_types, ["int", "int | string", "bool"]);
    assert_eq!(r.rows[0], [Value::Null, Value::Integer(1), Value::Null]);
    assert_eq!(r.rows[2][0], Value::Integer(3));
    assert_eq!(
        exec::run(&mut db, "db.people.countDocuments({})").unwrap().rows[0],
        [Value::Integer(0)]
    );
    assert_eq!(
        exec::run(&mut db, r#"{"count":"people"}"#).unwrap().rows[0],
        [Value::Integer(3)]
    );
    let r = exec::run_within(&mut db, "db.people.distinct('id')", &cap(2)).unwrap();
    assert!(r.truncated);
    assert_eq!(r.columns, ["value"]);
    assert_eq!(exec::run(&mut db, r#"{"dbStats":1}"#).unwrap().columns, ["size"]);
    assert_eq!(exec::run(&mut db, "db.getCollectionNames()").unwrap().columns, ["name"]);
}
#[test]
fn byte_cap_kills_a_live_cursor() {
    let server = FakeMongo::start();
    let mut db = server.backend();
    let r = exec::run(&mut db, "db.large.find()").unwrap();
    assert!(r.truncated);
    assert_eq!(r.rows.len(), 1);
    assert_eq!(server.requests().last().unwrap().0, "killCursors");
}
#[test]
fn catalog_pins_samples_and_cross_database_previews() {
    let server = FakeMongo::start();
    let mut db = server.backend();
    let nodes = db.children(&[]).unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].name, "shop");
    assert_eq!(nodes[0].kind, NodeKind::Schema);
    assert!(db.children(&["local".into()]).unwrap().is_empty());
    let nodes = db.children(&["shop".into()]).unwrap();
    assert!(nodes.iter().any(|n| n.name == "adults" && n.kind == NodeKind::View));
    let path = ["archive".into(), "we\"ird".into()];
    let skeleton = worker::select_skeleton(&mut db, None, &path).unwrap();
    let value: Json = serde_json::from_str(&skeleton).unwrap();
    assert_eq!(value["projection"]["_id"], 1);
    let relation = db.relation_sql(&path).unwrap();
    let literal = db.select_skeleton(&relation, &["a.b".into(), "$price".into()]);
    let command: Json = serde_json::from_str(&literal).unwrap();
    assert_eq!(command["aggregate"], "we\"ird");
    assert_eq!(
        command["pipeline"][1]["$replaceRoot"]["newRoot"]["$arrayToObject"]["$filter"]["cond"]["$in"][1]["$literal"],
        json!(["a.b", "$price"])
    );
    exec::run(&mut db, &literal).unwrap();
    exec::run(&mut db, &skeleton).unwrap();
    assert_eq!(server.requests().last().unwrap().1["$db"], "archive");
    let cols = db.children(&path).unwrap();
    assert_eq!(cols[0].name, "_id");
    assert!(cols.iter().any(|c| c.name == "b" && c.detail == "string | null"));
    let mut cfg = server.settings();
    cfg.pins = vec!["admin".into(), "shop.adults".into()];
    let mut pinned = MongoDb::from_config("p".into(), &cfg).unwrap();
    assert_eq!(pinned.children(&[]).unwrap().len(), 2);
    assert_eq!(pinned.children(&["shop".into()]).unwrap()[0].kind, NodeKind::View);
    assert!(pinned.children(&["shop".into(), "people".into()]).unwrap().is_empty());
    let requests = server.requests();
    let list = &requests.iter().find(|(k, _)| k == "listDatabases").unwrap().1;
    assert_eq!(list["authorizedDatabases"], true);
    assert_eq!(list["nameOnly"], true);
}
#[test]
fn chooses_a_readable_seed_and_rejects_the_wrong_replica_set() {
    let opts = Options {
        replica: Some("rs0"),
        ..Options::default()
    };
    let primary = FakeMongo::with(opts);
    let secondary = FakeMongo::with(Options {
        secondary: true,
        ..opts
    });
    let mut cfg = primary.settings();
    cfg.replica_set = Some("rs0".into());
    cfg.seeds.extend(secondary.settings().seeds);
    exec::run(&mut MongoDb::from_config("r".into(), &cfg).unwrap(), "db.people.find()").unwrap();
    assert_eq!(primary.requests().len(), 1);
    assert!(secondary.requests().iter().any(|(op, _)| op == "find"));
    cfg.replica_set = Some("other".into());
    assert!(
        exec::run(&mut MongoDb::from_config("r".into(), &cfg).unwrap(), "db.people.find()")
            .unwrap_err()
            .contains("replica set")
    );
}
#[test]
fn broken_frames_reconnect_and_negotiated_message_limit_is_observed() {
    let server = FakeMongo::start();
    let mut db = server.backend();
    assert!(exec::run(&mut db, "db.broken.find()").unwrap_err().contains("OP_MSG"));
    assert!(exec::run(&mut db, "db.people.find()").is_ok());
    assert_eq!(server.connections(), 2);
    let server = FakeMongo::with(Options {
        message_limit: Some(250),
        ..Options::default()
    });
    let err = exec::run(
        &mut server.backend(),
        &format!("db.a.find({{x:'{}'}})", "a".repeat(300)),
    )
    .unwrap_err();
    assert!(err.contains("size limit"));
    assert_eq!(server.requests().len(), 1);
}
#[test]
fn config_accepts_seed_ports_and_refuses_unsafe_settings() {
    let parse = |text: &str| config::connections(&config::parse_ini(&format!("[docs]\ntype = mongodb\n{text}")));
    let connections = parse("host = [::1]:27, localhost, other.example:29\nport=28").unwrap();
    let config::Kind::MongoDb(cfg) = &connections[0].kind else {
        panic!()
    };
    assert_eq!(
        cfg.seeds,
        [
            ("::1".into(), 27),
            ("localhost".into(), 28),
            ("other.example".into(), 29)
        ]
    );
    assert_eq!(cfg.database, "test");
    assert_eq!(cfg.auth_source, "admin");
    for k in ["password", "token", "mongodb_password", "passwd"] {
        let e = parse(&format!("host=localhost\n{k}=sensitive")).unwrap_err();
        assert!(e.contains("MONGODB_PASSWORD") && !e.contains("sensitive"));
    }
    assert!(
        parse("host=mongodb+srv://cluster.example")
            .unwrap_err()
            .contains("seed list")
    );
    assert!(
        parse("host=reader:sensitive@host")
            .unwrap_err()
            .contains("MONGODB_PASSWORD")
    );
    for settings in [
        "host=local\nwrite=on",
        "host=local:0",
        "host=local,",
        "host=[::1",
        "host=host/path",
    ] {
        assert!(parse(settings).is_err(), "{settings}");
    }
}

/// The subprocess gives every login its own password environment and uses the
/// binary's normal connection-opening path on Windows and Unix alike.
fn authenticated_query(server: &FakeMongo, password: &str, tls: bool, trust: bool) -> String {
    let mode = if tls { "require" } else { "prefer" };
    login_query(server, password, &format!("type=mongodb\nsslmode={mode}"), trust)
}

/// `authenticated_query` for a connection whose type (and any TLS setting)
/// is `kind`.
fn login_query(server: &FakeMongo, password: &str, kind: &str, trust: bool) -> String {
    let dir = dir::Dir::new(&format!("mongo-login-{}", server.port));
    fs::create_dir_all(dir.0.join("gridpnt")).unwrap();
    let trust = if trust { "on" } else { "off" };
    fs::write(dir.0.join("gridpnt/connections.ini"),format!("[docs]\n{kind}\nhost=127.0.0.1:{}\nuser=reader\nauth_source=accounts\ndatabase=shop\ntrust_server_certificate={trust}\n",server.port)).unwrap();
    let isolated = isolated::Isolated::new("mongodb");
    let mut cmd = isolated.gridpnt();
    for key in [
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
    ] {
        cmd.env(key, &dir.0);
    }
    // The person's own command line holds every power, so the rows come
    // back; an agent could be granted them only from the person's real
    // config folder, which a test cannot plant (IFACE-011).
    let out = cmd
        .args(["query", "run", "docs", "--sql", "db.people.find()", "--json"])
        .env("MONGODB_PASSWORD", password)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

#[test]
fn sha256_and_legacy_sha1_verify_both_proofs() {
    for legacy in [false, true] {
        let mechanism = if legacy { "SCRAM-SHA-1" } else { "SCRAM-SHA-256" };
        let server = FakeMongo::with(Options {
            legacy,
            mechanism,
            extra_exchange: legacy,
            ..Options::default()
        });
        let out = authenticated_query(&server, "pencil", false, false);
        assert!(out.contains("Ada"), "{out}");
        let log = server.requests();
        assert_eq!(log[0].1["saslSupportedMechs"], "accounts.reader");
        assert_eq!(log.iter().any(|(k, _)| k == "isMaster"), legacy);
        assert_eq!(
            log.iter().find(|(k, _)| k == "saslStart").unwrap().1["mechanism"],
            mechanism
        );
    }
    let opts = Options {
        mechanism: "SCRAM-SHA-256",
        ..Options::default()
    };
    let server = FakeMongo::with(opts);
    let out = authenticated_query(&server, "wrong password", false, false);
    assert!(out.contains("[MongoDB 18]") && !out.contains("wrong password"), "{out}");
    let server = FakeMongo::with(Options {
        bad_signature: true,
        ..opts
    });
    assert!(authenticated_query(&server, "pencil", false, false).contains("signature mismatch"));
    assert!(!server.requests().iter().any(|(k, _)| k == "find"));
}

/// Amazon DocumentDB 4.0 answers `isMaster` but not `hello`, logs in with
/// SCRAM-SHA-1 only, and requires TLS. (DB-036)
#[test]
fn documentdb_uses_tls_by_default_and_its_older_handshake() {
    let docdb = Options {
        legacy: true,
        mechanism: "SCRAM-SHA-1",
        extra_exchange: true,
        tls: true,
        ..Options::default()
    };
    let server = FakeMongo::with(docdb);
    let out = login_query(&server, "pencil", "type=documentdb", true);
    assert!(out.contains("Ada"), "{out}");
    let log = server.requests();
    assert!(log.iter().any(|(k, _)| k == "isMaster"));
    assert_eq!(
        log.iter().find(|(k, _)| k == "saslStart").unwrap().1["mechanism"],
        "SCRAM-SHA-1"
    );
    // Without TLS on the server, a DocumentDB connection does not fall back.
    let plain = FakeMongo::with(Options { tls: false, ..docdb });
    let refused = login_query(&plain, "pencil", "type=documentdb", true);
    assert!(refused.contains("TLS"), "{refused}");
    assert!(plain.requests().is_empty());
}

#[test]
fn tls_finishes_before_authentication_and_self_signed_trust_is_opt_in() {
    let server = FakeMongo::with(Options {
        tls: true,
        mechanism: "SCRAM-SHA-256",
        ..Options::default()
    });
    let refused = authenticated_query(&server, "pencil", true, false);
    // The test certificate signs itself and is marked as a CA: Windows
    // calls that an unknown issuer, the verifier on Linux and macOS a CA
    // used as the server's own certificate. Both refuse it as untrusted;
    // neither is about its name or its dates.
    assert!(
        matches!(
            gridpnt::backend::tls::certificate_refusal(&refused),
            Some(gridpnt::backend::tls::Refusal::UnknownIssuer | gridpnt::backend::tls::Refusal::Untrusted)
        ),
        "{refused}"
    );
    assert!(server.requests().is_empty());
    assert!(authenticated_query(&server, "pencil", true, true).contains("Ada"));
}

#[test]
fn the_server_observes_disconnect_on_cancel_and_deadline() {
    let server = FakeMongo::start();
    let mut db = server.backend();
    let cancel = db.canceller();
    let wait_for = |check: &dyn Fn() -> bool| {
        let start = std::time::Instant::now();
        while !check() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "mock did not observe the operation"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let (mut db, err) = std::thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let err = exec::run_within(&mut db, "db.slow.find()", &cap(1)).unwrap_err();
            (db, err)
        });
        wait_for(&|| server.requests().iter().any(|(name, _)| name == "find"));
        cancel();
        handle.join().unwrap()
    });
    assert_eq!(err, "cancelled");
    wait_for(&|| server.closed_reads() == 1);
    let limits = Limits {
        timeout: Duration::from_millis(150),
        row_cap: 1,
    };
    // Warm up the replacement socket so the short deadline applies to the read.
    exec::run(&mut db, "db.people.find()").unwrap();
    assert!(
        exec::run_within(&mut db, "db.slow.find()", &limits)
            .unwrap_err()
            .starts_with("timed out")
    );
    wait_for(&|| server.closed_reads() == 2);
    exec::run(&mut db, "db.people.find()").unwrap();
    assert_eq!(server.connections(), 3);
}
#[test]
fn ferretdb_lists_databases_without_authorized_databases() {
    let server = FakeMongo::with(Options {
        ferretdb: true,
        ..Options::default()
    });
    let mut db = server.backend();
    let nodes = db.children(&[]).unwrap();
    assert_eq!(nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["shop"]);
    // The first request asked for authorized databases; the retry did not.
    let lists: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|(name, _)| name == "listDatabases")
        .collect();
    assert_eq!(lists.len(), 2);
    assert!(lists[0].1.get("authorizedDatabases").is_some());
    assert!(lists[1].1.get("authorizedDatabases").is_none());
}

// DB-040: Azure Cosmos DB for MongoDB through the MongoDB backend, against
// replies shaped like it: wire version 8, the `globaldb` set name, and
// collection entries without a `type`. It browses and queries.
#[test]
fn cosmos_db_for_mongodb_browses_and_queries() {
    let server = FakeMongo::with(Options {
        cosmos: true,
        ..Options::default()
    });
    let mut db = server.backend();
    let databases: Vec<String> = db.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(databases, ["shop"]);
    let collections: Vec<String> = db
        .children(&["shop".into()])
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(collections, ["people"]);
    let rs = exec::run(&mut db, "db.people.find()").unwrap();
    assert!(!rs.rows.is_empty(), "{rs:?}");
    assert!(
        exec::run(&mut db, "db.people.drop()")
            .unwrap_err()
            .starts_with("refused")
    );
}
