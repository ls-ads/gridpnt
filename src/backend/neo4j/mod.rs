//! Neo4j over its HTTP APIs, queried with Cypher. (DB-009, D-032)
//!
//! - Read-only twice over: the Cypher guard checks every statement (here as
//!   well as in `exec`), and the server runs it in a read transaction, which
//!   refuses any write. (SAFE-002, SAFE-004)
//! - The Query API (Neo4j 5.19 and later, and Aura) is tried first. A server
//!   without it gets the older transaction API, found once per connection.
//! - Caps: reading stops one row past the row cap and the rest of the reply
//!   is dropped, which also ends the server's work on it. (SAFE-005)
//! - Cancel and timeout: every statement starts with a comment holding a
//!   unique tag. Cancel finds the transaction running it and terminates it
//!   on the server (users may always stop their own transactions, and this
//!   too runs in a read transaction); the request itself also ends at the
//!   deadline.
//! - Credentials come from the environment, never the config. (SAFE-009)

mod client;
mod rows;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value as Json, json};

pub use client::Credentials;
use client::{ADMIN_TIMEOUT, Client};
use rows::Api;

use super::enterprise::Operation;
use super::enterprise::http;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value};
use crate::config;
use crate::guard;

/// The catalog's two groups.
const LABELS: &str = "Node labels";
const TYPES: &str = "Relationship types";
/// Nodes or relationships read to learn a label's property names and types.
const SAMPLE: usize = 100;
/// The most labels or relationship types listed.
const CATALOG_CAP: usize = 10_000;

static NEXT_QUERY: AtomicU64 = AtomicU64::new(1);

pub struct Neo4j {
    client: Client,
    label: String,
    /// Labels and relationship types to list instead of all of them.
    pins: Vec<String>,
    /// Raised by cancel; a running operation notices within one poll.
    epoch: Arc<AtomicU64>,
    /// Which API this server answers, once known.
    api: Arc<Mutex<Option<Api>>>,
}

impl Neo4j {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Neo4j {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
            api: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Neo4j) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    /// Run one statement in a read transaction: a guarded query, or one of
    /// gridpnt's own catalog reads.
    fn run(&self, statement: String, parameters: Json, cap: usize, op: &Operation) -> Result<ResultSet> {
        let client = self.client.clone();
        let known = Arc::clone(&self.api);
        http::run(op, move |op, job| {
            let tag = format!(
                "/* gridpnt-{}-{} */",
                std::process::id(),
                NEXT_QUERY.fetch_add(1, Ordering::SeqCst)
            );
            // On its own line, so that it can never join the statement's text.
            let tagged = format!("{tag}\n{statement}");
            let mut api = known.lock().unwrap().unwrap_or(Api::Query);
            let (stopper, stop_tag, stop_api) = (client.clone(), tag.clone(), Arc::clone(&known));
            // Cancel asks the server in whichever API is known by then.
            job.track(move || {
                let api = stop_api.lock().unwrap().unwrap_or(Api::Query);
                terminate(&stopper, api, &stop_tag)
            })?;
            let mut reply = client.run(api, &tagged, &parameters, cap, op.remaining()?);
            let unknown = known.lock().unwrap().is_none();
            if unknown && matches!(&reply, Err(e) if client::is_missing_api(e)) {
                api = Api::Transaction;
                *known.lock().unwrap() = Some(api);
                reply = client.run(api, &tagged, &parameters, cap, op.remaining()?);
            }
            // A query gridpnt gave up on is terminated on the server too.
            job.finished(&op, &reply);
            // A reply, or an error with a Neo4j status code, shows the API works.
            if reply.is_ok() || matches!(&reply, Err(e) if e.starts_with("[Neo4j Neo.")) {
                *known.lock().unwrap() = Some(api);
            }
            Ok(reply?.result)
        })
    }

    /// The first column of a catalog statement, as text.
    fn names(&self, statement: &str) -> Result<Vec<String>> {
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let result = self.run(statement.into(), json!({}), CATALOG_CAP, &op)?;
        Ok(result
            .rows
            .into_iter()
            .filter_map(|row| match row.into_iter().next() {
                Some(Value::Text(name)) => Some(name),
                _ => None,
            })
            .filter(|name| self.pins.is_empty() || self.pins.contains(name))
            .collect())
    }

    fn entries(&self, statement: &str, kind: NodeKind, detail: &str) -> Result<Vec<CatalogNode>> {
        Ok(self
            .names(statement)?
            .into_iter()
            .map(|name| CatalogNode {
                name,
                kind,
                detail: detail.into(),
                has_children: true,
            })
            .collect())
    }

    /// Property names and the value types seen in a sample, for the nodes or
    /// relationships that `pattern` (binding `n`) matches.
    fn properties(&self, pattern: &str) -> Result<Vec<CatalogNode>> {
        let sample = format!("MATCH {pattern} WITH n LIMIT {SAMPLE} UNWIND keys(n) AS key");
        let typed = format!("{sample} RETURN key, collect(DISTINCT valueType(n[key])) AS types ORDER BY key");
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let rows = match self.run(typed, json!({}), CATALOG_CAP, &op) {
            Ok(result) => result.rows,
            // valueType() needs Neo4j 5.13 or later; older servers get names only.
            Err(e) if e.starts_with("[Neo4j Neo.ClientError.Statement.") => {
                let untyped = format!("{sample} RETURN DISTINCT key ORDER BY key");
                let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
                self.run(untyped, json!({}), CATALOG_CAP, &op)?.rows
            }
            Err(e) => return Err(e),
        };
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let mut cells = row.into_iter();
                let Some(Value::Text(name)) = cells.next() else {
                    return None;
                };
                let detail = match cells.next() {
                    Some(Value::Text(types)) => type_names(&types),
                    _ => String::new(),
                };
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail,
                    has_children: false,
                })
            })
            .collect())
    }
}

/// `["STRING NOT NULL", "NULL"]` as `STRING | NULL`.
fn type_names(json_list: &str) -> String {
    let types: Vec<String> = serde_json::from_str(json_list).unwrap_or_default();
    types
        .iter()
        .map(|t| t.replace(" NOT NULL", ""))
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Stop the transaction running the statement tagged `tag`. It may not be
/// listed yet when cancel comes early, so look a few times. Without the
/// rights to see it (rare: users may always see their own), the client still
/// stops waiting.
fn terminate(client: &Client, api: Api, tag: &str) {
    let find = "SHOW TRANSACTIONS YIELD transactionId, currentQuery \
                WHERE currentQuery CONTAINS $tag RETURN transactionId";
    for _ in 0..10 {
        let Ok(reply) = client.run(api, find, &json!({ "tag": tag }), 100, ADMIN_TIMEOUT) else {
            return;
        };
        let ids: Vec<String> = reply
            .result
            .rows
            .iter()
            .filter_map(|row| match row.first() {
                Some(Value::Text(id)) => Some(id.clone()),
                _ => None,
            })
            .collect();
        if !ids.is_empty() {
            let stop = "TERMINATE TRANSACTIONS $ids";
            let _ = client.run(api, stop, &json!({ "ids": ids }), 100, ADMIN_TIMEOUT);
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn backticks(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

impl Backend for Neo4j {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let group = |name: &str| CatalogNode {
            name: name.into(),
            kind: NodeKind::Schema,
            detail: String::new(),
            has_children: true,
        };
        match path {
            [] => Ok(vec![group(LABELS), group(TYPES)]),
            [g] if g == LABELS => self.entries(
                "CALL db.labels() YIELD label RETURN label ORDER BY label",
                NodeKind::Table,
                "label",
            ),
            [g] if g == TYPES => self.entries(
                "CALL db.relationshipTypes() YIELD relationshipType \
                 RETURN relationshipType ORDER BY relationshipType",
                NodeKind::View,
                "relationship type",
            ),
            [_, _] => match self.relation_sql(path) {
                Some(pattern) => self.properties(&pattern),
                None => Ok(Vec::new()),
            },
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        backticks(name)
    }

    /// The pattern that matches a label's nodes or a type's relationships,
    /// always bound to `n`, such as ``(n:`Person`)``.
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [g, name] if g == LABELS => Some(format!("(n:{})", backticks(name))),
            [g, name] if g == TYPES => Some(format!("()-[n:{}]->()", backticks(name))),
            _ => None,
        }
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        Some(format!("MATCH {} RETURN n", self.relation_sql(path)?))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("MATCH {relation}\nRETURN n\nLIMIT 100")
        } else {
            let fields: Vec<String> = columns.iter().map(|c| format!("n.{c}")).collect();
            format!("MATCH {relation}\nRETURN\n    {}\nLIMIT 100", fields.join(",\n    "))
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Cypher, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let op = Operation::new(&self.epoch, limits.timeout);
        self.run(text.to_string(), json!({}), limits.row_cap, &op)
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

    fn backend() -> Neo4j {
        let creds = Credentials {
            tls: Default::default(),
            base_url: "http://127.0.0.1:1".into(),
            database: "neo4j".into(),
            authorization: None,
            trust_server_certificate: false,
        };
        Neo4j::new("graph".into(), creds, &[])
    }

    #[test]
    fn labels_and_types_become_patterns() {
        let neo = backend();
        let path = |g: &str, n: &str| vec![g.to_string(), n.to_string()];
        assert_eq!(neo.relation_sql(&path(LABELS, "Per`son")).unwrap(), "(n:`Per``son`)");
        assert_eq!(neo.relation_sql(&path(TYPES, "KNOWS")).unwrap(), "()-[n:`KNOWS`]->()");
        assert_eq!(
            neo.preview_sql(&path(LABELS, "Set")).unwrap(),
            "MATCH (n:`Set`) RETURN n"
        );
        assert!(neo.relation_sql(&[LABELS.to_string()]).is_none());
        // The preview and the skeleton must pass the guard, even for a label
        // spelled like a keyword.
        for text in [
            neo.preview_sql(&path(LABELS, "Set")).unwrap(),
            neo.select_skeleton("(n:`Create`)", &["name".into(), "`we ird`".into()]),
            neo.select_skeleton("()-[n:`KNOWS`]->()", &[]),
        ] {
            assert!(
                guard::classify_in(QueryLanguage::Cypher, &text).allowed_read_only(),
                "{text}"
            );
        }
    }

    #[test]
    fn property_types_drop_not_null() {
        assert_eq!(type_names(r#"["STRING NOT NULL","NULL"]"#), "STRING | NULL");
        assert_eq!(type_names(r#"["LIST<INTEGER NOT NULL> NOT NULL"]"#), "LIST<INTEGER>");
        assert_eq!(type_names("not json"), "");
    }

    #[test]
    fn a_direct_query_is_guarded_too() {
        let mut neo = backend();
        let limits = Limits {
            row_cap: 10,
            timeout: Duration::from_secs(1),
        };
        let error = neo.query("MATCH (n) DETACH DELETE n", &limits).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{error}");
    }
}
