//! Redis and Valkey over RESP. A primary relies on its ACL for server-side
//! read-only access. The guard also checks every command before framing it.

mod catalog;
mod json;
mod resp;
mod rows;
mod wire;

use std::time::{Duration, Instant};

use super::{Backend, Cancel, CatalogNode, Limits, QueryLanguage, Result, ResultSet};
use crate::{config, guard};
use catalog::{KeyType, Types};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Redis {
    label: String,
    session: wire::Session,
    // Only retain the types from one database. A warm disk cache or a switch
    // to another database can recover the type of one key with TYPE.
    types_db: u32,
    types: Types,
}

impl Redis {
    pub fn from_config(label: String, cfg: &config::Redis) -> Self {
        Self {
            label,
            session: wire::Session::new(cfg),
            types_db: cfg.database,
            types: Types::new(),
        }
    }

    fn guarded_query(&mut self, database: u32, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Redis, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let args = guard::redis::arguments(text)?;
        self.session
            .run(database, limits.timeout, |conn| conn.query(&args, limits.row_cap))
    }
}

fn database(name: &str) -> Result<u32> {
    name.parse().map_err(|_| "invalid Redis database number".into())
}

impl Backend for Redis {
    fn label(&self) -> String {
        self.label.clone()
    }
    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }
    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Redis
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => {
                let db = self.session.cfg.database;
                self.session
                    .run(db, CATALOG_TIMEOUT, |conn| catalog::databases(conn, db))
            }
            [db] => {
                let db = database(db)?;
                let start = Instant::now();
                let pins = self.session.cfg.pins.clone();
                let keys = self
                    .session
                    .run(db, CATALOG_TIMEOUT, |conn| catalog::scan(conn, &pins))?;
                let remaining = CATALOG_TIMEOUT.saturating_sub(start.elapsed());
                let (nodes, types) = self.session.run(db, remaining, |conn| catalog::details(conn, keys))?;
                self.types_db = db;
                self.types = types;
                Ok(nodes)
            }
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        catalog::quote(&catalog::key_bytes(name).unwrap_or_else(|| name.as_bytes().to_vec()))
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [db, key] = path else { return None };
        database(db).ok()?;
        Some(catalog::quote(&catalog::key_bytes(key)?))
    }

    fn prepare_relation(&mut self, path: &[String]) -> Result<()> {
        let [db, name] = path else { return Ok(()) };
        let db = database(db)?;
        if self.types_db == db && self.types.contains_key(name) {
            return Ok(());
        }
        let key = catalog::key_bytes(name).ok_or("not a Redis key")?;
        let ty = self.session.run(db, CATALOG_TIMEOUT, |conn| {
            catalog::type_name(conn.command(&[b"TYPE", key.as_slice()])?)
        })?;
        if db != self.types_db {
            self.types.clear();
            self.types_db = db;
        }
        self.types.insert(name.clone(), KeyType::parse(&ty));
        Ok(())
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let [db, name] = path else { return None };
        let key = self.relation_sql(path)?;
        let ty = if db.parse().ok() == Some(self.types_db) {
            self.types.get(name).copied()
        } else {
            None
        };
        Some(ty.unwrap_or(KeyType::Other).preview(&key))
    }

    fn select_skeleton(&self, relation: &str, _: &[String]) -> String {
        let ty = guard::redis::arguments(&format!("GET {relation}"))
            .ok()
            .and_then(|args| args.get(1).and_then(|b| self.types.get(&catalog::name(b)).copied()));
        ty.unwrap_or(KeyType::Other).preview(relation)
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        self.guarded_query(self.session.cfg.database, text, limits)
    }

    fn query_preview(&mut self, path: &[String], text: &str, limits: &Limits) -> Result<ResultSet> {
        let [db, _key] = path else {
            return Err("not a Redis key".into());
        };
        self.guarded_query(database(db)?, text, limits)
    }

    fn canceller(&self) -> Cancel {
        self.session.canceller()
    }
}
