//! Loopback Azure Table service for integration and conformance tests,
//! with Azurite's path-style addresses (`/devstoreaccount1/...`). (DB-052)
//!
//! Serves `GET /Tables` (two pages, the second after `NextTableName`) and
//! `GET /<table>()` with `$filter` (only `RowKey eq '<key>'` is understood;
//! a filter containing `Bad` is an `InvalidInput`), `$select` (in the order
//! given, `null` for a property an entity lacks) and `$top`, four entities
//! a page with `NextPartitionKey` and `NextRowKey` after that; the table
//! `sparse` answers an empty first page that still goes on. Replies are
//! minimal-metadata JSON, written out by hand to keep the service's key
//! order. Every request needs `x-ms-version` and either the SAS token `SAS`
//! in its URL or the bearer token `TOKEN`; a SAS for one table (`tn=`)
//! cannot list tables. Errors carry `x-ms-error-code` and the service's
//! `odata.error` JSON (XML for a refused login), with a value only the
//! server knows. The table `slow` takes five seconds. Anything else is 404.
//!
//! A test crate that uses it also declares `mod http_mock` (common/http_mock.rs).

#![allow(dead_code)]

pub use super::http_mock::{Request, Response, Server};
use gridpnt::backend::azuretable::{Auth, AzureTable, Credentials};
use serde_json::{Value as Json, json};

/// A value only the server knows: in every error message.
pub const SERVER_SECRET: &str = "CANARY_AZURE_TABLE_SERVER_SIDE_42";
/// A value stored in the `vault` table.
pub const CELL_SECRET: &str = "CANARY_AZURE_TABLE_CELL_77";
pub const SAS: &str = "sv=2019-02-02&ss=t&srt=sco&sp=rl&se=2099-01-01T00%3A00%3A00Z&sig=test%2Fsignature%3D";
/// A SAS that reaches the `people` table only.
pub const TABLE_SAS: &str = "sv=2019-02-02&tn=people&sp=r&se=2099-01-01T00%3A00%3A00Z&sig=one%2Btable%3D";
pub const TOKEN: &str = "test-token";
const ACCOUNT: &str = "/devstoreaccount1";
const PER_PAGE: usize = 4;

pub struct FakeTables {
    pub server: Server,
}

impl FakeTables {
    pub fn start() -> Self {
        FakeTables {
            server: Server::start(answer),
        }
    }

    /// The table endpoint, as Azurite spells it.
    pub fn url(&self) -> String {
        format!("{}{ACCOUNT}", self.server.url)
    }

    pub fn requests(&self) -> Vec<Request> {
        self.server.requests()
    }

    pub fn credentials(&self, auth: Auth) -> Credentials {
        Credentials {
            tls: Default::default(),
            base_url: self.url(),
            auth,
            trust_server_certificate: false,
        }
    }

    pub fn backend(&self, table: Option<&str>) -> AzureTable {
        AzureTable::new(
            "tables".into(),
            self.credentials(Auth::Sas(SAS.into())),
            table.map(str::to_string),
            &[],
        )
    }

    /// The query string of the last request for `<table>()`, decoded.
    pub fn last_query(&self, table: &str) -> Vec<(String, String)> {
        let prefix = format!("{ACCOUNT}/{table}()");
        self.requests()
            .into_iter()
            .rev()
            .find(|r| r.path.starts_with(&prefix))
            .map(|r| params(&r.path))
            .unwrap_or_default()
    }
}

pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap_or(b'?'));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A URL's query string as decoded pairs.
pub fn params(path: &str) -> Vec<(String, String)> {
    path.split_once('?')
        .map_or("", |(_, q)| q)
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

type Entity = Vec<(String, Json)>;

fn entity(partition: &str, row: &str, properties: Vec<(&str, Json)>) -> Entity {
    let mut out: Entity = vec![
        ("PartitionKey".into(), json!(partition)),
        ("RowKey".into(), json!(row)),
        ("Timestamp@odata.type".into(), json!("Edm.DateTime")),
        ("Timestamp".into(), json!("2026-11-30T10:00:00.1234567Z")),
    ];
    out.extend(properties.into_iter().map(|(k, v)| (k.to_string(), v)));
    out
}

fn entities(table: &str) -> Option<Vec<Entity>> {
    Some(match table {
        "people" => vec![
            entity(
                "p",
                "1",
                vec![
                    ("id", json!(1)),
                    ("name", json!("Ada")),
                    ("score", json!(9.5)),
                    ("photo@odata.type", json!("Edm.Binary")),
                    ("photo", json!("3q0=")),
                    ("big@odata.type", json!("Edm.Int64")),
                    ("big", json!("9007199254740993")),
                ],
            ),
            entity(
                "p",
                "2",
                vec![("id", json!(2)), ("name", json!("Lin")), ("score", json!(7.25))],
            ),
        ],
        "vault" => vec![entity("v", "1", vec![("secret", json!(CELL_SECRET))])],
        "numbers" => (0..12)
            .map(|n| entity("p", &format!("{n:02}"), vec![("n", json!(n))]))
            .collect(),
        "five" => (0..5)
            .map(|n| entity("p", &format!("{n:02}"), vec![("n", json!(n))]))
            .collect(),
        "sparse" => (0..2)
            .map(|n| entity("p", &format!("{n:02}"), vec![("n", json!(n))]))
            .collect(),
        "slow" => {
            std::thread::sleep(std::time::Duration::from_secs(5));
            Vec::new()
        }
        _ => return None,
    })
}

fn render(entity: &[(String, Json)]) -> String {
    let fields: Vec<String> = entity.iter().map(|(k, v)| format!("{}:{v}", json!(k))).collect();
    format!("{{{}}}", fields.join(","))
}

fn error(status: u16, code: &str, message: &str) -> Response {
    let body = json!({"odata.error": {"code": code, "message": {"lang": "en-US",
        "value": format!("{message} {SERVER_SECRET}\nRequestId:00000000-0000-0000-0000-000000000000\nTime:2026-12-01T00:00:00Z")}}});
    Response::json(status, &body).with_header("x-ms-error-code", code)
}

fn answer(request: &Request) -> Response {
    let params = params(&request.path);
    let param = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let path = request.path.split_once('?').map_or(request.path.as_str(), |(p, _)| p);
    let sas_ok = param("sig").as_deref() == Some("test/signature=");
    let table_sas = param("sig").as_deref() == Some("one+table=");
    let token_ok = request.header("authorization") == Some(&format!("Bearer {TOKEN}"));
    if !(sas_ok || table_sas || token_ok) {
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><Error><Code>AuthenticationFailed</Code><Message>Server failed to authenticate the request. {SERVER_SECRET}\nRequestId:x</Message></Error>"
        );
        return Response::text(403, "application/xml", xml);
    }
    if request.header("x-ms-version").is_none()
        || !request
            .header("accept")
            .is_some_and(|a| a.contains("odata=minimalmetadata"))
    {
        return error(400, "InvalidHeaderValue", "expected x-ms-version and minimal metadata");
    }
    let Some(rest) = path.strip_prefix(&format!("{ACCOUNT}/")) else {
        return Response::text(404, "text/plain", "Not Found");
    };
    if request.method != "GET" {
        return error(405, "UnsupportedHttpVerb", "only GET is served");
    }
    if rest == "Tables" {
        if table_sas {
            return error(403, "AuthorizationFailure", "This request is not authorized");
        }
        let names: &[&str] = match param("NextTableName").as_deref() {
            None => &["five", "numbers", "people"],
            Some("slow") => &["slow", "sparse", "vault"],
            Some(_) => &[],
        };
        let value: Vec<Json> = names.iter().map(|n| json!({"TableName": n})).collect();
        let body = json!({"odata.metadata": format!("http://x{ACCOUNT}/$metadata#Tables"), "value": value});
        let response = Response::json(200, &body);
        return if param("NextTableName").is_none() {
            response.with_header("x-ms-continuation-NextTableName", "slow")
        } else {
            response
        };
    }
    let Some(table) = rest.strip_suffix("()") else {
        return Response::text(404, "text/plain", "Not Found");
    };
    if table_sas && table != "people" {
        return error(403, "AuthorizationFailure", "This request is not authorized");
    }
    let Some(all) = entities(table) else {
        return error(404, "TableNotFound", "The table specified does not exist.");
    };
    let filter = param("$filter");
    if filter.as_deref().is_some_and(|f| f.contains("Bad")) {
        return error(400, "InvalidInput", "One of the request inputs is not valid.");
    }
    // Only `RowKey eq '<key>'` is understood.
    let wanted_row = filter
        .as_deref()
        .and_then(|f| f.strip_prefix("RowKey eq '"))
        .and_then(|f| f.strip_suffix('\''))
        .map(str::to_string);
    let start_row = param("NextRowKey");
    let matching: Vec<&Entity> = all
        .iter()
        .filter(|e| wanted_row.as_ref().is_none_or(|row| e[1].1 == *row))
        .filter(|e| {
            start_row
                .as_ref()
                .is_none_or(|start| e[1].1.as_str().unwrap_or("") >= start.as_str())
        })
        .collect();
    // `sparse` ends its first page at once, as the service may.
    if table == "sparse" && start_row.is_none() {
        return Response::text(200, "application/json", "{\"odata.metadata\":\"x\",\"value\":[]}")
            .with_header("x-ms-continuation-NextPartitionKey", "1!4!cA--")
            .with_header("x-ms-continuation-NextRowKey", "00");
    }
    let top = param("$top").and_then(|t| t.parse::<usize>().ok()).unwrap_or(1000);
    let page: Vec<&Entity> = matching.iter().take(top.min(PER_PAGE)).copied().collect();
    let select: Option<Vec<String>> = param("$select").map(|s| s.split(',').map(str::to_string).collect());
    let rendered: Vec<String> = page
        .iter()
        .map(|e| {
            let mut out: Entity = vec![("odata.etag".into(), json!("W/\"datetime'2026-11-30T10%3A00%3A00Z'\""))];
            match &select {
                None => out.extend(e.iter().cloned()),
                Some(names) => {
                    for name in names {
                        let annotation = format!("{name}@odata.type");
                        if let Some((k, v)) = e.iter().find(|(k, _)| *k == annotation) {
                            out.push((k.clone(), v.clone()));
                        }
                        let value = e.iter().find(|(k, _)| k == name).map_or(Json::Null, |(_, v)| v.clone());
                        out.push((name.clone(), value));
                    }
                }
            }
            render(&out)
        })
        .collect();
    let body = format!(
        "{{\"odata.metadata\":\"http://x{ACCOUNT}/$metadata#{table}\",\"value\":[{}]}}",
        rendered.join(",")
    );
    let mut response = Response::text(200, "application/json;odata=minimalmetadata", body);
    if let Some(next) = matching.get(page.len()) {
        response = response
            .with_header("x-ms-continuation-NextPartitionKey", "1!4!cA--")
            .with_header("x-ms-continuation-NextRowKey", next[1].1.as_str().unwrap_or(""));
    }
    response
}
