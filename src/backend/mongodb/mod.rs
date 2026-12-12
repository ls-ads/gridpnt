//! MongoDB over the blocking OP_MSG wire protocol. (DB-008)

mod auth;
pub(crate) mod bson;
mod catalog;
pub(crate) mod codec;
mod cursor;
mod rows;
mod saslprep;
pub(crate) mod scalar;
mod wire;

use crate::backend::{
    Backend, Cancel, CatalogNode, Limits, QueryLanguage, Result, ResultSet,
    enterprise::{Operation, http},
};
use crate::{config, guard};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use wire::Connection;

pub struct MongoDb {
    label: String,
    cfg: Arc<config::MongoDb>,
    password: Option<Arc<str>>,
    connection: Option<Connection>,
    epoch: Arc<AtomicU64>,
}

impl MongoDb {
    pub fn from_config(label: String, cfg: &config::MongoDb) -> Result<Self> {
        let password = cfg
            .user
            .as_ref()
            .map(|_| {
                std::env::var("MONGODB_PASSWORD")
                    .map(Arc::from)
                    .map_err(|_| "MongoDB user configured: set MONGODB_PASSWORD")
            })
            .transpose()?;
        Ok(Self {
            label,
            cfg: Arc::new(cfg.clone()),
            password,
            connection: None,
            epoch: Arc::default(),
        })
    }

    fn with_connection<T: Send + 'static>(
        &mut self,
        op: &Operation,
        work: impl FnOnce(&mut Connection, &Operation) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let previous = self.connection.take();
        let cfg = self.cfg.clone();
        let password = self.password.clone();
        let (conn, value) = http::run(op, move |op, job| {
            let mut conn = match previous {
                Some(conn) => {
                    conn.track(&job)?;
                    conn
                }
                None => Connection::open(&cfg, password.as_deref(), &op, &job)?,
            };
            let value = work(&mut conn, &op)?;
            Ok((conn, value))
        })?;
        self.connection = Some(conn);
        Ok(value)
    }
}

impl Backend for MongoDb {
    fn label(&self) -> String {
        self.label.clone()
    }
    /// Cosmos DB for MongoDB bills each query by its request units; a
    /// server of one's own does not, but only hosts plainly one's own say
    /// so (see `billing`).
    fn statement_cost(&self) -> Option<&'static str> {
        let billing = |host: &str| crate::backend::billing::may_bill(host, crate::backend::billing::MAY_BE_MONGODB);
        self.cfg.seeds.iter().find_map(|(host, _)| billing(host))
    }
    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }
    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        self.catalog(path)
    }
    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Mql
    }

    fn quote_ident(&self, name: &str) -> String {
        serde_json::Value::from(name).to_string()
    }
    fn ident_needs_quoting(&self, _name: &str) -> bool {
        true
    }
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [db, collection] = path else {
            return None;
        };
        Some(format!(
            "{{\"find\":{},\"$db\":{}}}",
            self.quote_ident(collection),
            self.quote_ident(db)
        ))
    }
    fn preview_sql(&self, path: &[String]) -> Option<String> {
        self.relation_sql(path)
    }
    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        let names: Vec<String> = columns
            .iter()
            .map(|key| serde_json::from_str::<String>(key).unwrap_or_else(|_| key.clone()))
            .collect();
        // A find projection interprets dots as paths and dollar-prefixed names as
        // expressions. Filter the document's literal key/value pairs in that case.
        if names
            .iter()
            .any(|s| s.is_empty() || s.contains('.') || s.starts_with('$') || s.eq_ignore_ascii_case("mapReduce"))
            && let Ok(source) = serde_json::from_str::<serde_json::Value>(relation)
        {
            let pairs = serde_json::json!({"$filter": {
                "input": {"$objectToArray": "$$ROOT"},
                "as": "field",
                "cond": {"$in": ["$$field.k", {"$literal": names}]}
            }});
            let stage = serde_json::json!({"$replaceRoot": {"newRoot": {"$arrayToObject": pairs}}});
            return format!(
                "{{\"aggregate\":{},\"$db\":{},\n \"pipeline\": [{{\"$limit\": 100}}, {stage}]}}",
                source["find"], source["$db"]
            );
        }
        let base = relation.strip_suffix('}').unwrap_or(relation);
        let projection = if names.is_empty() {
            String::new()
        } else {
            let fields = names
                .iter()
                .map(|k| format!("{}: 1", self.quote_ident(k)))
                .collect::<Vec<_>>()
                .join(", ");
            format!(",\n \"projection\": {{{fields}}}")
        };
        format!("{base}{projection},\n \"limit\": 100}}")
    }
    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, limits.timeout);
        let verdict = guard::classify_in(self.query_language(), text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let mut cmd = guard::mql::parse(text).map_err(|e| format!("refused (read-only): {e}"))?;
        let database = match cmd.body.take("$db") {
            Some(bson::Bson::String(s)) => s,
            _ => self.cfg.database.clone(),
        };
        let cap = limits.row_cap;
        self.with_connection(&op, move |conn, op| {
            let mut grid = rows::Grid::default();
            let truncated = cursor::read(conn, &database, cmd.body, cmd.output, cap, op, |doc| Ok(grid.add(doc)))?;
            Ok(grid.finish(truncated))
        })
    }
    fn canceller(&self) -> Cancel {
        let epoch = self.epoch.clone();
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}
