//! SPARQL 1.1 endpoints: Jena Fuseki, GraphDB, Stardog, Virtuoso,
//! AllegroGraph, QLever, Oxigraph, Amazon Neptune and any other. (DB-053,
//! D-042)
//!
//! - Read-only: only the query operation is ever sent, as SPARQL 1.1's
//!   URL-encoded `POST` of `query=` (an update would be `update=`, which
//!   gridpnt never sends), and the SPARQL guard checks every query here as
//!   well as in `exec`. On the server, a user that may only read (Fuseki's
//!   or GraphDB's read role, Stardog's read permission, Neptune's
//!   `neptune-db:ReadDataViaQuery`, or a public read-only endpoint) keeps
//!   it so. (SAFE-002, SAFE-004)
//! - Caps: a SELECT, CONSTRUCT or DESCRIBE without a LIMIT of its own gets
//!   `LIMIT cap + 1`; results are read as they arrive and reading stops one
//!   row past the cap either way. (SAFE-005)
//! - Results: SELECT bindings as rows under the query's variables, typed by
//!   their XSD datatype; ASK as one `ask` row; CONSTRUCT and DESCRIBE as
//!   `subject`, `predicate`, `object` rows read from N-Triples.
//! - Credentials: `SPARQL_TOKEN`, or `user` with `SPARQL_PASSWORD`. Neptune
//!   signs with SigV4 from the AWS environment (by default for
//!   `neptune-sparql`, unless `auth = none`), only to its own HTTPS hosts or
//!   a test server on this machine, by the same rule as `type = neptune`.
//!   (SAFE-009)
//!
//! The catalog lists the classes the store's subjects have (`?s a ?class`)
//! and, under each, the predicates its instances use.

use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value as Json;
use ureq::Agent;

use super::cloud_auth::{self, AwsCredentials};
use super::endpoint::encode;
use super::enterprise::{Operation, http};
use super::json_stream::{self, Shape};
use super::{
    Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultBudget, ResultSet, Value, endpoint,
    keep_within_budget, neptune,
};
use crate::config;
use crate::guard::{self, sparql};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
const CATALOG_ROWS: usize = 500;
const MAX_BODY_BYTES: u64 = 256 * 1024 * 1024;
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

pub struct Credentials {
    /// The query endpoint's URL.
    pub endpoint: String,
    pub authorization: Option<String>,
    /// AWS credentials and region to sign with (Neptune IAM).
    pub aws: Option<(AwsCredentials, String)>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Sparql) -> Result<Self> {
        let endpoint = endpoint::base_url("SPARQL", &cfg.endpoint, cfg.port, cfg.sslmode, 443)?;
        // Signed by the same rule as `type = neptune`: only for Neptune's own
        // hosts, checked before any credential is read.
        let aws = if cfg.iam {
            Some(neptune::iam_credentials(
                &endpoint,
                cfg.profile.as_deref(),
                cfg.region.as_deref(),
            )?)
        } else {
            None
        };
        let authorization = if aws.is_some() {
            None
        } else {
            endpoint::authorization("SPARQL", cfg.user.as_deref(), "SPARQL_PASSWORD", "SPARQL_TOKEN")?
        };
        Ok(Credentials {
            endpoint,
            authorization,
            aws,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

#[derive(Clone)]
struct Client {
    agent: Agent,
    creds: Arc<Credentials>,
}

impl Client {
    /// `POST` one query as `query=...` and return the answer once it is 2xx.
    fn query(&self, text: &str, accept: &str, timeout: Duration) -> Result<ureq::http::Response<ureq::Body>> {
        let body = format!("query={}", encode(text));
        let content_type = "application/x-www-form-urlencoded";
        let url = &self.creds.endpoint;
        let mut request = self
            .agent
            .post(url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept", accept)
            .header("Content-Type", content_type);
        if let Some((aws, region)) = &self.creds.aws {
            let rest = url.split_once("://").map_or("", |(_, rest)| rest);
            let (host, path) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
            let uri = format!("/{path}");
            let signed = [("content-type", content_type), ("host", host)];
            let signature =
                cloud_auth::sign_aws_v4(aws, region, "neptune-db", "POST", &uri, &[], &signed, body.as_bytes())?;
            request = request
                .header("Host", host)
                .header("X-Amz-Date", &signature.amz_date)
                .header("X-Amz-Content-Sha256", &signature.content_sha256)
                .header("Authorization", &signature.authorization);
            if let Some(token) = &signature.session_token {
                request = request.header("X-Amz-Security-Token", token);
            }
        } else if let Some(value) = &self.creds.authorization {
            request = request.header("Authorization", value);
        }
        let mut response = request.send(body.as_bytes()).map_err(|e| match e {
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach the SPARQL endpoint: {other}"),
        })?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(response);
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(1024 * 1024)
            .read_to_vec()
            .unwrap_or_default();
        Err(error_message(status, &bytes))
    }
}

/// `[SPARQL http_<status>] message`: the endpoint's first line of text, or
/// a plain note when it answered with a web page.
fn error_message(status: u16, bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(600)]);
    let message = if text.trim_start().starts_with('<') {
        format!("the endpoint answered HTTP {status}")
    } else {
        text.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .to_string()
    };
    format!("[SPARQL http_{status}] {message}").trim_end().to_string()
}

pub struct Sparql {
    client: Client,
    label: String,
    pins: Vec<String>,
    /// The most rows the store will return to a query it sorts, if it has
    /// a fixed ceiling (Virtuoso refuses a larger LIMIT); a full reply at
    /// the ceiling counts as cut off.
    ceiling: Option<usize>,
    /// A namespace of the store's own classes, left out of the catalog.
    system_classes: Option<&'static str>,
    epoch: Arc<AtomicU64>,
}

impl Sparql {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Sparql {
            client: Client {
                agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
                creds: Arc::new(creds),
            },
            label,
            pins: pins.to_vec(),
            ceiling: None,
            system_classes: None,
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Sparql) -> Result<Self> {
        let mut sparql = Self::new(label, Credentials::from_config(cfg)?, &cfg.pins);
        if cfg.flavor == config::SparqlFlavor::Virtuoso {
            // Virtuoso's default `MaxSortedTopRows` and its own schema classes.
            sparql.ceiling = Some(10_000);
            sparql.system_classes = Some("http://www.openlinksw.com/schemas/virtrdf#");
        }
        Ok(sparql)
    }

    /// Run `text`, already checked, within `cap` and `timeout`.
    fn run(&self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let shape = sparql::check(text)?;
        let mut limit = cap.saturating_add(1);
        let mut at_ceiling = false;
        if let Some(ceiling) = self.ceiling
            && limit > ceiling
        {
            limit = ceiling;
            at_ceiling = true;
        }
        let appended = shape.form != sparql::Form::Ask && !shape.has_limit && !shape.trailing_values;
        let text = if appended {
            format!("{}\nLIMIT {limit}", text.trim_end())
        } else {
            text.to_string()
        };
        let full_at_ceiling = move |rs: ResultSet| {
            let mut rs = rs;
            if appended && at_ceiling && rs.rows.len() >= limit {
                rs.truncated = true;
            }
            rs
        };
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| {
            let timeout = op.remaining()?;
            match shape.form {
                sparql::Form::Select => {
                    let mut response = client.query(&text, "application/sparql-results+json", timeout)?;
                    let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
                    let reply = json_stream::read("SPARQL", reader, Shape::Nested("results", "bindings"), cap)?;
                    Ok(full_at_ceiling(bindings(reply, cap)))
                }
                sparql::Form::Ask => {
                    let mut response = client.query(&text, "application/sparql-results+json", timeout)?;
                    let bytes = response
                        .body_mut()
                        .with_config()
                        .limit(1024 * 1024)
                        .read_to_vec()
                        .map_err(|e| format!("could not read the endpoint's answer: {e}"))?;
                    let reply: Json =
                        serde_json::from_slice(&bytes).map_err(|_| "[SPARQL bad_reply] an ASK answer is not JSON")?;
                    let answer = reply["boolean"]
                        .as_bool()
                        .ok_or("[SPARQL bad_reply] an ASK answer has no boolean")?;
                    Ok(ResultSet {
                        columns: vec!["ask".into()],
                        column_types: vec!["boolean".into()],
                        rows: vec![vec![Value::Text(answer.to_string())]],
                        truncated: false,
                    })
                }
                sparql::Form::Construct | sparql::Form::Describe => {
                    let mut response = client.query(&text, "application/n-triples, text/plain;q=0.9", timeout)?;
                    let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
                    triples(BufReader::new(reader), cap).map(full_at_ceiling)
                }
            }
        })
    }

    /// A one-column catalog query's IRIs.
    fn iris(&self, text: &str) -> Result<Vec<String>> {
        let rs = self.run(text, CATALOG_ROWS, CATALOG_TIMEOUT)?;
        Ok(rs
            .rows
            .into_iter()
            .filter_map(|row| match row.into_iter().next() {
                Some(Value::Text(iri)) if is_iri(&iri) => Some(iri),
                _ => None,
            })
            .collect())
    }
}

/// Whether `text` can stand inside `<...>`: no space and none of `<>"{}|^`\`.
fn is_iri(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(|c| c <= ' ' || "<>\"{}|^`\\".contains(c))
}

/// A term's value, typed by its XSD datatype.
fn typed(text: &str, datatype: Option<&str>) -> Value {
    match datatype.and_then(|d| d.strip_prefix(XSD)) {
        Some(
            "integer" | "int" | "long" | "short" | "byte" | "nonNegativeInteger" | "positiveInteger"
            | "negativeInteger" | "nonPositiveInteger" | "unsignedInt" | "unsignedLong" | "unsignedShort"
            | "unsignedByte",
        ) => text
            .parse::<i64>()
            .map_or_else(|_| Value::Text(text.to_string()), Value::Integer),
        Some("decimal" | "double" | "float") => match text.parse::<f64>() {
            Ok(x) if x.is_finite() => Value::Real(x),
            _ => Value::Text(text.to_string()),
        },
        _ => Value::Text(text.to_string()),
    }
}

/// One SELECT binding: a literal typed by its datatype, a blank node as
/// `_:label`, an IRI as itself.
fn cell(term: &Json) -> Value {
    let value = term["value"].as_str().unwrap_or("");
    match term["type"].as_str() {
        Some("literal" | "typed-literal") => typed(value, term["datatype"].as_str()),
        Some("bnode") => Value::Text(format!("_:{value}")),
        _ => Value::Text(value.to_string()),
    }
}

/// SELECT results as rows under the query's variables.
fn bindings(reply: json_stream::Reply, cap: usize) -> ResultSet {
    let mut columns: Vec<String> = reply
        .other
        .get("head")
        .and_then(|head| head["vars"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    if columns.is_empty() {
        columns = reply.columns.clone();
    }
    let rows = match reply.field {
        Json::Array(rows) => rows,
        _ => Vec::new(),
    };
    let mut result = ResultSet::default();
    let decoded = rows
        .iter()
        .map(|row| columns.iter().map(|c| row.get(c).map_or(Value::Null, cell)).collect());
    keep_within_budget(&mut result, decoded, cap);
    result.truncated |= reply.stopped;
    result.column_types = vec![String::new(); columns.len()];
    result.columns = columns;
    result
}

/// CONSTRUCT and DESCRIBE results, N-Triples read line by line until one
/// past the cap.
fn triples(reader: impl BufRead, cap: usize) -> Result<ResultSet> {
    let mut result = ResultSet {
        columns: vec!["subject".into(), "predicate".into(), "object".into()],
        column_types: vec![String::new(); 3],
        ..ResultSet::default()
    };
    let mut budget = ResultBudget::new(cap);
    for line in reader.lines() {
        let line = line.map_err(|e| {
            if e.to_string().to_ascii_lowercase().contains("timed out") {
                "request timed out".to_string()
            } else {
                format!("could not read the endpoint's answer: {e}")
            }
        })?;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if result.rows.len() == cap {
            result.truncated = true;
            break;
        }
        let row = triple(line).ok_or("[SPARQL bad_reply] the answer is not N-Triples")?;
        if !budget.keep(&mut result, row) {
            break;
        }
    }
    Ok(result)
}

/// One N-Triples line: subject, predicate and object, then `.`.
fn triple(line: &str) -> Option<Vec<Value>> {
    let mut rest = line;
    let mut terms = Vec::with_capacity(3);
    for _ in 0..3 {
        rest = rest.trim_start();
        let (value, after) = term(rest)?;
        terms.push(value);
        rest = after;
    }
    (rest.trim() == ".").then_some(terms)
}

/// One term and the text after it.
fn term(text: &str) -> Option<(Value, &str)> {
    if let Some(rest) = text.strip_prefix('<') {
        let (iri, after) = rest.split_once('>')?;
        return Some((Value::Text(iri.to_string()), after));
    }
    if text.starts_with("_:") {
        let end = text.find(char::is_whitespace).unwrap_or(text.len());
        return Some((Value::Text(text[..end].to_string()), &text[end..]));
    }
    let rest = text.strip_prefix('"')?;
    let mut lexical = String::new();
    let mut chars = rest.char_indices();
    let end = loop {
        let (at, c) = chars.next()?;
        match c {
            '"' => break at + 1,
            '\\' => {
                let (_, escaped) = chars.next()?;
                match escaped {
                    't' => lexical.push('\t'),
                    'n' => lexical.push('\n'),
                    'r' => lexical.push('\r'),
                    'b' => lexical.push('\u{8}'),
                    'f' => lexical.push('\u{c}'),
                    'u' | 'U' => {
                        let width = if escaped == 'u' { 4 } else { 8 };
                        let hex: String = (0..width).filter_map(|_| chars.next().map(|(_, h)| h)).collect();
                        lexical.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                    }
                    other => lexical.push(other),
                }
            }
            other => lexical.push(other),
        }
    };
    let after = &rest[end..];
    if let Some(typed_rest) = after.strip_prefix("^^<") {
        let (datatype, after) = typed_rest.split_once('>')?;
        return Some((typed(&lexical, Some(datatype)), after));
    }
    if let Some(tagged) = after.strip_prefix('@') {
        let end = tagged.find(char::is_whitespace).unwrap_or(tagged.len());
        return Some((Value::Text(lexical), &tagged[end..]));
    }
    Some((Value::Text(lexical), after))
}

impl Backend for Sparql {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let node = |name: String, kind: NodeKind, detail: &str| CatalogNode {
            has_children: kind != NodeKind::Column,
            name,
            kind,
            detail: detail.into(),
        };
        match path {
            [] => {
                let classes = if self.pins.is_empty() {
                    let hide = self
                        .system_classes
                        .map(|ns| format!(" FILTER(!STRSTARTS(STR(?class), \"{ns}\"))"))
                        .unwrap_or_default();
                    self.iris(&format!(
                        "SELECT DISTINCT ?class WHERE {{ ?s a ?class{hide} }} LIMIT {CATALOG_ROWS}"
                    ))?
                } else {
                    self.pins.clone()
                };
                Ok(classes.into_iter().map(|c| node(c, NodeKind::Table, "class")).collect())
            }
            [class] => {
                if !is_iri(class) {
                    return Err("[SPARQL bad_class] not an IRI".into());
                }
                Ok(self
                    .iris(&format!(
                        "SELECT DISTINCT ?p WHERE {{ ?s a <{class}> ; ?p ?o }} LIMIT {CATALOG_ROWS}"
                    ))?
                    .into_iter()
                    .map(|p| node(p, NodeKind::Column, "predicate"))
                    .collect())
            }
            _ => Ok(Vec::new()),
        }
    }

    /// IRIs are written in angle brackets.
    fn quote_ident(&self, name: &str) -> String {
        format!("<{name}>")
    }

    fn ident_needs_quoting(&self, _name: &str) -> bool {
        true
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [class] = path else { return None };
        Some(self.quote_ident(class))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let class = self.relation_sql(path)?;
        Some(format!("SELECT ?s ?p ?o WHERE {{ ?s a {class} ; ?p ?o }}"))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            return format!("SELECT ?s WHERE {{ ?s a {relation} }}");
        }
        let vars: Vec<String> = (1..=columns.len()).map(|n| format!("?v{n}")).collect();
        let optional: Vec<String> = columns
            .iter()
            .zip(&vars)
            .map(|(predicate, var)| format!("  OPTIONAL {{ ?s {predicate} {var} }}"))
            .collect();
        format!(
            "SELECT ?s {} WHERE {{\n  ?s a {relation} .\n{}\n}}",
            vars.join(" "),
            optional.join("\n")
        )
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Sparql, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(text, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Sparql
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
    fn n_triples_lines_become_typed_rows() {
        let line = r#"<http://ex.org/a> <http://ex.org/age> "42"^^<http://www.w3.org/2001/XMLSchema#integer> ."#;
        assert_eq!(
            triple(line).unwrap(),
            [
                Value::Text("http://ex.org/a".into()),
                Value::Text("http://ex.org/age".into()),
                Value::Integer(42)
            ]
        );
        let line = r#"_:b0 <http://ex.org/name> "Ada \"the\" é"@en ."#;
        assert_eq!(triple(line).unwrap()[2], Value::Text("Ada \"the\" é".into()));
        assert!(triple("<a> <b> .").is_none());
        let rows = "<a> <b> <c> .\n# note\n<d> <e> \"f\" .\n<g> <h> <i> .\n";
        let rs = triples(rows.as_bytes(), 2).unwrap();
        assert_eq!((rs.rows.len(), rs.truncated), (2, true));
    }

    #[test]
    fn bindings_are_typed_by_datatype() {
        let integer = serde_json::json!({"type": "literal", "value": "7", "datatype": format!("{XSD}integer")});
        assert_eq!(cell(&integer), Value::Integer(7));
        let double = serde_json::json!({"type": "literal", "value": "2.5E0", "datatype": format!("{XSD}double")});
        assert_eq!(cell(&double), Value::Real(2.5));
        let bnode = serde_json::json!({"type": "bnode", "value": "b1"});
        assert_eq!(cell(&bnode), Value::Text("_:b1".into()));
        let odd = serde_json::json!({"type": "literal", "value": "x", "datatype": format!("{XSD}integer")});
        assert_eq!(cell(&odd), Value::Text("x".into()));
    }

    #[test]
    fn errors_keep_the_first_line_and_never_a_web_page() {
        assert_eq!(
            error_message(400, b"\nParse error: line 1, column 5\nmore"),
            "[SPARQL http_400] Parse error: line 1, column 5"
        );
        assert_eq!(
            error_message(500, b"<html><body>boom</body></html>"),
            "[SPARQL http_500] the endpoint answered HTTP 500"
        );
    }
}
