//! Requests to a Delta Sharing server, and only these (D-042):
//!
//! - `GET /shares/{share}/schemas` and `GET /shares/{share}/all-tables`,
//!   following `nextPageToken`;
//! - `GET .../tables/{table}/metadata`, the table's schema;
//! - `POST .../tables/{table}/query`, which only reads: it answers with the
//!   table's files as presigned URLs.
//!
//! Every name is percent-encoded into its path segment. The bearer token
//! goes to the profile's endpoint and nowhere else; the presigned URLs are
//! handed to DuckDB (see `DuckDb::over_presigned_files`), never logged.
//! Errors start with `[DeltaSharing <errorCode>]` or `[DeltaSharing
//! http_<status>]`, so privacy mode never reads the server's message. (D-024)

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value as Json, json};
use ureq::Agent;

use crate::backend::endpoint::encode;
use crate::backend::{Result, endpoint};
use crate::config;

/// Replies hold names and file lists; this only stops a hostile one.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Listing pages followed before giving up.
const MAX_PAGES: usize = 100;

pub struct Credentials {
    /// The sharing server's prefix, such as `https://sharing.example.com/delta-sharing`.
    pub endpoint: String,
    /// `Bearer <token>`.
    pub authorization: String,
    pub share: String,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::DeltaSharing) -> Result<Self> {
        let (endpoint, token) = match &cfg.profile {
            Some(path) => {
                let text = std::fs::read_to_string(path)
                    .map_err(|e| format!("cannot read the Delta Sharing profile {}: {e}", path.display()))?;
                let profile: Json = serde_json::from_str(&text)
                    .map_err(|_| format!("{} is not a Delta Sharing profile file", path.display()))?;
                let endpoint = profile["endpoint"]
                    .as_str()
                    .ok_or("the Delta Sharing profile has no `endpoint`")?
                    .to_string();
                let token = profile["bearerToken"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .ok_or("gridpnt reads Delta Sharing profiles with a `bearerToken`")?
                    .trim()
                    .to_string();
                (endpoint, token)
            }
            None => {
                let endpoint = cfg.endpoint.clone().ok_or("Delta Sharing needs an endpoint")?;
                let token = std::env::var("DELTA_SHARING_TOKEN")
                    .ok()
                    .filter(|t| !t.trim().is_empty())
                    .ok_or("Delta Sharing needs DELTA_SHARING_TOKEN, or a profile file")?;
                (endpoint, token.trim().to_string())
            }
        };
        Ok(Credentials {
            endpoint: endpoint::base_url("Delta Sharing", &endpoint, None, cfg.sslmode, 443)?,
            authorization: format!("Bearer {token}"),
            share: cfg.share.clone(),
            tls: cfg.tls.clone(),
        })
    }
}

/// The calls gridpnt makes.
pub(super) enum Endpoint<'a> {
    Schemas,
    AllTables,
    Metadata { schema: &'a str, table: &'a str },
    Query { schema: &'a str, table: &'a str },
}

#[derive(Clone)]
pub(super) struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
}

/// One table of the share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub schema: String,
    pub name: String,
}

/// A table's files: presigned URLs with their partition values.
#[derive(Debug, Default)]
pub struct Files {
    /// The Spark schema of the table, as JSON.
    pub schema: Json,
    pub partition_columns: Vec<String>,
    pub files: Vec<(String, Json)>,
}

impl Client {
    pub fn new(creds: Credentials) -> Self {
        Client {
            agent: endpoint::agent(false, &creds.tls),
            creds: Arc::new(creds),
        }
    }

    fn url(&self, endpoint: &Endpoint) -> String {
        let share = encode(&self.creds.share);
        let table =
            |schema: &str, table: &str| format!("/shares/{share}/schemas/{}/tables/{}", encode(schema), encode(table));
        let path = match endpoint {
            Endpoint::Schemas => format!("/shares/{share}/schemas"),
            Endpoint::AllTables => format!("/shares/{share}/all-tables"),
            Endpoint::Metadata { schema, table: name } => format!("{}/metadata", table(schema, name)),
            Endpoint::Query { schema, table: name } => format!("{}/query", table(schema, name)),
        };
        format!("{}{path}", self.creds.endpoint)
    }

    /// Send one request; the reply's bytes once it answered 2xx.
    fn send(&self, endpoint: &Endpoint, query: &str, body: Option<Json>, timeout: Duration) -> Result<Vec<u8>> {
        let url = format!("{}{query}", self.url(endpoint));
        macro_rules! prepared {
            ($request:expr) => {
                $request
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Authorization", &self.creds.authorization)
                    .header(
                        "Accept",
                        "application/json; charset=utf-8, application/x-ndjson; charset=utf-8",
                    )
            };
        }
        let response = match body {
            Some(body) => prepared!(self.agent.post(&url))
                .header("Content-Type", "application/json; charset=utf-8")
                .send(body.to_string().as_bytes()),
            None => prepared!(self.agent.get(&url)).call(),
        };
        let mut response = response.map_err(|e| match e {
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach the Delta Sharing server: {other}"),
        })?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "request timed out".to_string(),
                other => format!("could not read the reply from the Delta Sharing server: {other}"),
            })?;
        if (200..300).contains(&status) {
            return Ok(bytes);
        }
        Err(error_message(status, &bytes))
    }

    /// Every item of a paged listing.
    fn listing(&self, endpoint: &Endpoint, timeout: Duration) -> Result<Vec<Json>> {
        let mut items = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let query = match &token {
                Some(token) => format!("?pageToken={}", encode(token)),
                None => String::new(),
            };
            let reply: Json = serde_json::from_slice(&self.send(endpoint, &query, None, timeout)?)
                .map_err(|_| "[DeltaSharing bad_reply] the listing is not JSON")?;
            items.extend(reply["items"].as_array().cloned().unwrap_or_default());
            token = reply["nextPageToken"]
                .as_str()
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            if token.is_none() {
                return Ok(items);
            }
        }
        Err("[DeltaSharing bad_reply] the listing never ended".into())
    }

    pub fn schemas(&self, timeout: Duration) -> Result<Vec<String>> {
        Ok(self
            .listing(&Endpoint::Schemas, timeout)?
            .iter()
            .filter_map(|item| item["name"].as_str().map(str::to_string))
            .collect())
    }

    pub fn tables(&self, timeout: Duration) -> Result<Vec<Table>> {
        Ok(self
            .listing(&Endpoint::AllTables, timeout)?
            .iter()
            .filter_map(|item| {
                Some(Table {
                    schema: item["schema"].as_str()?.to_string(),
                    name: item["name"].as_str()?.to_string(),
                })
            })
            .collect())
    }

    /// The table's schema and partition columns.
    pub fn metadata(&self, table: &Table, timeout: Duration) -> Result<Files> {
        let endpoint = Endpoint::Metadata {
            schema: &table.schema,
            table: &table.name,
        };
        lines(&self.send(&endpoint, "", None, timeout)?)
    }

    /// The table's files, asking the server for no more than `limit` rows'
    /// worth (a hint it may ignore).
    pub fn files(&self, table: &Table, limit: usize, timeout: Duration) -> Result<Files> {
        let endpoint = Endpoint::Query {
            schema: &table.schema,
            table: &table.name,
        };
        lines(&self.send(&endpoint, "", Some(json!({"limitHint": limit})), timeout)?)
    }
}

/// A metadata or query reply: one JSON object per line, `metaData` and
/// then any `file`s.
fn lines(bytes: &[u8]) -> Result<Files> {
    let mut files = Files::default();
    for line in String::from_utf8_lossy(bytes).lines().filter(|l| !l.trim().is_empty()) {
        let value: Json =
            serde_json::from_str(line).map_err(|_| "[DeltaSharing bad_reply] a reply line is not JSON")?;
        if let Some(meta) = value.get("metaData") {
            files.schema = meta["schemaString"]
                .as_str()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(Json::Null);
            files.partition_columns = meta["partitionColumns"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c.as_str().map(str::to_string))
                .collect();
        } else if let Some(file) = value.get("file") {
            let url = file["url"]
                .as_str()
                .ok_or("[DeltaSharing bad_reply] a file has no url")?;
            if !(url.starts_with("https://")
                || url.starts_with("http://127.0.0.1")
                || url.starts_with("http://localhost"))
            {
                return Err("[DeltaSharing bad_reply] a file URL is not https".into());
            }
            files.files.push((url.to_string(), file["partitionValues"].clone()));
        }
    }
    Ok(files)
}

/// `[DeltaSharing <code>] message`: the reply's `errorCode` when it is a
/// plain name, else `http_<status>`.
fn error_message(status: u16, bytes: &[u8]) -> String {
    let reply: Json = serde_json::from_slice(bytes).unwrap_or(Json::Null);
    let code = reply["errorCode"]
        .as_str()
        .filter(|c| !c.is_empty() && c.len() <= 40 && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .map_or_else(|| format!("http_{status}"), str::to_string);
    let message = reply["message"].as_str().map(str::to_string).unwrap_or_else(|| {
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
        if text.trim_start().starts_with('<') {
            format!("the server answered HTTP {status}")
        } else {
            text.lines().next().unwrap_or("").trim().to_string()
        }
    });
    format!("[DeltaSharing {code}] {message}").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_are_read_line_by_line_and_file_urls_must_be_https() {
        let reply = concat!(
            "{\"protocol\":{\"minReaderVersion\":1}}\n",
            "{\"metaData\":{\"schemaString\":\"{\\\"type\\\":\\\"struct\\\",\\\"fields\\\":[]}\",\"partitionColumns\":[\"day\"]}}\n",
            "{\"file\":{\"url\":\"https://bucket.example.com/a.parquet?X-Amz-Signature=abc\",\"partitionValues\":{\"day\":\"2026-01-02\"}}}\n",
        );
        let files = lines(reply.as_bytes()).unwrap();
        assert_eq!(files.partition_columns, ["day"]);
        assert_eq!(files.files.len(), 1);
        assert_eq!(files.schema["type"], "struct");
        let plain = "{\"file\":{\"url\":\"http://evil.example.com/a.parquet\"}}\n";
        assert!(lines(plain.as_bytes()).is_err());
        let file = "{\"file\":{\"url\":\"file:///etc/passwd\"}}\n";
        assert!(lines(file.as_bytes()).is_err());
    }

    #[test]
    fn errors_carry_the_error_code_or_the_status() {
        let body = br#"{"errorCode":"RESOURCE_DOES_NOT_EXIST","message":"share x not found"}"#;
        assert_eq!(
            error_message(404, body),
            "[DeltaSharing RESOURCE_DOES_NOT_EXIST] share x not found"
        );
        assert_eq!(
            error_message(502, b"<html>bad</html>"),
            "[DeltaSharing http_502] the server answered HTTP 502"
        );
    }
}
