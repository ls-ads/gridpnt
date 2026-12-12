//! Requests to the Salesforce REST API, and only these, each a `GET`
//! (D-042):
//!
//! - `/services/data/vNN.N/query?q=<SOQL>`: the first page of a query;
//! - `/services/data/vNN.N/query/<locator>`: a later page, followed only
//!   when Salesforce's `nextRecordsUrl` is exactly such a path;
//! - `/services/data/vNN.N/sobjects`: the objects;
//! - `/services/data/vNN.N/sobjects/<name>/describe`: one object's fields.
//!
//! An object name or a page locator enters a path only when it is plain, and
//! every URL starts with the org's own instance URL, so nothing a reply says
//! can send the token elsewhere. The token goes only to Salesforce's hosts
//! over HTTPS (`*.salesforce.com`, which holds My Domain, sandbox and
//! instance hosts; Government Cloud Plus's `*.salesforce.mil`; Salesforce on
//! Alibaba Cloud's `*.sfcrmproducts.cn`), or to a test server on this
//! machine. `*.force.com` is left out: it serves Lightning, Visualforce and
//! public Sites, where an org's own code can read request headers.
//!
//! Errors start with `[Salesforce <errorCode>]`, Salesforce's error code or
//! `http_<status>`, so privacy mode never reads the message. (D-024)

use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use super::auth;
use super::rows::{self, Page};
use crate::backend::endpoint::encode;
use crate::backend::{Result, endpoint};
use crate::config;

/// The REST API version used when neither the connection nor the CLI names
/// one: Winter '25, long enough released to be on every org.
pub const DEFAULT_API_VERSION: &str = "62.0";
/// The most bytes read from a catalog reply.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// The most bytes read from one page of records. Reading normally stops at
/// the cap, or once 64 MiB have come (see `rows`); this only stops a
/// hostile reply.
const MAX_PAGE_BYTES: u64 = 256 * 1024 * 1024;
/// Host suffixes a Salesforce token may be sent to.
const TOKEN_HOST_SUFFIXES: &[&str] = &[".salesforce.com", ".salesforce.mil", ".sfcrmproducts.cn"];

/// Where tokens come from.
pub enum TokenSource {
    /// A fixed token: `SF_ACCESS_TOKEN`, or a test's.
    Fixed(String),
    /// The Salesforce CLI's token for an org, fetched again after a 401.
    Cli { program: String, org: String },
}

pub struct Credentials {
    /// The org's own URL, such as `https://acme.my.salesforce.com`.
    pub instance_url: String,
    pub api_version: String,
    pub source: TokenSource,
    /// The token to start with.
    pub token: String,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Salesforce) -> Result<Self> {
        let (instance, token, source, cli_version) = match (&cfg.org, &cfg.instance_url) {
            (Some(org), _) => {
                let program = auth::program();
                let (shown, token) = auth::login(program, org)?;
                let source = TokenSource::Cli {
                    program: program.into(),
                    org: org.clone(),
                };
                (shown.instance_url, token, source, shown.api_version)
            }
            (None, Some(url)) => {
                let token = std::env::var("SF_ACCESS_TOKEN")
                    .ok()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .ok_or("Salesforce needs SF_ACCESS_TOKEN for `instance_url` (or `org` for the Salesforce CLI)")?;
                (url.clone(), token.clone(), TokenSource::Fixed(token), None)
            }
            (None, None) => return Err("Salesforce needs `org` or `instance_url`".into()),
        };
        let instance_url = check_instance(&instance, cfg.sslmode)?;
        let api_version = cfg
            .api_version
            .clone()
            .or(cli_version.filter(|v| config::check_salesforce_api_version(v).is_ok()))
            .unwrap_or_else(|| DEFAULT_API_VERSION.into());
        Ok(Credentials {
            instance_url,
            api_version,
            source,
            token,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

/// The instance URL, if a token may go there: a Salesforce host over HTTPS,
/// or this machine.
pub fn check_instance(url: &str, sslmode: Option<config::SslMode>) -> Result<String> {
    let base = endpoint::base_url("Salesforce", url, None, sslmode, 443)?;
    let host = crate::backend::gcp::host_name(&base).to_ascii_lowercase();
    if endpoint::is_loopback(&host) {
        return Ok(base);
    }
    let plain = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    let salesforce = TOKEN_HOST_SUFFIXES.iter().any(|suffix| host.ends_with(suffix));
    if base.starts_with("https://")
        && plain
        && salesforce
        && !base.split_once("://").is_some_and(|(_, rest)| rest.contains('/'))
    {
        return Ok(base);
    }
    Err(format!(
        "refusing to send a Salesforce token to `{host}`: an org's instance is https://<domain>.my.salesforce.com"
    ))
}

/// The requests gridpnt sends.
pub(super) enum Endpoint {
    /// The first page of a query.
    Query(String),
    /// A later page, by the locator in `nextRecordsUrl`.
    More(String),
    Objects,
    /// One object's fields.
    Describe(String),
}

impl Endpoint {
    fn path(&self, version: &str) -> Result<String> {
        let base = format!("/services/data/v{version}");
        Ok(match self {
            Endpoint::Query(soql) => format!("{base}/query?q={}", encode(soql)),
            Endpoint::More(locator) if plain_locator(locator) => format!("{base}/query/{locator}"),
            Endpoint::More(_) => return Err("[Salesforce bad_reply] not a query locator".into()),
            Endpoint::Objects => format!("{base}/sobjects"),
            Endpoint::Describe(name) if is_object_name(name) => format!("{base}/sobjects/{name}/describe"),
            Endpoint::Describe(_) => return Err("[Salesforce bad_object] not a Salesforce object name".into()),
        })
    }
}

/// Whether `name` is an object's API name, such as `Account` or
/// `ns__Invoice__c`.
pub fn is_object_name(name: &str) -> bool {
    name.len() <= 255
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn plain_locator(locator: &str) -> bool {
    !locator.is_empty() && locator.len() <= 100 && locator.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The locator in a `nextRecordsUrl`, if it is exactly a later page of a
/// query under this API version (`/services/data/vNN.N/query/<locator>`).
pub fn next_locator(next: &str, version: &str) -> Option<String> {
    let locator = next.strip_prefix(&format!("/services/data/v{version}/query/"))?;
    plain_locator(locator).then(|| locator.to_string())
}

pub(super) struct Client {
    agent: Agent,
    creds: Credentials,
    token: Mutex<String>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        Client {
            agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
            token: Mutex::new(creds.token.clone()),
            creds,
        }
    }

    pub fn api_version(&self) -> &str {
        &self.creds.api_version
    }

    /// Send a `GET`. A 401 is tried once more with a token the CLI fetches
    /// afresh, when the token came from the CLI.
    fn call(&self, endpoint: &Endpoint, timeout: Duration) -> Result<ureq::http::Response<ureq::Body>> {
        let url = format!("{}{}", self.creds.instance_url, endpoint.path(&self.creds.api_version)?);
        let mut retried = false;
        loop {
            let token = self.token.lock().unwrap().clone();
            let response = self
                .agent
                .get(&url)
                .config()
                .timeout_global(Some(timeout))
                .build()
                .header("Accept", "application/json")
                .header("Authorization", &format!("Bearer {token}"))
                .call()
                .map_err(|e| match e {
                    // `enterprise::http::run` turns this into the caller's own timeout message.
                    ureq::Error::Timeout(_) => "request timed out".to_string(),
                    other => format!("cannot reach Salesforce: {other}"),
                })?;
            let status = response.status().as_u16();
            if (200..300).contains(&status) {
                return Ok(response);
            }
            if status == 401
                && !retried
                && let TokenSource::Cli { program, org } = &self.creds.source
            {
                retried = true;
                let (_, fresh) = auth::login(program, org)?;
                *self.token.lock().unwrap() = fresh;
                continue;
            }
            let bytes = response
                .into_body()
                .into_with_config()
                .limit(1024 * 1024)
                .read_to_vec()
                .unwrap_or_default();
            return Err(error_message(status, &bytes));
        }
    }

    /// `GET` an endpoint and return its JSON reply.
    pub fn get(&self, endpoint: &Endpoint, timeout: Duration) -> Result<Json> {
        let response = self.call(endpoint, timeout)?;
        let bytes = response
            .into_body()
            .into_with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("could not read the reply from Salesforce: {other}"),
            })?;
        serde_json::from_slice(&bytes).map_err(|e| format!("[Salesforce bad_reply] the reply was not JSON: {e}"))
    }

    /// `GET` a page of query results, keeping at most `room` records.
    pub fn page(&self, endpoint: &Endpoint, room: usize, timeout: Duration) -> Result<Page> {
        let response = self.call(endpoint, timeout)?;
        rows::read(
            response.into_body().into_with_config().limit(MAX_PAGE_BYTES).reader(),
            room,
        )
    }
}

/// `[Salesforce <errorCode>] message`. Salesforce answers a failed request
/// with `[{"message", "errorCode"}]`; its login layer with `{"error",
/// "error_description"}`. The code is kept only if it is a plain code.
pub(super) fn error_message(status: u16, bytes: &[u8]) -> String {
    let reply: Json = serde_json::from_slice(bytes).unwrap_or(Json::Null);
    let first = match &reply {
        Json::Array(items) => items.first().cloned().unwrap_or(Json::Null),
        other => other.clone(),
    };
    let code = first["errorCode"]
        .as_str()
        .or_else(|| first["error"].as_str())
        .filter(|c| !c.is_empty() && c.len() <= 60 && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .map_or_else(|| format!("http_{status}"), str::to_string);
    let message = first["message"]
        .as_str()
        .or_else(|| first["error_description"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
            if text.trim_start().starts_with('<') {
                format!("Salesforce answered HTTP {status}")
            } else {
                text.lines().next().unwrap_or("").trim().to_string()
            }
        });
    format!("[Salesforce {code}] {message}").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_fixed_and_hold_only_plain_names() {
        assert_eq!(
            Endpoint::Query("SELECT Id FROM Account WHERE Name = 'a&b'".into())
                .path("62.0")
                .unwrap(),
            "/services/data/v62.0/query?q=SELECT%20Id%20FROM%20Account%20WHERE%20Name%20%3D%20%27a%26b%27"
        );
        assert_eq!(
            Endpoint::Describe("ns__Invoice__c".into()).path("62.0").unwrap(),
            "/services/data/v62.0/sobjects/ns__Invoice__c/describe"
        );
        for name in [
            "../limits",
            "Account/describe",
            "Account?x=1",
            "",
            "1Account",
            "Acc%2Fount",
        ] {
            assert!(Endpoint::Describe(name.into()).path("62.0").is_err(), "{name}");
        }
        assert_eq!(
            next_locator("/services/data/v62.0/query/01gD0000002HU6KIAW-2000", "62.0").as_deref(),
            Some("01gD0000002HU6KIAW-2000")
        );
        for next in [
            "https://evil.example/services/data/v62.0/query/01g-2000",
            "//evil.example/services/data/v62.0/query/01g-2000",
            "/services/data/v62.0/query/01g-2000/../../sobjects",
            "/services/data/v62.0/query/01g-2000?x=1",
            "/services/data/v61.0/query/01g-2000",
            "/services/data/v62.0/sobjects/Account",
            "/services/data/v62.0/query/",
        ] {
            assert_eq!(next_locator(next, "62.0"), None, "{next}");
        }
    }

    #[test]
    fn a_token_goes_only_to_salesforce_hosts() {
        for ok in [
            "https://acme.my.salesforce.com",
            "acme--dev.sandbox.my.salesforce.com",
            "https://na1.salesforce.com/",
            "https://agency.my.salesforce.mil",
            "https://acme.my.sfcrmproducts.cn",
            "http://127.0.0.1:8080",
        ] {
            assert!(check_instance(ok, None).is_ok(), "{ok}");
        }
        for bad in [
            "https://acme.my.salesforce.com.evil.example",
            "https://evil.example/acme.my.salesforce.com",
            "https://acme.lightning.force.com",
            "https://acme.my.site.com",
            "http://acme.my.salesforce.com",
            "https://user:pw@acme.my.salesforce.com",
            "https://acme.my.salesforce.com/services",
        ] {
            let error = check_instance(bad, None).unwrap_err();
            assert!(
                error.contains("Salesforce") || error.contains("HTTP") || error.contains("credentials"),
                "{bad}: {error}"
            );
        }
    }

    #[test]
    fn errors_carry_salesforces_code_or_the_status() {
        let body = br#"[{"message": "No such column 'Nme' on entity 'Account'", "errorCode": "INVALID_FIELD"}]"#;
        assert_eq!(
            error_message(400, body),
            "[Salesforce INVALID_FIELD] No such column 'Nme' on entity 'Account'"
        );
        let login = br#"{"error": "invalid_grant", "error_description": "expired access/refresh token"}"#;
        assert_eq!(
            error_message(400, login),
            "[Salesforce invalid_grant] expired access/refresh token"
        );
        let odd = br#"[{"message": "x", "errorCode": "BAD] [Solr x"}]"#;
        assert_eq!(error_message(500, odd), "[Salesforce http_500] x");
        assert_eq!(
            error_message(503, b"<html>down</html>"),
            "[Salesforce http_503] Salesforce answered HTTP 503"
        );
    }
}
