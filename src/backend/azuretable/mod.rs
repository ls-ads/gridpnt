//! Azure Table Storage, and Azure Cosmos DB for Table, over the Table
//! service's REST API. (DB-052, D-042)
//!
//! - Read-only: a query names a table, a filter, properties and a row count
//!   (see `guard::azuretable`), checked here as well as in `exec`, and
//!   gridpnt sends only the two `GET`s in `client`. On the server, the
//!   read-only principal is the "Storage Table Data Reader" role (for
//!   Cosmos DB, its built-in data reader role), or a SAS token that grants
//!   only read and list (`sp=rl`, or `sp=r` for one table). (SAFE-002,
//!   SAFE-004)
//! - Caps: entities are fetched a page at a time (at most 1,000 each, as
//!   the service allows), with `$top` set to what is still wanted, until one
//!   past the cap (or the query's own `top`) or the end of the table.
//!   (SAFE-005)
//! - Cancel stops gridpnt waiting and asks for no further page, but a page
//!   already asked for runs on until the service answers or the timeout
//!   passes. A timeout ends the request and closes its connection.
//! - Credentials: see `client`. (SAFE-009)
//!
//! Entities become rows, their properties as columns in the order the
//! service sent them (`PartitionKey`, `RowKey`, `Timestamp`, then the rest);
//! 64-bit numbers become numbers and binary values show by their size. The
//! catalog lists tables (or the pinned ones, with no request, which a SAS
//! for one table needs) and, under each, the properties a sample of 20
//! entities holds, with their types: a table has no schema of its own. A
//! query names its table (`"table"`); one that names none goes to the
//! connection's `table`.

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub use client::{Auth, Credentials};
use client::{Client, Continuation, Endpoint, Page};
use serde_json::Value as Json;

use super::cloud_auth::base64_decode;
use super::enterprise::rows::BYTE_LIMIT;
use super::enterprise::{Operation, http};
use super::{
    Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value, billing, documents,
};
use crate::config;
use crate::guard::{self, azuretable};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// Entities read to find a table's properties.
const SAMPLE: usize = 20;
/// The most entities the service returns in one page.
const PAGE: usize = 1_000;
const CATALOG_CAP: usize = 1_000;
/// The properties every entity has, whatever else it holds.
const SYSTEM_PROPERTIES: [(&str, &str); 3] = [
    ("PartitionKey", "Edm.String"),
    ("RowKey", "Edm.String"),
    ("Timestamp", "Edm.DateTime"),
];

/// A query that names no table, on a connection without one.
pub const NEEDS_TABLE: &str =
    "name a table: add \"table\": \"<name>\" to the query, or `table = <name>` to the connection";

pub struct AzureTable {
    client: Client,
    label: String,
    /// The table for queries that name none.
    table: Option<String>,
    /// Tables to list instead of every table.
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
    /// Whether listing a table's fields may read a sample of its documents,
    /// which the service bills (SAFE-008).
    sampling: bool,
}

/// Entities as the service sent them, with their keys in the order sent.
struct Entities {
    items: Vec<Json>,
    order: Vec<String>,
    /// Reading stopped early, so more entities may follow.
    cut: bool,
}

impl AzureTable {
    pub fn new(label: String, creds: Credentials, table: Option<String>, pins: &[String]) -> Self {
        AzureTable {
            client: Client::new(creds),
            label,
            table,
            pins: pins.to_vec(),
            epoch: Arc::default(),
            sampling: true,
        }
    }

    pub fn from_config(label: String, cfg: &config::AzureTable) -> Result<Self> {
        Ok(Self::new(
            label,
            Credentials::from_config(cfg)?,
            cfg.table.clone(),
            &cfg.pins,
        ))
    }

    /// Up to `wanted` entities of `table`, a page at a time.
    fn entities(
        &self,
        table: String,
        filter: Option<String>,
        select: Vec<String>,
        wanted: usize,
        timeout: Duration,
    ) -> Result<Entities> {
        let op = Operation::new(&self.epoch, timeout);
        let client = self.client.clone();
        http::run(&op, move |op, _| {
            let mut entities = Entities {
                items: Vec::new(),
                order: Vec::new(),
                cut: false,
            };
            let mut next: Option<Continuation> = None;
            loop {
                let top = (wanted - entities.items.len()).min(PAGE);
                let endpoint = Endpoint::Entities {
                    table: &table,
                    filter: filter.as_deref(),
                    select: &select,
                    top,
                };
                let Page { reply, next: after } = client.page(&endpoint, next.as_ref(), top, op.remaining()?)?;
                for key in reply.columns {
                    if !entities.order.contains(&key) {
                        entities.order.push(key);
                    }
                }
                if let Json::Array(items) = reply.field {
                    entities.items.extend(items);
                }
                if reply.stopped {
                    entities.cut = true;
                    break;
                }
                // The service may end a page early (after five seconds, or
                // at a partition's edge) with a continuation and few or no
                // entities, so the list goes on until it has enough.
                match after {
                    Some(after) if entities.items.len() < wanted => next = Some(after),
                    _ => break,
                }
            }
            Ok(entities)
        })
    }

    fn run(&self, text: &str, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let query = azuretable::parse(text)?;
        let table = query.table.or_else(|| self.table.clone()).ok_or(NEEDS_TABLE)?;
        let most = cap + 1;
        let wanted = query.top.map_or(most, |own| (own.min(most as u64)) as usize);
        let entities = self.entities(table, query.filter, query.select, wanted, timeout)?;
        let mut result = entity_table(&entities.items, &entities.order, cap);
        result.truncated |= entities.cut;
        Ok(result)
    }

    fn tables(&self) -> Result<Vec<String>> {
        let op = Operation::new(&self.epoch, CATALOG_TIMEOUT);
        let client = self.client.clone();
        let mut names: Vec<String> = http::run(&op, move |op, _| {
            let mut names = Vec::new();
            let mut next: Option<Continuation> = None;
            while names.len() < CATALOG_CAP {
                let Page { reply, next: after } =
                    client.page(&Endpoint::Tables, next.as_ref(), CATALOG_CAP, op.remaining()?)?;
                names.extend(
                    reply
                        .field
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|t| t["TableName"].as_str().map(str::to_string)),
                );
                match after {
                    Some(after) => next = Some(after),
                    None => break,
                }
            }
            Ok(names)
        })?;
        names.sort();
        Ok(names)
    }

    /// A table's properties, from a sample of its entities. Without the
    /// sample, only the three every entity has.
    fn properties(&self, table: &str) -> Result<Vec<CatalogNode>> {
        if !self.sampling {
            return Ok(SYSTEM_PROPERTIES
                .iter()
                .map(|(name, edm)| CatalogNode {
                    name: name.to_string(),
                    kind: NodeKind::Column,
                    detail: edm.to_string(),
                    has_children: false,
                })
                .collect());
        }
        let sample = self.entities(table.to_string(), None, Vec::new(), SAMPLE, CATALOG_TIMEOUT)?;
        let rs = entity_table(&sample.items, &sample.order, SAMPLE);
        Ok(rs
            .columns
            .into_iter()
            .zip(rs.column_types)
            .map(|(name, ty)| CatalogNode {
                name,
                kind: NodeKind::Column,
                detail: if ty.is_empty() { "Edm.String".into() } else { ty },
                has_children: false,
            })
            .collect())
    }
}

/// Whether a key of an entity is OData's own (`odata.etag`, or a
/// property's `@odata.type` annotation) rather than a property.
fn is_annotation(key: &str) -> bool {
    key.starts_with("odata.") || key.contains("@odata.")
}

/// Entities as rows, at most `cap`: properties in the order sent, typed by
/// their `@odata.type` annotation when they have one.
fn entity_table(items: &[Json], order: &[String], cap: usize) -> ResultSet {
    let columns: Vec<String> = order.iter().filter(|key| !is_annotation(key)).cloned().collect();
    let annotation = |entity: &Json, column: &str| entity[format!("{column}@odata.type")].as_str().map(str::to_string);
    let column_types: Vec<String> = columns
        .iter()
        .map(|column| {
            items
                .iter()
                .take(cap)
                .find_map(|entity| annotation(entity, column))
                .or_else(|| {
                    items
                        .iter()
                        .take(cap)
                        .find_map(|entity| inferred(&entity[column.as_str()]))
                        .map(str::to_string)
                })
                .unwrap_or_default()
        })
        .collect();
    let mut result = ResultSet {
        columns,
        column_types,
        ..ResultSet::default()
    };
    let mut bytes = 0;
    for entity in items {
        if result.rows.len() >= cap || bytes > BYTE_LIMIT {
            result.truncated = true;
            break;
        }
        let row: Vec<Value> = result
            .columns
            .iter()
            .map(|column| cell(&entity[column.as_str()], annotation(entity, column).as_deref()))
            .collect();
        bytes += row
            .iter()
            .map(|v| match v {
                Value::Text(s) | Value::Decimal(s) => s.len(),
                _ => 8,
            })
            .sum::<usize>();
        result.rows.push(row);
    }
    result
}

/// The Edm type a JSON value has when no annotation names one.
fn inferred(value: &Json) -> Option<&'static str> {
    match value {
        Json::String(_) => Some("Edm.String"),
        Json::Bool(_) => Some("Edm.Boolean"),
        Json::Number(n) if n.is_i64() => Some("Edm.Int32"),
        Json::Number(_) => Some("Edm.Double"),
        _ => None,
    }
}

/// One property value, read by its type annotation: an `Edm.Int64` (sent
/// as text so no digit is lost) as a number, `Edm.Binary` (base64) by its
/// size, a non-finite `Edm.Double` as one.
fn cell(value: &Json, edm: Option<&str>) -> Value {
    match (edm, value) {
        (Some("Edm.Int64"), Json::String(text)) => match text.parse::<i64>() {
            Ok(n) => Value::Integer(n),
            Err(_) => Value::Decimal(text.clone()),
        },
        (Some("Edm.Binary"), Json::String(encoded)) => match base64_decode(encoded) {
            Ok(bytes) => Value::Blob(bytes.len()),
            Err(_) => Value::Text(encoded.clone()),
        },
        (Some("Edm.Double"), Json::String(text)) => match text.as_str() {
            "NaN" => Value::Real(f64::NAN),
            "Infinity" | "INF" => Value::Real(f64::INFINITY),
            "-Infinity" | "-INF" => Value::Real(f64::NEG_INFINITY),
            other => other.parse().map_or_else(|_| Value::Text(text.clone()), Value::Real),
        },
        _ => documents::cell(value),
    }
}

/// A JSON string literal.
fn quoted(text: &str) -> String {
    Json::String(text.to_string()).to_string()
}

impl Backend for AzureTable {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        Some(billing::Cost::Billed(billing::AZURE_TABLE))
    }

    fn sampling_cost(&self, path: &[String]) -> Option<&'static str> {
        matches!(path, [_]).then_some(billing::AZURE_TABLE)
    }

    fn set_sampling(&mut self, allowed: bool) {
        self.sampling = allowed;
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => {
                let names = if !self.pins.is_empty() {
                    self.pins.clone()
                } else {
                    match (self.tables(), &self.table) {
                        (Ok(names), _) => names,
                        // A SAS for one table cannot list tables; the
                        // connection's own table is still there.
                        (Err(_), Some(table)) => vec![table.clone()],
                        (Err(error), None) => return Err(error),
                    }
                };
                Ok(names
                    .into_iter()
                    .map(|name| CatalogNode {
                        name,
                        kind: NodeKind::Table,
                        detail: "table".into(),
                        has_children: true,
                    })
                    .collect())
            }
            [table] => self.properties(table),
            _ => Ok(Vec::new()),
        }
    }

    /// Names in a query are JSON strings.
    fn quote_ident(&self, name: &str) -> String {
        quoted(name)
    }

    fn ident_needs_quoting(&self, _name: &str) -> bool {
        true
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [table] = path else { return None };
        Some(quoted(table))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        Some(format!("{{\"table\": {}}}", self.relation_sql(path)?))
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("{{\"table\": {relation}, \"top\": 100}}")
        } else {
            format!(
                "{{\"table\": {relation}, \"select\": [{}], \"top\": 100}}",
                columns.join(", ")
            )
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::AzureTable, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(text, limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::AzureTable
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
    fn entities_become_typed_rows_without_odata_keys() {
        let items = [
            json!({"odata.etag": "W/\"x\"", "PartitionKey": "p", "RowKey": "1", "Big@odata.type": "Edm.Int64",
                "Big": "9007199254740993", "Photo@odata.type": "Edm.Binary", "Photo": "3q0=", "Name": "Ada", "Score": 9.5}),
            json!({"PartitionKey": "p", "RowKey": "2", "Age": 3, "Ratio@odata.type": "Edm.Double", "Ratio": "NaN"}),
        ];
        let order: Vec<String> = [
            "odata.etag",
            "PartitionKey",
            "RowKey",
            "Big@odata.type",
            "Big",
            "Photo@odata.type",
            "Photo",
            "Name",
            "Score",
            "Age",
            "Ratio@odata.type",
            "Ratio",
        ]
        .map(str::to_string)
        .to_vec();
        let rs = entity_table(&items, &order, 5);
        assert_eq!(
            rs.columns,
            [
                "PartitionKey",
                "RowKey",
                "Big",
                "Photo",
                "Name",
                "Score",
                "Age",
                "Ratio"
            ]
        );
        assert_eq!(
            rs.column_types[2..4],
            ["Edm.Int64".to_string(), "Edm.Binary".to_string()]
        );
        assert_eq!(
            rs.column_types[5..7],
            ["Edm.Double".to_string(), "Edm.Int32".to_string()]
        );
        assert_eq!(
            rs.rows[0][2..6],
            [
                Value::Integer(9_007_199_254_740_993),
                Value::Blob(2),
                Value::Text("Ada".into()),
                Value::Real(9.5)
            ]
        );
        assert!(matches!(rs.rows[1][7], Value::Real(x) if x.is_nan()));
        assert_eq!(rs.rows[1][4], Value::Null);
        let capped = entity_table(&items, &order, 1);
        assert_eq!((capped.rows.len(), capped.truncated), (1, true));
    }
}
