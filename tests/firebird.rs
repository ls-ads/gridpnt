//! Firebird against a loopback server speaking its wire protocol. (DB-054)

#[path = "common/firebird_mock.rs"]
mod firebird_mock;

use std::thread;
use std::time::Duration;

use firebird_mock::{FakeFirebird, Options, PASSWORD, SERVER_SECRET, USER, dpb_item};
use gridpnt::backend::firebird::Firebird;
use gridpnt::backend::firebird::srp::Plugin;
use gridpnt::backend::{Backend, Limits, NodeKind, RowLimit, Value};
use gridpnt::config;
use gridpnt::exec;

fn settings(server: &FakeFirebird) -> config::Firebird {
    config::Firebird {
        host: "127.0.0.1".into(),
        port: server.port,
        database: "/data/shop.fdb".into(),
        user: None,
        role: None,
        wire_crypt: true,
        pins: Vec::new(),
    }
}

fn open(server: &FakeFirebird) -> Firebird {
    Firebird::connect_with_password("fb".into(), &settings(server), Some("reader"), Some(PASSWORD)).unwrap()
}

fn cap(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn catalog_lists_relations_columns_and_keys() {
    let server = FakeFirebird::start();
    let mut fb = open(&server);
    let relations = fb.children(&[]).unwrap();
    let listed: Vec<(&str, NodeKind, &str)> = relations
        .iter()
        .map(|n| (n.name.as_str(), n.kind, n.detail.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("ADULTS", NodeKind::View, ""),
            ("PEOPLE", NodeKind::Table, "who we know"),
            ("people", NodeKind::Table, ""),
            ("we\"ird", NodeKind::Table, ""),
        ]
    );
    assert_eq!(fb.relation_sql(&["people".into()]).unwrap(), "\"people\"");
    let columns = fb.children(&["PEOPLE".into()]).unwrap();
    let columns: Vec<(&str, &str)> = columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(
        columns,
        [
            ("ID", "INTEGER pk not null"),
            ("NAME", "VARCHAR(50) not null"),
            ("SCORE", "DOUBLE PRECISION"),
            ("PHOTO", "BLOB SUB_TYPE BINARY"),
            ("PRICE", "NUMERIC(18,2)"),
        ]
    );
    // A declared foreign key shows on its column, pointing at the key it
    // references (CAT-004).
    let weird = fb.children(&["we\"ird".into()]).unwrap();
    let weird: Vec<(&str, &str)> = weird.iter().map(|c| (c.name.as_str(), c.detail.as_str())).collect();
    assert_eq!(weird, [("Mixed Case", "INTEGER fk -> PEOPLE.ID")]);
    assert_eq!(fb.relation_sql(&["we\"ird".into()]).unwrap(), "\"we\"\"ird\"");
    assert_eq!(fb.preview_sql(&["PEOPLE".into()]).unwrap(), "SELECT * FROM \"PEOPLE\"");
    // Firebird has no `LIMIT`: the `Y` key's query fetches the first rows,
    // and passes the read-only check.
    assert_eq!(fb.row_limit(), RowLimit::FetchFirst);
    let skeleton = fb.select_skeleton("\"PEOPLE\"", &["ID".into(), "NAME".into()]);
    assert_eq!(
        skeleton,
        "SELECT\n    ID,\n    NAME\nFROM \"PEOPLE\"\nFETCH FIRST 100 ROWS ONLY"
    );
    assert!(gridpnt::guard::classify(&skeleton).allowed_read_only(), "{skeleton}");
    // Names upper case and not reserved read as themselves.
    assert!(!fb.ident_needs_quoting("PRICE"));
    assert!(fb.ident_needs_quoting("Mixed") && fb.ident_needs_quoting("VALUE"));
    assert!(!fb.is_comparable_type("BLOB SUB_TYPE TEXT") && fb.is_comparable_type("INTEGER pk not null"));
}

#[test]
fn pins_limit_the_relations_listed() {
    let server = FakeFirebird::start();
    let mut cfg = settings(&server);
    cfg.pins = vec!["PEOPLE".into()];
    let mut fb = Firebird::connect_with_password("fb".into(), &cfg, Some(USER), Some(PASSWORD)).unwrap();
    let names: Vec<String> = fb.children(&[]).unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(names, ["PEOPLE"]);
}

#[test]
fn values_of_every_type_decode() {
    let server = FakeFirebird::start();
    let mut fb = open(&server);
    let result = exec::run(&mut fb, "SELECT all_types").unwrap();
    assert_eq!(
        result.column_types,
        [
            "SMALLINT",
            "BIGINT",
            "NUMERIC(18,2)",
            "NUMERIC(38,3)",
            "FLOAT",
            "DATE",
            "TIME",
            "TIMESTAMP",
            "BOOLEAN",
            "CHAR",
            "BINARY",
            "BLOB SUB_TYPE TEXT",
            "BLOB SUB_TYPE TEXT",
            "VARCHAR",
        ]
    );
    let row = &result.rows[0];
    assert_eq!(row[0], Value::Integer(-7));
    assert_eq!(row[1], Value::Integer(i64::MAX));
    assert_eq!(row[2], Value::Decimal("123.45".into()));
    assert_eq!(row[3], Value::Decimal("-1234.567".into()));
    assert_eq!(row[4], Value::Real(1.1));
    assert_eq!(row[5], Value::Text("2024-05-06".into()));
    assert_eq!(row[6], Value::Text("07:08:09.1234".into()));
    assert_eq!(row[7], Value::Text("2024-05-06 07:08:09.1234".into()));
    assert_eq!(row[8], Value::Text("true".into()));
    assert_eq!(row[9], Value::Text("ab   ".into()));
    assert_eq!(row[10], Value::Text("X'01020304'".into()));
    assert_eq!(row[11], Value::Text("first note héllo".into()));
    // A long text blob is cut at 32 KiB and says how long it was.
    match &row[12] {
        Value::Text(t) => {
            assert!(t.ends_with("… [50000 bytes]"), "{}", &t[t.len() - 40..]);
            assert!(t.len() < 33_000);
        }
        other => panic!("expected text, got {other:?}"),
    }
    // DECFLOAT arrives as the server's own text.
    assert_eq!(row[13], Value::Text("1E+30".into()));
}

#[test]
fn results_fetch_in_batches_until_one_past_the_cap() {
    let server = FakeFirebird::start();
    let mut fb = open(&server);
    let result = exec::run_within(&mut fb, "SELECT twelve_thousand", &cap(10_000)).unwrap();
    assert_eq!((result.rows.len(), result.truncated), (10_000, true));
    assert_eq!(result.rows[9_999], vec![Value::Integer(10_000)]);
    // Batches of at most 1,000 rows, never more than one past the cap.
    let fetches = server.fetches();
    assert!(fetches.iter().all(|n| *n <= 1000), "{fetches:?}");
    assert_eq!(fetches.iter().map(|n| *n as usize).sum::<usize>(), 10_001);
    let capped = exec::run_within(&mut fb, "SELECT many_rows", &cap(5)).unwrap();
    assert_eq!((capped.rows.len(), capped.truncated), (5, true));
    let exact = exec::run_within(&mut fb, "SELECT exact_five", &cap(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));
    // A trailing semicolon is not sent; Firebird's prepare refuses it.
    exec::run(&mut fb, "SELECT exact_five ;\n").unwrap();
    assert_eq!(server.prepared().last().unwrap(), "SELECT exact_five");
    assert_eq!(server.connections(), 1);
}

#[test]
fn blobs_are_read_in_batches_and_closed() {
    let server = FakeFirebird::start();
    let mut fb = open(&server);
    let result = exec::run(&mut fb, "SELECT blob_rows").unwrap();
    assert_eq!(result.rows.len(), 150);
    assert_eq!(result.rows[149][1], Value::Text(format!("row 149 {SERVER_SECRET}")));
    assert_eq!(server.open_blobs(), 0, "every blob handle is closed");
    assert_eq!(server.blobs_opened(), 150);
    // Only the blobs of rows kept are read.
    exec::run_within(&mut fb, "SELECT blob_rows", &cap(5)).unwrap();
    assert_eq!(server.blobs_opened(), 155);
}

#[test]
fn the_login_is_srp_and_a_wrong_or_missing_password_is_refused() {
    let server = FakeFirebird::start();
    let cfg = settings(&server);
    let error = Firebird::connect_with_password("fb".into(), &cfg, Some(USER), Some("nope"))
        .err()
        .unwrap();
    assert!(error.starts_with("[Firebird 335544472]"), "{error}");
    assert_eq!(server.failed_logins(), 1);
    let error = Firebird::connect_with_password("fb".into(), &cfg, Some(USER), None)
        .err()
        .unwrap();
    assert_eq!(
        error,
        "Firebird needs a password: set ISC_PASSWORD or FIREBIRD_PASSWORD"
    );
    let error = Firebird::connect_with_password("fb".into(), &cfg, None, Some(PASSWORD))
        .err()
        .unwrap();
    assert!(error.contains("ISC_USER"), "{error}");
    // The password is never in the attach parameters.
    let _fb = open(&server);
    for dpb in server.dpbs() {
        assert!(dpb_item(&dpb, 29).is_none());
        assert!(!String::from_utf8_lossy(&dpb).contains(PASSWORD));
    }
}

#[test]
fn every_cipher_and_protocol_version_works() {
    for (protocol, ciphers, expected) in [
        (13, vec!["Arc4"], "Arc4"),
        (16, vec!["ChaCha", "Arc4"], "ChaCha"),
        (17, vec!["ChaCha64", "ChaCha", "Arc4"], "ChaCha64"),
        (18, vec!["Arc4"], "Arc4"),
    ] {
        let server = FakeFirebird::start_with(Options {
            protocol,
            ciphers,
            ..Options::default()
        });
        let mut fb = open(&server);
        assert_eq!(fb.wire(), Some((Some(expected), protocol)));
        let result = exec::run(&mut fb, "SELECT typed_sample").unwrap();
        assert_eq!(result.rows[0][1], Value::Text("Ada".into()));
        assert_eq!(server.ciphers(), [expected]);
        // Only Firebird 4 and later are asked to send DECFLOAT and time
        // zones as text.
        let dpb = &server.dpbs()[0];
        assert_eq!(dpb_item(dpb, 93).is_some(), protocol >= 16, "protocol {protocol}");
        assert_eq!(dpb_item(dpb, 48).unwrap(), b"UTF8");
        assert_eq!(dpb_item(dpb, 74).unwrap(), b"gridpnt");
    }
}

#[test]
fn roles_are_folded_as_sql_folds_names() {
    // The server matches the role exactly as sent (checked live: a lower
    // case role was silently ignored), so gridpnt folds it first.
    let server = FakeFirebird::start();
    for (role, sent) in [("reporting", "REPORTING"), ("\"Mixed Role\"", "Mixed Role")] {
        let mut cfg = settings(&server);
        cfg.role = Some(role.into());
        Firebird::connect_with_password("fb".into(), &cfg, Some(USER), Some(PASSWORD)).unwrap();
        let dpbs = server.dpbs();
        assert_eq!(dpb_item(dpbs.last().unwrap(), 60).unwrap(), sent.as_bytes());
    }
}

#[test]
fn the_server_may_choose_srp_instead_of_srp256() {
    let server = FakeFirebird::start_with(Options {
        plugin: Plugin::Srp,
        ..Options::default()
    });
    let mut fb = open(&server);
    exec::run(&mut fb, "SELECT 1 FROM RDB$DATABASE").unwrap();
    assert_eq!(server.failed_logins(), 0);
}

#[test]
fn servers_older_than_firebird_3_are_refused_clearly() {
    let server = FakeFirebird::start_with(Options {
        protocol: 0,
        ..Options::default()
    });
    let error = Firebird::connect_with_password("fb".into(), &settings(&server), Some(USER), Some(PASSWORD))
        .err()
        .unwrap();
    assert!(error.contains("Firebird 3, 4 and 5"), "{error}");
}

#[test]
fn unencrypted_connections_need_the_setting_and_a_willing_server() {
    // A server that allows it, reached on this machine with `wire_crypt = off`.
    let server = FakeFirebird::start_with(Options {
        wire_crypt: 1,
        ..Options::default()
    });
    let mut cfg = settings(&server);
    cfg.wire_crypt = false;
    let mut fb = Firebird::connect_with_password("fb".into(), &cfg, Some(USER), Some(PASSWORD)).unwrap();
    assert_eq!(fb.wire(), Some((None, 17)));
    exec::run(&mut fb, "SELECT 1 FROM RDB$DATABASE").unwrap();
    // The proof went with the attach request; the password did not.
    let dpb = &server.dpbs()[0];
    assert!(dpb_item(dpb, 84).is_some() && dpb_item(dpb, 29).is_none());
    // Firebird's default, WireCrypt = Required, refuses it.
    let strict = FakeFirebird::start();
    let mut cfg = settings(&strict);
    cfg.wire_crypt = false;
    let error = Firebird::connect_with_password("fb".into(), &cfg, Some(USER), Some(PASSWORD))
        .err()
        .unwrap();
    assert!(error.starts_with("[Firebird 335545064]"), "{error}");
    // And a server with encryption off cannot serve gridpnt's default.
    let off = FakeFirebird::start_with(Options {
        wire_crypt: 0,
        ..Options::default()
    });
    let error = Firebird::connect_with_password("fb".into(), &settings(&off), Some(USER), Some(PASSWORD))
        .err()
        .unwrap();
    assert!(error.starts_with("[Firebird 335545064]"), "{error}");
}

#[test]
fn without_encryption_a_server_choosing_srp_gets_a_fresh_offer() {
    // The attach request cannot carry a public key, so when the server picks
    // `Srp` over the `Srp256` offered, gridpnt connects again offering `Srp`.
    let server = FakeFirebird::start_with(Options {
        wire_crypt: 1,
        plugin: Plugin::Srp,
        ..Options::default()
    });
    let mut cfg = settings(&server);
    cfg.wire_crypt = false;
    let mut fb = Firebird::connect_with_password("fb".into(), &cfg, Some(USER), Some(PASSWORD)).unwrap();
    exec::run(&mut fb, "SELECT 1 FROM RDB$DATABASE").unwrap();
    assert_eq!(server.connections(), 2);
    assert_eq!(server.failed_logins(), 0);
}

#[test]
fn a_server_that_skips_encryption_is_refused() {
    let server = FakeFirebird::start_with(Options {
        skip_encryption: true,
        ..Options::default()
    });
    let error = Firebird::connect_with_password("fb".into(), &settings(&server), Some(USER), Some(PASSWORD))
        .err()
        .unwrap();
    assert!(error.contains("did not start wire encryption"), "{error}");
    // Nothing was attached: the login never finished.
    assert!(server.dpbs().is_empty());
}

#[test]
fn the_server_timeout_keeps_the_connection_and_cancel_reconnects() {
    let server = FakeFirebird::start();
    let mut fb = open(&server);
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(200),
    };
    let error = exec::run_within(&mut fb, "SELECT slow_query", &short).unwrap_err();
    assert_eq!(error, "timed out after 0 s");
    assert_eq!(server.timeouts().last(), Some(&200));
    exec::run(&mut fb, "SELECT 1 FROM RDB$DATABASE").unwrap();
    assert_eq!(server.connections(), 1, "the server's own timeout keeps the connection");

    let cancel = fb.canceller();
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        cancel();
    });
    assert_eq!(exec::run(&mut fb, "SELECT slow_query").unwrap_err(), "cancelled");
    killer.join().unwrap();
    exec::run(&mut fb, "SELECT 1 FROM RDB$DATABASE").unwrap();
    assert_eq!(server.connections(), 2, "a cancelled connection is replaced");
}

#[test]
fn without_a_server_timeout_the_connection_is_given_up_and_replaced() {
    let server = FakeFirebird::start_with(Options {
        protocol: 13,
        ciphers: vec!["Arc4"],
        ..Options::default()
    });
    let mut fb = open(&server);
    let short = Limits {
        row_cap: 10,
        timeout: Duration::from_millis(150),
    };
    let error = exec::run_within(&mut fb, "SELECT slow_query", &short).unwrap_err();
    assert_eq!(error, "timed out after 0 s");
    assert!(server.timeouts().is_empty(), "protocol 13 carries no timeout");
    exec::run(&mut fb, "SELECT 1 FROM RDB$DATABASE").unwrap();
    assert_eq!(server.connections(), 2);
}

#[test]
fn statements_the_server_describes_as_more_than_a_select_are_refused() {
    let server = FakeFirebird::start();
    let mut fb = open(&server);
    let error = exec::run(&mut fb, "SELECT locked_rows").unwrap_err();
    assert!(
        error.starts_with("refused (read-only)") && error.contains("locks rows"),
        "{error}"
    );
    let error = exec::run(&mut fb, "SELECT with_param").unwrap_err();
    assert!(error.contains("? parameters"), "{error}");
    // The connection is still in step.
    exec::run(&mut fb, "SELECT exact_five").unwrap();
    assert_eq!(server.connections(), 1);
    // Every query ran in a read-only, read-committed transaction.
    let tpbs = server.tpbs();
    assert!(!tpbs.is_empty());
    assert!(tpbs.iter().all(|tpb| tpb == &[3, 8, 15, 17, 7]), "{tpbs:?}");
}

#[test]
fn the_backend_checks_sql_itself_and_never_sends_refused_statements() {
    let server = FakeFirebird::start();
    let mut fb = open(&server);
    for refused in [
        "DELETE FROM PEOPLE",
        "SELECT GEN_ID(SEQ1, 1) FROM RDB$DATABASE",
        "SELECT q'{'}', GEN_ID(SEQ1, 1), q'{'}' FROM RDB$DATABASE",
        "EXECUTE BLOCK AS BEGIN END",
        "SELECT * FROM PEOPLE WITH LOCK",
        "SELECT 1 FROM RDB$DATABASE; DELETE FROM PEOPLE",
    ] {
        let error = fb.query(refused, &cap(10)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{refused}: {error}");
    }
    assert!(server.prepared().is_empty(), "{:?}", server.prepared());
}

#[test]
fn errors_name_the_code_and_keep_the_connection() {
    let server = FakeFirebird::start();
    let mut fb = open(&server);
    let error = exec::run(&mut fb, "SELECT nope").unwrap_err();
    assert_eq!(
        error,
        format!("[Firebird 335544578] Dynamic SQL error; column unknown; NOPE {SERVER_SECRET}")
    );
    let error = exec::run(&mut fb, "SELECT bad_cast").unwrap_err();
    assert!(
        error.starts_with("[Firebird 335544334] cannot convert the string"),
        "{error}"
    );
    // An error when the cursor opens: the fetch sent with the execute is
    // answered too, and that answer is read.
    let error = exec::run(&mut fb, "SELECT fails_on_open").unwrap_err();
    assert!(error.starts_with("[Firebird 335544778]"), "{error}");
    exec::run(&mut fb, "SELECT exact_five").unwrap();
    assert_eq!(server.connections(), 1);
}

#[test]
fn connections_parse_and_refuse_secrets_writes_and_remote_plaintext() {
    let parse = |body: &str| config::connections(&config::parse_ini(&format!("[c]\n{body}")));
    let parsed =
        parse("type = firebird\nhost = db.example.com\ndatabase = shop\nuser = reader\nrole = REPORTING").unwrap();
    let config::Kind::Firebird(fb) = &parsed[0].kind else {
        panic!("not a Firebird connection: {:?}", parsed[0].kind);
    };
    assert_eq!(
        (
            fb.port,
            fb.database.as_str(),
            fb.user.as_deref(),
            fb.role.as_deref(),
            fb.wire_crypt
        ),
        (3050, "shop", Some("reader"), Some("REPORTING"), true)
    );
    let local = parse("type = firebird\nhost = 127.0.0.1\ndatabase = d\nwire_crypt = off").unwrap();
    assert!(matches!(&local[0].kind, config::Kind::Firebird(fb) if !fb.wire_crypt));
    for (body, needle) in [
        ("type = firebird\nhost = h\ndatabase = d\npassword = x", "ISC_PASSWORD"),
        (
            "type = firebird\nhost = h\ndatabase = d\nisc_password = x",
            "must not store secrets",
        ),
        (
            "type = firebird\nhost = h\ndatabase = d\nwrite = on",
            "only reads from Firebird",
        ),
        ("type = firebird\nhost = h\ndatabase = d\nport = big", "invalid `port`"),
        ("type = firebird\ndatabase = d", "needs `host"),
        ("type = firebird\nhost = h", "needs `database"),
        (
            "type = firebird\nhost = db.example.com\ndatabase = d\nwire_crypt = off",
            "only for a server on this machine",
        ),
        (
            "type = firebird\nhost = h\ndatabase = d\nwire_crypt = maybe",
            "invalid `wire_crypt`",
        ),
    ] {
        let error = parse(body).unwrap_err();
        assert!(error.contains(needle), "{body}: {error}");
    }
}
