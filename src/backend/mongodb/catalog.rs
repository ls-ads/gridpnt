//! List only authorized names, then infer field types when a collection is opened.

use super::{
    MongoDb,
    bson::{Bson, Document, doc},
    cursor,
    rows::{BYTE_LIMIT, Fields},
};
use crate::backend::{CatalogNode, NodeKind, Result, enterprise::Operation};
use crate::guard::mql::Output;
use std::time::Duration;

const META_CAP: usize = 50_000;
const SAMPLE: i32 = 100;

impl MongoDb {
    fn visible(&self, db: &str, collection: Option<&str>) -> bool {
        if self.cfg.pins.is_empty() {
            return !matches!(db, "admin" | "local" | "config");
        }
        self.cfg.pins.iter().any(|pin| {
            pin == db
                || pin
                    .split_once('.')
                    .is_some_and(|(d, c)| d == db && collection.is_none_or(|n| c == n))
        })
    }

    pub(super) fn catalog(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        let pins = &self.cfg.pins.clone();
        let op = Operation::new(&self.epoch, Duration::from_secs(30));
        match path {
            [] => {
                let command = |authorized: bool| {
                    let mut cmd = doc!("listDatabases" => 1,"nameOnly" => true);
                    if authorized {
                        cmd.push("authorizedDatabases", true);
                    }
                    if !pins.is_empty() {
                        let names = pins.iter().map(|p| p.split('.').next().unwrap_or(p).into()).collect();
                        cmd.push("filter", name_filter(names));
                    }
                    cmd
                };
                let mut nodes = match self.list("admin".into(), command(true), &op) {
                    // FerretDB does not know `authorizedDatabases`, and lists
                    // what the user may see without it. (DB-040)
                    Err(e) if e.contains("authorizedDatabases") => self.list("admin".into(), command(false), &op)?,
                    other => other?,
                };
                nodes.retain(|n| self.visible(&n.name, None));
                Ok(nodes)
            }
            [db] if self.visible(db, None) => {
                let mut cmd = doc!("listCollections" => 1,"nameOnly" => true,"authorizedCollections" => true);
                if !pins.is_empty() && !pins.contains(db) {
                    let names = pins
                        .iter()
                        .filter_map(|p| p.split_once('.'))
                        .filter(|(d, _)| d == db)
                        .map(|(_, c)| Bson::from(c))
                        .collect();
                    cmd.push("filter", name_filter(names));
                }
                let mut nodes = self.list(db.clone(), cmd, &op)?;
                nodes.retain(|n| self.visible(db, Some(&n.name)));
                Ok(nodes)
            }
            [db, collection] if self.visible(db, Some(collection)) => {
                let cmd = doc!("aggregate" => collection.as_str(),"pipeline" => Bson::Array(vec![doc!("$sample" => doc!("size" => SAMPLE)).into()]));
                let db = db.clone();
                self.with_connection(&op, move |conn, op| {
                    let mut fields = Fields::default();
                    cursor::read(conn, &db, cmd, Output::Documents, SAMPLE as usize, op, |doc| {
                        for (name, value) in doc.0 {
                            fields.observe(name, value.type_name());
                            if fields.name_bytes() > BYTE_LIMIT || fields.len() > META_CAP {
                                return Err("MongoDB sample contains too many field names".into());
                            }
                        }
                        Ok(true)
                    })?;
                    Ok(fields
                        .into_columns()
                        .into_iter()
                        .map(|(name, detail)| CatalogNode {
                            name,
                            detail,
                            kind: NodeKind::Column,
                            has_children: false,
                        })
                        .collect())
                })
            }
            _ => Ok(Vec::new()),
        }
    }

    fn list(&mut self, db: String, cmd: Document, op: &Operation) -> Result<Vec<CatalogNode>> {
        self.with_connection(op, move |conn, op| {
            let databases = cmd.name() == "listDatabases";
            let mut nodes = Vec::new();
            let mut bytes = 0;
            let truncated = cursor::read(conn, &db, cmd, Output::Documents, META_CAP, op, |doc| {
                let name = doc.text("name").ok_or("MongoDB catalog entry has no name")?;
                let kind = if databases {
                    NodeKind::Schema
                } else if doc.text("type") == Some("view") {
                    NodeKind::View
                } else {
                    NodeKind::Table
                };
                bytes += name.len();
                if bytes > BYTE_LIMIT {
                    return Ok(false);
                }
                nodes.push(CatalogNode {
                    name: name.into(),
                    detail: String::new(),
                    kind,
                    has_children: true,
                });
                Ok(true)
            })?;
            if truncated {
                return Err("MongoDB catalog listing exceeds the metadata limit".into());
            }
            nodes.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(nodes)
        })
    }
}

fn name_filter(names: Vec<Bson>) -> Document {
    doc!("name" => doc!("$in" => Bson::Array(names)))
}
