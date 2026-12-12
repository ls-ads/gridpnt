//! Google Sheets against a loopback Sheets API. (DB-049)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/spreadsheet_mock.rs"]
mod spreadsheet_mock;

use std::time::Duration;

use gridpnt::backend::cloud_auth::GcpTokenSource;
use gridpnt::backend::sheets::{Access, Auth, Sheets};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use spreadsheet_mock::{FakeSheets, SERVER_SECRET, SPREADSHEET, TOKEN, decode, split_query};

fn open(server: &FakeSheets, header: bool, pins: &[&str]) -> Sheets {
    let access = Access {
        tls: Default::default(),
        base_url: server.url(),
        auth: Auth::Google(GcpTokenSource::Bearer(TOKEN.into())),
        trust_server_certificate: false,
    };
    let pins: Vec<String> = pins.iter().map(|p| p.to_string()).collect();
    Sheets::new("budget".into(), access, SPREADSHEET, header, &pins).unwrap()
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

/// The decoded range of the last values request.
fn last_range(server: &FakeSheets) -> String {
    let request = server.requests().pop().unwrap();
    let (path, _) = split_query(&request.path);
    decode(path.rsplit_once("/values/").unwrap().1)
}

#[test]
fn the_catalog_lists_grid_sheets_and_their_header_cells() {
    let server = FakeSheets::start();
    let mut sheets = open(&server, true, &[]);
    let listed = sheets.children(&[]).unwrap();
    assert_eq!(
        names(&listed),
        [
            "people", "numbers", "five", "slow", "we'ird", "vault", "gaps", "archive"
        ]
    );
    assert!(listed.iter().all(|n| n.kind == NodeKind::Table && n.has_children));
    assert_eq!(listed[0].detail, "1000 rows × 26 columns");
    assert!(listed[7].detail.ends_with("hidden"));
    let columns = sheets.children(&["people".into()]).unwrap();
    assert_eq!(names(&columns), ["id", "name", "score", "photo", "nothing"]);
    assert_eq!(columns[2].detail, "C");
    assert!(columns.iter().all(|n| n.kind == NodeKind::Column));
    assert_eq!(last_range(&server), "'people'!1:1");
    // Without a header the columns are the grid's letters.
    let mut letters = open(&server, false, &[]);
    let columns = letters.children(&["people".into()]).unwrap();
    assert_eq!(columns.len(), 26);
    assert_eq!((columns[0].name.as_str(), columns[25].name.as_str()), ("A", "Z"));
    let mut pinned = open(&server, true, &["five", "vault"]);
    assert_eq!(names(&pinned.children(&[]).unwrap()), ["five", "vault"]);
    // The catalog holds stored values, so it is never written to disk.
    assert_eq!(sheets.cache_name(), None);
}

#[test]
fn ranges_read_typed_cells_under_a_header() {
    let server = FakeSheets::start();
    let mut sheets = open(&server, true, &[]);
    let rs = exec::run_within(&mut sheets, "people!A1:E2", &limits(10)).unwrap();
    assert_eq!(rs.columns, ["id", "name", "score", "photo", "nothing"]);
    assert_eq!(
        rs.rows,
        [[
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Null,
            Value::Null
        ]]
    );
    assert!(!rs.truncated);
    assert_eq!(last_range(&server), "'people'!A1:E2");
    // A quoted name, and columns from the middle of the sheet.
    let rs = exec::run_within(&mut sheets, "'we''ird'!A:A", &limits(10)).unwrap();
    assert_eq!((rs.columns.clone(), rs.rows.len()), (vec!["x".to_string()], 1));
    // Leading empty rows stay, as positions; the header is the range's first row.
    let rs = exec::run_within(&mut sheets, "gaps!B3:C", &limits(10)).unwrap();
    assert_eq!(rs.columns, ["a", "b"]);
    assert_eq!(rs.rows.len(), 3);
    assert_eq!(rs.rows[1], [Value::Null, Value::Null]);
    let rs = exec::run_within(&mut sheets, "gaps", &limits(10)).unwrap();
    assert_eq!(rs.columns, ["A", "B", "C"]);
    assert_eq!(rs.rows.len(), 5);
}

#[test]
fn a_range_is_cut_one_row_past_the_cap_and_never_read_further() {
    let server = FakeSheets::start();
    let mut sheets = open(&server, true, &[]);
    let rs = exec::run_within(&mut sheets, "numbers", &limits(5)).unwrap();
    assert_eq!(rs.columns, ["n"]);
    assert_eq!(rs.rows.len(), 5);
    assert!(rs.truncated);
    // The header, five rows and one more: rows 1 to 7, no further.
    assert_eq!(last_range(&server), "'numbers'!1:7");
    let exact = exec::run_within(&mut sheets, "five", &limits(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));
    // A range's own end comes first when it is shorter.
    exec::run_within(&mut sheets, "numbers!A1:A3", &limits(5)).unwrap();
    assert_eq!(last_range(&server), "'numbers'!A1:A3");
    // Without a header every row is data.
    let mut plain = open(&server, false, &[]);
    let rs = exec::run_within(&mut plain, "numbers", &limits(5)).unwrap();
    assert_eq!(rs.columns, ["A"]);
    assert_eq!(rs.rows[0], [Value::Text("n".into())]);
    assert!(rs.truncated);
    assert_eq!(last_range(&server), "'numbers'!1:6");
}

#[test]
fn refused_text_never_reaches_the_server() {
    let server = FakeSheets::start();
    let mut sheets = open(&server, true, &[]);
    for text in [
        "=IMPORTRANGE(\"https://docs.google.com/x\", \"A1\")",
        "https://docs.google.com/spreadsheets/d/x",
        "people!A1:B2,C1:D2",
        "A1:B2",
        "DELETE FROM people",
    ] {
        let error = exec::run_within(&mut sheets, text, &limits(5)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        let error = sheets.query(text, &limits(5)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_a_get_of_one_of_two_paths() {
    let server = FakeSheets::start();
    let mut sheets = open(&server, true, &[]);
    sheets.children(&[]).unwrap();
    sheets.children(&["people".into()]).unwrap();
    exec::run_within(&mut sheets, "people", &limits(5)).unwrap();
    for request in server.requests() {
        let (path, _) = split_query(&request.path);
        let prefix = format!("/v4/spreadsheets/{SPREADSHEET}");
        assert_eq!(request.method, "GET");
        assert!(
            path == prefix || path.starts_with(&format!("{prefix}/values/")),
            "{path}"
        );
        assert_eq!(request.header("authorization"), Some(&*format!("Bearer {TOKEN}")));
        for header in ["x-http-method-override", "x-method-override"] {
            assert!(request.header(header).is_none());
        }
    }
}

#[test]
fn a_range_is_cut_to_the_sheets_grid_which_google_requires() {
    let server = FakeSheets::start();
    let mut sheets = open(&server, true, &[]);
    // `five` is a grid of six rows and one column: a wider cap stops there.
    let rs = exec::run_within(&mut sheets, "five", &limits(100)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, false));
    assert_eq!(last_range(&server), "'five'!1:6");
    let rs = exec::run_within(&mut sheets, "five!A2:C", &limits(100)).unwrap();
    assert_eq!(rs.rows.len(), 4);
    assert_eq!(last_range(&server), "'five'!A2:A6");
    // A range wholly outside the grid has nothing in it, and is not asked for.
    let before = server.requests().len();
    for text in ["five!B:C", "people!A2000:B"] {
        let rs = exec::run_within(&mut sheets, text, &limits(100)).unwrap();
        assert!(rs.rows.is_empty() && rs.columns.is_empty(), "{text}");
    }
    let values = server.requests()[before..]
        .iter()
        .filter(|r| r.path.contains("/values/"))
        .count();
    assert_eq!(values, 0);
}

#[test]
fn errors_carry_googles_status() {
    let server = FakeSheets::start();
    let mut sheets = open(&server, true, &[]);
    // No such sheet, or one with no cells: found from the sheet list, so
    // no range is ever asked for.
    let error = exec::run_within(&mut sheets, "nosuch", &limits(5)).unwrap_err();
    assert!(error.starts_with("[Sheets NOT_FOUND] "), "{error}");
    let error = exec::run_within(&mut sheets, "chart!A1", &limits(5)).unwrap_err();
    assert!(error.starts_with("[Sheets FAILED_PRECONDITION] "), "{error}");
    assert!(server.requests().iter().all(|r| !r.path.contains("/values/")));
    let access = Access {
        tls: Default::default(),
        base_url: server.url(),
        auth: Auth::Google(GcpTokenSource::Bearer("wrong".into())),
        trust_server_certificate: false,
    };
    let mut stranger = Sheets::new("x".into(), access, SPREADSHEET, true, &[]).unwrap();
    let error = stranger.children(&[]).unwrap_err();
    assert!(error.starts_with("[Sheets UNAUTHENTICATED] "), "{error}");
}

#[test]
fn the_canary_in_a_cell_is_only_in_its_cell() {
    let server = FakeSheets::start();
    let mut sheets = open(&server, true, &[]);
    let rs = exec::run_within(&mut sheets, "people", &limits(10)).unwrap();
    assert!(rs.columns.iter().all(|c| !c.contains(SERVER_SECRET)));
    assert!(
        rs.rows
            .iter()
            .flatten()
            .any(|v| *v == Value::Text(SERVER_SECRET.into()))
    );
    // Header cells name columns, so privacy mode must see them as values.
    assert!(sheets.column_names_from_values("people", &rs.columns));
    assert!(sheets.catalog_names_from_values(&["people".into()]));
    let plain = open(&server, false, &[]);
    assert!(!plain.column_names_from_values("people", &rs.columns));
    assert!(!plain.catalog_names_from_values(&["people".into()]));
}

#[test]
fn connections_parse_and_refuse_secrets_writes_and_other_hosts() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[b]\ntype = sheets\nspreadsheet = abc_DEF-1\nheader = off\npin = Budget, Actuals\n").unwrap();
    let config::Kind::Sheets(cfg) = &ok[0].kind else {
        panic!("not a Sheets connection")
    };
    assert_eq!(cfg.spreadsheet, "abc_DEF-1");
    assert!(!cfg.header);
    assert_eq!(cfg.pins, ["Budget", "Actuals"]);
    for (text, expected) in [
        (
            "[x]\ntype = sheets\nspreadsheet = a\ntoken = t\n",
            "must not store secrets",
        ),
        (
            "[x]\ntype = sheets\nspreadsheet = a\napi_key = k\n",
            "must not store secrets",
        ),
        (
            "[x]\ntype = sheets\nspreadsheet = a\nwrite = on\n",
            "only reads from Google Sheets",
        ),
        ("[x]\ntype = sheets\nspreadsheet = ../x\n", "not a spreadsheet id"),
        ("[x]\ntype = sheets\n", "needs `spreadsheet"),
        (
            "[x]\ntype = sheets\nspreadsheet = a\nheader = maybe\n",
            "invalid `header`",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let elsewhere = parse("[x]\ntype = googlesheets\nspreadsheet = a\nhost = https://sheets.evil.example\n").unwrap();
    let config::Kind::Sheets(cfg) = &elsewhere[0].kind else {
        panic!("not a Sheets connection")
    };
    let error = gridpnt::backend::sheets::access(cfg).err().unwrap();
    assert!(error.contains("refusing to send a Google token"), "{error}");
    let remote = parse("[x]\ntype = sheets\nspreadsheet = a\nhost = http://sheets.example.com\n").unwrap();
    let config::Kind::Sheets(cfg) = &remote[0].kind else {
        panic!("not a Sheets connection")
    };
    let error = gridpnt::backend::sheets::access(cfg).err().unwrap();
    assert!(error.contains("plain HTTP"), "{error}");
}
