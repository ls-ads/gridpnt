//! Loopback Google Sheets API v4 and Microsoft Graph workbook API for
//! integration, conformance and privacy tests. (DB-049)
//!
//! Both serve the same workbook, so the two backends can be held to the same
//! answers:
//!
//! - `FakeSheets`: `GET /v4/spreadsheets/<id>?fields=...` (sheet properties,
//!   one chart sheet among them) and `GET /v4/spreadsheets/<id>/values/<range>`,
//!   which drops trailing empty cells and rows as Google does, and refuses a
//!   request without unformatted values.
//! - `FakeExcel`: under one OneDrive workbook, `GET .../workbook/worksheets`,
//!   `.../usedRange(valuesOnly=true)` (the box around the cells with values)
//!   and `.../range(address='...')` (every cell asked for, `""` when empty).
//!
//! Both want `Authorization: Bearer test-token`, put a value only the server
//! knows in every error, and answer the `slow` sheet after five seconds.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server, decode, split_query};
use gridpnt::guard::a1;
use serde_json::{Value as Json, json};

/// A value only the server knows: in one cell and in every error.
pub const SERVER_SECRET: &str = "CANARY_SHEETS_SERVER_SIDE_42";
/// A header cell: a stored value that names a column.
pub const HEADER_SECRET: &str = "CANARY_SHEETS_HEADER_SSN_77";
pub const TOKEN: &str = "test-token";
pub const SPREADSHEET: &str = "sheet-1_ABC";
/// The workbook's drive item, as `Credentials::item` holds it.
pub const WORKBOOK: &str = "/v1.0/me/drive/root:/Reports/q3.xlsx:";

/// Each sheet's cells, row by row, `""` for an empty cell.
pub fn grid(sheet: &str) -> Option<Vec<Vec<Json>>> {
    let numbers = |n: i64| {
        let mut rows = vec![vec![json!("n")]];
        rows.extend((0..n).map(|i| vec![json!(i)]));
        rows
    };
    Some(match sheet {
        "people" => vec![
            vec![
                json!("id"),
                json!("name"),
                json!("score"),
                json!("photo"),
                json!("nothing"),
            ],
            vec![json!(1), json!("Ada"), json!(9.5), json!(""), json!("")],
            vec![json!(2), json!("Lin"), json!(7.25), json!(""), json!("")],
            vec![json!(3), json!(SERVER_SECRET), json!(""), json!(""), json!("")],
        ],
        "numbers" => numbers(12),
        "five" => numbers(5),
        "slow" => numbers(1),
        "we'ird" => vec![vec![json!("x")], vec![json!(1)]],
        "vault" => vec![
            vec![json!("id"), json!(HEADER_SECRET)],
            vec![json!("v1"), json!(SERVER_SECRET)],
        ],
        "gaps" => vec![
            vec![],
            vec![],
            vec![json!(""), json!("a"), json!("b")],
            vec![json!(""), json!(1), json!(2)],
            vec![],
            vec![json!(""), json!(3), json!("")],
        ],
        "archive" => Vec::new(),
        _ => return None,
    })
}

/// The visible order of the sheets.
const SHEETS: &[&str] = &[
    "people", "numbers", "five", "slow", "we'ird", "vault", "gaps", "archive",
];

/// A sheet's grid: Google's default of 1,000 rows by 26 columns, but just
/// six rows and one column for `five`.
pub fn grid_size(sheet: &str) -> (u32, u32) {
    if sheet == "five" { (6, 1) } else { (1000, 26) }
}

fn cell(rows: &[Vec<Json>], row: usize, column: usize) -> Json {
    rows.get(row - 1)
        .and_then(|r| r.get(column - 1))
        .cloned()
        .unwrap_or(json!(""))
}

fn empty(value: &Json) -> bool {
    value.is_null() || value == ""
}

/// The last row and column holding a value, if any.
fn extent(rows: &[Vec<Json>]) -> Option<(usize, usize, usize, usize)> {
    let mut found: Option<(usize, usize, usize, usize)> = None;
    for (r, row) in rows.iter().enumerate() {
        for (c, value) in row.iter().enumerate() {
            if empty(value) {
                continue;
            }
            let (r, c) = (r + 1, c + 1);
            found = Some(match found {
                None => (r, c, r, c),
                Some((r1, c1, r2, c2)) => (r1.min(r), c1.min(c), r2.max(r), c2.max(c)),
            });
        }
    }
    found
}

fn slow_down(sheet: &str) {
    if sheet == "slow" {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
}

// ---------------------------------------------------------------------------
// Google Sheets
// ---------------------------------------------------------------------------

pub struct FakeSheets {
    pub server: Server,
}

impl FakeSheets {
    pub fn start() -> Self {
        FakeSheets {
            server: Server::start(sheets_answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }
}

fn google_error(status: u16, name: &str, message: &str) -> Response {
    Response::json(
        status,
        &json!({"error": {"code": status, "message": format!("{message} {SERVER_SECRET}"), "status": name}}),
    )
}

fn sheets_answer(request: &Request) -> Response {
    if request.header("authorization") != Some(&format!("Bearer {TOKEN}")) {
        return google_error(
            401,
            "UNAUTHENTICATED",
            "Request had invalid authentication credentials.",
        );
    }
    if request.method != "GET" {
        return google_error(405, "METHOD_NOT_ALLOWED", "only reads here");
    }
    let (path, params) = split_query(&request.path);
    let param = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let Some(rest) = path.strip_prefix(&format!("/v4/spreadsheets/{SPREADSHEET}")) else {
        return google_error(404, "NOT_FOUND", "Requested entity was not found.");
    };
    if rest.is_empty() {
        if param("fields")
            != Some("sheets.properties(sheetId,title,index,sheetType,hidden,gridProperties(rowCount,columnCount))")
        {
            return google_error(400, "INVALID_ARGUMENT", "ask for sheet properties only");
        }
        let mut sheets: Vec<Json> = SHEETS
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let (rows, columns) = grid_size(name);
                let mut properties = json!({"sheetId": i, "title": name, "index": i, "sheetType": "GRID",
                    "gridProperties": {"rowCount": rows, "columnCount": columns}});
                if *name == "archive" {
                    properties["hidden"] = json!(true);
                }
                json!({"properties": properties})
            })
            .collect();
        sheets.push(json!({"properties": {"sheetId": 99, "title": "chart", "index": 99, "sheetType": "OBJECT"}}));
        return Response::json(200, &json!({"sheets": sheets}));
    }
    let Some(range) = rest.strip_prefix("/values/") else {
        return google_error(404, "NOT_FOUND", "no such method");
    };
    let expected = [
        ("majorDimension", "ROWS"),
        ("valueRenderOption", "UNFORMATTED_VALUE"),
        ("dateTimeRenderOption", "FORMATTED_STRING"),
    ];
    if expected.iter().any(|(k, v)| param(k) != Some(v)) || params.len() != expected.len() {
        return google_error(400, "INVALID_ARGUMENT", "unexpected parameters");
    }
    let text = decode(range);
    let Ok(parsed) = a1::parse(&text) else {
        return google_error(400, "INVALID_ARGUMENT", &format!("Unable to parse range: {text}"));
    };
    let Some(rows) = grid(&parsed.sheet) else {
        return google_error(400, "INVALID_ARGUMENT", &format!("Unable to parse range: {text}"));
    };
    slow_down(&parsed.sheet);
    // Google refuses a range that runs past the grid; an open end stops at it.
    let (grid_rows, grid_columns) = grid_size(&parsed.sheet);
    let past_grid = parsed.rows.1.is_some_and(|r| r > grid_rows)
        || parsed.rows.0 > grid_rows
        || parsed.columns.is_some_and(|(_, last)| last > grid_columns);
    if past_grid {
        return google_error(
            400,
            "INVALID_ARGUMENT",
            &format!("Range ({text}) exceeds grid limits. Max rows: {grid_rows}, max columns: {grid_columns}"),
        );
    }
    let (first_column, last_column) = parsed.columns.unwrap_or((1, grid_columns));
    let last_row = parsed.rows.1.unwrap_or(grid_rows) as usize;
    let mut values: Vec<Vec<Json>> = Vec::new();
    for row in parsed.rows.0 as usize..=last_row {
        let mut cells: Vec<Json> = (first_column..=last_column)
            .map(|column| cell(&rows, row, column as usize))
            .collect();
        while cells.last().is_some_and(empty) {
            cells.pop();
        }
        values.push(cells);
    }
    while values.last().is_some_and(Vec::is_empty) {
        values.pop();
    }
    Response::json(200, &json!({"range": text, "majorDimension": "ROWS", "values": values}))
}

// ---------------------------------------------------------------------------
// Excel Online (Microsoft Graph)
// ---------------------------------------------------------------------------

pub struct FakeExcel {
    pub server: Server,
}

impl FakeExcel {
    pub fn start() -> Self {
        FakeExcel {
            server: Server::start(excel_answer),
        }
    }

    pub fn url(&self) -> String {
        self.server.url.clone()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }
}

fn graph_error(status: u16, code: &str, message: &str) -> Response {
    Response::json(
        status,
        &json!({"error": {"code": code, "message": format!("{message} {SERVER_SECRET}"),
            "innerError": {"date": "2026-12-01T00:00:00", "request-id": "r1"}}}),
    )
}

fn excel_answer(request: &Request) -> Response {
    if request.header("authorization") != Some(&format!("Bearer {TOKEN}")) {
        return graph_error(401, "InvalidAuthenticationToken", "Access token is empty.");
    }
    if request.method != "GET" || request.header("workbook-session-id").is_some() {
        return graph_error(400, "invalidRequest", "only sessionless reads here");
    }
    let (path, params) = split_query(&request.path);
    let select = params.iter().find(|(k, _)| k == "$select").map(|(_, v)| v.as_str());
    let Some(rest) = path.strip_prefix(&format!("{WORKBOOK}/workbook/worksheets")) else {
        return graph_error(404, "itemNotFound", "The resource could not be found.");
    };
    if rest.is_empty() {
        if select != Some("name,position,visibility") {
            return graph_error(400, "invalidRequest", "select the fields read");
        }
        let sheets: Vec<Json> = SHEETS
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let visibility = if *name == "archive" { "Hidden" } else { "Visible" };
                json!({"name": name, "position": i, "visibility": visibility})
            })
            .collect();
        return Response::json(200, &json!({"value": sheets}));
    }
    let Some(rest) = rest.strip_prefix('/') else {
        return graph_error(404, "itemNotFound", "The resource could not be found.");
    };
    let (sheet, function) = rest.split_once('/').unwrap_or((rest, ""));
    let sheet = decode(sheet);
    let Some(rows) = grid(&sheet) else {
        return graph_error(
            404,
            "ItemNotFound",
            &format!("The worksheet {sheet} could not be found."),
        );
    };
    slow_down(&sheet);
    if function == "usedRange(valuesOnly=true)" {
        if select != Some("address") {
            return graph_error(400, "invalidRequest", "select the address");
        }
        let cells = match extent(&rows) {
            Some((r1, c1, r2, c2)) => format!("{}{r1}:{}{r2}", a1::column_name(c1 as u32), a1::column_name(c2 as u32)),
            None => "A1".to_string(),
        };
        let name = if sheet.bytes().all(|b| b.is_ascii_alphanumeric()) {
            sheet.clone()
        } else {
            a1::quote_sheet(&sheet)
        };
        return Response::json(200, &json!({"address": format!("{name}!{cells}")}));
    }
    let Some(address) = function
        .strip_prefix("range(address='")
        .and_then(|a| a.strip_suffix("')"))
    else {
        return graph_error(400, "invalidRequest", "unknown function");
    };
    if select != Some("values") {
        return graph_error(400, "invalidRequest", "select the values");
    }
    let Ok(parsed) = a1::parse(&format!("'x'!{address}")) else {
        return graph_error(
            400,
            "InvalidArgument",
            "The argument is invalid or missing or has an incorrect format.",
        );
    };
    let (first_column, last_column) = parsed.columns.unwrap_or((1, 16_384));
    let last_row = parsed.rows.1.unwrap_or(1_048_576);
    let values: Vec<Vec<Json>> = (parsed.rows.0..=last_row)
        .map(|row| {
            (first_column..=last_column)
                .map(|column| cell(&rows, row as usize, column as usize))
                .collect()
        })
        .collect();
    Response::json(200, &json!({"values": values}))
}
