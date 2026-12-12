//! Amazon DynamoDB over its JSON API, queried with PartiQL. (DB-022, D-035)
//!
//! - Read-only: the PartiQL guard allows only `SELECT`, here as well as in
//!   `exec`. DynamoDB has no read-only session; an IAM policy that allows
//!   only `dynamodb:PartiQLSelect`, `ListTables` and `DescribeTable` is the
//!   server-side layer. (SAFE-002, SAFE-004)
//! - Caps: every page asks DynamoDB to evaluate at most the rows still
//!   needed plus one (`Limit`), and paging stops one row past the cap, so a
//!   plain `SELECT * FROM t` reads only what it shows. (SAFE-005)
//! - A `SELECT` that filters without the partition key makes DynamoDB read
//!   the table page by page until enough rows match. It is refused once with
//!   a warning and runs when repeated, like Cassandra's ALLOW FILTERING.
//! - Cancel and timeout stop the paging between requests; each request is
//!   short and has its own deadline.
//! - Credentials come from the AWS environment, `~/.aws` or the AWS CLI,
//!   never the config. (SAFE-009)

mod client;
mod items;
mod statement;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value as Json, json};

pub use client::Credentials;
use client::{ADMIN_TIMEOUT, Client};
use items::Grid;

use super::enterprise::Operation;
use super::enterprise::http;
use super::refuse_once::RefuseOnce;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Warning, billing};
use crate::config;
use crate::guard;

/// The most table names listed.
const TABLE_CAP: usize = 10_000;
/// Items read to learn a table's other attribute names and types.
const SAMPLE: usize = 20;

/// The warning for a scan. Privacy mode recognises its fixed wording.
pub const SCAN_WARNING: &str = "This SELECT filters without the table's partition key, so DynamoDB may read the \
whole table, page by page and using read capacity, to find matching items. Run the query again to go ahead.";

/// The key attributes of a table and of its indexes.
#[derive(Debug, Clone, Default)]
struct Keys {
    partition: String,
    sort: Option<String>,
    /// Index name -> (partition key, sort key).
    indexes: HashMap<String, (String, Option<String>)>,
    /// Attribute name -> its declared type (`S`, `N` or `B`).
    types: HashMap<String, String>,
}

pub struct DynamoDb {
    client: Client,
    label: String,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
    keys: HashMap<String, Keys>,
    /// The statement last refused with the scan warning.
    warned: RefuseOnce,
    /// Whether listing a table's fields may read a sample of its documents,
    /// which the service bills (SAFE-008).
    sampling: bool,
}

impl DynamoDb {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        DynamoDb {
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
            keys: HashMap::new(),
            warned: RefuseOnce::default(),
            sampling: true,
        }
    }

    pub fn from_config(label: String, cfg: &config::DynamoDb) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    /// One catalog request, cancellable like a query.
    fn admin(&self, action: &'static str, body: Json) -> Result<Json> {
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let client = self.client.clone();
        http::run(&op, move |op, _| client.call(action, &body, op.remaining()?))
    }

    fn tables(&self) -> Result<Vec<CatalogNode>> {
        let mut names: Vec<String> = Vec::new();
        let mut start: Option<String> = None;
        while names.len() < TABLE_CAP {
            let mut body = json!({ "Limit": 100 });
            if let Some(name) = &start {
                body["ExclusiveStartTableName"] = json!(name);
            }
            let reply = self.admin("ListTables", body)?;
            names.extend(
                reply["TableNames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Json::as_str)
                    .map(str::to_string),
            );
            match reply["LastEvaluatedTableName"].as_str() {
                Some(last) => start = Some(last.to_string()),
                None => break,
            }
        }
        Ok(names
            .into_iter()
            .filter(|name| self.pins.is_empty() || self.pins.contains(name))
            .map(|name| CatalogNode {
                name,
                kind: NodeKind::Table,
                detail: String::new(),
                has_children: true,
            })
            .collect())
    }

    /// The table's key schema, from `DescribeTable`, remembered.
    fn keys(&mut self, table: &str) -> Result<Keys> {
        if let Some(keys) = self.keys.get(table) {
            return Ok(keys.clone());
        }
        let reply = self.admin("DescribeTable", json!({ "TableName": table }))?;
        let keys = parse_keys(&reply["Table"]);
        self.keys.insert(table.to_string(), keys.clone());
        Ok(keys)
    }

    /// Key attributes first (with their role), then every other attribute
    /// seen in a small sample of items, with the types seen.
    fn attributes(&mut self, table: &str) -> Result<Vec<CatalogNode>> {
        let keys = self.keys(table)?;
        let mut nodes = Vec::new();
        let mut seen = Vec::new();
        let mut add = |name: &str, detail: String, nodes: &mut Vec<CatalogNode>| {
            if !seen.contains(&name.to_string()) {
                seen.push(name.to_string());
                nodes.push(CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Column,
                    detail,
                    has_children: false,
                });
            }
        };
        let declared = |name: &str| keys.types.get(name).cloned().unwrap_or_default();
        add(
            &keys.partition,
            format!("{} · partition key", declared(&keys.partition)),
            &mut nodes,
        );
        if let Some(sort) = &keys.sort {
            add(sort, format!("{} · sort key", declared(sort)), &mut nodes);
        }
        let mut indexes: Vec<_> = keys.indexes.iter().collect();
        indexes.sort();
        for (index, (partition, sort)) in indexes {
            add(
                partition,
                format!("{} · key of index {index}", declared(partition)),
                &mut nodes,
            );
            if let Some(sort) = sort {
                add(sort, format!("{} · key of index {index}", declared(sort)), &mut nodes);
            }
        }
        // The keys come from DescribeTable, which is free; the rest only
        // from items, which are billed.
        if !self.sampling {
            return Ok(nodes);
        }
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let sample = self.execute(format!("SELECT * FROM {}", quote(table)), Vec::new(), SAMPLE, &op, true)?;
        for (name, types) in sample.columns.iter().zip(&sample.column_types) {
            add(name, types.clone(), &mut nodes);
        }
        Ok(nodes)
    }

    /// Run a statement, page by page, until one row past `cap`. With
    /// `one_page`, read only the first page (a catalog sample).
    fn execute(
        &self,
        statement: String,
        keys: Vec<String>,
        cap: usize,
        op: &Operation,
        one_page: bool,
    ) -> Result<ResultSet> {
        let client = self.client.clone();
        http::run(op, move |op, _| {
            let mut grid = Grid::new(&keys);
            let mut token: Option<String> = None;
            let mut truncated = false;
            loop {
                // DynamoDB evaluates at most `Limit` items per page, so a scan
                // never reads more than the rows still wanted plus one.
                let wanted = cap.saturating_sub(grid.len()).saturating_add(1);
                let mut body = json!({ "Statement": statement, "Limit": wanted.min(i32::MAX as usize) });
                if let Some(token) = &token {
                    body["NextToken"] = json!(token);
                }
                let reply = client.call("ExecuteStatement", &body, op.remaining()?)?;
                let items = match &reply["Items"] {
                    Json::Array(items) => items.as_slice(),
                    Json::Null => &[],
                    _ => return Err("[DynamoDB bad_reply] Items is not a list".into()),
                };
                for item in items {
                    let Some(item) = item.as_object() else {
                        return Err("[DynamoDB bad_reply] an item is not an object".into());
                    };
                    if grid.len() >= cap || !grid.add(item) {
                        truncated = true;
                        break;
                    }
                }
                if truncated || one_page {
                    break;
                }
                match reply["NextToken"].as_str() {
                    Some(next) if !next.is_empty() => token = Some(next.to_string()),
                    _ => break,
                }
            }
            Ok(grid.finish(truncated))
        })
    }

    /// The key attributes a statement's result should show first, and
    /// whether it may scan the whole table.
    fn plan(&mut self, text: &str) -> (Vec<String>, bool) {
        let shape = statement::shape(text);
        // No table to name: DynamoDB will refuse the statement itself.
        let Some(table) = shape.as_ref().map(|s| s.table.clone()) else {
            return (Vec::new(), false);
        };
        let Ok(keys) = self.keys(&table) else {
            // Without the key schema, assume the worst about a filter.
            return (Vec::new(), shape.is_some_and(|s| s.filters));
        };
        let shape = shape.expect("checked above");
        let (partition, sort) = match &shape.index {
            Some(index) => match keys.indexes.get(index) {
                Some((p, s)) => (p.clone(), s.clone()),
                None => (keys.partition.clone(), keys.sort.clone()),
            },
            None => (keys.partition.clone(), keys.sort.clone()),
        };
        let scans = shape.filters && !shape.key_equality(&partition);
        let mut order = vec![partition];
        order.extend(sort);
        if shape.index.is_some() {
            for key in [Some(keys.partition.clone()), keys.sort.clone()].into_iter().flatten() {
                if !order.contains(&key) {
                    order.push(key);
                }
            }
        }
        (order, scans)
    }
}

/// `KeySchema`, `AttributeDefinitions` and the indexes of a `DescribeTable` reply.
fn parse_keys(table: &Json) -> Keys {
    let key_pair = |schema: &Json| {
        let mut partition = String::new();
        let mut sort = None;
        for key in schema.as_array().into_iter().flatten() {
            let name = key["AttributeName"].as_str().unwrap_or_default().to_string();
            match key["KeyType"].as_str() {
                Some("HASH") => partition = name,
                Some("RANGE") => sort = Some(name),
                _ => {}
            }
        }
        (partition, sort)
    };
    let (partition, sort) = key_pair(&table["KeySchema"]);
    let mut indexes = HashMap::new();
    for kind in ["GlobalSecondaryIndexes", "LocalSecondaryIndexes"] {
        for index in table[kind].as_array().into_iter().flatten() {
            if let Some(name) = index["IndexName"].as_str() {
                indexes.insert(name.to_string(), key_pair(&index["KeySchema"]));
            }
        }
    }
    let types = table["AttributeDefinitions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            Some((
                d["AttributeName"].as_str()?.to_string(),
                d["AttributeType"].as_str()?.to_string(),
            ))
        })
        .collect();
    Keys {
        partition,
        sort,
        indexes,
        types,
    }
}

/// A double-quoted PartiQL name.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl Backend for DynamoDb {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        Some(billing::Cost::Billed(billing::DYNAMODB))
    }

    fn take_warning(&mut self) -> Option<Warning> {
        self.warned.take_warning()
    }

    fn sampling_cost(&self, path: &[String]) -> Option<&'static str> {
        matches!(path, [_]).then_some(billing::DYNAMODB)
    }

    fn set_sampling(&mut self, allowed: bool) {
        self.sampling = allowed;
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.tables(),
            [table] => self.attributes(&table.clone()),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        quote(name)
    }

    /// DynamoDB reserves hundreds of words; quoting every name is simplest.
    fn ident_needs_quoting(&self, _name: &str) -> bool {
        true
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [table] = path else { return None };
        Some(quote(table))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("SELECT *\nFROM {relation}")
        } else {
            format!("SELECT\n    {}\nFROM {relation}", columns.join(",\n    "))
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::PartiQl, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        // Start the clock (and the cancel watch) before planning: planning
        // may ask DynamoDB for the key schema, and a cancel that lands
        // during that request must still stop the statement. (SAFE-005)
        let op = Operation::new(&self.epoch, limits.timeout);
        let (keys, scans) = self.plan(text);
        if scans {
            self.warned.check(text, SCAN_WARNING, Warning::Money)?;
        } else {
            self.warned.forget();
        }
        self.execute(text.to_string(), keys, limits.row_cap, &op, false)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::PartiQl
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}
