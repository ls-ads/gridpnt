//! Requests to the Prometheus HTTP API (also VictoriaMetrics'), and results
//! as tables.
//!
//! Every reply is `{"status": "success" | "error", "data", "errorType",
//! "error"}`. A vector is one row per series, a matrix one row per sample:
//! the series' labels as columns (`__name__` first), then `timestamp` and
//! `value`. Errors start with a fixed `[<engine> <errorType>]` prefix for
//! privacy mode. (D-024)

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use crate::backend::enterprise::rows::BYTE_LIMIT;
use crate::backend::{Result, ResultSet, Value, cloud_auth, endpoint};
use crate::config;

const MAX_BODY_BYTES: u64 = 128 * 1024 * 1024;

pub struct Credentials {
    pub engine: &'static str,
    pub base_url: String,
    pub authorization: Option<String>,
    pub trust_server_certificate: bool,
    /// Whether the server takes `limit` (Prometheus does; VictoriaMetrics does not say).
    pub series_limit: bool,
}

impl Credentials {
    pub fn from_config(cfg: &config::Prometheus) -> Result<Self> {
        let engine = cfg.flavor.name();
        let (password, token) = cfg.flavor.variables();
        Ok(Credentials {
            engine,
            base_url: endpoint::base_url(engine, &cfg.host, cfg.port, cfg.sslmode, cfg.flavor.default_port())?,
            authorization: endpoint::authorization(engine, cfg.user.as_deref(), password, token)?,
            trust_server_certificate: cfg.trust_server_certificate,
            series_limit: cfg.flavor == config::PromFlavor::Prometheus,
        })
    }
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    pub creds: Arc<Credentials>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        Client {
            agent: endpoint::agent(creds.trust_server_certificate),
            creds: Arc::new(creds),
        }
    }

    /// `GET path?params` and return the reply's `data`.
    pub fn get(&self, path: &str, params: &[(&str, String)], timeout: Duration) -> Result<Json> {
        let engine = self.creds.engine;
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
            other => format!("cannot reach {engine}: {other}"),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| format!("could not read the reply from {engine}: {e}"))?;
        let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        if reply["status"] == "success" {
            return Ok(reply["data"].clone());
        }
        let kind = reply["errorType"]
            .as_str()
            .filter(|t| !t.is_empty() && t.len() <= 30 && t.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
            .map_or_else(|| format!("http_{status}"), str::to_string);
        let message = reply["error"].as_str().map(str::to_string).unwrap_or_else(|| {
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
                .trim()
                .to_string();
            if text.is_empty() {
                format!("HTTP {status}")
            } else {
                text
            }
        });
        Err(format!("[{engine} {kind}] {message}"))
    }
}

/// Percent-encode a query-string value.
pub(super) fn encode(value: &str) -> String {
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

/// A query result as a table of at most `cap` rows.
pub(super) fn table(data: &Json, cap: usize) -> Result<ResultSet> {
    let result = &data["result"];
    match data["resultType"].as_str() {
        Some("vector") => series(result, cap, false),
        Some("matrix") => series(result, cap, true),
        Some("scalar" | "string") => {
            let (time, value) = sample(result);
            Ok(ResultSet {
                columns: vec!["timestamp".into(), "value".into()],
                column_types: vec!["timestamp".into(), data["resultType"].as_str().unwrap_or("").into()],
                rows: vec![vec![time, value]],
                truncated: false,
            })
        }
        _ => Err("the reply has no result of a known type".into()),
    }
}

/// One row per series (a vector) or per sample (a matrix).
fn series(result: &Json, cap: usize, matrix: bool) -> Result<ResultSet> {
    let list = result.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut labels: BTreeSet<&str> = BTreeSet::new();
    for item in list {
        labels.extend(
            item["metric"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, _)| k.as_str()),
        );
    }
    let mut names: Vec<&str> = Vec::new();
    if labels.remove("__name__") {
        names.push("__name__");
    }
    names.extend(labels);
    let mut rs = ResultSet {
        columns: names
            .iter()
            .map(|n| n.to_string())
            .chain(["timestamp".into(), "value".into()])
            .collect(),
        column_types: names
            .iter()
            .map(|_| "label".to_string())
            .chain(["timestamp".into(), "float".into()])
            .collect(),
        ..ResultSet::default()
    };
    let mut bytes = 0;
    for item in list {
        let samples: Vec<&Json> = if matrix {
            let values = item["values"].as_array().into_iter().flatten();
            let histograms = item["histograms"].as_array().into_iter().flatten();
            values.chain(histograms).collect()
        } else {
            [&item["value"], &item["histogram"]]
                .into_iter()
                .filter(|s| !s.is_null())
                .collect()
        };
        for s in samples {
            if rs.rows.len() >= cap || bytes > BYTE_LIMIT {
                rs.truncated = true;
                return Ok(rs);
            }
            let mut row: Vec<Value> = names
                .iter()
                .map(|n| {
                    item["metric"][*n]
                        .as_str()
                        .map_or(Value::Null, |v| Value::Text(v.to_string()))
                })
                .collect();
            let (time, value) = sample(s);
            row.push(time);
            row.push(value);
            bytes += row
                .iter()
                .map(|v| match v {
                    Value::Text(t) | Value::Decimal(t) => t.len(),
                    _ => 8,
                })
                .sum::<usize>();
            rs.rows.push(row);
        }
    }
    Ok(rs)
}

/// `[unix seconds, "value"]` as a timestamp and a number (a native
/// histogram's value is kept as compact JSON).
fn sample(pair: &Json) -> (Value, Value) {
    let time = pair[0].as_f64().map_or(Value::Null, |t| Value::Text(iso(t)));
    let value = match &pair[1] {
        Json::String(s) => match s.parse::<f64>() {
            // JSON has no NaN or infinity, so those stay text.
            Ok(f) if f.is_finite() => Value::Real(f),
            _ => Value::Text(s.clone()),
        },
        Json::Null => Value::Null,
        other => Value::Text(other.to_string()),
    };
    (time, value)
}

/// Unix seconds as `2024-01-02T03:04:05.678Z`.
pub(super) fn iso(seconds: f64) -> String {
    let millis = (seconds * 1000.0).round() as i64;
    let (secs, ms) = (millis.div_euclid(1000), millis.rem_euclid(1000));
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = cloud_auth::civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn vectors_and_matrices_become_rows_with_labels_first() {
        let vector = json!({"resultType": "vector", "result": [
            {"metric": {"__name__": "up", "job": "api"}, "value": [1700000000.5, "1"]},
            {"metric": {"__name__": "up", "instance": "x"}, "value": [1700000000.5, "NaN"]}]});
        let rs = table(&vector, 10).unwrap();
        assert_eq!(rs.columns, ["__name__", "instance", "job", "timestamp", "value"]);
        assert_eq!(rs.rows[0][2], Value::Text("api".into()));
        assert_eq!(rs.rows[0][1], Value::Null);
        assert_eq!(rs.rows[0][3], Value::Text("2023-11-14T22:13:20.500Z".into()));
        assert_eq!(rs.rows[0][4], Value::Real(1.0));
        assert_eq!(rs.rows[1][4], Value::Text("NaN".into()));
        let matrix = json!({"resultType": "matrix", "result": [
            {"metric": {"job": "a"}, "values": [[1, "1"], [2, "2"], [3, "3"]]}]});
        let capped = table(&matrix, 2).unwrap();
        assert_eq!(capped.rows.len(), 2);
        assert!(capped.truncated);
        let scalar = table(&json!({"resultType": "scalar", "result": [0, "4"]}), 10).unwrap();
        assert_eq!(
            scalar.rows,
            [[Value::Text("1970-01-01T00:00:00.000Z".into()), Value::Real(4.0)]]
        );
        assert_eq!(encode("up{job=\"a b\"}"), "up%7Bjob%3D%22a%20b%22%7D");
    }
}
