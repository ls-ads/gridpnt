//! Requests to InfluxDB: InfluxQL through `/query` (versions 1 and 2, and 3's
//! version 1 API), SQL through version 3's `/api/v3/query_sql`.
//!
//! InfluxQL replies are `{"results": [{"series": [{"name", "tags",
//! "columns", "values"}], "error"}]}`, sent in chunks (`chunked=true`) that
//! are read one at a time; the series become one table, with a `name` column
//! when several measurements answer and a column per tag. SQL replies are
//! JSON lines, one object per row. Reading stops one row past the cap.
//! (SAFE-005) Every error starts with a fixed `[InfluxDB <kind>]` prefix for
//! privacy mode. (D-024)

use std::collections::BTreeSet;
use std::fmt;
use std::io::{BufRead, BufReader, Read};
use std::sync::Arc;
use std::time::Duration;

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::enterprise::rows::BYTE_LIMIT;
use crate::backend::{Result, ResultSet, Value, endpoint};
use crate::config::{self, InfluxVersion};

const MAX_BODY_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 1024 * 1024;
const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
const CHUNK_ROWS: usize = 10_000;

pub struct Credentials {
    pub base_url: String,
    pub authorization: Option<String>,
    pub trust_server_certificate: bool,
}

impl Credentials {
    /// `INFLUX_TOKEN` (as `Token` for version 2, `Bearer` for 3), or
    /// `INFLUX_PASSWORD` for the connection's `user`. (SAFE-009)
    pub fn from_config(cfg: &config::InfluxDb) -> Result<Self> {
        let port = if cfg.version == InfluxVersion::V3 { 8181 } else { 8086 };
        let mut authorization =
            endpoint::authorization("InfluxDB", cfg.user.as_deref(), "INFLUX_PASSWORD", "INFLUX_TOKEN")?;
        if cfg.version == InfluxVersion::V2
            && let Some(token) = authorization.as_deref().and_then(|a| a.strip_prefix("Bearer "))
        {
            authorization = Some(format!("Token {token}"));
        }
        Ok(Credentials {
            base_url: endpoint::base_url("InfluxDB", &cfg.host, cfg.port, cfg.sslmode, port)?,
            authorization,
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
        Client {
            agent: endpoint::agent(creds.trust_server_certificate),
            creds: Arc::new(creds),
        }
    }

    fn get(&self, path: &str, params: &[(&str, &str)], timeout: Duration) -> Result<ureq::http::Response<ureq::Body>> {
        let query: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
        let url = format!("{}{path}?{}", self.creds.base_url, query.join("&"));
        let request = self
            .agent
            .get(&url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", "application/json");
        let request = match &self.creds.authorization {
            Some(value) => request.header("Authorization", value),
            None => request,
        };
        let mut response = request.call().map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach InfluxDB: {other}"),
        })?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let text = response
                .body_mut()
                .with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_string()
                .unwrap_or_default();
            let json: Json = serde_json::from_str(&text).unwrap_or(Json::Null);
            let message = json["error"].as_str().map(str::to_string).unwrap_or(text);
            return Err(error_message(status, &message));
        }
        Ok(response)
    }

    /// Run InfluxQL in `database` and read at most `cap` rows.
    pub fn influxql(&self, database: Option<&str>, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let chunk = cap.saturating_add(1).min(CHUNK_ROWS).to_string();
        let mut params = vec![("q", text), ("chunked", "true"), ("chunk_size", chunk.as_str())];
        if let Some(database) = database {
            params.push(("db", database));
        }
        let mut response = self.get("/query", &params, timeout)?;
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        read_influxql(reader, cap)
    }

    /// Run SQL in `database` (version 3) and read at most `cap` rows.
    pub fn sql(&self, database: &str, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let params = [("db", database), ("q", text), ("format", "jsonl")];
        let mut response = self.get("/api/v3/query_sql", &params, timeout)?;
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        read_jsonl(reader, cap)
    }
}

/// `[InfluxDB <kind>] message`. InfluxDB's errors have no codes, so the kind
/// is a fixed name read from the shape of the message.
pub(super) fn error_message(status: u16, message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    let kind = if lower.contains("error parsing query") || lower.contains("parsererror") {
        "PARSE".to_string()
    } else if lower.contains("database not found") {
        "DATABASE_NOT_FOUND".to_string()
    } else if lower.contains("not found") && (lower.contains("table") || lower.contains("measurement")) {
        "NOT_FOUND".to_string()
    } else if status == 401 || lower.contains("authorization failed") {
        "AUTH".to_string()
    } else if status == 403 {
        "FORBIDDEN".to_string()
    } else if lower.contains("timeout") {
        "TIMEOUT".to_string()
    } else if (200..300).contains(&status) {
        "QUERY".to_string()
    } else {
        format!("http_{status}")
    };
    let message: String = message.trim().chars().take(2000).collect();
    let message = if message.is_empty() {
        format!("HTTP {status}")
    } else {
        message
    };
    format!("[InfluxDB {kind}] {message}")
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn cell(value: &Json) -> Value {
    match value {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Text(b.to_string()),
        Json::Number(n) => match n.as_i64() {
            Some(i) => Value::Integer(i),
            None => n.as_f64().map_or(Value::Decimal(n.to_string()), Value::Real),
        },
        Json::String(s) => Value::Text(s.clone()),
        other => Value::Text(other.to_string()),
    }
}

fn size(value: &Value) -> usize {
    match value {
        Value::Text(s) | Value::Decimal(s) => s.len(),
        _ => 8,
    }
}

/// One series row before the table's columns are known.
struct Row {
    name: String,
    tags: Vec<(String, String)>,
    /// Values by field column index.
    values: Vec<(usize, Value)>,
}

#[derive(Default)]
struct Series {
    names: BTreeSet<String>,
    tag_keys: BTreeSet<String>,
    fields: Vec<String>,
    rows: Vec<Row>,
    bytes: usize,
    truncated: bool,
}

impl Series {
    /// Add one series' rows; false once the cap is reached.
    fn add(&mut self, series: &Json, cap: usize) -> bool {
        let name = series["name"].as_str().unwrap_or("").to_string();
        let tags: Vec<(String, String)> = series["tags"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_string)))
            .collect();
        self.tag_keys.extend(tags.iter().map(|(k, _)| k.clone()));
        let columns: Vec<usize> = series["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                let column = c.as_str().unwrap_or("").to_string();
                match self.fields.iter().position(|f| *f == column) {
                    Some(i) => i,
                    None => {
                        self.fields.push(column);
                        self.fields.len() - 1
                    }
                }
            })
            .collect();
        self.names.insert(name.clone());
        for values in series["values"].as_array().into_iter().flatten() {
            if self.rows.len() >= cap || self.bytes > BYTE_LIMIT {
                self.truncated = true;
                return false;
            }
            let values: Vec<(usize, Value)> = columns
                .iter()
                .zip(values.as_array().into_iter().flatten())
                .map(|(i, v)| (*i, cell(v)))
                .collect();
            self.bytes += values.iter().map(|(_, v)| size(v)).sum::<usize>();
            self.rows.push(Row {
                name: name.clone(),
                tags: tags.clone(),
                values,
            });
        }
        true
    }

    fn finish(self) -> ResultSet {
        let named = self.names.len() > 1;
        let tag_keys: Vec<String> = self.tag_keys.into_iter().collect();
        let mut columns = Vec::new();
        let mut types = Vec::new();
        if named {
            columns.push("name".to_string());
            types.push("measurement".to_string());
        }
        for key in &tag_keys {
            columns.push(key.clone());
            types.push("tag".to_string());
        }
        for field in &self.fields {
            columns.push(field.clone());
            types.push(if field == "time" {
                "timestamp".into()
            } else {
                String::new()
            });
        }
        let rows = self
            .rows
            .into_iter()
            .map(|row| {
                let mut out = Vec::with_capacity(columns.len());
                if named {
                    out.push(Value::Text(row.name));
                }
                for key in &tag_keys {
                    out.push(
                        row.tags
                            .iter()
                            .find(|(k, _)| k == key)
                            .map_or(Value::Null, |(_, v)| Value::Text(v.clone())),
                    );
                }
                let mut fields = vec![Value::Null; self.fields.len()];
                for (i, value) in row.values {
                    fields[i] = value;
                }
                out.extend(fields);
                out
            })
            .collect();
        ResultSet {
            columns,
            column_types: types,
            rows,
            truncated: self.truncated,
        }
    }
}

/// Read a (chunked) InfluxQL reply, keeping at most `cap` rows.
fn read_influxql(body: impl Read, cap: usize) -> Result<ResultSet> {
    let mut series = Series::default();
    let stream = serde_json::Deserializer::from_reader(body).into_iter::<Json>();
    for chunk in stream {
        let chunk = chunk.map_err(|e| {
            if e.is_io() && e.to_string().to_ascii_lowercase().contains("timed out") {
                "request timed out".to_string()
            } else {
                format!("[InfluxDB bad_reply] the reply was not the expected JSON: {e}")
            }
        })?;
        if let Some(error) = chunk["error"].as_str() {
            return Err(error_message(200, error));
        }
        for result in chunk["results"].as_array().into_iter().flatten() {
            if let Some(error) = result["error"].as_str() {
                return Err(error_message(200, error));
            }
            for one in result["series"].as_array().into_iter().flatten() {
                if !series.add(one, cap) {
                    return Ok(series.finish());
                }
            }
        }
    }
    Ok(series.finish())
}

/// A JSON object with its keys in the order they came.
struct Ordered(Vec<(String, Json)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Keys;
        impl<'de> Visitor<'de> for Keys {
            type Value = Ordered;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Ordered, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry::<String, Json>()? {
                    entries.push(entry);
                }
                Ok(Ordered(entries))
            }
        }
        d.deserialize_map(Keys)
    }
}

/// Read JSON lines (one object per row), keeping at most `cap` rows. A
/// column missing from a row (InfluxDB leaves out nulls) is NULL there.
fn read_jsonl(body: impl Read, cap: usize) -> Result<ResultSet> {
    let mut reader = BufReader::new(body);
    let mut columns: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<(usize, Value)>> = Vec::new();
    let mut truncated = false;
    let mut bytes = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut reader)
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', &mut line)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "request timed out".to_string(),
                _ => format!("could not read the reply from InfluxDB: {e}"),
            })?;
        if read == 0 {
            break;
        }
        let text = line.trim_ascii();
        if text.is_empty() {
            continue;
        }
        if rows.len() >= cap || bytes > BYTE_LIMIT {
            truncated = true;
            break;
        }
        let Ordered(entries) = serde_json::from_slice(text)
            .map_err(|e| format!("[InfluxDB bad_reply] the reply was not the expected JSON lines: {e}"))?;
        let row: Vec<(usize, Value)> = entries
            .into_iter()
            .map(|(key, value)| {
                let i = match columns.iter().position(|c| *c == key) {
                    Some(i) => i,
                    None => {
                        columns.push(key);
                        columns.len() - 1
                    }
                };
                (i, cell(&value))
            })
            .collect();
        bytes += row.iter().map(|(_, v)| size(v)).sum::<usize>();
        rows.push(row);
    }
    let width = columns.len();
    Ok(ResultSet {
        column_types: vec![String::new(); width],
        rows: rows
            .into_iter()
            .map(|row| {
                let mut out = vec![Value::Null; width];
                for (i, value) in row {
                    out[i] = value;
                }
                out
            })
            .collect(),
        columns,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_series_become_one_table_with_tags_and_names() {
        let body = concat!(
            r#"{"results":[{"statement_id":0,"series":[{"name":"cpu","tags":{"host":"a"},"columns":["time","usage"],"values":[["2024-01-01T00:00:00Z",1.5],["2024-01-01T00:01:00Z",2]]}],"partial":true}]}"#,
            "\n",
            r#"{"results":[{"statement_id":0,"series":[{"name":"mem","tags":{"region":"eu"},"columns":["time","free"],"values":[["2024-01-01T00:00:00Z",7]]}]}]}"#,
            "\n"
        );
        let rs = read_influxql(body.as_bytes(), 10).unwrap();
        assert_eq!(rs.columns, ["name", "host", "region", "time", "usage", "free"]);
        assert_eq!(rs.column_types[1], "tag");
        assert_eq!(rs.rows.len(), 3);
        assert_eq!(rs.rows[0][4], Value::Real(1.5));
        assert_eq!(rs.rows[2][0], Value::Text("mem".into()));
        assert_eq!(rs.rows[2][1], Value::Null);
        let capped = read_influxql(body.as_bytes(), 2).unwrap();
        assert!(capped.truncated && capped.rows.len() == 2);
        let error = read_influxql(
            br#"{"results":[{"statement_id":0,"error":"database not found: x"}]}"#.as_slice(),
            10,
        );
        assert_eq!(
            error.unwrap_err(),
            "[InfluxDB DATABASE_NOT_FOUND] database not found: x"
        );
    }

    #[test]
    fn json_lines_keep_their_column_order_and_missing_nulls() {
        let body = "{\"time\":\"2024-01-01T00:00:00\",\"host\":\"a\",\"usage\":1}\n{\"time\":\"2024-01-01T00:01:00\",\"usage\":2.5}\n";
        let rs = read_jsonl(body.as_bytes(), 10).unwrap();
        assert_eq!(rs.columns, ["time", "host", "usage"]);
        assert_eq!(rs.rows[1][1], Value::Null);
        assert_eq!(rs.rows[1][2], Value::Real(2.5));
        assert!(read_jsonl(body.as_bytes(), 1).unwrap().truncated);
        assert!(error_message(400, "error parsing query: found FROM").starts_with("[InfluxDB PARSE] "));
        assert!(
            error_message(400, "Error during planning: table 'public.iox.x' not found")
                .starts_with("[InfluxDB NOT_FOUND] ")
        );
    }
}
