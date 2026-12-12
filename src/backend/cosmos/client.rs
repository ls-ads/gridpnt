//! HTTP requests to a Cosmos DB account, signed with the account key or
//! carrying an Entra ID token. Every error starts with a fixed
//! `[Cosmos <code>]` prefix built from the reply's error code or HTTP status,
//! never from its message, so privacy mode can classify it. (SAFE-009, D-024)
//!
//! gridpnt sends only two kinds of request: `GET` of databases and
//! containers, and `POST` of a query to a container's documents. Neither
//! can change anything. (SAFE-004)

use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};
use ureq::Agent;
use ureq::http::Response;
use ureq::tls::{RootCerts, TlsConfig};

use super::auth::{self, Auth, Credentials};
use super::rows::{self, Grid};
use crate::backend::Result;
use crate::backend::enterprise::Operation;

/// The REST API version sent with every request: the newest one Microsoft
/// documents, accepted by the service and the emulators.
const API_VERSION: &str = "2018-12-31";
/// The most bytes read from one page of query results. Reading stops at the
/// row or cell-byte cap long before this; it bounds one enormous document.
const MAX_PAGE_BYTES: u64 = 64 * 1024 * 1024;
/// The most bytes read from a catalog reply.
const MAX_REPLY_BYTES: u64 = 16 * 1024 * 1024;
/// The most bytes read from an error reply.
const MAX_ERROR_BYTES: u64 = 1024 * 1024;
/// The most characters of an error message kept.
const MAX_MESSAGE_CHARS: usize = 1000;
/// The gateway sends at most this many items in one page of a query.
pub(super) const MAX_ITEM_COUNT: usize = 1000;
/// The longest continuation token gridpnt sends back.
const MAX_CONTINUATION: usize = 16 * 1024;

/// gridpnt's explanation when the gateway refuses a query that needs
/// results merged across partitions, which only Cosmos DB's own SDKs do.
pub(super) const CROSS_PARTITION: &str = "Cosmos DB's gateway cannot run ORDER BY, TOP, OFFSET LIMIT, aggregates, \
     DISTINCT or GROUP BY across partitions: filter on the partition key (WHERE c.<key> = ...) to run the \
     query in one partition, or simplify it";

/// What a request reads: the URL path, and the resource type and link the
/// key signature covers.
pub(super) enum Resource<'a> {
    /// `GET /dbs`: the account's databases.
    Databases,
    /// `GET /dbs/{db}/colls`: a database's containers.
    Containers(&'a str),
    /// `GET /dbs/{db}/colls/{coll}`: one container.
    Container(&'a str, &'a str),
    /// `POST /dbs/{db}/colls/{coll}/docs`: a query in one container.
    Documents(&'a str, &'a str),
}

impl Resource<'_> {
    fn path(&self) -> String {
        match self {
            Resource::Databases => "/dbs".into(),
            Resource::Containers(db) => format!("/dbs/{}/colls", auth::encode(db)),
            Resource::Container(db, coll) => format!("/dbs/{}/colls/{}", auth::encode(db), auth::encode(coll)),
            Resource::Documents(db, coll) => format!("/dbs/{}/colls/{}/docs", auth::encode(db), auth::encode(coll)),
        }
    }

    /// The resource type in the signature.
    fn kind(&self) -> &'static str {
        match self {
            Resource::Databases => "dbs",
            Resource::Containers(_) | Resource::Container(..) => "colls",
            Resource::Documents(..) => "docs",
        }
    }

    /// The resource link in the signature: the resource itself, or the
    /// parent of a list or a query, with names exactly as they are.
    fn link(&self) -> String {
        match self {
            Resource::Databases => String::new(),
            Resource::Containers(db) => format!("dbs/{db}"),
            Resource::Container(db, coll) | Resource::Documents(db, coll) => format!("dbs/{db}/colls/{coll}"),
        }
    }
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
    /// The Entra ID token in use, once fetched.
    token: Arc<Mutex<Option<String>>>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .disable_verification(creds.trust_server_certificate)
            .build();
        let agent = Agent::new_with_config(
            Agent::config_builder()
                // The proxy the definition names, never one an allowed
                // connection's environment would choose (IFACE-023).
                .proxy(crate::backend::proxy::for_agent())
                .tls_config(tls)
                .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION")))
                // A redirect could carry a signature or token to another host.
                .max_redirects(0)
                .http_status_as_error(false)
                .build(),
        );
        Client {
            agent,
            creds: Arc::new(creds),
            token: Arc::default(),
        }
    }

    /// One page of a feed (`Databases` or `Containers`): the reply, and the
    /// continuation for the next page, if there is one.
    pub fn feed(
        &self,
        resource: &Resource,
        continuation: Option<&str>,
        op: &Operation,
    ) -> Result<(Json, Option<String>)> {
        let mut headers = Vec::new();
        if let Some(token) = continuation {
            headers.push(("x-ms-continuation", token.to_string()));
        }
        let mut response = self.send("GET", resource, &headers, None, op)?;
        let next = continuation_of(&response)?;
        Ok((read_json(&mut response)?, next))
    }

    /// One resource, such as a container's properties.
    pub fn get(&self, resource: &Resource, op: &Operation) -> Result<Json> {
        let mut response = self.send("GET", resource, &[], None, op)?;
        read_json(&mut response)
    }

    /// One page of `query` in a container, at most `max_items` items, added
    /// to `grid` as they arrive. Returns the continuation for the next page,
    /// or `None` when this was the last page or `grid` stopped reading.
    #[allow(clippy::too_many_arguments)]
    pub fn query_page(
        &self,
        database: &str,
        container: &str,
        query: &str,
        continuation: Option<&str>,
        max_items: usize,
        grid: &mut Grid,
        op: &Operation,
    ) -> Result<Option<String>> {
        let body = json!({ "query": query, "parameters": [] }).to_string();
        let mut headers = vec![
            // Exactly this, with no charset: the gateway refuses anything else.
            ("Content-Type", "application/query+json".to_string()),
            ("x-ms-documentdb-isquery", "True".to_string()),
            // A query with no partition key filter reads every partition.
            ("x-ms-documentdb-query-enablecrosspartition", "True".to_string()),
            ("x-ms-max-item-count", max_items.to_string()),
        ];
        if let Some(token) = continuation {
            headers.push(("x-ms-continuation", token.to_string()));
        }
        let resource = Resource::Documents(database, container);
        let mut response = self.send("POST", &resource, &headers, Some(&body), op)?;
        let next = continuation_of(&response)?;
        let page = response.body_mut().with_config().limit(MAX_PAGE_BYTES).reader();
        rows::read_page(page, grid)?;
        Ok(if grid.stopped() { None } else { next })
    }

    /// Send one request and return a successful reply; anything else becomes
    /// a `[Cosmos <code>]` error. An Entra ID token that the server turns
    /// down (it may have expired) is fetched again, once.
    fn send(
        &self,
        verb: &str,
        resource: &Resource,
        headers: &[(&str, String)],
        body: Option<&str>,
        op: &Operation,
    ) -> Result<Response<ureq::Body>> {
        let mut fresh_token = false;
        loop {
            let date = auth::now();
            let authorization = self.authorization(verb, resource, &date, fresh_token)?;
            let url = format!("{}{}", self.creds.base_url, resource.path());
            let timeout = op.remaining()?;
            let mut all: Vec<(&str, &str)> = vec![
                ("Accept", "application/json"),
                ("x-ms-date", &date),
                ("x-ms-version", API_VERSION),
                ("Authorization", &authorization),
            ];
            all.extend(headers.iter().map(|(name, value)| (*name, value.as_str())));
            macro_rules! with_headers {
                ($request:expr) => {{
                    let mut request = $request.config().timeout_global(Some(timeout)).build();
                    for (name, value) in &all {
                        request = request.header(*name, *value);
                    }
                    request
                }};
            }
            let reply = match verb {
                "GET" => with_headers!(self.agent.get(&url)).call(),
                "POST" => with_headers!(self.agent.post(&url)).send(body.unwrap_or_default()),
                _ => return Err(format!("unsupported HTTP method {verb}")),
            };
            let mut response = reply.map_err(|e| self.unreachable(e))?;
            let status = response.status().as_u16();
            if (200..300).contains(&status) {
                return Ok(response);
            }
            if status == 401 && !fresh_token && matches!(self.creds.auth, Auth::Entra(_)) {
                fresh_token = true;
                continue;
            }
            let substatus = header(&response, "x-ms-substatus").and_then(|s| s.trim().parse().ok());
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            return Err(error_message(status, substatus, &bytes));
        }
    }

    /// The `Authorization` header for one request.
    fn authorization(&self, verb: &str, resource: &Resource, date: &str, fresh_token: bool) -> Result<String> {
        match &self.creds.auth {
            Auth::Key(key) => Ok(auth::signed(key, verb, resource.kind(), &resource.link(), date)),
            Auth::Entra(source) => {
                let mut token = self.token.lock().unwrap();
                if fresh_token || token.is_none() {
                    *token = Some(source()?);
                }
                Ok(auth::with_token(token.as_deref().unwrap_or_default()))
            }
        }
    }

    fn unreachable(&self, error: ureq::Error) -> String {
        if let ureq::Error::Timeout(_) = error {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            return "request timed out".into();
        }
        let base = &self.creds.base_url;
        let mut message = format!("cannot reach Cosmos DB at {base}: {error}");
        // Plain HTTP to a TLS port gets a reply that is not HTTP at all.
        if base.starts_with("http://") && message.contains("invalid HTTP version") {
            message.push_str(" (the server may expect TLS: use https:// or `sslmode = require`)");
        } else if base.starts_with("https://") && message.to_ascii_lowercase().contains("certificate") {
            message.push_str(" (a local emulator's own certificate needs `trust_server_certificate = on`)");
        }
        message
    }
}

fn header<'a>(response: &'a Response<ureq::Body>, name: &str) -> Option<&'a str> {
    response.headers().get(name).and_then(|value| value.to_str().ok())
}

/// The token for the next page, if the server sent one. It is sent back
/// as a header, so it must be plain text of a sane length.
fn continuation_of(response: &Response<ureq::Body>) -> Result<Option<String>> {
    let Some(raw) = response.headers().get("x-ms-continuation") else {
        return Ok(None);
    };
    let token = raw.to_str().unwrap_or_default().trim();
    if raw.as_bytes().iter().any(|b| !(b' '..=b'~').contains(b)) || token.len() > MAX_CONTINUATION {
        return Err("[Cosmos bad_reply] the continuation token is not plain text of a usual length".into());
    }
    Ok((!token.is_empty()).then(|| token.to_string()))
}

fn read_json(response: &mut Response<ureq::Body>) -> Result<Json> {
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_REPLY_BYTES)
        .read_to_vec()
        .map_err(|e| format!("could not read the reply from Cosmos DB: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|_| "[Cosmos bad_reply] the reply was not JSON".to_string())
}

/// `[Cosmos <code>] message` for a reply that is not a success.
///
/// The emulator answers a bad query with `{"errors": [{"code": "SC1001",
/// "message": ...}]}`; the service with `{"code": "BadRequest", "message":
/// "Message: {\"errors\": [...]}\r\nActivityId: ..."}`. The code is the
/// query error's `SC...` code when there is one, else the reply's `code`,
/// else a name for the HTTP status, kept to letters, digits, `_` and `.` so
/// that it cannot end the prefix early.
fn error_message(status: u16, substatus: Option<u32>, bytes: &[u8]) -> String {
    let json: Json = serde_json::from_slice(bytes).unwrap_or(Json::Null);
    let message = json["message"].as_str().unwrap_or_default();
    let refused_across_partitions = status == 400
        && (substatus == Some(1004)
            || message.contains("cross partition query can not be directly served by the gateway"));
    if refused_across_partitions {
        return format!("[Cosmos CrossPartitionQuery] {CROSS_PARTITION}");
    }
    let embedded = embedded_errors(message);
    let code = [
        &json["errors"][0]["code"],
        &embedded["errors"][0]["code"],
        &json["code"],
    ]
    .into_iter()
    .filter_map(Json::as_str)
    .map(safe_code)
    .find(|code| !code.is_empty())
    .unwrap_or_else(|| status_name(status));
    let mut text = error_list(&json["errors"])
        .or_else(|| error_list(&embedded["errors"]))
        .or_else(|| error_list(&embedded["Errors"]))
        .unwrap_or_else(|| {
            if message.is_empty() {
                String::from_utf8_lossy(&bytes[..bytes.len().min(500)])
                    .trim()
                    .to_string()
            } else {
                first_part(message).to_string()
            }
        });
    if text.is_empty() {
        text = format!("HTTP {status}");
    }
    if text.chars().count() > MAX_MESSAGE_CHARS {
        text = text.chars().take(MAX_MESSAGE_CHARS).chain(['…']).collect();
    }
    format!("[Cosmos {code}] {text}")
}

/// The service's message without the activity id and request statistics
/// that follow it.
fn first_part(message: &str) -> &str {
    message.split("ActivityId:").next().unwrap_or(message).trim()
}

/// The JSON the service embeds in a message, as in `Message: {"errors": ...}`,
/// ignoring any text after it.
fn embedded_errors(message: &str) -> Json {
    first_part(message)
        .strip_prefix("Message: ")
        .and_then(|inner| serde_json::Deserializer::from_str(inner).into_iter().next())
        .and_then(|first| first.ok())
        .unwrap_or(Json::Null)
}

/// The messages in an error list, whether objects with a `message` or plain strings.
fn error_list(errors: &Json) -> Option<String> {
    let parts: Vec<&str> = errors
        .as_array()?
        .iter()
        .filter_map(|error| error.as_str().or_else(|| error["message"].as_str()))
        .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

fn safe_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
        .take(64)
        .collect()
}

/// The service's own names for the statuses it answers with.
fn status_name(status: u16) -> String {
    match status {
        400 => "BadRequest",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "NotFound",
        408 => "RequestTimeout",
        409 => "Conflict",
        413 => "RequestEntityTooLarge",
        429 => "TooManyRequests",
        500 => "InternalServerError",
        503 => "ServiceUnavailable",
        _ => return format!("http_{status}"),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resources_have_paths_and_signed_links() {
        let docs = Resource::Documents("shop", "we ird/x");
        assert_eq!(docs.path(), "/dbs/shop/colls/we%20ird%2Fx/docs");
        assert_eq!((docs.kind(), docs.link().as_str()), ("docs", "dbs/shop/colls/we ird/x"));
        assert_eq!(
            (Resource::Databases.kind(), Resource::Databases.link()),
            ("dbs", String::new())
        );
        assert_eq!(Resource::Containers("shop").link(), "dbs/shop");
        assert_eq!(Resource::Container("shop", "o").path(), "/dbs/shop/colls/o");
    }

    #[test]
    fn errors_take_a_safe_code_from_either_reply_shape() {
        // The vNext emulator.
        let emulator = br#"{"errors":[{"severity":"Error","location":{"start":0,"end":5},"code":"SC1001","message":"Syntax error, incorrect syntax near 'SELEC'."}]}"#;
        assert_eq!(
            error_message(400, None, emulator),
            "[Cosmos SC1001] Syntax error, incorrect syntax near 'SELEC'."
        );
        // The service, with the query error inside its message.
        let service = br#"{"code":"BadRequest","message":"Message: {\"errors\":[{\"severity\":\"Error\",\"location\":{\"start\":7,\"end\":8},\"code\":\"SC1001\",\"message\":\"Syntax error, incorrect syntax near 'x'.\"}]}\r\nActivityId: 0b2c, Microsoft.Azure.Documents.Common/2.14.0"}"#;
        assert_eq!(
            error_message(400, None, service),
            "[Cosmos SC1001] Syntax error, incorrect syntax near 'x'."
        );
        let missing =
            br#"{"code":"NotFound","message":"Message: {\"Errors\":[\"Resource Not Found\"]}\r\nActivityId: 1"}"#;
        assert_eq!(
            error_message(404, None, missing),
            "[Cosmos NotFound] Resource Not Found"
        );
        let forbidden = br#"{"code":"Forbidden","message":"Request blocked by Auth x\r\nActivityId: 2"}"#;
        assert_eq!(
            error_message(403, None, forbidden),
            "[Cosmos Forbidden] Request blocked by Auth x"
        );
        // A code cannot end the prefix early, and no code falls back to the status.
        assert!(error_message(400, None, br#"{"code":"Bad] fake","message":"m"}"#).starts_with("[Cosmos Badfake] m"));
        assert_eq!(error_message(401, None, b""), "[Cosmos Unauthorized] HTTP 401");
        assert_eq!(
            error_message(502, None, b"<html>bad gateway</html>"),
            "[Cosmos http_502] <html>bad gateway</html>"
        );
        let long = format!(r#"{{"code":"BadRequest","message":"{}"}}"#, "x".repeat(5000));
        assert!(error_message(400, None, long.as_bytes()).chars().count() < 1100);
    }

    #[test]
    fn the_gateway_refusing_a_cross_partition_query_is_explained() {
        let body = br#"{"code":"BadRequest","message":"The provided cross partition query can not be directly served by the gateway. This is a first chance (internal) exception.\r\nActivityId: 3","additionalErrorInfo":"{}"}"#;
        for (substatus, bytes) in [(Some(1004), &b"{}"[..]), (None, &body[..])] {
            let error = error_message(400, substatus, bytes);
            assert!(
                error.starts_with("[Cosmos CrossPartitionQuery] Cosmos DB's gateway cannot run"),
                "{error}"
            );
        }
        assert!(error_message(400, Some(1001), b"{}").starts_with("[Cosmos BadRequest]"));
    }
}
