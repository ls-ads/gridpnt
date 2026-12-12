//! Google Sheets through the Sheets API v4, read with A1 ranges. (DB-049, D-042)
//!
//! - Two requests, both `GET`, and fixed here: the spreadsheet's sheet list
//!   (`/v4/spreadsheets/{id}?fields=...`, sheet properties only, never cell
//!   data) and one range's values (`/v4/spreadsheets/{id}/values/{range}`,
//!   unformatted). Neither can change the spreadsheet. The A1 guard checks
//!   every query, here as well as in `exec`, and the range sent is built by
//!   gridpnt: the sheet name always quoted, the cells bounded by the cap.
//! - On the server, a token with only the `spreadsheets.readonly` scope, for
//!   an account given Viewer access to the spreadsheet, cannot change it
//!   whatever is sent. (SAFE-004)
//! - Caps: a range is cut to its header, `cap` rows and one more, so a
//!   longer range shows as cut off and no more is read. Google refuses a
//!   range that runs past the sheet's grid, so each query first reads the
//!   sheet's size (properties only) and cuts the range to it. Google drops
//!   a range's trailing empty rows, so empty rows exactly where the cap cuts
//!   can hide rows below them; the cut-off flag cannot see past them. (SAFE-005)
//! - Values are unformatted (numbers keep their type), dates and times are
//!   shown as the sheet formats them.
//! - Credentials: a service-account or ADC file, `GOOGLE_OAUTH_ACCESS_TOKEN`
//!   or `gcloud`, asked for the `spreadsheets.readonly` scope where the
//!   credential type takes one. The token goes only to Google's API hosts
//!   over HTTPS; a test server on this machine gets none. (SAFE-009)
//! - Errors start with `[Sheets <STATUS>]`, Google's canonical status, so
//!   privacy mode never reads the message. (D-024)
//!
//! The catalog lists the sheets and, under each, its header's cells (or the
//! column letters with `header = off`). Header cells are stored values, so
//! the catalog is never written to disk and privacy mode lists those
//! columns by position.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value as Json;

use super::cloud_auth::{is_google_api, resolve_gcp_from_system};
use super::enterprise::{Operation, http};
use super::gcp::{self, Client};
pub use super::gcp::{Access, Auth};
use super::spreadsheet::{self, Window};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, endpoint};
use crate::config;
use crate::guard::{self, a1};

/// Where the Sheets API is.
const API: &str = "https://sheets.googleapis.com";
/// The only scope asked for: reading spreadsheets.
pub const SCOPE: &str = "https://www.googleapis.com/auth/spreadsheets.readonly";
/// The sheet properties the catalog reads, and nothing else.
const SHEET_FIELDS: &str =
    "sheets.properties(sheetId,title,index,sheetType,hidden,gridProperties(rowCount,columnCount))";
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// The most bytes read from one reply. The cap bounds rows; this bounds a
/// sheet with very wide rows.
const MAX_REPLY_BYTES: u64 = 64 * 1024 * 1024;

/// Where to reach Sheets and how to sign in, for `cfg`.
pub fn access(cfg: &config::Sheets) -> Result<Access> {
    let host = cfg.host.as_deref().unwrap_or(API);
    let base_url = endpoint::base_url("Google Sheets", host, None, cfg.sslmode, 443)?;
    let name = gcp::host_name(&base_url).to_string();
    // A test server on this machine (or one reached over plain HTTP, which
    // only `sslmode = disable` allows) never gets a Google token.
    if endpoint::is_loopback(&name) || base_url.starts_with("http://") {
        return Ok(Access {
            base_url,
            auth: Auth::Emulator(None),
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        });
    }
    if !is_google_api(&base_url) {
        return Err(format!(
            "refusing to send a Google token to `{name}`: the Sheets API is at sheets.googleapis.com"
        ));
    }
    let (source, _) = resolve_gcp_from_system(cfg.credentials_file.as_deref(), SCOPE)?;
    Ok(Access {
        base_url,
        auth: Auth::Google(source),
        trust_server_certificate: cfg.trust_server_certificate,
        tls: cfg.tls.clone(),
    })
}

/// The requests gridpnt sends, each a `GET`.
enum Endpoint {
    /// The sheets' properties.
    Sheets,
    /// The values of one range, in A1 notation built by gridpnt.
    Values(String),
}

impl Endpoint {
    fn path(&self, spreadsheet: &str) -> String {
        match self {
            Endpoint::Sheets => format!(
                "/v4/spreadsheets/{}?fields={}",
                gcp::encode(spreadsheet),
                gcp::encode(SHEET_FIELDS)
            ),
            Endpoint::Values(range) => format!(
                "/v4/spreadsheets/{}/values/{}?majorDimension=ROWS&valueRenderOption=UNFORMATTED_VALUE&dateTimeRenderOption=FORMATTED_STRING",
                gcp::encode(spreadsheet),
                gcp::encode(range)
            ),
        }
    }
}

/// What the sheet list says about one sheet.
struct SheetInfo {
    title: String,
    index: i64,
    /// A grid of cells; chart and data source sheets have none to read.
    grid: bool,
    hidden: bool,
    rows: u32,
    columns: u32,
}

pub struct Sheets {
    label: String,
    client: Client,
    spreadsheet: String,
    header: bool,
    /// Sheet names to list instead of all of them.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Sheets {
    pub fn new(label: String, access: Access, spreadsheet: &str, header: bool, pins: &[String]) -> Result<Self> {
        config::check_spreadsheet_id(spreadsheet)?;
        Ok(Sheets {
            label,
            client: Client::named("Sheets", access),
            spreadsheet: spreadsheet.to_string(),
            header,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        })
    }

    pub fn from_config(label: String, cfg: &config::Sheets) -> Result<Self> {
        Sheets::new(label, access(cfg)?, &cfg.spreadsheet, cfg.header, &cfg.pins)
    }

    fn get(&self, endpoint: Endpoint, op: &Operation) -> Result<Json> {
        let path = endpoint.path(&self.spreadsheet);
        let client = self.client.clone();
        http::run(op, move |op, _| {
            client.get_json(&path, MAX_REPLY_BYTES, op.remaining()?)
        })
    }

    /// The cells of `window` on `sheet`, a row per list.
    fn cells(&self, sheet: &str, window: &Window, op: &Operation) -> Result<Vec<Vec<Json>>> {
        let range = format!("{}!{}", a1::quote_sheet(sheet), window.address());
        let reply = self.get(Endpoint::Values(range), op)?;
        Ok(reply["values"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| row.as_array().cloned().unwrap_or_default())
            .collect())
    }

    /// Every sheet's properties, read afresh: a sheet's size changes as
    /// people edit it, and a stale size would cut rows off unseen.
    fn properties(&self, op: &Operation) -> Result<Vec<SheetInfo>> {
        let reply = self.get(Endpoint::Sheets, op)?;
        let count = |value: &Json| value.as_u64().map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX));
        Ok(reply["sheets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|sheet| {
                let properties = &sheet["properties"];
                let grid = &properties["gridProperties"];
                Some(SheetInfo {
                    title: properties["title"].as_str()?.to_string(),
                    index: properties["index"].as_i64().unwrap_or(0),
                    grid: properties["sheetType"].as_str().is_none_or(|t| t == "GRID"),
                    hidden: properties["hidden"] == true,
                    rows: count(&grid["rowCount"]),
                    columns: count(&grid["columnCount"]),
                })
            })
            .collect())
    }

    /// The properties of the sheet named `title`, which must be a grid.
    fn sheet(&self, title: &str, op: &Operation) -> Result<SheetInfo> {
        let sheet = self
            .properties(op)?
            .into_iter()
            .find(|sheet| sheet.title == title)
            .ok_or_else(|| format!("[Sheets NOT_FOUND] the spreadsheet has no sheet named `{title}`"))?;
        if !sheet.grid {
            return Err(format!(
                "[Sheets FAILED_PRECONDITION] `{title}` is a chart or data source sheet, with no cells to read"
            ));
        }
        Ok(sheet)
    }

    /// The grid sheets in their order, with their sizes.
    fn sheets(&self) -> Result<Vec<CatalogNode>> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let mut sheets: Vec<SheetInfo> = self.properties(&op)?.into_iter().filter(|s| s.grid).collect();
        sheets.sort_by_key(|sheet| sheet.index);
        Ok(sheets
            .into_iter()
            .filter(|sheet| self.pins.is_empty() || self.pins.contains(&sheet.title))
            .map(|sheet| CatalogNode {
                detail: format!(
                    "{} rows × {} columns{}",
                    sheet.rows,
                    sheet.columns,
                    if sheet.hidden { ", hidden" } else { "" }
                ),
                name: sheet.title,
                kind: NodeKind::Table,
                has_children: true,
            })
            .collect())
    }

    /// A sheet's columns: its first row's cells, or its column letters.
    fn columns(&self, sheet: &str) -> Result<Vec<CatalogNode>> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let names = if self.header {
            let first_row = Window {
                first_row: 1,
                last_row: 1,
                columns: None,
            };
            let rows = self.cells(sheet, &first_row, &op)?;
            spreadsheet::table(&rows, &first_row, true, 0).columns
        } else {
            let width = self.sheet(sheet, &op)?.columns;
            (1..=width).map(a1::column_name).collect()
        };
        Ok(names
            .into_iter()
            .enumerate()
            .map(|(i, name)| CatalogNode {
                name,
                kind: NodeKind::Column,
                detail: a1::column_name(i as u32 + 1),
                has_children: false,
            })
            .collect())
    }
}

impl Backend for Sheets {
    fn label(&self) -> String {
        self.label.clone()
    }

    // No `cache_name`: a header's cells are stored values, so the catalog
    // is read afresh rather than written to disk.

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.sheets(),
            [sheet] => self.columns(sheet),
            _ => Ok(Vec::new()),
        }
    }

    /// A range names cells, not columns; names stay as they are.
    fn quote_ident(&self, name: &str) -> String {
        name.to_string()
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [sheet] = path else { return None };
        Some(a1::quote_sheet(sheet))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        self.relation_sql(path)
    }

    fn select_skeleton(&self, relation: &str, _columns: &[String]) -> String {
        format!("{relation}!A1:Z100")
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::A1, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let range = a1::parse(text).map_err(|e| format!("refused (read-only): {e}"))?;
        let op = Operation::new(&self.epoch, limits.timeout);
        let sheet = self.sheet(&range.sheet, &op)?;
        let window = Window::new(&range, self.header, limits.row_cap);
        let Some(window) = window.within_grid(sheet.columns, sheet.rows) else {
            // The range lies outside the sheet's grid: there is nothing there.
            return Ok(ResultSet::default());
        };
        let rows = self.cells(&range.sheet, &window, &op)?;
        Ok(spreadsheet::table(&rows, &window, self.header, limits.row_cap))
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::A1
    }

    fn column_names_from_values(&self, _text: &str, _columns: &[String]) -> bool {
        self.header
    }

    fn catalog_names_from_values(&self, path: &[String]) -> bool {
        self.header && path.len() == 1
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_fixed_and_hold_only_encoded_names() {
        assert_eq!(
            Endpoint::Values("'Jon''s Data'!A1:D7".into()).path("abc_D-1"),
            "/v4/spreadsheets/abc_D-1/values/%27Jon%27%27s%20Data%27%21A1%3AD7?majorDimension=ROWS&valueRenderOption=UNFORMATTED_VALUE&dateTimeRenderOption=FORMATTED_STRING"
        );
        assert!(
            Endpoint::Sheets
                .path("abc")
                .starts_with("/v4/spreadsheets/abc?fields=sheets.properties(sheetId%2Ctitle")
        );
        let access = Access {
            tls: Default::default(),
            base_url: "http://127.0.0.1:1".into(),
            auth: Auth::Emulator(None),
            trust_server_certificate: false,
        };
        assert!(Sheets::new("s".into(), access, "../x", true, &[]).is_err());
    }

    #[test]
    fn a_google_token_goes_only_to_googleapis() {
        let settings = |host: &str| config::Sheets {
            tls: Default::default(),
            spreadsheet: "abc".into(),
            header: true,
            credentials_file: None,
            host: Some(host.into()),
            sslmode: None,
            trust_server_certificate: false,
            pins: vec![],
        };
        for host in ["https://sheets.evil.example", "https://googleapis.com.evil.example"] {
            let error = access(&settings(host)).unwrap_err();
            assert!(error.contains("refusing to send a Google token"), "{host}: {error}");
        }
        let local = access(&settings("localhost:8080")).unwrap();
        assert_eq!(local.base_url, "http://localhost:8080");
        assert!(matches!(local.auth, Auth::Emulator(None)));
        assert!(access(&settings("http://sheets.example.com")).is_err());
    }
}
