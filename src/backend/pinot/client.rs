//! Requests to a Pinot Broker (queries) and Controller (tables and schemas).
//!
//! `POST /query/sql` answers `{"resultTable": {"dataSchema": {"columnNames",
//! "columnDataTypes"}, "rows": [[...]]}, "exceptions": [...], ...}`, with
//! query errors in `exceptions` under HTTP 200. The reply is read while it
//! arrives and dropped one row past the cap. (SAFE-005) Pinot cannot stop
//! sooner by itself, so the cap also bounds what is kept. Every error starts
//! with a fixed `[Pinot <code>]` prefix for privacy mode. (D-024)

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Value as Json, json};
use ureq::Agent;

use crate::backend::enterprise::rows::{BYTE_LIMIT, Rows};
use crate::backend::{Result, ResultSet, endpoint};
use crate::config;

const MAX_BODY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_METADATA_BYTES: u64 = 16 * 1024 * 1024;
const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Credentials {
    /// The Broker's base URL.
    pub broker_url: String,
    /// The Controller's base URL, if the connection names one.
    pub controller_url: Option<String>,
    /// A complete `Authorization` header value, if the cluster needs one.
    pub authorization: Option<String>,
    /// Run queries on the multi-stage engine.
    pub multistage: bool,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    /// `PINOT_TOKEN`, or `PINOT_PASSWORD` for the connection's `user`. (SAFE-009)
    pub fn from_config(cfg: &config::Pinot) -> Result<Self> {
        let controller_url = cfg
            .controller
            .as_deref()
            .map(|host| endpoint::base_url("Pinot Controller", host, None, cfg.sslmode, 9000))
            .transpose()?;
        Ok(Credentials {
            broker_url: endpoint::base_url("Pinot Broker", &cfg.host, cfg.port, cfg.sslmode, 8099)?,
            controller_url,
            authorization: endpoint::authorization("Pinot", cfg.user.as_deref(), "PINOT_PASSWORD", "PINOT_TOKEN")?,
            multistage: cfg.multistage,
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

    /// Run `sql` on the Broker, tagged `id`, and read at most `cap` rows.
    pub fn query(&self, sql: &str, cap: usize, id: &str, timeout: Duration) -> Result<ResultSet> {
        let body = json!({ "sql": sql, "queryOptions": query_options(id, timeout, self.creds.multistage) });
        let request = self
            .agent
            .post(format!("{}/query/sql", self.creds.broker_url))
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        let request = match &self.creds.authorization {
            Some(value) => request.header("Authorization", value),
            None => request,
        };
        let mut response = request.send(body.to_string()).map_err(transport)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(MAX_METADATA_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            return Err(http_error(status, &bytes));
        }
        read(response.body_mut().with_config().limit(MAX_BODY_BYTES).reader(), cap)
    }

    /// `GET` one Controller document, such as `/tables`.
    pub fn controller(&self, path: &str, timeout: Duration) -> Result<Json> {
        let base = self
            .creds
            .controller_url
            .as_deref()
            .ok_or("set `controller = ...` (the Pinot Controller's address) on this connection to list tables")?;
        let request = self
            .agent
            .get(format!("{base}{path}"))
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json");
        let request = match &self.creds.authorization {
            Some(value) => request.header("Authorization", value),
            None => request,
        };
        let mut response = request.call().map_err(transport)?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_METADATA_BYTES)
            .read_to_vec()
            .map_err(|e| format!("could not read the reply from the Pinot Controller: {e}"))?;
        if !(200..300).contains(&status) {
            return Err(http_error(status, &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|_| "[Pinot bad_reply] the Controller's reply was not JSON".into())
    }

    /// Ask the Broker to stop the query tagged `id`
    /// (`DELETE /clientQuery/<id>`). Best effort: it needs query cancellation
    /// turned on in the cluster, and servers stop at the query's own
    /// `timeoutMs` in any case.
    pub fn cancel(&self, id: &str) {
        let request = self
            .agent
            .delete(format!("{}/clientQuery/{id}", self.creds.broker_url))
            .config()
            .timeout_global(Some(CANCEL_TIMEOUT))
            .build();
        let request = match &self.creds.authorization {
            Some(value) => request.header("Authorization", value),
            None => request,
        };
        let _ = request.call();
    }
}

/// Pinot's query options: the server gives up when gridpnt does, and the
/// query is tagged so it can be cancelled.
pub(super) fn query_options(id: &str, timeout: Duration, multistage: bool) -> String {
    let millis = timeout.as_millis().clamp(1, i32::MAX as u128);
    let mut options = format!("timeoutMs={millis};clientQueryId={id}");
    if multistage {
        options.push_str(";useMultistageEngine=true");
    }
    options
}

fn transport(e: ureq::Error) -> String {
    match e {
        // `enterprise::http::run` turns this into the caller's own timeout message.
        ureq::Error::Timeout(_) => "request timed out".to_string(),
        other => format!("cannot reach Pinot: {other}"),
    }
}

/// `[Pinot http_<status>] message` for a failed HTTP request.
fn http_error(status: u16, bytes: &[u8]) -> String {
    let json: Json = serde_json::from_slice(bytes).unwrap_or(Json::Null);
    let mut message = json["error"]
        .as_str()
        .or_else(|| json["message"].as_str())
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
        message.push_str(" (set `user` and PINOT_PASSWORD, or PINOT_TOKEN)");
    }
    format!("[Pinot http_{status}] {message}")
}

/// `[Pinot <errorCode>] message` for the first query exception. Pinot's
/// messages often end in a Java stack trace, which is left out.
fn exception_message(exception: &Json) -> String {
    let code = exception["errorCode"]
        .as_i64()
        .map_or_else(|| "unknown".to_string(), |c| c.to_string());
    let message = exception["message"].as_str().unwrap_or("query failed");
    let message = message.split("\n\tat ").next().unwrap_or(message).trim();
    let message: String = message.chars().take(2000).collect();
    format!("[Pinot {code}] {message}")
}

/// Pinot's type names, as the SQL names that decide how a value is read.
fn sql_type(pinot: &str) -> &str {
    match pinot {
        "INT" => "INTEGER",
        "LONG" => "BIGINT",
        "BIG_DECIMAL" => "DECIMAL",
        "BYTES" => "VARBINARY",
        "STRING" => "VARCHAR",
        other => other,
    }
}

#[derive(Default)]
struct State {
    cap: usize,
    names: Json,
    types: Json,
    rows: Vec<Json>,
    /// An estimate of the cell bytes kept, against `BYTE_LIMIT`.
    bytes: usize,
    exceptions: Vec<Json>,
    truncated: bool,
    /// Set just before reading is stopped on purpose.
    stopped: bool,
}

const STOP: &str = "gridpnt stopped reading at the cap";

/// Read a Broker reply from `body`, keeping at most `cap` rows.
fn read(body: impl std::io::Read, cap: usize) -> Result<ResultSet> {
    let mut state = State {
        cap,
        ..State::default()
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
                format!("could not read the reply from Pinot: {e}")
            });
        }
        Err(e) => return Err(format!("[Pinot bad_reply] the reply was not the expected JSON: {e}")),
    }
    if let Some(first) = state.exceptions.first() {
        return Err(exception_message(first));
    }
    let names = state.names.as_array().cloned().unwrap_or_default();
    let pinot_types: Vec<String> = state
        .types
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| t.as_str().unwrap_or("").to_string())
        .collect();
    if names.len() != pinot_types.len() {
        return Err("[Pinot bad_reply] the result's columns and types do not match".into());
    }
    let types: Vec<Json> = pinot_types.iter().map(|t| Json::from(sql_type(t))).collect();
    let mut rows = Rows::default();
    rows.page(&Json::Array(names), &Json::Array(types), &Json::Array(state.rows), cap)?;
    let mut result = rows.result;
    // Show Pinot's own type names.
    result.column_types = pinot_types;
    result.truncated |= state.truncated;
    Ok(result)
}

/// A rough size for the cell budget: text length, or 8 bytes per scalar.
fn size(value: &Json) -> usize {
    match value {
        Json::String(s) => s.len(),
        Json::Array(items) => items.iter().map(size).sum::<usize>() + 2,
        Json::Object(map) => map.iter().map(|(k, v)| k.len() + size(v)).sum::<usize>() + 2,
        _ => 8,
    }
}

/// The reply object: `resultTable`, `exceptions`, and keys gridpnt ignores.
struct Top<'a>(&'a mut State);

impl<'de> Visitor<'de> for Top<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a Pinot Broker reply")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "resultTable" => map.next_value_seed(Table(&mut *self.0))?,
                "exceptions" => self.0.exceptions = map.next_value::<Option<Vec<Json>>>()?.unwrap_or_default(),
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// `resultTable`: `dataSchema` and `rows`, or null when the query failed.
struct Table<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for Table<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Table<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a result table")
    }
    fn visit_unit<E: de::Error>(self) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "dataSchema" => {
                    let schema: Json = map.next_value()?;
                    self.0.names = schema["columnNames"].clone();
                    self.0.types = schema["columnDataTypes"].clone();
                }
                "rows" => map.next_value_seed(RowList(&mut *self.0))?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

struct RowList<'a>(&'a mut State);

impl<'de> DeserializeSeed<'de> for RowList<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for RowList<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of rows")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        while let Some(row) = seq.next_element::<Json>()? {
            let bytes = size(&row);
            let over_bytes = self.0.bytes + bytes > BYTE_LIMIT && !self.0.rows.is_empty();
            if self.0.rows.len() >= self.0.cap || over_bytes {
                self.0.truncated = true;
                self.0.stopped = true;
                return Err(de::Error::custom(STOP));
            }
            self.0.bytes += bytes;
            self.0.rows.push(row);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Value;

    #[test]
    fn a_result_table_is_typed_and_capped() {
        let body = br#"{"resultTable":{"dataSchema":{"columnNames":["team","runs","avg","big","raw","tags"],
            "columnDataTypes":["STRING","LONG","DOUBLE","BIG_DECIMAL","BYTES","STRING_ARRAY"]},
            "rows":[["BOS",120,0.25,"12.50","00ff",["a","b"]],["NYA",null,1.5,"1","",[]],["X",1,1.0,"2","10",[]]]},
            "exceptions":[],"numDocsScanned":3}"#;
        let rs = read(&body[..], 2).unwrap();
        assert_eq!(rs.columns, ["team", "runs", "avg", "big", "raw", "tags"]);
        assert_eq!(rs.column_types[1], "LONG");
        assert!(rs.truncated);
        assert_eq!(rs.rows.len(), 2);
        assert_eq!(rs.rows[0][1], Value::Integer(120));
        assert_eq!(rs.rows[0][3], Value::Decimal("12.50".into()));
        assert_eq!(rs.rows[0][4], Value::Blob(2));
        assert_eq!(rs.rows[0][5], Value::Text("[\"a\",\"b\"]".into()));
        assert_eq!(rs.rows[1][1], Value::Null);
        let all = read(&body[..], 5).unwrap();
        assert!(!all.truncated && all.rows.len() == 3);
    }

    #[test]
    fn exceptions_become_errors_with_only_a_code_in_the_prefix() {
        let body =
            br#"{"exceptions":[{"errorCode":150,"message":"SQLParsingError:\nbad\n\tat org.apache.Foo(Foo.java:1)"}],
            "resultTable":null,"numDocsScanned":0}"#;
        assert_eq!(read(&body[..], 5).unwrap_err(), "[Pinot 150] SQLParsingError:\nbad");
        let odd = br#"{"exceptions":[{"message":"m"}]}"#;
        assert_eq!(read(&odd[..], 5).unwrap_err(), "[Pinot unknown] m");
        assert!(http_error(401, b"").starts_with("[Pinot http_401] HTTP 401 (set `user`"));
    }

    #[test]
    fn query_options_carry_the_timeout_the_tag_and_the_engine() {
        let options = query_options("gridpnt-1", Duration::from_secs(3), true);
        assert_eq!(
            options,
            "timeoutMs=3000;clientQueryId=gridpnt-1;useMultistageEngine=true"
        );
        assert!(!query_options("x", Duration::ZERO, false).contains("Multistage"));
    }
}
