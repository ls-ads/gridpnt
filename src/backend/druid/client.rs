//! Requests to Druid's SQL API, read while the reply arrives.
//!
//! `POST /druid/v2/sql` with `resultFormat: arrayLines` and all three header
//! rows answers one JSON array per line: the column names, Druid's own types,
//! the SQL types, then one line per row, and a blank line last. A reply
//! without that blank line was cut short (Druid closes the connection when a
//! query fails after its first rows went out), so it is an error.
//! `sqlOuterLimit` makes Druid stop one row past the cap, and reading stops
//! there too. (SAFE-005) Every error starts with a fixed `[Druid <code>]`
//! prefix for privacy mode. (D-024)

use std::io::{BufRead, BufReader, Read};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value as Json, json};
use ureq::Agent;

use crate::backend::enterprise::rows::Rows;
use crate::backend::{Result, ResultSet, endpoint};
use crate::config;

/// The most bytes read from one reply; the row and cell caps stop it sooner.
const MAX_BODY_BYTES: u64 = 128 * 1024 * 1024;
/// The longest single row line.
const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 1024 * 1024;
const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Credentials {
    /// The Router's or Broker's base URL, such as `https://druid.example.com`.
    pub base_url: String,
    /// A complete `Authorization` header value, if the server needs one.
    pub authorization: Option<String>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    /// `DRUID_TOKEN`, or `DRUID_PASSWORD` for the connection's `user`. (SAFE-009)
    pub fn from_config(cfg: &config::Druid) -> Result<Self> {
        Ok(Credentials {
            base_url: endpoint::base_url("Druid", &cfg.host, cfg.port, cfg.sslmode, 8888)?,
            authorization: endpoint::authorization("Druid", cfg.user.as_deref(), "DRUID_PASSWORD", "DRUID_TOKEN")?,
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

    /// Run `sql` with its `?` parameters bound to `parameters`, tagged `id`,
    /// and read at most `cap` rows.
    pub fn query(
        &self,
        sql: &str,
        parameters: &[String],
        cap: usize,
        id: &str,
        timeout: Duration,
    ) -> Result<ResultSet> {
        let body = json!({
            "query": sql,
            "resultFormat": "arrayLines",
            "header": true,
            "typesHeader": true,
            "sqlTypesHeader": true,
            "parameters": parameters
                .iter()
                .map(|value| json!({ "type": "VARCHAR", "value": value }))
                .collect::<Vec<_>>(),
            "context": {
                "sqlQueryId": id,
                // Druid gives up when gridpnt does.
                "timeout": timeout.as_millis().clamp(1, u64::MAX as u128) as u64,
                // Druid stops one row past the cap. (SAFE-005)
                "sqlOuterLimit": cap.saturating_add(1).min(i32::MAX as usize),
            },
        });
        let mut request = self
            .agent
            .post(format!("{}/druid/v2/sql", self.creds.base_url))
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        if let Some(value) = &self.creds.authorization {
            request = request.header("Authorization", value);
        }
        let mut response = request.send(body.to_string()).map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach Druid: {other}"),
        })?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            return Err(error_message(status, &bytes));
        }
        read(response.body_mut().with_config().limit(MAX_BODY_BYTES).reader(), cap)
    }

    /// Ask Druid to stop the query tagged `id`. Best effort: if the query
    /// already finished, or the user may not cancel it, only gridpnt stops
    /// waiting.
    pub fn cancel(&self, id: &str) {
        let mut request = self
            .agent
            .delete(format!("{}/druid/v2/sql/{id}", self.creds.base_url))
            .config()
            .timeout_global(Some(CANCEL_TIMEOUT))
            .build();
        if let Some(value) = &self.creds.authorization {
            request = request.header("Authorization", value);
        }
        let _ = request.call();
    }
}

/// Read an `arrayLines` reply, keeping at most `cap` rows.
fn read(body: impl Read, cap: usize) -> Result<ResultSet> {
    let mut reader = BufReader::new(body);
    let mut headers: Vec<Json> = Vec::with_capacity(3);
    let mut rows = Rows::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut reader)
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', &mut line)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "request timed out".to_string(),
                _ => format!("could not read the reply from Druid: {e}"),
            })?;
        if read == 0 {
            return Err("[Druid truncated] the reply ended early: the query failed after its first rows".into());
        }
        if line.len() as u64 > MAX_LINE_BYTES {
            return Err("[Druid bad_reply] a result row is larger than 16 MiB".into());
        }
        let text = line.strip_suffix(b"\n").unwrap_or(&line);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        if text.is_empty() {
            // The blank line Druid sends after the last row.
            break;
        }
        let value: Json = serde_json::from_slice(text)
            .map_err(|e| format!("[Druid bad_reply] the reply was not the expected JSON lines: {e}"))?;
        if headers.len() < 3 {
            if !value.is_array() {
                return Err("[Druid bad_reply] the reply has no column header".into());
            }
            headers.push(value);
            if headers.len() == 3 {
                // Names, Druid's types, SQL types: the SQL types decide how
                // values are read and are what the result shows.
                rows.page(&headers[0], &headers[2], &json!([]), cap)?;
            }
            continue;
        }
        rows.page(&Json::Null, &Json::Null, &Json::Array(vec![value]), cap)?;
        if rows.result.truncated {
            // Past the cap (or the cell budget): the rest is never read.
            return Ok(rows.result);
        }
    }
    if headers.len() < 3 {
        return Err("[Druid bad_reply] the reply has no column header (Druid 0.22 or later is needed)".into());
    }
    Ok(rows.result)
}

/// `[Druid <code>] message` for a failed request. The code is Druid's error
/// category (Druid 28 and later), a fixed name for the older errors, or
/// `http_<status>`; never text the server chose.
fn error_message(status: u16, bytes: &[u8]) -> String {
    let json: Json = serde_json::from_slice(bytes).unwrap_or(Json::Null);
    let code = category(&json)
        .or_else(|| legacy_code(json["error"].as_str()?))
        .unwrap_or_else(|| match status {
            401 => "UNAUTHORIZED".into(),
            403 => "FORBIDDEN".into(),
            _ => format!("http_{status}"),
        });
    let mut message = json["errorMessage"]
        .as_str()
        .or_else(|| json["error"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
                .trim()
                .to_string();
            if text.is_empty() {
                format!("HTTP {status}")
            } else {
                text
            }
        });
    if status == 401 {
        message.push_str(" (set `user` and DRUID_PASSWORD, or DRUID_TOKEN)");
    }
    format!("[Druid {code}] {message}")
}

/// Druid 28 and later name the kind of error, such as `INVALID_INPUT`.
fn category(json: &Json) -> Option<String> {
    let category = json["category"].as_str()?;
    let plain =
        !category.is_empty() && category.len() <= 40 && category.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
    plain.then(|| category.to_string())
}

/// Older Druid releases name the error with one of a few fixed phrases.
fn legacy_code(error: &str) -> Option<String> {
    let code = match error {
        "SQL parse failed" => "SQL_PARSE_FAILED",
        "Plan validation failed" => "PLAN_VALIDATION_FAILED",
        "Unsupported operation" => "UNSUPPORTED",
        "Resource limit exceeded" => "RESOURCE_LIMIT_EXCEEDED",
        "Query capacity exceeded" => "CAPACITY_EXCEEDED",
        "Query timeout" => "TIMEOUT",
        "Query cancelled" | "Query interrupted" => "CANCELED",
        // Druid's authorization failure.
        "Unauthorized" => "FORBIDDEN",
        _ => return None,
    };
    Some(code.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Value;

    fn lines(text: &str) -> &[u8] {
        text.as_bytes()
    }

    #[test]
    fn array_lines_are_read_with_sql_types_and_a_cap() {
        let body = "[\"__time\",\"page\",\"added\",\"ratio\"]\n\
                    [\"LONG\",\"STRING\",\"LONG\",\"DOUBLE\"]\n\
                    [\"TIMESTAMP\",\"VARCHAR\",\"BIGINT\",\"DOUBLE\"]\n\
                    [\"2016-06-27T00:00:11.080Z\",\"Main\",57,0.5]\n\
                    [\"2016-06-27T00:00:12.080Z\",null,\"9007199254740993\",1.5]\n\
                    [\"2016-06-27T00:00:13.080Z\",\"x\",1,2.5]\n\n";
        let rs = read(lines(body), 2).unwrap();
        assert_eq!(rs.columns, ["__time", "page", "added", "ratio"]);
        assert_eq!(rs.column_types, ["TIMESTAMP", "VARCHAR", "BIGINT", "DOUBLE"]);
        assert_eq!(rs.rows.len(), 2);
        assert!(rs.truncated);
        assert_eq!(rs.rows[0][2], Value::Integer(57));
        assert_eq!(rs.rows[1][1], Value::Null);
        assert_eq!(rs.rows[1][2], Value::Integer(9_007_199_254_740_993));
        let all = read(lines(body), 10).unwrap();
        assert_eq!(all.rows.len(), 3);
        assert!(!all.truncated);
    }

    #[test]
    fn a_reply_without_its_blank_last_line_is_an_error() {
        let body = "[\"a\"]\n[\"LONG\"]\n[\"BIGINT\"]\n[1]\n";
        let error = read(lines(body), 10).unwrap_err();
        assert!(error.starts_with("[Druid truncated]"), "{error}");
        let empty = read(lines("[\"a\"]\n[\"LONG\"]\n[\"BIGINT\"]\n\n"), 10).unwrap();
        assert!(empty.rows.is_empty());
        assert!(read(lines("\n"), 10).unwrap_err().contains("no column header"));
    }

    #[test]
    fn errors_keep_only_a_code_in_the_prefix() {
        let new = br#"{"error":"druidException","errorCode":"invalidInput","persona":"USER","category":"INVALID_INPUT","errorMessage":"Object 'nope' not found"}"#;
        assert_eq!(error_message(400, new), "[Druid INVALID_INPUT] Object 'nope' not found");
        let old = br#"{"error":"SQL parse failed","errorMessage":"Encountered \"FROM\"","errorClass":"x","host":null}"#;
        assert_eq!(error_message(400, old), "[Druid SQL_PARSE_FAILED] Encountered \"FROM\"");
        let odd = br#"{"category":"Bad] secret","errorMessage":"m"}"#;
        assert!(error_message(500, odd).starts_with("[Druid http_500] "));
        assert!(error_message(401, b"").starts_with("[Druid UNAUTHORIZED] HTTP 401 (set `user`"));
    }
}
