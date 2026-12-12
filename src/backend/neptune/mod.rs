//! Amazon Neptune, queried with openCypher over HTTPS. (DB-035, D-035)
//!
//! - Read-only: the Cypher guard checks every statement, here as well as in
//!   `exec`. The server-side layer is an IAM policy that allows only
//!   `neptune-db:ReadDataViaQuery`, or a reader endpoint (`cluster-ro-`),
//!   which refuses writes. (SAFE-002, SAFE-004)
//! - Requests are signed with SigV4 for `neptune-db` when IAM authentication
//!   is on (the default; `auth = none` turns it off), with AWS credentials
//!   from the environment, `~/.aws` or the AWS CLI, and only for Neptune's
//!   own HTTPS hosts or a test server on this machine, checked before any
//!   credential is read. `neptune-sparql` signs by the same rule. (SAFE-009)
//! - Caps: results are read as they arrive, only to one row past the cap,
//!   and the rest of the reply is dropped. (SAFE-005)
//! - Timeout and cancel: each query starts with Neptune's
//!   `USING QUERY:TIMEOUTMILLISECONDS` hint, so the server stops it then.
//!   Cancel finds the query by its text in `/openCypher/status` and cancels
//!   it only when exactly one running query has that text.
//! - Catalog: labels and relationship types from the graph summary when
//!   Neptune keeps statistics, else from a bounded sample; property names and
//!   types from a sample of each.
//! - Errors start with `[Neptune <code>]` (MalformedQueryException ...).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use super::cloud_auth::{self, AwsCredentials};
use super::enterprise::{Operation, http};
use super::json_stream::{self, Shape};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, documents, endpoint};
use crate::config;
use crate::guard;

const ENGINE: &str = "Neptune";
const LABELS: &str = "Node labels";
const TYPES: &str = "Relationship types";
const MAX_BODY_BYTES: u64 = 256 * 1024 * 1024;
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// Nodes or relationships read to learn property names and types.
const SAMPLE: usize = 100;
/// Elements read to find labels when Neptune keeps no statistics.
const LABEL_SAMPLE: usize = 10_000;
/// Neptune shows at most this much of a running query's text.
const STATUS_TEXT: usize = 1024;

pub struct Credentials {
    pub base_url: String,
    /// AWS credentials and region to sign with, or `None` for a cluster
    /// without IAM authentication.
    pub aws: Option<(AwsCredentials, String)>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Neptune) -> Result<Self> {
        let base_url = endpoint::base_url(ENGINE, &cfg.host, cfg.port, cfg.sslmode, 8182)?;
        let aws = if cfg.iam {
            Some(iam_credentials(
                &base_url,
                cfg.profile.as_deref(),
                cfg.region.as_deref(),
            )?)
        } else {
            None
        };
        Ok(Credentials {
            base_url,
            aws,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

/// AWS credentials and region to sign requests to `base_url` with, for
/// `type = neptune` and `type = neptune-sparql` alike. A signature goes only
/// to Neptune's own HTTPS hosts, or to a test server on this machine, and
/// the host is checked before any credential is read. (SAFE-009)
pub(super) fn iam_credentials(
    base_url: &str,
    profile: Option<&str>,
    region: Option<&str>,
) -> Result<(AwsCredentials, String)> {
    check_signing_host(base_url)?;
    cloud_auth::resolve_aws_from_system(profile, region)
        .map_err(|e| format!("Neptune IAM authentication needs AWS credentials: {e} (or `auth = none` without IAM)"))
}

/// Whether IAM signing may go to `base_url`: an HTTPS host under
/// neptune.amazonaws.com (or neptune.amazonaws.com.cn in China), or this
/// machine.
fn check_signing_host(base_url: &str) -> Result<()> {
    let host = super::gcp::host_name(base_url).to_ascii_lowercase();
    let neptune = base_url.starts_with("https://")
        && cloud_auth::is_aws_host(&host)
        && (host.ends_with(".neptune.amazonaws.com") || host.ends_with(".neptune.amazonaws.com.cn"));
    if neptune || endpoint::is_loopback(&host) {
        return Ok(());
    }
    Err(format!(
        "refusing to sign requests for `{host}`: IAM signing is for Neptune's own HTTPS hosts (under neptune.amazonaws.com); use `auth = none` for any other server"
    ))
}

#[derive(Clone)]
struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
}

/// `application/x-www-form-urlencoded` text for `value`.
fn form(value: &str) -> String {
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

impl Client {
    /// Send `path` (POST with a form `body`, or GET), signed when IAM is on.
    fn send(
        &self,
        method: &str,
        path: &str,
        body: &str,
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let base = &self.creds.base_url;
        let rest = base.split_once("://").map_or(base.as_str(), |(_, rest)| rest);
        let (host, prefix) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
        let uri = if prefix.is_empty() {
            path.to_string()
        } else {
            format!("/{prefix}{path}")
        };
        let content_type = "application/x-www-form-urlencoded";
        let url = format!("{base}{path}");
        macro_rules! prepared {
            ($request:expr) => {{
                let mut request = $request
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Host", host)
                    .header("Accept", "application/json");
                if let Some((aws, region)) = &self.creds.aws {
                    let mut signed = vec![("host", host)];
                    if method == "POST" {
                        signed.insert(0, ("content-type", content_type));
                    }
                    let signature = cloud_auth::sign_aws_v4(
                        aws,
                        region,
                        "neptune-db",
                        method,
                        &uri,
                        &[],
                        &signed,
                        body.as_bytes(),
                    )?;
                    request = request
                        .header("X-Amz-Date", &signature.amz_date)
                        .header("X-Amz-Content-Sha256", &signature.content_sha256)
                        .header("Authorization", &signature.authorization);
                    if let Some(token) = &signature.session_token {
                        request = request.header("X-Amz-Security-Token", token);
                    }
                }
                request
            }};
        }
        let response = if method == "POST" {
            prepared!(self.agent.post(&url))
                .header("Content-Type", content_type)
                .send(body)
        } else {
            prepared!(self.agent.get(&url)).call()
        };
        response.map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach {ENGINE}: {other}"),
        })
    }

    /// A small JSON reply, or Neptune's error.
    fn call(&self, method: &str, path: &str, body: &str, timeout: Duration) -> Result<Json> {
        let mut response = self.send(method, path, body, timeout)?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| format!("could not read the reply from {ENGINE}: {e}"))?;
        let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
        if !(200..300).contains(&status) {
            return Err(failure(status, &reply));
        }
        Ok(reply)
    }

    /// Run `query` (with its timeout hint), reading at most `cap + 1` rows;
    /// also the rows' keys in the order returned.
    fn run(&self, query: &str, cap: usize, timeout: Duration) -> Result<(Vec<Json>, Vec<String>)> {
        let body = format!("query={}", form(query));
        let mut response = self.send("POST", "/openCypher", &body, timeout)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let bytes = response
                .body_mut()
                .with_config()
                .limit(64 * 1024)
                .read_to_vec()
                .unwrap_or_default();
            let reply: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
            if reply["code"] == "TimeLimitExceededException" {
                // Its timeout hint fired: gridpnt's own time ran out.
                return Err("request timed out".into());
            }
            return Err(failure(status, &reply));
        }
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        let reply = json_stream::read(ENGINE, reader, Shape::Field("results"), cap)?;
        let rows = match reply.field {
            Json::Array(rows) => rows,
            _ => Vec::new(),
        };
        Ok((rows, reply.columns))
    }

    /// Cancel the running query whose text is `query`, if exactly one has it.
    /// Best effort: the query's own timeout stops it anyway.
    fn cancel(&self, query: &str) {
        let Ok(status) = self.call("POST", "/openCypher/status", "", STOP_TIMEOUT) else {
            return;
        };
        let shown: String = query.chars().take(STATUS_TEXT).collect();
        let ids: Vec<&str> = status["queries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|q| q["queryString"] == shown.as_str())
            .filter_map(|q| q["queryId"].as_str())
            .collect();
        if let [id] = ids[..] {
            let body = format!("cancelQuery&queryId={}", form(id));
            let _ = self.call("POST", "/openCypher/status", &body, STOP_TIMEOUT);
        }
    }
}

/// `[Neptune <code>] detailedMessage` from an error reply.
fn failure(status: u16, reply: &Json) -> String {
    let code = reply["code"]
        .as_str()
        .filter(|c| !c.is_empty() && c.len() <= 60 && c.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map_or_else(|| format!("http_{status}"), str::to_string);
    let message = reply["detailedMessage"]
        .as_str()
        .or_else(|| reply["message"].as_str())
        .unwrap_or("the request failed");
    format!("[{ENGINE} {code}] {message}")
}

fn backticks(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

pub struct Neptune {
    client: Client,
    label: String,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Neptune {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Neptune {
            client: Client {
                agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
                creds: Arc::new(creds),
            },
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Neptune) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    /// Run `text` (already checked) within `timeout`; cancel and timeout stop
    /// it on the server too.
    fn run(&self, text: &str, cap: usize, timeout: Duration) -> Result<(Vec<Json>, Vec<String>)> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        let text = text.to_string();
        http::run(&op, move |op, job| {
            let remaining = op.remaining()?;
            let query = format!(
                "USING QUERY:TIMEOUTMILLISECONDS {} {text}",
                remaining.as_millis().max(1)
            );
            let (stopper, stop_query) = (client.clone(), query.clone());
            job.track(move || stopper.cancel(&stop_query))?;
            let result = client.run(&query, cap, remaining);
            job.finished(&op, &result);
            result
        })
    }

    /// Labels or relationship types: from the graph summary when Neptune
    /// keeps statistics, else from a bounded sample of the graph.
    fn names(&self, summary_key: &str, sample: &str) -> Result<Vec<String>> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let client = self.client.clone();
        let summary = http::run(&op, move |op, _| {
            client.call("GET", "/propertygraph/statistics/summary", "", op.remaining()?)
        });
        let mut names: Vec<String> = match summary {
            Ok(reply) => reply["payload"]["graphSummary"][summary_key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| n.as_str().map(str::to_string))
                .collect(),
            Err(_) => {
                let (rows, _) = self.run(sample, usize::MAX - 1, CATALOG_TIMEOUT)?;
                rows.iter()
                    .filter_map(|row| row["name"].as_str().map(str::to_string))
                    .collect()
            }
        };
        names.sort();
        names.dedup();
        Ok(names
            .into_iter()
            .filter(|n| self.pins.is_empty() || self.pins.contains(n))
            .collect())
    }

    /// Property names and the value types seen in a sample.
    fn properties(&self, pattern: &str) -> Result<Vec<CatalogNode>> {
        let sample = format!("MATCH {pattern} RETURN n LIMIT {SAMPLE}");
        let (rows, _) = self.run(&sample, SAMPLE, CATALOG_TIMEOUT)?;
        let properties: Vec<Json> = rows.iter().map(|row| row["n"]["~properties"].clone()).collect();
        Ok(documents::fields(&properties)
            .into_iter()
            .map(|(name, detail)| CatalogNode {
                name,
                kind: NodeKind::Column,
                detail,
                has_children: false,
            })
            .collect())
    }
}

impl Backend for Neptune {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let node = |name: String, kind, detail: &str| CatalogNode {
            name,
            kind,
            detail: detail.into(),
            has_children: true,
        };
        Ok(match path {
            [] => vec![
                node(LABELS.into(), NodeKind::Schema, ""),
                node(TYPES.into(), NodeKind::Schema, ""),
            ],
            [g] if g == LABELS => self
                .names(
                    "nodeLabels",
                    &format!("MATCH (n) WITH n LIMIT {LABEL_SAMPLE} UNWIND labels(n) AS name RETURN DISTINCT name"),
                )?
                .into_iter()
                .map(|n| node(n, NodeKind::Table, "label"))
                .collect(),
            [g] if g == TYPES => self
                .names(
                    "edgeLabels",
                    &format!("MATCH ()-[r]->() WITH r LIMIT {LABEL_SAMPLE} RETURN DISTINCT type(r) AS name"),
                )?
                .into_iter()
                .map(|n| node(n, NodeKind::View, "relationship type"))
                .collect(),
            [_, _] => match self.relation_sql(path) {
                Some(pattern) => self.properties(&pattern)?,
                None => Vec::new(),
            },
            _ => Vec::new(),
        })
    }

    fn quote_ident(&self, name: &str) -> String {
        backticks(name)
    }

    /// The pattern that matches a label's nodes or a type's relationships,
    /// bound to `n`, such as ``(n:`Person`)``.
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [g, name] if g == LABELS => Some(format!("(n:{})", backticks(name))),
            [g, name] if g == TYPES => Some(format!("()-[n:{}]->()", backticks(name))),
            _ => None,
        }
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        Some(format!("MATCH {} RETURN n LIMIT 100", self.relation_sql(path)?))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("MATCH {relation}\nRETURN n\nLIMIT 100")
        } else {
            let fields: Vec<String> = columns.iter().map(|c| format!("n.{}", backticks(c))).collect();
            format!("MATCH {relation}\nRETURN\n    {}\nLIMIT 100", fields.join(",\n    "))
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Cypher, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let (rows, order) = self.run(text, limits.row_cap, limits.timeout)?;
        Ok(documents::table(&rows, &order, limits.row_cap))
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Cypher
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iam_signatures_go_only_to_neptune_hosts_over_https_or_this_machine() {
        for ok in [
            "https://db.cluster-ro-abc.us-east-1.neptune.amazonaws.com:8182",
            "https://db.cluster-abc.cn-north-1.neptune.amazonaws.com.cn:8182/sparql",
            "http://127.0.0.1:8182",
            "http://localhost:8182/sparql",
        ] {
            assert!(check_signing_host(ok).is_ok(), "{ok}");
        }
        for refused in [
            "https://graph.example.com:8182",
            "http://db.cluster-abc.us-east-1.neptune.amazonaws.com:8182",
            "https://db.cluster-abc.us-east-1.neptune.amazonaws.com.evil.example",
            "https://logs.us-east-1.amazonaws.com",
            "https://evilneptune.amazonaws.com",
        ] {
            let error = check_signing_host(refused).unwrap_err();
            assert!(
                error.starts_with("refusing to sign requests for `"),
                "{refused}: {error}"
            );
        }
    }
}
