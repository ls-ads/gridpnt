//! The catalog: databases, their containers with partition keys, and the
//! fields of a container, sampled from its first documents. Only what the
//! user opens is read. (PERF-005)
//!
//! - With `database` set, the catalog shows that one database without
//!   listing the account's databases, which a reader limited to one
//!   database may not do.
//! - Pins limit what is listed. A pin naming containers (`shop.orders`) has
//!   those containers read one by one, so the rest of the database is never
//!   listed.

use std::time::Duration;

use serde_json::Value as Json;

use super::client::Resource;
use super::rows::Grid;
use super::{Cosmos, Target, fill};
use crate::backend::enterprise::{Operation, http};
use crate::backend::{CatalogNode, NodeKind, Result};

/// Documents read to learn a container's field names and types.
const SAMPLE: usize = 50;
/// The query that samples them. No `TOP`: the gateway refuses it across
/// partitions, so the sample stops by page size and the row cap instead.
const SAMPLE_QUERY: &str = "SELECT * FROM c";
/// The most databases or containers listed.
const CATALOG_CAP: usize = 10_000;
/// The most pages read for one listing.
const MAX_LIST_PAGES: usize = 1_000;
/// How long one catalog read may take.
const ADMIN_TIMEOUT: Duration = Duration::from_secs(30);

impl Cosmos {
    pub(super) fn catalog(&self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => self.databases(),
            [database] => self.containers(database),
            [database, container] => self.fields(database, container),
            _ => Ok(Vec::new()),
        }
    }

    fn databases(&self) -> Result<Vec<CatalogNode>> {
        let names = match &self.database {
            Some(database) => vec![database.clone()],
            None => self
                .list(None)?
                .iter()
                .filter_map(|db| db["id"].as_str())
                .filter(|name| self.shows_database(name))
                .map(str::to_string)
                .collect(),
        };
        let mut nodes: Vec<CatalogNode> = names
            .into_iter()
            .map(|name| CatalogNode {
                name,
                kind: NodeKind::Schema,
                detail: String::new(),
                has_children: true,
            })
            .collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    fn containers(&self, database: &str) -> Result<Vec<CatalogNode>> {
        let whole = self.pins.is_empty() || self.pins.iter().any(|pin| pin == database);
        let pinned: Vec<String> = self
            .pins
            .iter()
            .filter_map(|pin| pin.strip_prefix(database)?.strip_prefix('.'))
            .map(str::to_string)
            .collect();
        let items = if whole {
            self.list(Some(database.to_string()))?
        } else if pinned.is_empty() {
            Vec::new()
        } else {
            self.read_containers(database.to_string(), pinned)?
        };
        let mut nodes: Vec<CatalogNode> = items.iter().filter_map(container_node).collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nodes)
    }

    /// Field names and the JSON types seen in the container's first documents.
    /// A container declares none, so without the sample there are none.
    fn fields(&self, database: &str, container: &str) -> Result<Vec<CatalogNode>> {
        if !self.sampling {
            return Ok(Vec::new());
        }
        let target = Target {
            database: database.to_string(),
            container: container.to_string(),
        };
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        let client = self.client.clone();
        let fields = http::run(&op, move |op, _| {
            let mut grid = Grid::new(SAMPLE);
            fill(&client, &target, SAMPLE_QUERY, &mut grid, &op)?;
            Ok(grid.fields())
        })?;
        Ok(fields
            .into_iter()
            .map(|(name, detail)| CatalogNode {
                name,
                kind: NodeKind::Column,
                detail,
                has_children: false,
            })
            .collect())
    }

    /// A database shows when nothing is pinned, or a pin names it or one of
    /// its containers. Names are compared whole, so a dot in a name is fine.
    fn shows_database(&self, database: &str) -> bool {
        self.pins.is_empty()
            || self
                .pins
                .iter()
                .any(|pin| pin == database || pin.strip_prefix(database).is_some_and(|rest| rest.starts_with('.')))
    }

    /// Every database (`None`) or every container of `database`, following
    /// continuations up to the catalog cap.
    fn list(&self, database: Option<String>) -> Result<Vec<Json>> {
        let client = self.client.clone();
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        http::run(&op, move |op, _| {
            let (resource, field) = match &database {
                None => (Resource::Databases, "Databases"),
                Some(database) => (Resource::Containers(database), "DocumentCollections"),
            };
            let mut items = Vec::new();
            let mut continuation: Option<String> = None;
            for _ in 0..MAX_LIST_PAGES {
                let (page, next) = client.feed(&resource, continuation.as_deref(), &op)?;
                let list = page[field]
                    .as_array()
                    .ok_or_else(|| format!("[Cosmos bad_reply] the reply has no `{field}` list"))?;
                items.extend(list.iter().take(CATALOG_CAP - items.len()).cloned());
                match next {
                    Some(next) if items.len() < CATALOG_CAP => continuation = Some(next),
                    _ => break,
                }
            }
            Ok(items)
        })
    }

    /// The pinned containers of `database`, read one by one. A pinned
    /// container that does not exist is left out.
    fn read_containers(&self, database: String, names: Vec<String>) -> Result<Vec<Json>> {
        let client = self.client.clone();
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        http::run(&op, move |op, _| {
            let mut items = Vec::new();
            for name in &names {
                match client.get(&Resource::Container(&database, name), &op) {
                    Ok(item) => items.push(item),
                    Err(e) if e.starts_with("[Cosmos NotFound]") => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(items)
        })
    }
}

/// A container and its partition key, such as `partition key /tenantId, /userId`.
fn container_node(item: &Json) -> Option<CatalogNode> {
    let name = item["id"].as_str()?.to_string();
    let paths: Vec<&str> = item["partitionKey"]["paths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .collect();
    let detail = if paths.is_empty() {
        String::new()
    } else {
        format!("partition key {}", paths.join(", "))
    };
    Some(CatalogNode {
        name,
        kind: NodeKind::Table,
        detail,
        has_children: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers_show_their_partition_keys() {
        let item = serde_json::json!({"id": "orders", "partitionKey": {"paths": ["/tenantId", "/userId"], "kind": "MultiHash"}});
        let node = container_node(&item).unwrap();
        assert_eq!((node.name.as_str(), node.kind), ("orders", NodeKind::Table));
        assert_eq!(node.detail, "partition key /tenantId, /userId");
        assert_eq!(container_node(&serde_json::json!({"id": "legacy"})).unwrap().detail, "");
        assert!(container_node(&serde_json::json!({"name": "x"})).is_none());
    }
}
