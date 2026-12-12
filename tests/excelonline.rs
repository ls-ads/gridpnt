//! Excel Online workbooks against a loopback Microsoft Graph. (DB-049)

#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/spreadsheet_mock.rs"]
mod spreadsheet_mock;

use std::time::Duration;

use gridpnt::backend::excelonline::{Auth, Credentials, ExcelOnline};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use spreadsheet_mock::{FakeExcel, SERVER_SECRET, TOKEN, WORKBOOK, split_query};

fn open(server: &FakeExcel, header: bool) -> ExcelOnline {
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        item: WORKBOOK.into(),
        auth: Auth::Token(TOKEN.into()),
        trust_server_certificate: false,
    };
    ExcelOnline::new("q3".into(), creds, header, &[])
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

/// The last request's path without the workbook, decoded query kept apart.
fn last(server: &FakeExcel) -> String {
    let request = server.requests().pop().unwrap();
    let (path, _) = split_query(&request.path);
    path.strip_prefix(WORKBOOK).unwrap().to_string()
}

#[test]
fn the_catalog_lists_worksheets_and_their_header_cells() {
    let server = FakeExcel::start();
    let mut excel = open(&server, true);
    let sheets = excel.children(&[]).unwrap();
    assert_eq!(
        names(&sheets),
        [
            "people", "numbers", "five", "slow", "we'ird", "vault", "gaps", "archive"
        ]
    );
    assert!(sheets.iter().all(|n| n.kind == NodeKind::Table));
    assert_eq!(sheets[7].detail, "hidden worksheet");
    let columns = excel.children(&["people".into()]).unwrap();
    assert_eq!(names(&columns), ["id", "name", "score", "photo", "nothing"]);
    assert_eq!(columns[4].detail, "E");
    // The used range bounds the header row read: A1:E1, nothing wider.
    assert_eq!(last(&server), "/workbook/worksheets/people/range(address='A1:E1')");
    let mut letters = open(&server, false);
    assert_eq!(
        names(&letters.children(&["people".into()]).unwrap()),
        ["A", "B", "C", "D", "E"]
    );
    assert_eq!(excel.cache_name(), None);
}

#[test]
fn ranges_read_typed_cells_within_the_used_range() {
    let server = FakeExcel::start();
    let mut excel = open(&server, true);
    let rs = exec::run_within(&mut excel, "people!A1:E2", &limits(10)).unwrap();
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
    // A whole sheet is read only as far as its values go.
    let rs = exec::run_within(&mut excel, "people", &limits(10)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (3, false));
    assert_eq!(last(&server), "/workbook/worksheets/people/range(address='A1:E4')");
    let rs = exec::run_within(&mut excel, "'we''ird'", &limits(10)).unwrap();
    assert_eq!(rs.columns, ["x"]);
    assert_eq!(last(&server), "/workbook/worksheets/we%27ird/range(address='A1:A2')");
    // Rows and cells the same as Google Sheets gives for the same workbook.
    let rs = exec::run_within(&mut excel, "gaps!B3:C", &limits(10)).unwrap();
    assert_eq!(rs.columns, ["a", "b"]);
    assert_eq!(rs.rows.len(), 3);
    let rs = exec::run_within(&mut excel, "gaps", &limits(10)).unwrap();
    assert_eq!(rs.columns, ["A", "B", "C"]);
    assert_eq!(rs.rows.len(), 5);
    // A range beyond the used cells reads nothing at all.
    let before = server.requests().len();
    let rs = exec::run_within(&mut excel, "people!G1:H9", &limits(10)).unwrap();
    assert!(rs.columns.is_empty() && rs.rows.is_empty());
    assert_eq!(server.requests().len(), before + 1, "only the used range was asked for");
}

#[test]
fn a_range_is_cut_one_row_past_the_cap() {
    let server = FakeExcel::start();
    let mut excel = open(&server, true);
    let rs = exec::run_within(&mut excel, "numbers", &limits(5)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    assert_eq!(last(&server), "/workbook/worksheets/numbers/range(address='A1:A7')");
    let exact = exec::run_within(&mut excel, "five", &limits(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));
}

#[test]
fn every_request_is_a_sessionless_get_under_the_workbook() {
    let server = FakeExcel::start();
    let mut excel = open(&server, true);
    excel.children(&[]).unwrap();
    excel.children(&["people".into()]).unwrap();
    exec::run_within(&mut excel, "people", &limits(5)).unwrap();
    for request in server.requests() {
        assert_eq!(request.method, "GET");
        let (path, params) = split_query(&request.path);
        let rest = path.strip_prefix(&format!("{WORKBOOK}/workbook/worksheets")).unwrap();
        let allowed = rest.is_empty()
            || rest.ends_with("/usedRange(valuesOnly=true)")
            || (rest.contains("/range(address='") && rest.ends_with("')"));
        assert!(allowed, "{path}");
        assert_eq!(params.len(), 1, "only $select: {params:?}");
        assert_eq!(request.header("authorization"), Some(&*format!("Bearer {TOKEN}")));
        for header in ["workbook-session-id", "x-http-method-override", "x-method-override"] {
            assert!(request.header(header).is_none(), "{header}");
        }
    }
}

#[test]
fn refused_text_never_reaches_the_server_and_errors_carry_a_code() {
    let server = FakeExcel::start();
    let mut excel = open(&server, true);
    for text in ["=SUM(A1:B2)", "people!A1;people!B1", "SELECT * FROM people"] {
        let error = excel.query(text, &limits(5)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
    }
    assert!(server.requests().is_empty());
    let error = exec::run_within(&mut excel, "nosuch", &limits(5)).unwrap_err();
    assert!(error.starts_with("[ExcelOnline ItemNotFound] "), "{error}");
    let creds = Credentials {
        tls: Default::default(),
        base_url: server.url(),
        item: WORKBOOK.into(),
        auth: Auth::Token("wrong".into()),
        trust_server_certificate: false,
    };
    let mut stranger = ExcelOnline::new("x".into(), creds, true, &[]);
    let error = stranger.children(&[]).unwrap_err();
    assert!(
        error.starts_with("[ExcelOnline InvalidAuthenticationToken] "),
        "{error}"
    );
}

#[test]
fn the_canary_in_a_cell_is_only_in_its_cell() {
    let server = FakeExcel::start();
    let mut excel = open(&server, true);
    let rs = exec::run_within(&mut excel, "people", &limits(10)).unwrap();
    assert!(rs.columns.iter().all(|c| !c.contains(SERVER_SECRET)));
    assert!(
        rs.rows
            .iter()
            .flatten()
            .any(|v| *v == Value::Text(SERVER_SECRET.into()))
    );
    assert!(excel.column_names_from_values("people", &rs.columns));
}

#[test]
fn connections_name_one_workbook_and_keep_tokens_on_graph() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse(
        "[a]\ntype = excelonline\npath = Reports/Q3 2024.xlsx\n\n\
         [b]\ntype = excel-online\ndrive = b!abc_-1\nitem = 01XYZ\nheader = off\n\n\
         [c]\ntype = excelonline\nsite = contoso.sharepoint.com,1-2,3-4\npath = /Shared/Q3.xlsx\n\n\
         [d]\ntype = excelonline\nsite = contoso.sharepoint.com,1,2\nitem = 01ABC\npin = Summary\n",
    )
    .unwrap();
    let workbooks: Vec<config::Workbook> = ok
        .iter()
        .map(|c| match &c.kind {
            config::Kind::ExcelOnline(e) => e.workbook.clone(),
            _ => panic!("not Excel Online"),
        })
        .collect();
    assert_eq!(
        workbooks[0],
        config::Workbook::OneDrive {
            path: "/Reports/Q3 2024.xlsx".into()
        }
    );
    assert_eq!(
        gridpnt::backend::excelonline::item_path(&workbooks[0]),
        "/v1.0/me/drive/root:/Reports/Q3%202024.xlsx:"
    );
    assert_eq!(
        gridpnt::backend::excelonline::item_path(&workbooks[1]),
        "/v1.0/drives/b!abc_-1/items/01XYZ"
    );
    assert_eq!(
        gridpnt::backend::excelonline::item_path(&workbooks[2]),
        "/v1.0/sites/contoso.sharepoint.com,1-2,3-4/drive/root:/Shared/Q3.xlsx:"
    );
    assert_eq!(
        gridpnt::backend::excelonline::item_path(&workbooks[3]),
        "/v1.0/sites/contoso.sharepoint.com,1,2/drive/items/01ABC"
    );
    for (text, expected) in [
        (
            "[x]\ntype = excelonline\npath = /a.xlsx\ntoken = t\n",
            "must not store secrets",
        ),
        (
            "[x]\ntype = excelonline\npath = /a.xlsx\nwrite = on\n",
            "only reads from Excel Online",
        ),
        ("[x]\ntype = excelonline\n", "needs one workbook"),
        (
            "[x]\ntype = excelonline\npath = /a.xlsx\nitem = 1\n",
            "needs one workbook",
        ),
        (
            "[x]\ntype = excelonline\npath = /../secret.xlsx\n",
            "not a workbook path",
        ),
        (
            "[x]\ntype = excelonline\npath = /a.xlsx:/content\n",
            "not a workbook path",
        ),
        ("[x]\ntype = excelonline\ndrive = a/b\nitem = 1\n", "not a drive id"),
        ("[x]\ntype = excelonline\nsite = a/b\nitem = 1\n", "not a site id"),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let elsewhere = parse("[x]\ntype = excelonline\npath = /a.xlsx\nhost = https://graph.evil.example\n").unwrap();
    let config::Kind::ExcelOnline(cfg) = &elsewhere[0].kind else {
        panic!("not Excel Online")
    };
    let error = Credentials::from_config(cfg).err().unwrap();
    assert!(error.contains("refusing to send a Microsoft Graph token"), "{error}");
}
