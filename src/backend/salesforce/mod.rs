//! Salesforce through its REST API, queried with SOQL. (DB-049, D-042)
//!
//! - Read-only: gridpnt sends only the `GET`s in `client`, and the SOQL
//!   guard checks every query, here as well as in `exec`: one SELECT, and
//!   none of the clauses that set viewed dates, update article statistics
//!   or lock records. On the server, a user whose profile and permission
//!   sets grant only Read on the objects (no Create, Edit, Delete or
//!   "Modify All Data") keeps it so whatever is sent. (SAFE-002, SAFE-004)
//! - Caps: a query's pages are read only until one record past the cap;
//!   a page is left unread once it has given the records wanted, and
//!   `nextRecordsUrl` is followed only while more are wanted and only when
//!   it is a later page of the same query on the same org. (SAFE-005)
//! - Cancel stops gridpnt waiting and asks for no further page, but a page
//!   already asked for runs on until Salesforce answers or the timeout
//!   passes. A timeout ends the request and closes its connection.
//!   Salesforce frees the query's cursor itself.
//! - Credentials: the Salesforce CLI's token for `org`, or `SF_ACCESS_TOKEN`
//!   with `instance_url`; a token from the CLI is fetched again after a
//!   401. (SAFE-009)
//!
//! Records become rows in the SELECT's order: `attributes` go, a parent's
//! fields are dotted columns (`Owner.Name`), and a child subquery's records
//! show as JSON. A `SELECT COUNT()` query, which Salesforce answers with a
//! total and no records, is one `count` row. Column names are field API
//! names, written in the query, never stored values.
//!
//! The catalog lists the queryable objects (with their labels) and, under
//! each, its fields with their types, from the describe call.

pub mod auth;
mod client;
mod rows;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use client::{Client, Endpoint, next_locator};
pub use client::{Credentials, DEFAULT_API_VERSION, TokenSource, check_instance, is_object_name};
use serde_json::Value as Json;

use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value};
use crate::config;
use crate::guard::{self, soql};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Salesforce {
    label: String,
    client: Arc<Client>,
    /// Object names to list instead of every queryable object.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl Salesforce {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Salesforce {
            label,
            client: Arc::new(Client::new(creds)),
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Salesforce) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    fn get(&self, endpoint: Endpoint, timeout: Duration) -> Result<Json> {
        let op = Operation::new(&self.epoch, timeout);
        let client = Arc::clone(&self.client);
        http::run(&op, move |op, _| client.get(&endpoint, op.remaining()?))
    }

    /// Run a checked query: pages until one record past the cap.
    fn run(&self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, timeout);
        let mut records = Vec::new();
        let mut endpoint = Endpoint::Query(text.to_string());
        let mut cut = false;
        let total = loop {
            // The records still wanted: up to one past the cap.
            let room = cap.saturating_add(1).saturating_sub(records.len());
            let client = Arc::clone(&self.client);
            let page = http::run(&op, move |op, _| client.page(&endpoint, room, op.remaining()?))?;
            records.extend(page.records);
            if records.len() > cap || page.stopped {
                cut = true;
                break page.total_size;
            }
            match page.next {
                Some(next) if !page.done => match next_locator(&next, self.client.api_version()) {
                    Some(locator) => endpoint = Endpoint::More(locator),
                    // Not a later page of this query on this org: it is
                    // not followed, and the result shows as cut off.
                    None => {
                        cut = true;
                        break page.total_size;
                    }
                },
                _ => break page.total_size,
            }
        };
        if soql::counts_only(text) && records.is_empty() {
            return Ok(ResultSet {
                columns: vec!["count".into()],
                column_types: vec!["int".into()],
                rows: vec![vec![Value::Integer(i64::try_from(total).unwrap_or(i64::MAX))]],
                truncated: false,
            });
        }
        let mut result = rows::table(&records, cap);
        result.truncated |= cut;
        Ok(result)
    }

    fn objects(&self) -> Result<Vec<CatalogNode>> {
        let reply = self.get(Endpoint::Objects, CATALOG_TIMEOUT)?;
        let mut nodes: Vec<CatalogNode> = reply["sobjects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|object| object["queryable"] == true)
            .filter_map(|object| {
                let name = object["name"].as_str().filter(|n| is_object_name(n))?;
                Some(CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Table,
                    detail: object["label"].as_str().unwrap_or_default().to_string(),
                    has_children: true,
                })
            })
            .filter(|node| self.pins.is_empty() || self.pins.contains(&node.name))
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn fields(&self, object: &str) -> Result<Vec<CatalogNode>> {
        let reply = self.get(Endpoint::Describe(object.to_string()), CATALOG_TIMEOUT)?;
        Ok(reply["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|field| {
                Some(CatalogNode {
                    name: field["name"].as_str()?.to_string(),
                    kind: NodeKind::Column,
                    detail: field_type(field),
                    has_children: false,
                })
            })
            .collect())
    }
}

/// A field's type as the catalog shows it: `string(80)`,
/// `reference(Account)`, `double(18,2)`, `picklist` ...
fn field_type(field: &Json) -> String {
    let kind = field["type"].as_str().unwrap_or("field");
    let number = |key: &str| field[key].as_u64().unwrap_or(0);
    match kind {
        "reference" => {
            let targets: Vec<&str> = field["referenceTo"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Json::as_str)
                .collect();
            if targets.is_empty() {
                kind.to_string()
            } else {
                format!("reference({})", targets.join(", "))
            }
        }
        "double" | "currency" | "percent" if number("precision") > 0 => {
            format!("{kind}({},{})", number("precision"), number("scale"))
        }
        _ if number("length") > 0 => format!("{kind}({})", number("length")),
        _ => kind.to_string(),
    }
}

impl Backend for Salesforce {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.objects(),
            [object] => self.fields(object),
            _ => Ok(Vec::new()),
        }
    }

    /// SOQL has no quoted names; API names never need quoting.
    fn quote_ident(&self, name: &str) -> String {
        name.to_string()
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [object] = path else { return None };
        is_object_name(object).then(|| object.clone())
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let object = self.relation_sql(path)?;
        Some(format!("SELECT FIELDS(STANDARD) FROM {object} LIMIT 200"))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("SELECT FIELDS(STANDARD)\nFROM {relation}\nLIMIT 100")
        } else {
            format!("SELECT\n    {}\nFROM {relation}\nLIMIT 100", columns.join(",\n    "))
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Soql, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let text = text.strip_prefix('\u{feff}').unwrap_or(text).trim();
        self.run(text, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Soql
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
    use serde_json::json;

    #[test]
    fn field_types_say_what_a_field_holds() {
        assert_eq!(field_type(&json!({"type": "string", "length": 80})), "string(80)");
        assert_eq!(
            field_type(&json!({"type": "reference", "referenceTo": ["Account", "Lead"]})),
            "reference(Account, Lead)"
        );
        assert_eq!(
            field_type(&json!({"type": "currency", "precision": 18, "scale": 2, "length": 0})),
            "currency(18,2)"
        );
        assert_eq!(field_type(&json!({"type": "boolean", "length": 0})), "boolean");
    }

    #[test]
    fn previews_and_skeletons_pass_the_guard() {
        let creds = Credentials {
            tls: Default::default(),
            instance_url: "http://127.0.0.1:1".into(),
            api_version: DEFAULT_API_VERSION.into(),
            source: TokenSource::Fixed("t".into()),
            token: "t".into(),
            trust_server_certificate: false,
        };
        let sf = Salesforce::new("crm".into(), creds, &[]);
        let path = vec!["Account".to_string()];
        for text in [
            sf.preview_sql(&path).unwrap(),
            sf.select_skeleton("Account", &[]),
            sf.select_skeleton("Account", &["Id".into(), "Owner.Name".into()]),
        ] {
            assert!(
                guard::classify_in(QueryLanguage::Soql, &text).allowed_read_only(),
                "{text}"
            );
        }
        assert_eq!(sf.relation_sql(&["../x".into()]), None);
    }
}
