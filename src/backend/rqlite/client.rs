//! Requests to rqlite's HTTP API, and only this one (D-042):
//! `GET /db/query?q=<SQL>&level=<level>`, with neither `associative` nor
//! `timings`, so the reply is `{"results": [{"columns": [...], "types":
//! [...], "values": [[...], ...]}]}` (or `{"error": "..."}` in place of a
//! result). `/db/execute`, `/db/request` (which runs writes as well as
//! reads), `/db/load`, `/db/backup`, `/boot`, `/remove` and the rest are
//! never called.
//!
//! The reply is read as it arrives and dropped one row past the cap.
//!
//! Errors start with a fixed `[rqlite <kind>]` prefix: a name read from the
//! shape of SQLite's message (`no_such_table`, `syntax_error` ...; rqlite
//! has no error codes), or `http_<status>`; privacy mode never reads the
//! message. (D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::cloud_auth::base64_encode;
use crate::backend::endpoint::encode;
use crate::backend::json_stream::{self, Reply, Shape};
use crate::backend::{Result, endpoint};
use crate::config;

/// Replies are bounded by the row limit; this only stops a hostile one.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 1024 * 1024;

pub struct Credentials {
    /// The node's address, such as `https://rqlite.example.com:4001`.
    pub base_url: String,
    /// HTTP Basic for the connection's user.
    pub authorization: Option<String>,
    /// The read consistency level: none, weak, linearizable or strong.
    pub level: String,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    /// The password comes from `RQLITE_PASSWORD`. (SAFE-009)
    pub fn from_config(cfg: &config::Rqlite) -> Result<Self> {
        let authorization = match &cfg.user {
            None => None,
            Some(user) => {
                let password = std::env::var("RQLITE_PASSWORD")
                    .ok()
                    .filter(|p| !p.is_empty())
                    .ok_or("rqlite needs RQLITE_PASSWORD for `user`")?;
                if user.contains(':') {
                    return Err("rqlite user name cannot contain `:`".into());
                }
                Some(format!(
                    "Basic {}",
                    base64_encode(format!("{user}:{password}").as_bytes())
                ))
            }
        };
        Ok(Credentials {
            base_url: endpoint::base_url("rqlite", &cfg.host, cfg.port, cfg.sslmode, 4001)?,
            authorization,
            level: cfg.level.clone(),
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

    /// Run one query and read at most `cap + 1` of its rows.
    pub fn query(&self, sql: &str, cap: usize, timeout: Duration) -> Result<Reply> {
        let url = format!(
            "{}/db/query?q={}&level={}",
            self.creds.base_url,
            encode(sql),
            encode(&self.creds.level)
        );
        let mut request = self
            .agent
            .get(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json");
        if let Some(value) = &self.creds.authorization {
            request = request.header("Authorization", value);
        }
        let mut response = request.call().map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach rqlite: {other}"),
        })?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
            let first = text.lines().next().unwrap_or("").trim();
            return Err(format!("[rqlite http_{status}] {first}").trim_end().to_string());
        }
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        let reply = json_stream::read("rqlite", reader, Shape::FirstIn("results", "values"), cap)?;
        // A failed statement answers HTTP 200 with an error in its result.
        if let Some(message) = reply.other.get("error").and_then(Json::as_str) {
            return Err(format!("[rqlite {}] {message}", kind(message)));
        }
        Ok(reply)
    }
}

/// A fixed name for SQLite's message, read from its shape.
fn kind(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.starts_with("no such table") {
        "no_such_table"
    } else if lower.starts_with("no such column") {
        "no_such_column"
    } else if lower.starts_with("no such function") {
        "no_such_function"
    } else if lower.contains("syntax error")
        || lower.contains("incomplete input")
        || lower.contains("unrecognized token")
    {
        "syntax_error"
    } else if lower.contains("via query operation") || lower.contains("readonly") || lower.contains("read-only") {
        "read_only"
    } else {
        "sql_error"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_named_by_the_shape_of_sqlites_message() {
        assert_eq!(kind("no such table: people"), "no_such_table");
        assert_eq!(kind("no such column: x"), "no_such_column");
        assert_eq!(kind("near \"SELEC\": syntax error"), "syntax_error");
        assert_eq!(kind("incomplete input"), "syntax_error");
        assert_eq!(kind("attempt to change database via query operation"), "read_only");
        assert_eq!(kind("attempt to write a readonly database"), "read_only");
        assert_eq!(kind("misuse of aggregate: count()"), "sql_error");
    }
}
