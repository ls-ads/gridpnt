//! Azure Table Storage against a loopback Table service. (DB-052)

#[path = "common/azuretable_mock.rs"]
mod azuretable_mock;
#[path = "common/http_mock.rs"]
mod http_mock;

use std::time::Duration;

use azuretable_mock::{CELL_SECRET, FakeTables, SAS, SERVER_SECRET, TABLE_SAS, TOKEN};
use gridpnt::backend::azuretable::{Auth, AzureTable, Credentials, NEEDS_TABLE};
use gridpnt::backend::{Backend, CatalogNode, Limits, NodeKind, Value};
use gridpnt::{config, exec};

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn names(nodes: &[CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

fn param<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

#[test]
fn the_catalog_lists_tables_across_pages_and_sampled_properties() {
    let server = FakeTables::start();
    let mut tables = server.backend(None);
    let listed = tables.children(&[]).unwrap();
    assert_eq!(names(&listed), ["five", "numbers", "people", "slow", "sparse", "vault"]);
    assert!(listed.iter().all(|n| n.kind == NodeKind::Table && n.has_children));
    let second = server
        .requests()
        .into_iter()
        .filter(|r| r.path.contains("/Tables"))
        .nth(1)
        .unwrap();
    assert_eq!(
        param(&azuretable_mock::params(&second.path), "NextTableName"),
        Some("slow")
    );
    let properties = tables.children(&["people".into()]).unwrap();
    let typed: Vec<(&str, &str)> = properties
        .iter()
        .map(|n| (n.name.as_str(), n.detail.as_str()))
        .collect();
    assert_eq!(
        typed,
        [
            ("PartitionKey", "Edm.String"),
            ("RowKey", "Edm.String"),
            ("Timestamp", "Edm.DateTime"),
            ("id", "Edm.Int32"),
            ("name", "Edm.String"),
            ("score", "Edm.Double"),
            ("photo", "Edm.Binary"),
            ("big", "Edm.Int64"),
        ]
    );
    assert_eq!(param(&server.last_query("people"), "$top"), Some("20"));
    // Pins are listed with no request; a SAS for one table cannot list
    // tables, so the connection's own table stands in.
    let before = server.requests().len();
    let mut pinned = AzureTable::new(
        "t".into(),
        server.credentials(Auth::Sas(SAS.into())),
        None,
        &["people".into()],
    );
    assert_eq!(names(&pinned.children(&[]).unwrap()), ["people"]);
    assert_eq!(server.requests().len(), before);
    let mut one = AzureTable::new(
        "t".into(),
        server.credentials(Auth::Sas(TABLE_SAS.into())),
        Some("people".into()),
        &[],
    );
    assert_eq!(names(&one.children(&[]).unwrap()), ["people"]);
    assert_eq!(
        tables.preview_sql(&["people".into()]).unwrap(),
        r#"{"table": "people"}"#
    );
    assert_eq!(
        tables.select_skeleton("\"people\"", &["\"name\"".into()]),
        r#"{"table": "people", "select": ["name"], "top": 100}"#
    );
}

#[test]
fn entities_are_typed_rows_fetched_page_by_page_one_past_the_cap() {
    let server = FakeTables::start();
    let mut tables = server.backend(Some("people"));
    let rs = exec::run_within(&mut tables, "{}", &limits(10)).unwrap();
    assert_eq!(
        rs.columns,
        [
            "PartitionKey",
            "RowKey",
            "Timestamp",
            "id",
            "name",
            "score",
            "photo",
            "big"
        ]
    );
    assert_eq!(
        rs.rows[0][3..],
        [
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Blob(2),
            Value::Integer(9_007_199_254_740_993)
        ]
    );
    assert_eq!(rs.rows[1][6..], [Value::Null, Value::Null]);
    // Twelve entities, four a page: $top asks for what is still wanted.
    let rs = exec::run_within(&mut tables, r#"{"table": "numbers"}"#, &limits(5)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    let pages: Vec<Vec<(String, String)>> = server
        .requests()
        .iter()
        .filter(|r| r.path.contains("/numbers()"))
        .map(|r| azuretable_mock::params(&r.path))
        .collect();
    assert_eq!(pages.len(), 2);
    assert_eq!(param(&pages[0], "$top"), Some("6"));
    assert_eq!(param(&pages[1], "$top"), Some("2"));
    assert_eq!(param(&pages[1], "NextPartitionKey"), Some("1!4!cA--"));
    assert_eq!(param(&pages[1], "NextRowKey"), Some("04"));
    let five = exec::run_within(&mut tables, r#"{"table": "five"}"#, &limits(5)).unwrap();
    assert_eq!((five.rows.len(), five.truncated), (5, false));
    // A row count of the user's own is kept, and is not a cut-off.
    let own = exec::run_within(&mut tables, r#"{"table": "numbers", "top": 3}"#, &limits(5)).unwrap();
    assert_eq!((own.rows.len(), own.truncated), (3, false));
    assert_eq!(param(&server.last_query("numbers"), "$top"), Some("3"));
    // An empty page that goes on is followed.
    let sparse = exec::run_within(&mut tables, r#"{"table": "sparse"}"#, &limits(5)).unwrap();
    assert_eq!(sparse.rows.len(), 2);
    // The filter and selected properties are sent as OData options.
    let text = r#"{"table": "people", "filter": "RowKey eq '1'", "select": ["name", "nothing"]}"#;
    let picked = exec::run_within(&mut tables, text, &limits(5)).unwrap();
    assert_eq!(picked.columns, ["name", "nothing"]);
    assert_eq!(picked.rows, [[Value::Text("Ada".into()), Value::Null]]);
    let sent = server.last_query("people");
    assert_eq!(param(&sent, "$filter"), Some("RowKey eq '1'"));
    assert_eq!(param(&sent, "$select"), Some("name,nothing"));
    // A query that names no table, on a connection without one.
    let mut bare = server.backend(None);
    assert_eq!(exec::run_within(&mut bare, "{}", &limits(5)).unwrap_err(), NEEDS_TABLE);
}

#[test]
fn a_bearer_token_is_sent_as_authorization_and_a_sas_in_the_url() {
    let server = FakeTables::start();
    let mut tables = AzureTable::new(
        "t".into(),
        server.credentials(Auth::Token(TOKEN.into())),
        Some("five".into()),
        &[],
    );
    exec::run_within(&mut tables, "{}", &limits(10)).unwrap();
    let request = server.requests().pop().unwrap();
    assert_eq!(request.header("authorization"), Some("Bearer test-token"));
    assert!(!request.path.contains("sig="));
    let mut sas = server.backend(Some("five"));
    exec::run_within(&mut sas, "{}", &limits(10)).unwrap();
    let request = server.requests().pop().unwrap();
    assert!(request.header("authorization").is_none());
    assert!(request.path.ends_with(SAS), "{}", request.path);
}

#[test]
fn errors_carry_a_fixed_prefix_and_never_the_sas() {
    let server = FakeTables::start();
    let mut tables = server.backend(None);
    let error = exec::run_within(&mut tables, r#"{"table": "nosuch"}"#, &limits(4)).unwrap_err();
    assert!(error.starts_with("[AzureTable TableNotFound] "), "{error}");
    assert!(!error.contains("RequestId"), "{error}");
    let error = exec::run_within(&mut tables, r#"{"table": "people", "filter": "Bad eq 1"}"#, &limits(4)).unwrap_err();
    assert!(error.starts_with("[AzureTable InvalidInput] "), "{error}");
    let wrong = "sv=2019-02-02&sp=r&sig=wrong";
    let mut stranger = AzureTable::new(
        "t".into(),
        server.credentials(Auth::Sas(wrong.into())),
        Some("people".into()),
        &[],
    );
    let error = exec::run_within(&mut stranger, "{}", &limits(4)).unwrap_err();
    assert!(error.starts_with("[AzureTable AuthenticationFailed] "), "{error}");
    assert!(!error.contains("sig=wrong"), "{error}");
    assert!(
        error.contains(SERVER_SECRET),
        "the raw message is kept outside privacy mode"
    );
}

#[test]
fn refused_queries_never_reach_the_server() {
    let server = FakeTables::start();
    let mut tables = server.backend(Some("people"));
    for text in [
        r#"{"table": "people", "PartitionKey": "a", "RowKey": "1"}"#,
        r#"{"table": "people", "filter": "startswith(Name, 'A')"}"#,
        r#"{"table": "people", "filter": "Name eq 'a'&$top=1"}"#,
        r#"{"table": "../Tables"}"#,
        "DELETE FROM people",
    ] {
        let error = exec::run_within(&mut tables, text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        let error = tables.query(text, &limits(4)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_one_of_the_allowed_ones() {
    let server = FakeTables::start();
    let mut tables = server.backend(None);
    tables.children(&[]).unwrap();
    tables.children(&["people".into()]).unwrap();
    exec::run_within(
        &mut tables,
        r#"{"table": "numbers", "filter": "RowKey eq '01'"}"#,
        &limits(4),
    )
    .unwrap();
    for request in server.requests() {
        assert_eq!(request.method, "GET", "{}", request.path);
        let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
        let table = path.strip_prefix("/devstoreaccount1/").unwrap_or("");
        assert!(
            table == "Tables"
                || (table.ends_with("()") && table[..table.len() - 2].bytes().all(|b| b.is_ascii_alphanumeric())),
            "{path}"
        );
        assert_eq!(request.header("x-ms-version"), Some("2019-02-02"));
        assert!(request.header("x-ms-date").is_some_and(|d| d.ends_with(" GMT")));
        for header in ["x-http-method-override", "x-method-override", "x-http-method"] {
            assert!(request.header(header).is_none());
        }
    }
}

#[test]
fn the_canary_in_an_entity_is_only_in_its_cell() {
    let server = FakeTables::start();
    let mut tables = server.backend(None);
    let rs = exec::run_within(&mut tables, r#"{"table": "vault"}"#, &limits(10)).unwrap();
    assert!(rs.columns.iter().all(|c| !c.contains(CELL_SECRET)));
    assert!(rs.rows.iter().flatten().any(|v| *v == Value::Text(CELL_SECRET.into())));
}

#[test]
fn connections_parse_and_keep_credentials_on_azure() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[t]\ntype = azuretable\naccount = mystorage\ntable = people\npin = people, orders\n").unwrap();
    let config::Kind::AzureTable(cfg) = &ok[0].kind else {
        panic!("not an Azure Table connection")
    };
    assert_eq!(cfg.host, "https://mystorage.table.core.windows.net");
    assert_eq!(cfg.table.as_deref(), Some("people"));
    assert_eq!(cfg.pins, ["people", "orders"]);
    let creds = Credentials::from_parts(cfg, Some("?sv=1&sig=x"), None).unwrap();
    assert_eq!(creds.base_url, "https://mystorage.table.core.windows.net");
    assert!(matches!(creds.auth, Auth::Sas(ref s) if s == "sv=1&sig=x"));
    let azurite = parse("[t]\ntype = azuretable\nhost = http://127.0.0.1:10002/devstoreaccount1\n").unwrap();
    let config::Kind::AzureTable(cfg) = &azurite[0].kind else {
        panic!("not an Azure Table connection")
    };
    assert!(matches!(
        Credentials::from_parts(cfg, None, None).unwrap().auth,
        Auth::None
    ));
    for (text, expected) in [
        ("[x]\ntype = azuretable\naccount = a1b\nsas = sv=1\n", "AZURE_TABLE_SAS"),
        (
            "[x]\ntype = azuretable\naccount = a1b\naccount_key = k\n",
            "AZURE_TABLE_SAS",
        ),
        (
            "[x]\ntype = azuretable\naccount = a1b\nconnection_string = c\n",
            "AZURE_TABLE_SAS",
        ),
        ("[x]\ntype = azuretable\naccount = a1b\nkey = k\n", "AZURE_TABLE_SAS"),
        (
            "[x]\ntype = azuretable\naccount = a1b\nwrite = on\n",
            "only reads from Azure Table Storage",
        ),
        ("[x]\ntype = azuretable\naccount = Bad_Name\n", "invalid `account`"),
        (
            "[x]\ntype = azuretable\naccount = a1b\nhost = https://h\n",
            "both `host` and `account`",
        ),
        ("[x]\ntype = azuretable\n", "needs `account"),
        (
            "[x]\ntype = azuretable\naccount = a1b\ntable = ../x\n",
            "not an Azure table name",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let elsewhere = parse("[t]\ntype = azuretable\nhost = https://tables.example.com\n").unwrap();
    let config::Kind::AzureTable(cfg) = &elsewhere[0].kind else {
        panic!("not an Azure Table connection")
    };
    let error = Credentials::from_parts(cfg, None, Some("t")).err().unwrap();
    assert!(error.contains("refusing to send"), "{error}");
}
