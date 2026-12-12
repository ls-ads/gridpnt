//! Requests to TDengine's REST interface (taosAdapter), and only this one
//! (D-042): `POST /rest/sql`, or `POST /rest/sql/<database>` to name the
//! database that names without one resolve in, with one SQL statement as the
//! body. A database name goes into the path only when it is a plain name.
//!
//! The reply is `{"code": 0, "column_meta": [[name, type, length], ...],
//! "data": [[...], ...], "rows": n}`, read as it arrives and dropped one row
//! past the cap; a failure is `{"code": <error code>, "desc": "..."}`, with
//! HTTP 200 when the database itself refused the statement.
//!
//! Errors start with a fixed `[TDengine <code>]` prefix: the error code as
//! TDengine's documentation writes it (`0x2600`), or `http_<status>` (always
//! for 401 and 403); privacy mode never reads the message. (D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::cloud_auth::base64_encode;
use crate::backend::json_stream::{self, Reply, Shape};
use crate::backend::{Result, endpoint};
use crate::config;

/// Replies are bounded by the row limit; this only stops a hostile one.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 1024 * 1024;

pub struct Credentials {
    /// taosAdapter's address, such as `https://tdengine.example.com:6041`.
    pub base_url: String,
    /// HTTP Basic for the connection's user.
    pub authorization: Option<String>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    /// The password comes from `TDENGINE_PASSWORD`. (SAFE-009)
    pub fn from_config(cfg: &config::Tdengine) -> Result<Self> {
        let authorization = match &cfg.user {
            None => None,
            Some(user) => {
                let password = std::env::var("TDENGINE_PASSWORD")
                    .ok()
                    .filter(|p| !p.is_empty())
                    .ok_or("TDengine needs TDENGINE_PASSWORD for `user`")?;
                if user.contains(':') {
                    return Err("TDengine user name cannot contain `:`".into());
                }
                Some(format!(
                    "Basic {}",
                    base64_encode(format!("{user}:{password}").as_bytes())
                ))
            }
        };
        Ok(Credentials {
            base_url: endpoint::base_url("TDengine", &cfg.host, cfg.port, cfg.sslmode, 6041)?,
            authorization,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        Client {
            agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
            creds: Arc::new(creds),
        }
    }

    /// Run one statement, in `database` when given, and read at most
    /// `cap + 1` rows of it.
    pub fn sql(&self, statement: &str, database: Option<&str>, cap: usize, timeout: Duration) -> Result<Reply> {
        let path = match database {
            Some(name) => {
                config::check_tdengine_database(name).map_err(|e| format!("[TDengine bad_database] {e}"))?;
                format!("/rest/sql/{name}")
            }
            None => "/rest/sql".to_string(),
        };
        let mut request = self
            .agent
            .post(format!("{}{path}", self.creds.base_url))
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json")
            .header("Content-Type", "text/plain; charset=utf-8");
        if let Some(value) = &self.creds.authorization {
            request = request.header("Authorization", value);
        }
        let mut response = request.send(statement.as_bytes()).map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach TDengine: {other}"),
        })?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
            return Err(error_message(status, &reply, &bytes));
        }
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        let reply = json_stream::read("TDengine", reader, Shape::Field("data"), cap)?;
        // The database's own refusal comes with HTTP 200 and a code.
        if reply
            .other
            .get("code")
            .and_then(Json::as_i64)
            .is_some_and(|code| code != 0)
        {
            let other = Json::Object(reply.other.clone());
            return Err(error_message(status, &other, b""));
        }
        Ok(reply)
    }
}

/// `[TDengine <code>] message`: the reply's code in TDengine's hexadecimal
/// spelling (its low 16 bits, as the documentation lists them), or
/// `http_<status>` for a refused login or a reply without a code.
fn error_message(status: u16, reply: &Json, bytes: &[u8]) -> String {
    let code = reply["code"].as_i64().filter(|code| *code != 0);
    let kind = match code {
        Some(code) if !matches!(status, 401 | 403) => format!("0x{:04X}", code & 0xffff),
        _ => format!("http_{status}"),
    };
    let message = reply["desc"].as_str().map(str::to_string).unwrap_or_else(|| {
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
        if text.trim_start().starts_with('<') {
            format!("TDengine answered HTTP {status}")
        } else {
            text.lines().next().unwrap_or("").trim().to_string()
        }
    });
    format!("[TDengine {kind}] {message}").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn errors_carry_the_code_as_tdengine_writes_it() {
        let syntax = json!({"code": 9728, "desc": "syntax error near \"x\""});
        assert_eq!(
            error_message(200, &syntax, b""),
            "[TDengine 0x2600] syntax error near \"x\""
        );
        // A code with the high bits set, as the C library returns them.
        let negative = json!({"code": -2147473920i64, "desc": "Table does not exist"});
        assert!(error_message(400, &negative, b"").starts_with("[TDengine 0x2600] "));
        let login = json!({"code": 65535, "desc": "Authentication failure"});
        assert_eq!(
            error_message(401, &login, b""),
            "[TDengine http_401] Authentication failure"
        );
        assert_eq!(
            error_message(502, &Json::Null, b"<html>Bad Gateway</html>"),
            "[TDengine http_502] TDengine answered HTTP 502"
        );
        assert_eq!(
            error_message(500, &Json::Null, b"oops\nmore"),
            "[TDengine http_500] oops"
        );
    }
}
