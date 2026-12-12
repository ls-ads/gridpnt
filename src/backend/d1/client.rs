//! Requests to Cloudflare's D1 API, read while the reply arrives.
//!
//! `POST /client/v4/accounts/{account}/d1/database/{database}/raw` answers
//! `{"result": [{"results": {"columns": [...], "rows": [[...]]}}],
//! "errors": [...], "success": ...}`. Reading stops one row past the row cap
//! (or at the byte cap) and drops the rest of the reply, so a large result
//! never has to fit in memory. (SAFE-005) Every error starts with a fixed
//! `[D1 <code>]` prefix for privacy mode. (D-024)

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Value as Json, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use crate::backend::{Result, ResultSet, Value, endpoint};
use crate::config;

/// Cell bytes kept in memory for one result (~16 MiB).
const RESULT_BYTE_LIMIT: usize = 16 * 1024 * 1024;
/// The most bytes read from one reply; reading stops at the caps first.
const MAX_BODY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 1024 * 1024;

pub struct Credentials {
    /// `https://api.cloudflare.com/client/v4/accounts/<a>/d1/database/<d>`.
    pub database_url: String,
    /// A complete `Authorization` header value.
    pub authorization: Option<String>,
    pub trust_server_certificate: bool,
}

impl Credentials {
    /// The token comes from `CLOUDFLARE_API_TOKEN`. (SAFE-009)
    pub fn from_config(cfg: &config::D1) -> Result<Self> {
        let host = cfg.host.as_deref().unwrap_or("https://api.cloudflare.com");
        let base = endpoint::base_url("Cloudflare D1", host, None, cfg.sslmode, 443)?;
        let token = std::env::var("CLOUDFLARE_API_TOKEN")
            .ok()
            .filter(|t| !t.trim().is_empty())
            .ok_or("Cloudflare D1 needs CLOUDFLARE_API_TOKEN (a token with the D1 Read permission)")?;
        Ok(Credentials {
            database_url: format!(
                "{base}/client/v4/accounts/{}/d1/database/{}",
                cfg.account_id, cfg.database_id
            ),
            authorization: Some(format!("Bearer {}", token.trim())),
            trust_server_certificate: cfg.trust_server_certificate,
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
                // A redirect could carry the token to another host.
                .max_redirects(0)
                .http_status_as_error(false)
                .build(),
        );
        Client {
            agent,
            creds: Arc::new(creds),
        }
    }

    /// Run one statement and read at most `cap` rows of it.
    pub fn raw(&self, sql: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let mut request = self
            .agent
            .post(format!("{}/raw", self.creds.database_url))
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        if let Some(value) = &self.creds.authorization {
            request = request.header("Authorization", value);
        }
        let body = json!({ "sql": sql, "params": [] }).to_string();
        let mut response = request.send(body).map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach Cloudflare D1: {other}"),
        })?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            let json: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
            return Err(error_message(status, &json["errors"], &bytes));
        }
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        let reply = read(reader, cap)?;
        if let Some(error) = reply.errors.first() {
            return Err(format!("[D1 {}] {}", error.code, error.message));
        }
        Ok(reply.result)
    }
}

/// `[D1 <code>] message` from Cloudflare's `errors` list.
fn error_message(status: u16, errors: &Json, bytes: &[u8]) -> String {
    let first = &errors[0];
    let code = first["code"]
        .as_i64()
        .map_or_else(|| format!("http_{status}"), |c| c.to_string());
    let message = first["message"].as_str().map(str::to_string).unwrap_or_else(|| {
        String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
            .trim()
            .to_string()
    });
    format!("[D1 {code}] {message}").trim_end().to_string()
}

#[derive(Debug, Default, Deserialize)]
struct ApiError {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

#[derive(Default)]
struct Reply {
    result: ResultSet,
    errors: Vec<ApiError>,
}

struct State {
    cap: usize,
    reply: Reply,
    bytes: usize,
    /// Set just before reading is stopped on purpose.
    stopped: bool,
    /// Only the first statement's result is read.
    seen_result: bool,
}

/// Read a successful reply from `body`, keeping at most `cap` rows.
fn read(body: impl std::io::Read, cap: usize) -> Result<Reply> {
    let mut state = State {
        cap,
        reply: Reply::default(),
        bytes: 0,
        stopped: false,
        seen_result: false,
    };
    let mut reader = serde_json::Deserializer::from_reader(body);
    match (&mut reader).deserialize_map(Top(&mut state)) {
        Ok(()) => {}
        Err(_) if state.stopped => {}
        Err(e) if e.is_io() => {
            let text = e.to_string().to_ascii_lowercase();
            return Err(if text.contains("timeout") || text.contains("timed out") {
                "request timed out".into()
            } else {
                format!("could not read the reply from Cloudflare D1: {e}")
            });
        }
        Err(e) => return Err(format!("[D1 bad_reply] the reply was not the expected JSON: {e}")),
    }
    let mut reply = state.reply;
    reply.result.column_types = vec![String::new(); reply.result.columns.len()];
    Ok(reply)
}

const STOP: &str = "gridpnt stopped reading at the cap";

impl State {
    fn push<E: de::Error>(&mut self, raw: Vec<Json>) -> std::result::Result<(), E> {
        let row: Vec<Value> = raw.iter().map(cell).collect();
        let bytes: usize = row.iter().map(value_bytes).sum();
        let over_bytes = self.bytes + bytes > RESULT_BYTE_LIMIT && !self.reply.result.rows.is_empty();
        if self.reply.result.rows.len() >= self.cap || over_bytes {
            self.reply.result.truncated = true;
            self.stopped = true;
            return Err(E::custom(STOP));
        }
        self.bytes += bytes;
        self.reply.result.rows.push(row);
        Ok(())
    }
}

/// One cell. SQLite has no array type, so an array is a BLOB's bytes.
fn cell(value: &Json) -> Value {
    match value {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Text(b.to_string()),
        Json::Number(n) => match n.as_i64() {
            Some(i) => Value::Integer(i),
            None => n.as_f64().map_or(Value::Decimal(n.to_string()), Value::Real),
        },
        Json::String(text) => Value::Text(text.clone()),
        Json::Array(bytes) if bytes.iter().all(|b| b.as_u64().is_some_and(|b| b <= 255)) => Value::Blob(bytes.len()),
        other => Value::Text(other.to_string()),
    }
}

fn value_bytes(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Integer(_) | Value::Real(_) | Value::Blob(_) => 16,
        Value::Decimal(s) | Value::Text(s) => s.len(),
    }
}

/// The reply object: `result`, `errors`, and keys gridpnt ignores.
struct Top<'a>(&'a mut State);

impl<'de> Visitor<'de> for Top<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a Cloudflare API reply")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "result" => map.next_value_seed(Statements(self.0))?,
                "errors" => self.0.reply.errors = map.next_value()?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// `result`: a list with one entry per statement (or one entry, or null).
struct Statements<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Statements<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Statements<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of statement results")
    }
    fn visit_unit<E: de::Error>(self) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while seq.next_element_seed(Statement(&mut *self.0))?.is_some() {}
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<(), A::Error> {
        Statement(self.0).visit_map(map)
    }
}

/// One statement's result: `{"results": {"columns": [...], "rows": [...]}}`.
struct Statement<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Statement<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Statement<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a statement result")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        let first = !self.0.seen_result;
        self.0.seen_result = true;
        while let Some(key) = map.next_key::<String>()? {
            if key == "results" && first {
                map.next_value_seed(Results(&mut *self.0))?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

struct Results<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Results<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Results<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("columns and rows")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "columns" => self.0.reply.result.columns = map.next_value()?,
                "rows" => map.next_value_seed(Rows(&mut *self.0))?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

struct Rows<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Rows<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Rows<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of rows")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while let Some(row) = seq.next_element::<Vec<Json>>()? {
            self.0.push(row)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_keep_their_types_and_stop_one_past_the_cap() {
        let body = r#"{"result":[{"results":{"columns":["i","f","s","b","n"],"rows":[
            [1, 9.5, "Ada", [222, 173], null], [2, 0.5, "x", [], null], [3, 1, "y", [1], null]]},
            "success":true,"meta":{"rows_read":3}}],"errors":[],"messages":[],"success":true}"#;
        let reply = read(body.as_bytes(), 2).unwrap();
        assert_eq!(reply.result.columns, ["i", "f", "s", "b", "n"]);
        assert_eq!(
            reply.result.rows[0],
            [
                Value::Integer(1),
                Value::Real(9.5),
                Value::Text("Ada".into()),
                Value::Blob(2),
                Value::Null
            ]
        );
        assert_eq!(reply.result.rows.len(), 2);
        assert!(reply.result.truncated);
        let all = read(body.as_bytes(), 3).unwrap();
        assert!(!all.result.truncated);
    }

    #[test]
    fn a_cut_off_reply_still_gives_the_rows_before_the_cap() {
        let rows: Vec<String> = (0..100).map(|i| format!("[{i}]")).collect();
        let body = format!(
            r#"{{"result":[{{"results":{{"columns":["x"],"rows":[{}"#,
            rows.join(",")
        );
        let reply = read(body.as_bytes(), 3).unwrap();
        assert_eq!((reply.result.rows.len(), reply.result.truncated), (3, true));
    }

    #[test]
    fn errors_keep_cloudflare_codes() {
        let body = r#"{"result":null,"errors":[{"code":7500,"message":"no such table: x"}],"success":false}"#;
        assert_eq!(read(body.as_bytes(), 10).unwrap().errors[0].code, 7500);
        let errors = serde_json::json!([{"code": 10000, "message": "Authentication error"}]);
        assert_eq!(error_message(403, &errors, b""), "[D1 10000] Authentication error");
        assert_eq!(
            error_message(502, &Json::Null, b"bad gateway"),
            "[D1 http_502] bad gateway"
        );
        for hostile in ["", "[]", "{", r#"{"result":[{"results":{"rows":[1]}}]}"#] {
            let _ = read(hostile.as_bytes(), 10);
        }
    }
}
