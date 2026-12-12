//! Requests to VictoriaLogs' HTTP API, and only these: a `GET` of `query`,
//! `field_names`, `stream_field_names` or `stream_field_values` under
//! `/select/logsql/`. Nothing under `/insert/` or `/delete/` is ever called,
//! nor `tail`, which never ends. (D-042)
//!
//! A query's reply is JSON lines, one log per line, read one at a time and
//! stopped one past the cap; dropping the rest closes the connection, which
//! stops the query on the server. Errors are plain text and start with a
//! fixed `[VictoriaLogs http_<status>]` prefix, so privacy mode never reads
//! the server's message. (SAFE-005, D-024)

use std::io::{BufRead, BufReader, Read};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::endpoint::encode;
use crate::backend::json_stream::Ordered;
use crate::backend::logs::Table;
use crate::backend::{Result, ResultSet, Value, endpoint};
use crate::config;

const MAX_BODY_BYTES: u64 = 256 * 1024 * 1024;
const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 1024 * 1024;

pub struct Credentials {
    pub base_url: String,
    pub authorization: Option<String>,
    /// `AccountID` and `ProjectID`; none means VictoriaLogs' tenant 0:0.
    pub tenant: Option<(u32, u32)>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::VictoriaLogs) -> Result<Self> {
        Ok(Credentials {
            base_url: endpoint::base_url("VictoriaLogs", &cfg.host, cfg.port, cfg.sslmode, 9428)?,
            authorization: endpoint::authorization(
                "VictoriaLogs",
                cfg.user.as_deref(),
                "VICTORIALOGS_PASSWORD",
                "VICTORIALOGS_TOKEN",
            )?,
            tenant: cfg.tenant,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

/// The read endpoints gridpnt calls, each with `GET`.
#[derive(Clone, Copy)]
pub(super) enum Endpoint {
    /// Logs matching a query.
    Query,
    /// The field names of the logs a query matches.
    FieldNames,
    /// The stream field names of the logs a query matches.
    StreamFieldNames,
    /// One stream field's values.
    StreamFieldValues,
}

impl Endpoint {
    fn path(self) -> &'static str {
        match self {
            Endpoint::Query => "/select/logsql/query",
            Endpoint::FieldNames => "/select/logsql/field_names",
            Endpoint::StreamFieldNames => "/select/logsql/stream_field_names",
            Endpoint::StreamFieldValues => "/select/logsql/stream_field_values",
        }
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

    /// `GET` an endpoint; the reply once VictoriaLogs answered 200.
    fn get(
        &self,
        endpoint: Endpoint,
        params: &[(&str, String)],
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let query: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
        let url = format!("{}{}?{}", self.creds.base_url, endpoint.path(), query.join("&"));
        let mut request = self
            .agent
            .get(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json");
        if let Some((account, project)) = self.creds.tenant {
            request = request
                .header("AccountID", &account.to_string())
                .header("ProjectID", &project.to_string());
        }
        if let Some(value) = &self.creds.authorization {
            request = request.header("Authorization", value);
        }
        let mut response = request.call().map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach VictoriaLogs: {other}"),
        })?;
        let status = response.status().as_u16();
        if status != 200 {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            let message = String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
                .trim()
                .to_string();
            return Err(format!("[VictoriaLogs http_{status}] {message}").trim_end().to_string());
        }
        Ok(response)
    }

    /// The names or values a metadata endpoint lists, in the order sent:
    /// `{"values": [{"value": "app", "hits": 12}, ...]}`.
    pub fn values(&self, endpoint: Endpoint, params: &[(&str, String)], timeout: Duration) -> Result<Vec<String>> {
        let mut response = self.get(endpoint, params, timeout)?;
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("could not read the reply from VictoriaLogs: {other}"),
            })?;
        let reply: Json = serde_json::from_slice(&bytes)
            .map_err(|e| format!("[VictoriaLogs bad_reply] the reply was not JSON: {e}"))?;
        Ok(reply["values"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["value"].as_str())
            .map(str::to_string)
            .collect())
    }

    /// Run a query and read at most `cap` logs.
    pub fn query(&self, params: &[(&str, String)], cap: usize, timeout: Duration) -> Result<ResultSet> {
        let mut response = self.get(Endpoint::Query, params, timeout)?;
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        read_lines(reader, cap)
    }
}

/// Read JSON lines, one log per line, into a table of at most `cap` rows:
/// `_time` first, the other fields in the order first sent, `_msg` last.
fn read_lines(body: impl Read, cap: usize) -> Result<ResultSet> {
    let mut reader = BufReader::new(body);
    let mut table = Table::new("_time", "_msg", "field");
    let mut line = Vec::new();
    let mut truncated = false;
    loop {
        line.clear();
        let read = (&mut reader)
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', &mut line)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "request timed out".to_string(),
                _ => format!("could not read the reply from VictoriaLogs: {e}"),
            })?;
        if read == 0 {
            break;
        }
        let text = line.trim_ascii();
        if text.is_empty() {
            continue;
        }
        // A log past the cap shows the result was cut off; the rest is never read.
        if table.len() >= cap {
            truncated = true;
            break;
        }
        let Ordered(fields) = serde_json::from_slice(text)
            .map_err(|e| format!("[VictoriaLogs bad_reply] the reply was not JSON lines: {e}"))?;
        let row = fields.into_iter().map(|(name, value)| {
            let text = match value {
                Json::String(text) => text,
                other => other.to_string(),
            };
            let text = if name == "_time" { nine_digits(&text) } else { text };
            (name, Value::Text(text))
        });
        if !table.push(row) {
            truncated = true;
            break;
        }
    }
    Ok(table.finish(truncated))
}

/// VictoriaLogs' `_time` (RFC 3339 in UTC, trailing zeros of the fraction
/// dropped) with all nine digits of the fraction, so times sort as text.
/// Anything else is kept as sent.
fn nine_digits(time: &str) -> String {
    let Some(body) = time.strip_suffix('Z') else {
        return time.to_string();
    };
    if !body.is_char_boundary(19) || body.as_bytes().get(10) != Some(&b'T') {
        return time.to_string();
    }
    let (seconds, fraction) = body.split_at(19);
    let digits = fraction.strip_prefix('.').unwrap_or(fraction);
    let plain = (fraction.is_empty() || fraction.starts_with('.'))
        && digits.len() <= 9
        && digits.bytes().all(|b| b.is_ascii_digit());
    if plain {
        format!("{seconds}.{digits:0<9}Z")
    } else {
        time.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_lines_keep_their_field_order_with_the_time_first_and_the_message_last() {
        let body = concat!(
            "{\"_msg\":\"hello\",\"_stream\":\"{app=\\\"api\\\"}\",\"_time\":\"2024-01-02T03:04:05.5Z\",\"host\":\"a\"}\n",
            "{\"_time\":\"2024-01-02T03:04:05Z\",\"level\":\"warn\",\"hits\":3}\n",
        );
        let rs = read_lines(body.as_bytes(), 10).unwrap();
        assert_eq!(rs.columns, ["_time", "_stream", "host", "level", "hits", "_msg"]);
        assert_eq!(rs.rows[0][0], Value::Text("2024-01-02T03:04:05.500000000Z".into()));
        assert_eq!(rs.rows[1][0], Value::Text("2024-01-02T03:04:05.000000000Z".into()));
        assert_eq!(rs.rows[1][4], Value::Text("3".into()));
        assert_eq!(rs.rows[1][5], Value::Null);
        assert!(!rs.truncated);
        assert!(read_lines(body.as_bytes(), 1).unwrap().truncated);
        assert!(
            read_lines("not json\n".as_bytes(), 5)
                .unwrap_err()
                .starts_with("[VictoriaLogs bad_reply]")
        );
        assert_eq!(nine_digits("2024-01-02 03:04:05"), "2024-01-02 03:04:05");
        assert_eq!(nine_digits("x"), "x");
    }
}
