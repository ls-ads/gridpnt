//! Requests to Dremio's REST API: `/api/v3` on Dremio Software, or
//! `/v0/projects/<id>` on Dremio Cloud, which answer in the same shapes.
//!
//! A query is a job: `POST /sql` answers `{"id"}`, `GET /job/<id>` reports
//! its state, and `GET /job/<id>/results?offset=&limit=` returns at most 500
//! rows a page as objects keyed by column name. Every error starts with a
//! fixed `[Dremio <code>]` prefix for privacy mode. (D-024)

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value as Json, json};
use ureq::Agent;

use crate::backend::enterprise::Operation;
use crate::backend::enterprise::http::{self as shared, Job};
use crate::backend::enterprise::rows::Rows;
use crate::backend::{Result, ResultSet, endpoint};
use crate::config;

const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Dremio returns at most this many rows a page.
const PAGE_ROWS: usize = 500;
const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Credentials {
    /// The server's base URL, such as `https://dremio.example.com:9047`.
    pub base_url: String,
    /// A Dremio Cloud project id; `None` for Dremio Software.
    pub project_id: Option<String>,
    /// A personal access token, sent as a bearer token.
    pub token: Option<String>,
    /// A user and password to log in with (Dremio Software).
    pub login: Option<(String, String)>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    /// `DREMIO_TOKEN`, or `DREMIO_PASSWORD` for the connection's `user`. (SAFE-009)
    pub fn from_config(cfg: &config::Dremio) -> Result<Self> {
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let token = env("DREMIO_TOKEN").map(|t| t.trim().to_string());
        let login = match (&cfg.user, env("DREMIO_PASSWORD")) {
            (Some(user), Some(password)) if token.is_none() => Some((user.clone(), password)),
            _ => None,
        };
        if token.is_none() && login.is_none() {
            return Err(match &cfg.user {
                Some(_) => "Dremio needs DREMIO_PASSWORD for `user`, or DREMIO_TOKEN".into(),
                None => "Dremio needs DREMIO_TOKEN (a personal access token), or `user` and DREMIO_PASSWORD".into(),
            });
        }
        if cfg.project_id.is_some() && token.is_none() {
            return Err("Dremio Cloud needs DREMIO_TOKEN (a personal access token)".into());
        }
        Ok(Credentials {
            base_url: endpoint::base_url("Dremio", &cfg.host, cfg.port, cfg.sslmode, 9047)?,
            project_id: cfg.project_id.clone(),
            token,
            login,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

struct Inner {
    creds: Credentials,
    /// The `Authorization` value from the last login, `_dremio<token>`.
    session: Mutex<Option<String>>,
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    inner: Arc<Inner>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        Client {
            agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
            inner: Arc::new(Inner {
                creds,
                session: Mutex::new(None),
            }),
        }
    }

    /// The URL of an API path such as `/sql`.
    fn url(&self, path: &str) -> String {
        let creds = &self.inner.creds;
        match &creds.project_id {
            Some(project) => format!("{}/v0/projects/{project}{path}", creds.base_url),
            None => format!("{}/api/v3{path}", creds.base_url),
        }
    }

    /// The `Authorization` value, logging in first when needed.
    fn authorization(&self, timeout: Duration) -> Result<String> {
        let creds = &self.inner.creds;
        if let Some(token) = &creds.token {
            return Ok(format!("Bearer {token}"));
        }
        if let Some(session) = self.inner.session.lock().unwrap().clone() {
            return Ok(session);
        }
        let (user, password) = creds.login.as_ref().ok_or("Dremio has no credentials")?;
        let body = json!({ "userName": user, "password": password });
        let (status, reply) = self.send(
            "POST",
            &format!("{}/apiv2/login", creds.base_url),
            None,
            Some(&body),
            timeout,
        )?;
        if !(200..300).contains(&status) {
            return Err(error_message(status, &reply));
        }
        let token = reply["token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or("[Dremio bad_reply] the login reply has no token")?;
        let session = format!("_dremio{token}");
        *self.inner.session.lock().unwrap() = Some(session.clone());
        Ok(session)
    }

    fn send(
        &self,
        method: &str,
        url: &str,
        authorization: Option<&str>,
        body: Option<&Json>,
        timeout: Duration,
    ) -> Result<(u16, Json)> {
        macro_rules! prepared {
            ($request:expr) => {{
                let request = $request
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json");
                match authorization {
                    Some(value) => request.header("Authorization", value),
                    None => request,
                }
            }};
        }
        let response = match (method, body) {
            ("GET", _) => prepared!(self.agent.get(url)).call(),
            ("POST", Some(body)) => prepared!(self.agent.post(url))
                .header("Content-Type", "application/json")
                .send(body.to_string()),
            ("POST", None) => prepared!(self.agent.post(url)).send_empty(),
            _ => unreachable!("unused HTTP method"),
        };
        let mut response = response.map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach Dremio: {other}"),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| format!("could not read the reply from Dremio: {e}"))?;
        let json = match serde_json::from_slice(&bytes) {
            Ok(json) => json,
            Err(_) if bytes.is_empty() || !(200..300).contains(&status) => {
                let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
                    .trim()
                    .to_string();
                json!({ "errorMessage": text })
            }
            Err(_) => return Err("[Dremio bad_reply] the reply was not JSON".into()),
        };
        Ok((status, json))
    }

    /// One API call. A login that expired is renewed once.
    pub fn call(&self, method: &str, path: &str, body: Option<&Json>, timeout: Duration) -> Result<Json> {
        let url = self.url(path);
        for attempt in 0..2 {
            let authorization = self.authorization(timeout)?;
            let (status, reply) = self.send(method, &url, Some(&authorization), body, timeout)?;
            if status == 401 && attempt == 0 && self.inner.creds.token.is_none() {
                *self.inner.session.lock().unwrap() = None;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(error_message(status, &reply));
            }
            return Ok(reply);
        }
        unreachable!("the loop returns on its second pass")
    }

    /// Ask Dremio to stop job `id`. Best effort.
    pub fn cancel(&self, id: &str) {
        let _ = self.call("POST", &format!("/job/{id}/cancel"), None, CANCEL_TIMEOUT);
    }

    /// Run `sql` as a job and read at most `cap` rows of its result. Cancel
    /// and timeout cancel the job.
    pub fn query(&self, sql: &str, cap: usize, op: &Operation, job: &Job) -> Result<ResultSet> {
        let submitted = self.call("POST", "/sql", Some(&json!({ "sql": sql })), op.submission_timeout()?)?;
        let id = shared::id(&submitted["id"]).ok_or("[Dremio bad_reply] the reply has no job id")?;
        let (stopper, stop_id) = (self.clone(), id.clone());
        job.track(move || stopper.cancel(&stop_id))?;
        let result = self.wait_and_read(&id, cap, op);
        job.finished(op, &result);
        result
    }

    fn wait_and_read(&self, id: &str, cap: usize, op: &Operation) -> Result<ResultSet> {
        let mut pause = Duration::from_millis(50);
        let status = loop {
            let status = self.call("GET", &format!("/job/{id}"), None, op.remaining()?)?;
            match status["jobState"].as_str().unwrap_or("") {
                "COMPLETED" => break status,
                "FAILED" => return Err(failure(&status)),
                "CANCELED" | "CANCELLED" => {
                    let reason = status["cancellationReason"].as_str().unwrap_or("the job was cancelled");
                    return Err(format!("[Dremio CANCELED] {reason}"));
                }
                _ => {}
            }
            thread::sleep(pause.min(op.remaining()?));
            pause = (pause * 3 / 2).min(Duration::from_secs(1));
        };
        let total = status["rowCount"].as_u64().unwrap_or(0) as usize;
        // One row past the cap shows the result was cut off.
        let wanted = total.min(cap.saturating_add(1));
        let mut rows = Rows::default();
        let mut offset = 0;
        loop {
            // Even an empty result is read once, for its columns.
            let limit = (wanted - offset).clamp(1, PAGE_ROWS);
            let page = self.call(
                "GET",
                &format!("/job/{id}/results?offset={offset}&limit={limit}"),
                None,
                op.remaining()?,
            )?;
            let (names, types) = schema(&page["schema"]);
            let got = page["rows"].as_array().map_or(0, Vec::len);
            rows.page(&names, &types, &page["rows"], cap)?;
            offset += got;
            if rows.result.truncated || got == 0 || offset >= wanted {
                break;
            }
        }
        rows.result.truncated |= total > cap;
        Ok(rows.result)
    }
}

/// Column names and type names from a result's `schema`.
fn schema(fields: &Json) -> (Json, Json) {
    let fields = fields.as_array().map(Vec::as_slice).unwrap_or_default();
    let names = fields.iter().map(|f| f["name"].clone()).collect();
    let types = fields.iter().map(|f| Json::from(type_name(&f["type"]))).collect();
    (Json::Array(names), Json::Array(types))
}

/// A field type such as `{"name": "DECIMAL", "precision": 38, "scale": 2}`
/// as `DECIMAL(38,2)`.
pub(super) fn type_name(ty: &Json) -> String {
    let name = ty["name"].as_str().unwrap_or("").to_string();
    match (ty["precision"].as_u64(), ty["scale"].as_u64()) {
        (Some(p), Some(s)) if name == "DECIMAL" => format!("{name}({p},{s})"),
        _ => name,
    }
}

/// `[Dremio <kind>] message` for a failed job. The message loses Dremio's
/// stack trace, which starts after the first blank line.
fn failure(status: &Json) -> String {
    let message = status["errorMessage"].as_str().unwrap_or("the query failed");
    let message = message.split("\n\n").next().unwrap_or(message).trim();
    let message: String = message.chars().take(2000).collect();
    format!("[Dremio {}] {message}", kind(&message))
}

/// A fixed name for the kind of a job's failure, read from the shape of
/// its message: Calcite's parse errors start `Encountered`, missing objects
/// say `not found`, and executor errors start with their type, such as
/// `FUNCTION ERROR:`. Only these fixed names reach the error's prefix.
fn kind(message: &str) -> &'static str {
    const TYPES: [&str; 9] = [
        "PARSE",
        "VALIDATION",
        "FUNCTION",
        "PERMISSION",
        "RESOURCE",
        "OUT_OF_MEMORY",
        "UNSUPPORTED_OPERATION",
        "PLAN",
        "DATA_READ",
    ];
    if let Some((head, _)) = message.split_once(" ERROR:")
        && let Some(found) = TYPES.iter().find(|t| **t == head)
    {
        return found;
    }
    if message.starts_with("Encountered ") || message.starts_with("Failure parsing") {
        "PARSE"
    } else if (message.starts_with("Object '") || message.starts_with("Table '")) && message.contains("' not found") {
        "NOT_FOUND"
    } else if message.starts_with("Column '") && message.contains("' not found") {
        "VALIDATION"
    } else {
        "FAILED"
    }
}

/// `[Dremio http_<status>] message` for a failed request.
fn error_message(status: u16, reply: &Json) -> String {
    let mut message = reply["errorMessage"]
        .as_str()
        .or_else(|| reply["message"].as_str())
        .filter(|m| !m.is_empty())
        .map_or_else(|| format!("HTTP {status}"), str::to_string);
    if status == 401 {
        message.push_str(" (set DREMIO_TOKEN, or `user` and DREMIO_PASSWORD)");
    }
    format!("[Dremio http_{status}] {message}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_and_errors_keep_their_shape() {
        assert_eq!(
            type_name(&json!({"name": "DECIMAL", "precision": 38, "scale": 2})),
            "DECIMAL(38,2)"
        );
        assert_eq!(type_name(&json!({"name": "VARCHAR"})), "VARCHAR");
        assert_eq!(
            error_message(400, &json!({"errorMessage": "Failure parsing the query."})),
            "[Dremio http_400] Failure parsing the query."
        );
        assert!(error_message(401, &Json::Null).starts_with("[Dremio http_401] HTTP 401 (set DREMIO_TOKEN"));
        let failed = |message: &str| failure(&json!({"jobState": "FAILED", "errorMessage": message}));
        assert_eq!(failed("Table 'x' not found"), "[Dremio NOT_FOUND] Table 'x' not found");
        assert_eq!(
            failed("Object 'nosuch' not found. Please check that it exists in the selected context."),
            "[Dremio NOT_FOUND] Object 'nosuch' not found. Please check that it exists in the selected context."
        );
        assert!(failed("Encountered \"FROM <EOF>\" at line 1").starts_with("[Dremio PARSE] "));
        assert!(failed("Column 'c' not found in any table").starts_with("[Dremio VALIDATION] "));
        assert_eq!(
            failed("FUNCTION ERROR: Failed to cast\n\nSqlOperatorImpl PROJECT\n  (org.apache.Foo) at x"),
            "[Dremio FUNCTION] FUNCTION ERROR: Failed to cast"
        );
        assert!(failed("SYSTEM ERROR: boom").starts_with("[Dremio FAILED] "));
        assert!(failed("Bad] ERROR: x").starts_with("[Dremio FAILED] "));
    }

    #[test]
    fn cloud_projects_and_software_use_their_own_paths() {
        let creds = |project: Option<&str>| Credentials {
            tls: Default::default(),
            base_url: "https://d.example.com".into(),
            project_id: project.map(str::to_string),
            token: Some("t".into()),
            login: None,
            trust_server_certificate: false,
        };
        assert_eq!(Client::new(creds(None)).url("/sql"), "https://d.example.com/api/v3/sql");
        assert_eq!(
            Client::new(creds(Some("p-1"))).url("/sql"),
            "https://d.example.com/v0/projects/p-1/sql"
        );
    }
}
