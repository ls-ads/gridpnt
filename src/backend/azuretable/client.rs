//! Requests to the Azure Table service (and Azure Cosmos DB for Table, the
//! same protocol), and only these (D-042), both `GET`s:
//!
//! - `GET /Tables`: the tables, following `NextTableName`;
//! - `GET /<table>()` with `$filter`, `$select` and `$top`: entities,
//!   following `NextPartitionKey` and `NextRowKey`.
//!
//! Only a plain table name (see `guard::azuretable::check_table`) goes into
//! a path, and every query option is percent-encoded, so nothing a user or
//! a server writes can turn a request into another one. Replies are JSON
//! with minimal metadata, whose `@odata.type` annotations tell 64-bit
//! numbers, binary values, dates and GUIDs from text.
//!
//! Credentials go only to the service's own hosts over HTTPS
//! (`*.table.core.windows.net`, the US Government and China clouds' table
//! hosts, and `*.table.cosmos.azure.com`), or to this machine (Azurite):
//! a SAS token from `AZURE_TABLE_SAS`, appended to every URL; a bearer token
//! from `AZURE_TABLE_TOKEN`; or a Microsoft Entra token from `az` for the
//! service's resource (`https://storage.azure.com/`, or
//! `https://cosmos.azure.com` for Cosmos DB), never sent to this machine.
//! (SAFE-009)
//!
//! Errors start with a fixed `[AzureTable <code>]` prefix: the service's
//! error code (`TableNotFound`, `InvalidInput` ...), or `http_<status>`;
//! privacy mode never reads the message. (D-024)

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::cloud_auth::civil_from_days;
use crate::backend::endpoint::encode;
use crate::backend::json_stream::{self, Reply, Shape};
use crate::backend::{Result, auth_ext, endpoint};
use crate::config;
use crate::guard::azuretable::check_table;

/// A page holds at most 1,000 entities; this only stops a hostile reply.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 1024 * 1024;
/// The first service version that takes a Microsoft Entra token.
const VERSION: &str = "2019-02-02";
/// Entra tokens last an hour; mint a new one well before that.
const TOKEN_REFRESH: Duration = Duration::from_secs(45 * 60);

/// Table hosts of Azure Storage, by cloud.
const STORAGE_HOSTS: &[&str] = &[
    ".table.core.windows.net",
    ".table.core.usgovcloudapi.net",
    ".table.core.chinacloudapi.cn",
];
/// Table hosts of Azure Cosmos DB for Table.
const COSMOS_HOSTS: &[&str] = &[".table.cosmos.azure.com"];

/// How requests are authorised.
pub enum Auth {
    /// None: a local emulator.
    None,
    /// A SAS token's query string, added to every URL.
    Sas(String),
    /// A fixed bearer token.
    Token(String),
    /// A token from `az` for this resource, minted when needed.
    AzureCli { resource: &'static str },
}

pub struct Credentials {
    /// The table endpoint, such as `https://acct.table.core.windows.net`
    /// or `http://127.0.0.1:10002/devstoreaccount1`.
    pub base_url: String,
    pub auth: Auth,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    /// Credentials from `AZURE_TABLE_SAS`, `AZURE_TABLE_TOKEN` or `az`.
    pub fn from_config(cfg: &config::AzureTable) -> Result<Self> {
        let env = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Self::from_parts(
            cfg,
            env("AZURE_TABLE_SAS").as_deref(),
            env("AZURE_TABLE_TOKEN").as_deref(),
        )
    }

    /// `from_config` with the variables' values passed in, so that tests
    /// need not change the environment.
    pub fn from_parts(cfg: &config::AzureTable, sas: Option<&str>, token: Option<&str>) -> Result<Self> {
        // Azurite's table service listens on 10002; the service on 443.
        let base_url = endpoint::base_url_by_scheme("Azure Table", &cfg.host, None, cfg.sslmode, |tls| {
            if tls { 443 } else { 10002 }
        })?;
        let name = crate::backend::gcp::host_name(&base_url).to_ascii_lowercase();
        let local = endpoint::is_loopback(&name);
        let resource = if !base_url.starts_with("https://") {
            None
        } else if STORAGE_HOSTS.iter().any(|suffix| name.ends_with(suffix)) {
            Some("https://storage.azure.com/")
        } else if COSMOS_HOSTS.iter().any(|suffix| name.ends_with(suffix)) {
            Some("https://cosmos.azure.com")
        } else {
            None
        };
        if resource.is_none() && !local {
            return Err(format!(
                "refusing to send Azure Table credentials to `{name}`: use https:// and a host under table.core.windows.net (or a national cloud's), a Cosmos DB table endpoint (table.cosmos.azure.com), or this machine"
            ));
        }
        let auth = match (sas, token, resource) {
            (Some(sas), _, _) => Auth::Sas(check_sas(sas)?),
            (None, Some(token), _) => Auth::Token(token.to_string()),
            (None, None, Some(resource)) => Auth::AzureCli { resource },
            // An emulator on this machine; `az` tokens never go there.
            (None, None, None) => Auth::None,
        };
        Ok(Credentials {
            base_url,
            auth,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

/// A SAS token is a query string (`sv=...&sig=...`); it is added to URLs
/// as it is, so it may hold only what a query string holds.
fn check_sas(sas: &str) -> Result<String> {
    let sas = sas.trim().trim_start_matches('?');
    let plain = sas
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"%&=-._~:+,/".contains(&b));
    if plain && sas.split('&').any(|pair| pair.starts_with("sig=")) {
        Ok(sas.to_string())
    } else {
        Err("AZURE_TABLE_SAS is not a SAS token (its query string, with `sig=`)".into())
    }
}

/// Where a list of tables or entities goes on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Continuation(Vec<(&'static str, String)>);

/// The requests gridpnt sends.
pub(super) enum Endpoint<'a> {
    /// The tables.
    Tables,
    /// A table's entities.
    Entities {
        table: &'a str,
        filter: Option<&'a str>,
        select: &'a [String],
        top: usize,
    },
}

/// One page of tables or entities, and where the list goes on.
pub(super) struct Page {
    pub reply: Reply,
    pub next: Option<Continuation>,
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
    /// A token from `az` and when it was minted.
    token: Arc<Mutex<Option<(String, Instant)>>>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        Client {
            agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
            creds: Arc::new(creds),
            token: Arc::default(),
        }
    }

    fn authorization(&self) -> Result<Option<String>> {
        let resource = match &self.creds.auth {
            Auth::None | Auth::Sas(_) => return Ok(None),
            Auth::Token(token) => return Ok(Some(format!("Bearer {token}"))),
            Auth::AzureCli { resource } => *resource,
        };
        let mut cached = self.token.lock().unwrap();
        if cached
            .as_ref()
            .is_none_or(|(_, minted)| minted.elapsed() >= TOKEN_REFRESH)
        {
            let token = auth_ext::az_access_token(&["--resource", resource]).map_err(|e| {
                format!("no token for Azure Table Storage: {e} (or set AZURE_TABLE_SAS or AZURE_TABLE_TOKEN)")
            })?;
            *cached = Some((token, Instant::now()));
        }
        Ok(cached.as_ref().map(|(token, _)| format!("Bearer {token}")))
    }

    /// The URL of a request: its path, its options, then the SAS token.
    fn url(&self, endpoint: &Endpoint, next: Option<&Continuation>) -> Result<String> {
        let mut options: Vec<String> = Vec::new();
        let path = match endpoint {
            Endpoint::Tables => "/Tables".to_string(),
            Endpoint::Entities {
                table,
                filter,
                select,
                top,
            } => {
                check_table(table).map_err(|e| format!("[AzureTable bad_table] {e}"))?;
                if let Some(filter) = filter {
                    options.push(format!("$filter={}", encode(filter)));
                }
                if !select.is_empty() {
                    options.push(format!("$select={}", encode(&select.join(","))));
                }
                options.push(format!("$top={top}"));
                format!("/{table}()")
            }
        };
        for (key, value) in next.map(|n| n.0.as_slice()).unwrap_or_default() {
            options.push(format!("{key}={}", encode(value)));
        }
        if let Auth::Sas(sas) = &self.creds.auth {
            options.push(sas.clone());
        }
        let mut url = format!("{}{path}", self.creds.base_url);
        if !options.is_empty() {
            url.push('?');
            url.push_str(&options.join("&"));
        }
        Ok(url)
    }

    /// One page of a list, at most `cap + 1` of its items read.
    pub fn page(
        &self,
        endpoint: &Endpoint,
        next: Option<&Continuation>,
        cap: usize,
        timeout: Duration,
    ) -> Result<Page> {
        let url = self.url(endpoint, next)?;
        let mut request = self
            .agent
            .get(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json;odata=minimalmetadata")
            .header("x-ms-version", VERSION)
            .header("x-ms-date", &now())
            .header("DataServiceVersion", "3.0;NetFx")
            .header("MaxDataServiceVersion", "3.0;NetFx");
        if let Some(value) = self.authorization()? {
            request = request.header("Authorization", &value);
        }
        let mut response = request.call().map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            // ureq's message may quote the URL, which holds the SAS token.
            other => self.redacted(format!("cannot reach Azure Table Storage: {other}")),
        })?;
        let status = response.status().as_u16();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
                .filter(|v| !v.is_empty())
        };
        let code = header("x-ms-error-code");
        let next = match endpoint {
            Endpoint::Tables => header("x-ms-continuation-NextTableName").map(|t| vec![("NextTableName", t)]),
            Endpoint::Entities { .. } => header("x-ms-continuation-NextPartitionKey").map(|partition| {
                let mut pairs = vec![("NextPartitionKey", partition)];
                pairs.extend(header("x-ms-continuation-NextRowKey").map(|row| ("NextRowKey", row)));
                pairs
            }),
        };
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            return Err(self.redacted(error_message(status, code.as_deref(), &bytes)));
        }
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        let reply = json_stream::read("AzureTable", reader, Shape::Field("value"), cap)?;
        Ok(Page {
            reply,
            next: next.map(Continuation),
        })
    }

    /// `text` without the SAS token, should it be quoted in it.
    fn redacted(&self, text: String) -> String {
        match &self.creds.auth {
            Auth::Sas(sas) if text.contains(sas.as_str()) => text.replace(sas.as_str(), "<SAS token>"),
            _ => text,
        }
    }
}

/// `[AzureTable <code>] message`: the service's error code (from the
/// `x-ms-error-code` header, the JSON `odata.error` or the XML `<Code>`
/// that some failures use), else `http_<status>`.
fn error_message(status: u16, header: Option<&str>, bytes: &[u8]) -> String {
    let reply: Json = serde_json::from_slice(bytes).unwrap_or(Json::Null);
    let error = &reply["odata.error"];
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(2000)]).into_owned();
    let xml = |tag: &str| {
        let open = format!("<{tag}>");
        let start = text.find(&open)? + open.len();
        let end = text[start..].find(&format!("</{tag}>"))?;
        Some(text[start..start + end].to_string())
    };
    let code = header
        .map(str::to_string)
        .or_else(|| error["code"].as_str().map(str::to_string))
        .or_else(|| xml("Code"))
        .filter(|code| !code.is_empty() && code.len() <= 60 && code.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or_else(|| format!("http_{status}"));
    let message = error["message"]["value"]
        .as_str()
        .map(str::to_string)
        .or_else(|| xml("Message"))
        .unwrap_or_else(|| {
            if text.trim_start().starts_with('<') {
                format!("Azure answered HTTP {status}")
            } else {
                text.lines().next().unwrap_or("").trim().to_string()
            }
        });
    // The service adds request ids and times on lines of their own.
    let message = message.lines().next().unwrap_or("").trim().to_string();
    format!("[AzureTable {code}] {message}").trim_end().to_string()
}

/// The time now as an HTTP date, the form `x-ms-date` takes.
fn now() -> String {
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let days = secs / 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    let seconds = secs % 86_400;
    // 1 January 1970 was a Thursday.
    format!(
        "{}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        WEEKDAYS[(days % 7) as usize],
        MONTHS[month as usize - 1],
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(host: &str) -> config::AzureTable {
        config::AzureTable {
            tls: Default::default(),
            host: host.into(),
            table: None,
            sslmode: None,
            trust_server_certificate: false,
            pins: Vec::new(),
        }
    }

    #[test]
    fn credentials_go_only_to_azures_table_hosts_or_this_machine() {
        let creds =
            |host: &str, sas: Option<&str>, token: Option<&str>| Credentials::from_parts(&settings(host), sas, token);
        let public = creds("https://acct.table.core.windows.net", None, None).unwrap();
        assert!(matches!(
            public.auth,
            Auth::AzureCli {
                resource: "https://storage.azure.com/"
            }
        ));
        let cosmos = creds("acct.table.cosmos.azure.com", None, None).unwrap();
        assert_eq!(cosmos.base_url, "https://acct.table.cosmos.azure.com:443");
        assert!(matches!(
            cosmos.auth,
            Auth::AzureCli {
                resource: "https://cosmos.azure.com"
            }
        ));
        let gov = creds(
            "https://acct.table.core.usgovcloudapi.net",
            Some("?sv=1&sig=a%2Bb"),
            None,
        )
        .unwrap();
        assert!(matches!(gov.auth, Auth::Sas(ref s) if s == "sv=1&sig=a%2Bb"));
        let azurite = creds("http://127.0.0.1:10002/devstoreaccount1", None, None).unwrap();
        assert_eq!(azurite.base_url, "http://127.0.0.1:10002/devstoreaccount1");
        assert!(matches!(azurite.auth, Auth::None));
        assert_eq!(
            creds("localhost", None, None).unwrap().base_url,
            "http://localhost:10002"
        );
        assert!(matches!(
            creds("localhost", None, Some("t")).unwrap().auth,
            Auth::Token(_)
        ));
        for host in [
            "https://tables.example.com",
            "https://acct.table.core.windows.net.example.com",
            "https://evil.example/acct.table.core.windows.net",
        ] {
            let error = creds(host, Some("sv=1&sig=x"), None).err().unwrap();
            assert!(error.contains("refusing to send"), "{host}: {error}");
        }
        assert!(creds("https://acct.table.core.windows.net", Some("sv=1&sig=x y"), None).is_err());
        assert!(creds("https://acct.table.core.windows.net", Some("sv=1"), None).is_err());
    }

    #[test]
    fn errors_are_named_by_the_services_code() {
        let json = br#"{"odata.error":{"code":"TableNotFound","message":{"lang":"en-US","value":"The table specified does not exist.\nRequestId:x\nTime:y"}}}"#;
        assert_eq!(
            error_message(404, None, json),
            "[AzureTable TableNotFound] The table specified does not exist."
        );
        let xml = b"<?xml version=\"1.0\"?><Error><Code>AuthenticationFailed</Code><Message>Server failed to authenticate the request.\nRequestId:x</Message></Error>";
        assert_eq!(
            error_message(403, None, xml),
            "[AzureTable AuthenticationFailed] Server failed to authenticate the request."
        );
        assert_eq!(
            error_message(403, Some("AuthorizationFailure"), b""),
            "[AzureTable AuthorizationFailure]"
        );
        assert_eq!(error_message(400, Some("Bad Code]"), b""), "[AzureTable http_400]");
        assert_eq!(
            error_message(502, None, b"<html>Bad Gateway</html>"),
            "[AzureTable http_502] Azure answered HTTP 502"
        );
        assert!(now().ends_with(" GMT"));
    }
}
