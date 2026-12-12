//! Excel workbooks in OneDrive and SharePoint, through the Microsoft Graph
//! workbook API, read with A1 ranges. (DB-049, D-042)
//!
//! - Three requests, all `GET`, fixed here, under the one workbook the
//!   connection names: `worksheets` (names and order),
//!   `worksheets/{name}/usedRange(valuesOnly=true)` (where the cells with
//!   values end) and `worksheets/{name}/range(address='...')` (the values of
//!   cells gridpnt picked). `$select` trims each reply to the fields read.
//!   No workbook session is ever created, nothing that persists is called,
//!   and no method override is sent. The A1 guard checks every query, here
//!   as well as in `exec`.
//! - On the server: Graph's workbook API asks for `Files.ReadWrite` even to
//!   read, so the read-only barrier is the file's own sharing. An account
//!   with view-only access to the workbook cannot change it. (SAFE-004)
//! - Caps: a range is cut to the cells the sheet uses, then to its header,
//!   `cap` rows and one more; only those cells are asked for. (SAFE-005)
//! - Values are Excel's own: numbers keep their type, and dates are Excel's
//!   serial numbers, as Graph's `values` gives them.
//! - Token: `GRAPH_TOKEN`, or `az` for Graph's own origin; it goes only to
//!   Graph's hosts (the public cloud's and the national clouds') over HTTPS.
//!   A loopback test server gets one only from the variable. (SAFE-009)
//! - Errors start with `[ExcelOnline <code>]`, Graph's error code or
//!   `http_<status>`, never the message. (D-024)
//!
//! The catalog lists the worksheets and, under each, its header's cells (or
//! the column letters with `header = off`). Header cells are stored values,
//! so the catalog is never written to disk and privacy mode lists those
//! columns by position.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value as Json;
use ureq::Agent;

use super::enterprise::{Operation, http};
use super::spreadsheet::{self, Window};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, auth_ext, endpoint};
use crate::config::{self, Workbook};
use crate::guard::{self, a1};

/// Graph's public origin.
const GRAPH: &str = "https://graph.microsoft.com";
/// Hosts a Graph token may be sent to: the public cloud, US Government L4
/// and L5 (DoD), and the cloud 21Vianet runs in China.
const TOKEN_HOSTS: &[&str] = &[
    "graph.microsoft.com",
    "graph.microsoft.us",
    "dod-graph.microsoft.us",
    "microsoftgraph.chinacloudapi.cn",
];
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// The most bytes read from one reply.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Entra tokens last an hour; mint a new one well before that.
const TOKEN_REFRESH: Duration = Duration::from_secs(45 * 60);

/// How requests are authorised.
pub enum Auth {
    /// No token: a local test server.
    None,
    /// A fixed bearer token.
    Token(String),
    /// A token from `az` for this resource, minted when needed.
    AzureCli { resource: String },
}

pub struct Credentials {
    /// Graph's origin, such as `https://graph.microsoft.com`.
    pub base_url: String,
    /// The workbook's drive item, such as `/v1.0/me/drive/root:/Q3.xlsx:`.
    pub item: String,
    pub auth: Auth,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::ExcelOnline) -> Result<Self> {
        let base_url = endpoint::base_url(
            "Microsoft Graph",
            cfg.host.as_deref().unwrap_or(GRAPH),
            None,
            cfg.sslmode,
            443,
        )?;
        let name = super::gcp::host_name(&base_url).to_ascii_lowercase();
        let trusted = base_url.starts_with("https://") && TOKEN_HOSTS.contains(&name.as_str());
        let variable = std::env::var("GRAPH_TOKEN").ok().filter(|t| !t.trim().is_empty());
        let auth = match variable {
            Some(token) if trusted || endpoint::is_loopback(&name) => Auth::Token(token.trim().to_string()),
            None if endpoint::is_loopback(&name) => Auth::None,
            _ if trusted => Auth::AzureCli {
                resource: base_url.clone(),
            },
            _ => {
                return Err(format!(
                    "refusing to send a Microsoft Graph token to `{name}`: Graph lives on graph.microsoft.com (or a national cloud's Graph host)"
                ));
            }
        };
        Ok(Credentials {
            base_url,
            item: item_path(&cfg.workbook),
            auth,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

/// The workbook's drive item as a Graph path. The settings were checked
/// when read; every name is encoded here as well.
pub fn item_path(workbook: &Workbook) -> String {
    let path = |path: &str| path.split('/').map(encode).collect::<Vec<_>>().join("/");
    match workbook {
        Workbook::OneDrive { path: p } => format!("/v1.0/me/drive/root:{}:", path(p)),
        Workbook::Drive { drive, item } => format!("/v1.0/drives/{}/items/{}", encode(drive), encode(item)),
        Workbook::SitePath { site, path: p } => format!("/v1.0/sites/{}/drive/root:{}:", encode(site), path(p)),
        Workbook::SiteItem { site, item } => format!("/v1.0/sites/{}/drive/items/{}", encode(site), encode(item)),
    }
}

/// Percent-encode one URL path segment: only RFC 3986's unreserved
/// characters, plus the `!` and `,` of drive and site ids, stay as they are,
/// so a name can never add a segment, a query or a function call.
fn encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'!' | b',') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The requests gridpnt sends, each a `GET` under the workbook.
enum Endpoint {
    Worksheets,
    /// Where a worksheet's values end.
    UsedRange(String),
    /// The values of cells on a worksheet, at an address gridpnt built.
    Range(String, String),
}

impl Endpoint {
    fn path(&self) -> String {
        let sheet = |name: &str| format!("/workbook/worksheets/{}", encode(name));
        match self {
            Endpoint::Worksheets => "/workbook/worksheets?$select=name,position,visibility".into(),
            Endpoint::UsedRange(name) => format!("{}/usedRange(valuesOnly=true)?$select=address", sheet(name)),
            // The address holds only letters, digits and `:`, so it cannot
            // end the quoted parameter.
            Endpoint::Range(name, address) => format!("{}/range(address='{address}')?$select=values", sheet(name)),
        }
    }
}

struct Client {
    agent: Agent,
    creds: Credentials,
    /// A token from `az` and when it was minted.
    token: Mutex<Option<(String, Instant)>>,
}

impl Client {
    fn authorization(&self) -> Result<Option<String>> {
        let resource = match &self.creds.auth {
            Auth::None => return Ok(None),
            Auth::Token(token) => return Ok(Some(format!("Bearer {token}"))),
            Auth::AzureCli { resource } => resource,
        };
        let mut cached = self.token.lock().unwrap();
        if cached
            .as_ref()
            .is_none_or(|(_, minted)| minted.elapsed() >= TOKEN_REFRESH)
        {
            let token = auth_ext::az_access_token(&["--resource", resource])
                .map_err(|e| format!("no token for Microsoft Graph: {e} (or set GRAPH_TOKEN)"))?;
            *cached = Some((token, Instant::now()));
        }
        Ok(cached.as_ref().map(|(token, _)| format!("Bearer {token}")))
    }

    fn get(&self, endpoint: &Endpoint, timeout: Duration) -> Result<Json> {
        let url = format!("{}{}{}", self.creds.base_url, self.creds.item, endpoint.path());
        let mut request = self
            .agent
            .get(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json");
        if let Some(value) = self.authorization()? {
            request = request.header("Authorization", &value);
        }
        let mut response = request.call().map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach Microsoft Graph: {other}"),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("could not read the reply from Microsoft Graph: {other}"),
            })?;
        let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        if (200..300).contains(&status) && reply.is_object() {
            return Ok(reply);
        }
        Err(error(status, &reply))
    }
}

/// `[ExcelOnline <code>] <message>`: the innermost error code Graph gives,
/// else `http_<status>`.
fn error(status: u16, reply: &Json) -> String {
    let mut code = None;
    let mut message = "";
    let mut node = &reply["error"];
    while node.is_object() {
        if let Some(c) = node["code"]
            .as_str()
            .filter(|c| !c.is_empty() && c.len() <= 60 && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            code = Some(c);
        }
        if let Some(m) = node["message"].as_str() {
            message = m;
        }
        node = if node["innerError"].is_object() {
            &node["innerError"]
        } else {
            &node["innererror"]
        };
    }
    let code = code.map_or_else(|| format!("http_{status}"), str::to_string);
    let message = if message.is_empty() {
        format!("HTTP {status}")
    } else {
        message.to_string()
    };
    format!("[ExcelOnline {code}] {message}")
}

pub struct ExcelOnline {
    label: String,
    client: Arc<Client>,
    header: bool,
    /// Worksheet names to list instead of all of them.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl ExcelOnline {
    pub fn new(label: String, creds: Credentials, header: bool, pins: &[String]) -> Self {
        ExcelOnline {
            label,
            client: Arc::new(Client {
                agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
                creds,
                token: Mutex::new(None),
            }),
            header,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::ExcelOnline) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, cfg.header, &cfg.pins))
    }

    fn get(&self, endpoint: Endpoint, op: &Operation) -> Result<Json> {
        let client = Arc::clone(&self.client);
        http::run(op, move |op, _| client.get(&endpoint, op.remaining()?))
    }

    /// The last column and row with a value on `sheet`.
    fn used(&self, sheet: &str, op: &Operation) -> Result<(u32, u32)> {
        let reply = self.get(Endpoint::UsedRange(sheet.to_string()), op)?;
        let address = reply["address"].as_str().unwrap_or_default();
        // Only the cells are read: the sheet is the one asked for, and Excel
        // does not quote every name the A1 guard would want quoted.
        let cells = address.rsplit_once('!').map_or(address, |(_, cells)| cells);
        let range = a1::parse(&format!("'used'!{cells}"))
            .map_err(|_| "[ExcelOnline bad_reply] the used range is not an A1 address".to_string())?;
        let last_column = range.columns.map_or(1, |(_, last)| last);
        Ok((last_column, range.rows.1.unwrap_or(range.rows.0)))
    }

    /// The values of `window` on `sheet`, a row per list.
    fn cells(&self, sheet: &str, window: &Window, op: &Operation) -> Result<Vec<Vec<Json>>> {
        let reply = self.get(Endpoint::Range(sheet.to_string(), window.address()), op)?;
        Ok(reply["values"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| row.as_array().cloned().unwrap_or_default())
            .collect())
    }

    fn worksheets(&self) -> Result<Vec<CatalogNode>> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let reply = self.get(Endpoint::Worksheets, &op)?;
        let mut sheets: Vec<(i64, CatalogNode)> = reply["value"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|sheet| {
                let name = sheet["name"].as_str()?.to_string();
                let visible = sheet["visibility"].as_str().is_none_or(|v| v == "Visible");
                let node = CatalogNode {
                    name,
                    kind: NodeKind::Table,
                    detail: if visible { "worksheet" } else { "hidden worksheet" }.into(),
                    has_children: true,
                };
                Some((sheet["position"].as_i64().unwrap_or(0), node))
            })
            .filter(|(_, node)| self.pins.is_empty() || self.pins.contains(&node.name))
            .collect();
        sheets.sort_by_key(|(position, _)| *position);
        Ok(sheets.into_iter().map(|(_, node)| node).collect())
    }

    /// A worksheet's columns: its first row's cells, or its column letters.
    fn columns(&self, sheet: &str) -> Result<Vec<CatalogNode>> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let (last_column, _) = self.used(sheet, &op)?;
        let names = if self.header {
            let first_row = Window {
                first_row: 1,
                last_row: 1,
                columns: Some((1, last_column)),
            };
            let rows = self.cells(sheet, &first_row, &op)?;
            spreadsheet::table(&rows, &first_row, true, 0).columns
        } else {
            (1..=last_column).map(a1::column_name).collect()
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

impl Backend for ExcelOnline {
    fn label(&self) -> String {
        self.label.clone()
    }

    // No `cache_name`: a header's cells are stored values, so the catalog
    // is read afresh rather than written to disk.

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.worksheets(),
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
        let (last_column, last_row) = self.used(&range.sheet, &op)?;
        let Some(window) = Window::new(&range, self.header, limits.row_cap).within(last_column, last_row) else {
            // The range holds no cell the sheet uses.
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
    use serde_json::json;

    #[test]
    fn workbooks_and_requests_become_fixed_graph_paths() {
        let onedrive = Workbook::OneDrive {
            path: "/Reports 2024/Q3 #1.xlsx".into(),
        };
        assert_eq!(
            item_path(&onedrive),
            "/v1.0/me/drive/root:/Reports%202024/Q3%20%231.xlsx:"
        );
        let drive = Workbook::Drive {
            drive: "b!abc-_1".into(),
            item: "01ABC".into(),
        };
        assert_eq!(item_path(&drive), "/v1.0/drives/b!abc-_1/items/01ABC");
        let site = Workbook::SiteItem {
            site: "contoso.sharepoint.com,1,2".into(),
            item: "01X".into(),
        };
        assert_eq!(
            item_path(&site),
            "/v1.0/sites/contoso.sharepoint.com,1,2/drive/items/01X"
        );
        assert_eq!(
            Endpoint::Range("It's/odd?".into(), "A1:D7".into()).path(),
            "/workbook/worksheets/It%27s%2Fodd%3F/range(address='A1:D7')?$select=values"
        );
        assert_eq!(
            Endpoint::UsedRange("People".into()).path(),
            "/workbook/worksheets/People/usedRange(valuesOnly=true)?$select=address"
        );
    }

    #[test]
    fn errors_name_the_innermost_code() {
        let reply = json!({"error": {"code": "InvalidArgument", "message": "outer",
            "innerError": {"code": "invalidRange", "message": "inner"}}});
        assert_eq!(error(400, &reply), "[ExcelOnline invalidRange] inner");
        let odd = json!({"error": {"code": "bad] code", "message": "x"}});
        assert_eq!(error(500, &odd), "[ExcelOnline http_500] x");
        assert_eq!(error(503, &Json::Null), "[ExcelOnline http_503] HTTP 503");
    }

    #[test]
    fn a_graph_token_goes_only_to_graph() {
        let settings = |host: &str| config::ExcelOnline {
            tls: Default::default(),
            workbook: Workbook::OneDrive { path: "/a.xlsx".into() },
            header: true,
            host: Some(host.into()),
            sslmode: None,
            trust_server_certificate: false,
            pins: vec![],
        };
        for host in ["https://graph.evil.example", "https://graph.microsoft.com.evil.example"] {
            let error = Credentials::from_config(&settings(host)).err().unwrap();
            assert!(error.contains("refusing to send"), "{host}: {error}");
        }
        assert!(Credentials::from_config(&settings("http://graph.microsoft.com")).is_err());
    }
}
