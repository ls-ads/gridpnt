//! Couchbase through its query service: SQL++ (N1QL) over HTTP(S) at
//! `/query/service`. (DB-034, D-035)
//!
//! - Read-only: the shared SQL guard checks every statement, here as well as
//!   in `exec`, and every request carries `readonly: true`, so the query
//!   service itself refuses writes, sequences and `EXECUTE FUNCTION`
//!   (verified on Couchbase Server 8.0). (SAFE-002, SAFE-004)
//! - Caps: results are read as they arrive and reading stops one row past
//!   the cap; Couchbase stops a request whose client has gone. (SAFE-005)
//! - Timeout and cancel: each request carries `timeout`, so the server stops
//!   it then; cancel also deletes it from `/admin/active_requests` by its
//!   `client_context_id`, which only administrators may do.
//! - Catalog: buckets from `system:buckets`, and scopes and collections from
//!   `system:all_keyspaces` (`system:scopes` leaves out `_default`); fields
//!   from `INFER`, asked for no sample values.
//! - Credentials: `user` with COUCHBASE_PASSWORD. (SAFE-009)
//! - Errors start with `[Couchbase <code>]` for privacy mode.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value as Json, json};
use ureq::Agent;

use super::enterprise::{Operation, http};
use super::json_stream::{self, Shape};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, documents, endpoint};
use crate::config;
use crate::guard;

const ENGINE: &str = "Couchbase";
const MAX_BODY_BYTES: u64 = 256 * 1024 * 1024;
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// Documents INFER reads to learn a collection's fields.
const SAMPLE: usize = 50;
const PREVIEW_LIMIT: usize = 100;
/// The error Couchbase answers when a request's `timeout` passes.
const TIMED_OUT: i64 = 1080;

pub struct Credentials {
    pub base_url: String,
    pub authorization: Option<String>,
    /// `default:<bucket>.<scope>`: where unqualified names in queries resolve.
    pub query_context: Option<String>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    pub fn from_config(cfg: &config::Couchbase) -> Result<Self> {
        let tls_port = |https: bool| if https { 18093 } else { 8093 };
        Ok(Credentials {
            base_url: endpoint::base_url_by_scheme(ENGINE, &cfg.host, cfg.port, cfg.sslmode, tls_port)?,
            authorization: endpoint::authorization(
                ENGINE,
                cfg.user.as_deref(),
                "COUCHBASE_PASSWORD",
                "COUCHBASE_TOKEN",
            )?,
            query_context: cfg.query_context(),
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

/// What one statement answered.
struct Answer {
    rows: Vec<Json>,
    /// The rows' keys in the order sent: the statement's projection order.
    columns: Vec<String>,
    signature: Option<Json>,
}

impl Client {
    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<String>,
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let url = format!("{}{path}", self.creds.base_url);
        macro_rules! prepared {
            ($request:expr) => {{
                let request = $request
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Accept", "application/json")
                    .header("Content-Type", "application/json");
                match &self.creds.authorization {
                    Some(value) => request.header("Authorization", value),
                    None => request,
                }
            }};
        }
        let response = match (method, body) {
            ("POST", Some(body)) => prepared!(self.agent.post(&url)).send(body),
            ("DELETE", _) => prepared!(self.agent.delete(&url)).call(),
            _ => prepared!(self.agent.get(&url)).call(),
        };
        response.map_err(|e| match e {
            // `enterprise::http::run` turns this into the caller's own timeout message.
            ureq::Error::Timeout(_) => "request timed out".to_string(),
            other => format!("cannot reach {ENGINE}: {other}"),
        })
    }

    /// Run one statement with named `$args`, reading at most `cap + 1` rows.
    fn statement(
        &self,
        statement: &str,
        args: &[(&str, &str)],
        cap: usize,
        timeout: Duration,
        context_id: &str,
    ) -> Result<Answer> {
        let mut body = json!({
            "statement": statement,
            "readonly": true,
            "timeout": format!("{}ms", timeout.as_millis().max(1)),
            "client_context_id": context_id,
            "pretty": false,
        });
        if let Some(context) = &self.creds.query_context {
            body["query_context"] = json!(context);
        }
        for (name, value) in args {
            body[format!("${name}")] = json!(value);
        }
        let mut response = self.call("POST", "/query/service", Some(body.to_string()), timeout)?;
        let status = response.status().as_u16();
        let reader = response.body_mut().with_config().limit(MAX_BODY_BYTES).reader();
        let reply = match json_stream::read(ENGINE, reader, Shape::Field("results"), cap) {
            Ok(reply) => reply,
            Err(_) if status >= 400 => {
                return Err(format!(
                    "[{ENGINE} http_{status}] the query service answered HTTP {status}"
                ));
            }
            Err(error) => return Err(error),
        };
        if let Some(error) = reply.other.get("errors").and_then(|e| e.get(0)) {
            let code = error["code"].as_i64();
            if code == Some(TIMED_OUT) {
                return Err("request timed out".into());
            }
            let code = code.map_or_else(|| format!("http_{status}"), |c| c.to_string());
            let message = error["msg"].as_str().unwrap_or("the statement failed");
            return Err(format!("[{ENGINE} {code}] {message}"));
        }
        if status >= 400 {
            return Err(format!(
                "[{ENGINE} http_{status}] the query service answered HTTP {status}"
            ));
        }
        let rows = match reply.field {
            Json::Array(rows) => rows,
            Json::Null => Vec::new(),
            other => vec![other],
        };
        Ok(Answer {
            rows,
            columns: reply.columns,
            signature: reply.other.get("signature").cloned(),
        })
    }

    /// Stop the request named `context_id`. Only administrators may see
    /// running requests, so for anyone else this does nothing and the
    /// request's own `timeout` stops it. Best effort.
    fn cancel(&self, context_id: &str) {
        let Ok(mut response) = self.call("GET", "/admin/active_requests", None, STOP_TIMEOUT) else {
            return;
        };
        let Ok(bytes) = response.body_mut().with_config().limit(MAX_BODY_BYTES).read_to_vec() else {
            return;
        };
        let Ok(running) = serde_json::from_slice::<Json>(&bytes) else {
            return;
        };
        for request in running.as_array().into_iter().flatten() {
            if request["clientContextID"] == context_id
                && let Some(id) = request["requestId"].as_str()
                && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
            {
                let _ = self.call("DELETE", &format!("/admin/active_requests/{id}"), None, STOP_TIMEOUT);
            }
        }
    }
}

pub struct Couchbase {
    client: Client,
    label: String,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Couchbase {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Couchbase {
            client: Client {
                agent: endpoint::agent(creds.trust_server_certificate, &creds.tls),
                creds: Arc::new(creds),
            },
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Couchbase) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    /// Run `statement` within `timeout`; cancel and timeout stop it on the
    /// server too.
    fn run(&self, statement: String, args: Vec<(String, String)>, cap: usize, timeout: Duration) -> Result<Answer> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, job| {
            let context_id = format!("gridpnt-{}", endpoint::tag());
            let (stopper, id) = (client.clone(), context_id.clone());
            job.track(move || stopper.cancel(&id))?;
            let args: Vec<(&str, &str)> = args.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let answer = client.statement(&statement, &args, cap, op.remaining()?, &context_id);
            job.finished(&op, &answer);
            answer
        })
    }

    /// The names a catalog statement answers.
    fn names(&self, statement: &str, args: &[(&str, &str)]) -> Result<Vec<String>> {
        let args = args.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let answer = self.run(statement.to_string(), args, usize::MAX - 1, CATALOG_TIMEOUT)?;
        Ok(answer
            .rows
            .iter()
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect())
    }

    fn fields(&self, bucket: &str, scope: &str, collection: &str) -> Result<Vec<CatalogNode>> {
        let keyspace = [bucket, scope, collection].map(|n| self.quote_ident(n)).join(".");
        let infer = format!("INFER {keyspace} WITH {{\"sample_size\": {SAMPLE}, \"num_sample_values\": 0}}");
        let answer = self.run(infer, Vec::new(), usize::MAX - 1, CATALOG_TIMEOUT)?;
        // INFER answers one list of "flavors", each a JSON schema.
        let mut types: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for flavor in answer.rows.iter().filter_map(Json::as_array).flatten() {
            for (name, property) in flavor["properties"].as_object().into_iter().flatten() {
                if name == "~meta" {
                    continue;
                }
                let seen = types.entry(name.clone()).or_default();
                let kinds = match &property["type"] {
                    Json::Array(kinds) => kinds.iter().filter_map(Json::as_str).map(str::to_string).collect(),
                    Json::String(kind) => vec![kind.clone()],
                    _ => Vec::new(),
                };
                for kind in kinds {
                    if !seen.contains(&kind) {
                        seen.push(kind);
                    }
                }
            }
        }
        Ok(types
            .into_iter()
            .map(|(name, kinds)| CatalogNode {
                name,
                kind: NodeKind::Column,
                detail: if kinds.is_empty() {
                    "any".into()
                } else {
                    kinds.join(" | ")
                },
                has_children: false,
            })
            .collect())
    }
}

/// `SELECT * FROM ks` wraps each document in an object named after the
/// keyspace (`{"people": {...}}`); unwrap it so the fields become columns.
/// Also whether it did.
fn unwrap_star(statement: &str, signature: Option<&Json>, rows: Vec<Json>) -> (Vec<Json>, bool) {
    let words: Vec<String> = statement
        .split_whitespace()
        .take(3)
        .map(str::to_ascii_uppercase)
        .collect();
    // The signature comes before the results, so it is missing only when
    // the reply left it out.
    if signature.is_some_and(|s| *s != json!({"*": "*"})) || words != ["SELECT", "*", "FROM"] {
        return (rows, false);
    }
    let Some(key) = rows
        .first()
        .and_then(Json::as_object)
        .filter(|row| row.len() == 1)
        .and_then(|row| row.keys().next().cloned())
    else {
        return (rows, false);
    };
    let wrapped = |row: &Json| {
        row.as_object()
            .is_some_and(|o| o.len() == 1 && o.get(&key).is_some_and(Json::is_object))
    };
    if !rows.iter().all(wrapped) {
        return (rows, false);
    }
    (rows.into_iter().map(|mut row| row[&key].take()).collect(), true)
}

/// Whether a result of `statement` may name columns after stored values, so
/// privacy mode must name them by position. (D-024)
///
/// Names are safe only when the query writes them, or when they are a
/// keyspace's own top-level fields (`SELECT *` or `SELECT p.*` of a keyspace
/// named directly), which the catalog shows anyway. RAW, ELEMENT and VALUE
/// can return a nested object whose keys are data, and so can `x.*` of
/// anything else; so can an object built in the query (`{expr: value}`,
/// `OBJECT ... FOR`), the `OBJECT_*` functions and JSON decoded from text.
fn names_from_values(statement: &str) -> bool {
    builds_names(statement) || !names_written_or_documents(statement)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Sqlpp {
    /// An unquoted word, as written.
    Word(String),
    /// A backtick-quoted name, unquoted.
    Name(String),
    Dot,
    Star,
    Open,
    Close,
    /// Strings, numbers, parameters, operators.
    Other,
}

fn sqlpp_tokens(statement: &str) -> Vec<Sqlpp> {
    let mut out = Vec::new();
    let mut chars = statement.chars().peekable();
    while let Some(c) = chars.next() {
        let token = match c {
            c if c.is_whitespace() => continue,
            'a'..='z' | 'A'..='Z' | '_' => {
                let mut word = c.to_string();
                while let Some(&n) = chars.peek() {
                    if !(n.is_ascii_alphanumeric() || n == '_') {
                        break;
                    }
                    word.push(n);
                    chars.next();
                }
                Sqlpp::Word(word)
            }
            '`' | '\'' | '"' => {
                let mut text = String::new();
                while let Some(n) = chars.next() {
                    if n == '\\' {
                        chars.next();
                    } else if n == c {
                        break;
                    } else {
                        text.push(n);
                    }
                }
                if c == '`' { Sqlpp::Name(text) } else { Sqlpp::Other }
            }
            '.' => Sqlpp::Dot,
            '*' => Sqlpp::Star,
            '(' | '[' | '{' => Sqlpp::Open,
            ')' | ']' | '}' => Sqlpp::Close,
            _ => Sqlpp::Other,
        };
        out.push(token);
    }
    out
}

/// Words that may follow the keyspace (and its alias) after FROM.
const FROM_CLAUSES: &[&str] = &[
    "WHERE",
    "USE",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "OUTER",
    "NEST",
    "UNNEST",
    "LET",
    "GROUP",
    "ORDER",
    "LIMIT",
    "OFFSET",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "HAVING",
    "LETTING",
    "WINDOW",
];

fn names_written_or_documents(statement: &str) -> bool {
    let t = sqlpp_tokens(statement);
    let word = |i: usize, w: &str| matches!(t.get(i), Some(Sqlpp::Word(x)) if x.eq_ignore_ascii_case(w));
    if word(0, "EXPLAIN") {
        return true;
    }
    if !word(0, "SELECT") {
        return false;
    }
    let mut i = 1;
    if word(i, "DISTINCT") || word(i, "ALL") {
        i += 1;
    }
    if word(i, "RAW") || word(i, "ELEMENT") || word(i, "VALUE") {
        return false;
    }
    // `*` (every field) and `x.*` (x's fields) in the projection.
    let mut stars: Vec<Option<&Sqlpp>> = Vec::new();
    let mut depth = 0usize;
    let mut from = None;
    while let Some(token) = t.get(i) {
        match token {
            Sqlpp::Open => depth += 1,
            Sqlpp::Close => depth = depth.saturating_sub(1),
            Sqlpp::Star if depth == 0 => {
                if i >= 2 && t[i - 1] == Sqlpp::Dot {
                    // Only a single name before the dot: `p.*`, not `p.a.*`.
                    if i >= 3 && t[i - 3] == Sqlpp::Dot {
                        return false;
                    }
                    stars.push(Some(&t[i - 2]));
                } else {
                    stars.push(None);
                }
            }
            Sqlpp::Word(w) if depth == 0 && w.eq_ignore_ascii_case("FROM") => {
                from = Some(i);
                break;
            }
            _ => {}
        }
        i += 1;
    }
    if stars.is_empty() {
        return true;
    }
    let Some(from) = from else { return false };
    // FROM must name a keyspace directly: names joined by dots, then an
    // optional alias.
    let name = |i: usize| matches!(t.get(i), Some(Sqlpp::Word(_) | Sqlpp::Name(_)));
    let mut j = from + 1;
    if !name(j) {
        return false;
    }
    while t.get(j + 1) == Some(&Sqlpp::Dot) && name(j + 2) {
        j += 2;
    }
    let mut alias = &t[j];
    j += 1;
    if word(j, "AS") {
        j += 1;
    }
    let clause = |i: usize| FROM_CLAUSES.iter().any(|c| word(i, c));
    if name(j) && !clause(j) {
        alias = &t[j];
    }
    stars.iter().all(|star| match star {
        None => true,
        Some(qualifier) => *qualifier == alias,
    })
}

/// An object built in the query, the `OBJECT_*` functions, or JSON decoded
/// from text.
fn builds_names(statement: &str) -> bool {
    let mut chars = statement.chars().peekable();
    let mut word = String::new();
    while let Some(c) = chars.next() {
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c.to_ascii_uppercase());
            continue;
        }
        let naming = word == "OBJECT" || word.starts_with("OBJECT_") || word == "JSON_DECODE" || word == "DECODE_JSON";
        if naming {
            return true;
        }
        word.clear();
        match c {
            '{' => return true,
            // Strings and quoted names cannot build objects.
            '\'' | '"' | '`' => {
                while let Some(n) = chars.next() {
                    if n == '\\' {
                        chars.next();
                    } else if n == c {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    word == "OBJECT" || word.starts_with("OBJECT_")
}

impl Backend for Couchbase {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let node = |name: String, kind| CatalogNode {
            name,
            kind,
            detail: String::new(),
            has_children: true,
        };
        Ok(match path {
            [] => self
                .names("SELECT RAW b.name FROM system:buckets AS b ORDER BY b.name", &[])?
                .into_iter()
                .filter(|b| self.pins.is_empty() || self.pins.contains(b))
                .map(|b| node(b, NodeKind::Catalog))
                .collect(),
            // `system:scopes` leaves out `_default`, so scopes come from the
            // keyspaces in them; `_system` holds Couchbase's own collections.
            [bucket] => {
                let mut scopes = self.names(
                    "SELECT DISTINCT RAW k.`scope` FROM system:all_keyspaces AS k \
                     WHERE k.`namespace` = \"default\" AND k.`bucket` = $bucket AND k.`scope` != \"_system\"",
                    &[("bucket", bucket)],
                )?;
                scopes.sort();
                scopes.into_iter().map(|s| node(s, NodeKind::Schema)).collect()
            }
            [bucket, scope] => self
                .names(
                    "SELECT RAW k.name FROM system:all_keyspaces AS k WHERE k.`namespace` = \"default\" \
                     AND k.`bucket` = $bucket AND k.`scope` = $scope ORDER BY k.name",
                    &[("bucket", bucket), ("scope", scope)],
                )?
                .into_iter()
                .map(|c| node(c, NodeKind::Table))
                .collect(),
            [bucket, scope, collection] => self.fields(bucket, scope, collection)?,
            _ => Vec::new(),
        })
    }

    fn quote_ident(&self, name: &str) -> String {
        format!("`{}`", name.replace('`', "``"))
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [bucket, scope, collection] = path else { return None };
        Some([bucket, scope, collection].map(|n| self.quote_ident(n)).join("."))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        Some(format!(
            "SELECT * FROM {} LIMIT {PREVIEW_LIMIT}",
            self.relation_sql(path)?
        ))
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify(text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let answer = self.run(text.to_string(), Vec::new(), limits.row_cap, limits.timeout)?;
        let (rows, unwrapped) = unwrap_star(text, answer.signature.as_ref(), answer.rows);
        // An unwrapped document's fields have no projection order.
        let order = if unwrapped { Vec::new() } else { answer.columns };
        Ok(documents::table(&rows, &order, limits.row_cap))
    }

    fn column_names_from_values(&self, text: &str, columns: &[String]) -> bool {
        // One column named `value` is gridpnt's own name for plain values.
        !(columns.len() == 1 && columns[0] == "value") && names_from_values(text)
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
    fn written_names_and_keyspace_fields_are_safe_and_nothing_else_is() {
        for safe in [
            "SELECT * FROM people",
            "SELECT p.* FROM people p",
            "SELECT p.* FROM `travel-sample`.inventory.airline AS p WHERE p.id = 1",
            "SELECT airline.* FROM `travel-sample`.inventory.airline",
            "SELECT * FROM people p UNNEST p.tags t",
            "SELECT name, address FROM people",
            "EXPLAIN SELECT * FROM people",
        ] {
            assert!(!names_from_values(safe), "{safe}");
        }
        for unsafe_ in [
            "SELECT RAW p.address FROM people p",
            "SELECT DISTINCT RAW p FROM people p",
            "SELECT p.address.* FROM people p",
            "SELECT t.* FROM people p UNNEST p.tags t",
            "SELECT * FROM (SELECT RAW p.address FROM people p) AS x",
            "SELECT x.* FROM people p",
            "SELECT {p.name: 1} FROM people p",
        ] {
            assert!(names_from_values(unsafe_), "{unsafe_}");
        }
    }

    #[test]
    fn select_star_unwraps_the_keyspace_object_and_nothing_else_does() {
        let star = json!({"*": "*"});
        let wrapped = vec![json!({"people": {"name": "Ada"}}), json!({"people": {"name": "Grace"}})];
        let (rows, unwrapped) = unwrap_star("select *\n from people", Some(&star), wrapped.clone());
        assert_eq!(rows, [json!({"name": "Ada"}), json!({"name": "Grace"})]);
        assert!(unwrapped);
        let kept = |statement: &str, signature: &Json, rows: &[Json]| {
            assert_eq!(
                unwrap_star(statement, Some(signature), rows.to_vec()),
                (rows.to_vec(), false),
                "{statement}"
            );
        };
        kept("SELECT p.* FROM people p", &star, &wrapped);
        kept("SELECT * FROM people", &json!({"x": "object"}), &wrapped);
        kept("SELECT * FROM a, b", &star, &[json!({"a": {}, "b": {}})]);
    }

    #[test]
    fn objects_built_in_a_query_name_columns_from_values() {
        for statement in [
            "SELECT {p.name: p.age} FROM people p",
            "SELECT OBJECT v.name : v.age FOR v IN people END",
            "SELECT object_add({}, p.name, 1) FROM people p",
            "SELECT OBJECT_RENAME(p, 'a', p.name) FROM people p",
            "SELECT JSON_DECODE(p.raw) FROM people p",
        ] {
            assert!(names_from_values(statement), "{statement}");
        }
        for statement in [
            "SELECT p.name, p.age FROM people p",
            "SELECT * FROM people WHERE note = '{x}' AND `object` = \"OBJECT_ADD\"",
            "SELECT objects FROM people",
        ] {
            assert!(!names_from_values(statement), "{statement}");
        }
    }
}
