//! InfluxDB 1.x and 2.x (InfluxQL) and InfluxDB 3 (SQL, or InfluxQL).
//! (DB-031, D-035)
//!
//! - Read-only: every query is checked by the InfluxQL guard (SELECT without
//!   INTO, SHOW, EXPLAIN) or the SQL guard, here as well as in `exec`; a
//!   token or user with read permission only is the server-side layer.
//!   (SAFE-002, SAFE-004)
//! - Caps: InfluxQL replies are read chunk by chunk and SQL replies line by
//!   line, and both stop one row past the cap. (SAFE-005)
//! - Cancel only stops gridpnt waiting: the request runs on until InfluxDB
//!   answers or the timeout passes. A timeout ends the request and closes
//!   its connection, which ends a streamed query on the server.
//! - Credentials: `INFLUX_TOKEN`, or `INFLUX_PASSWORD` for `user`. (SAFE-009)
//!
//! With InfluxQL the catalog is databases, measurements, then the time,
//! tags and fields; with SQL it is the database's tables and columns.

mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use client::Client;
pub use client::Credentials;

use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value};
use crate::config;
use crate::guard;

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
const CATALOG_ROWS: usize = 50_000;
const PREVIEW_LIMIT: usize = 100;

pub struct InfluxDb {
    client: Client,
    label: String,
    /// Query with SQL (InfluxDB 3) rather than InfluxQL.
    sql: bool,
    database: Option<String>,
    pins: Vec<String>,
    epoch: Arc<AtomicU64>,
}

impl InfluxDb {
    pub fn new(label: String, creds: Credentials, sql: bool, database: Option<String>, pins: &[String]) -> Self {
        InfluxDb {
            client: Client::new(creds),
            label,
            sql,
            database,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::InfluxDb) -> Result<Self> {
        let creds = Credentials::from_config(cfg)?;
        Ok(Self::new(label, creds, cfg.sql, cfg.database.clone(), &cfg.pins))
    }

    fn run(&self, text: String, database: Option<String>, cap: usize, timeout: Duration) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, timeout);
        let (client, sql) = (self.client.clone(), self.sql);
        http::run(&op, move |op, _| {
            if sql {
                let database = database.ok_or("InfluxDB 3 needs a database")?;
                client.sql(&database, &text, cap, op.remaining()?)
            } else {
                client.influxql(database.as_deref(), &text, cap, op.remaining()?)
            }
        })
    }

    fn catalog(&self, text: String) -> Result<ResultSet> {
        self.run(text, self.database.clone(), CATALOG_ROWS, CATALOG_TIMEOUT)
    }

    fn database_pinned(&self, database: &str) -> bool {
        self.pins.is_empty()
            || self
                .pins
                .iter()
                .any(|pin| pin == database || pin.split_once('.').is_some_and(|(d, _)| d == database))
    }

    fn measurement_pinned(&self, database: &str, measurement: &str) -> bool {
        self.pins.is_empty()
            || self.pins.iter().any(|pin| {
                pin == database
                    || pin
                        .split_once('.')
                        .is_some_and(|(d, m)| d == database && m == measurement)
            })
    }

    fn nodes(rs: &ResultSet, kind: NodeKind, keep: impl Fn(&str) -> bool) -> Vec<CatalogNode> {
        rs.rows
            .iter()
            .filter_map(|row| text(row, 0))
            .filter(|name| keep(name))
            .map(|name| CatalogNode {
                name: name.to_string(),
                kind,
                detail: String::new(),
                has_children: true,
            })
            .collect()
    }

    /// InfluxQL: the time, then tags, then fields with their types.
    fn influx_columns(&self, database: &str, measurement: &str) -> Result<Vec<CatalogNode>> {
        let (db, m) = (influxql_name(database), influxql_name(measurement));
        let tags = self.catalog(format!("SHOW TAG KEYS ON {db} FROM {m}"))?;
        let fields = self.catalog(format!("SHOW FIELD KEYS ON {db} FROM {m}"))?;
        let mut nodes = vec![column("time", "timestamp")];
        nodes.extend(tags.rows.iter().filter_map(|r| text(r, 0)).map(|t| column(t, "tag")));
        nodes.extend(fields.rows.iter().filter_map(|r| {
            Some(column(
                text(r, 0)?,
                format!("{} field", text(r, 1).unwrap_or("")).trim_start(),
            ))
        }));
        Ok(nodes)
    }

    /// SQL: the columns of a table in the connection's database.
    fn sql_columns(&self, table: &str) -> Result<Vec<CatalogNode>> {
        let literal = table.replace('\'', "''");
        let rs = self.catalog(format!(
            "SELECT column_name, data_type, is_nullable FROM information_schema.columns \
             WHERE table_schema = 'iox' AND table_name = '{literal}' ORDER BY ordinal_position"
        ))?;
        Ok(rs
            .rows
            .iter()
            .filter_map(|row| {
                let mut detail = text(row, 1).unwrap_or("").to_ascii_lowercase();
                if text(row, 2) == Some("NO") {
                    detail.push_str(" not null");
                }
                Some(column(text(row, 0)?, &detail))
            })
            .collect())
    }
}

fn column(name: &str, detail: &str) -> CatalogNode {
    CatalogNode {
        name: name.to_string(),
        kind: NodeKind::Column,
        detail: detail.to_string(),
        has_children: false,
    }
}

fn text(row: &[Value], index: usize) -> Option<&str> {
    match row.get(index) {
        Some(Value::Text(s)) => Some(s),
        _ => None,
    }
}

/// An InfluxQL quoted name: backslash escapes a quote or a backslash.
fn influxql_name(name: &str) -> String {
    format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Backend for InfluxDb {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        if self.sql {
            return match path {
                [] => {
                    let rs = self.catalog(
                        "SELECT table_name FROM information_schema.tables \
                         WHERE table_schema = 'iox' ORDER BY table_name"
                            .into(),
                    )?;
                    let database = self.database.clone().unwrap_or_default();
                    Ok(Self::nodes(&rs, NodeKind::Table, |t| {
                        self.measurement_pinned(&database, t)
                    }))
                }
                [table] => self.sql_columns(table),
                _ => Ok(Vec::new()),
            };
        }
        match path {
            [] => {
                let rs = self.catalog("SHOW DATABASES".into())?;
                Ok(Self::nodes(&rs, NodeKind::Schema, |d| self.database_pinned(d)))
            }
            [database] => {
                let rs = self.catalog(format!("SHOW MEASUREMENTS ON {}", influxql_name(database)))?;
                Ok(Self::nodes(&rs, NodeKind::Table, |m| {
                    self.measurement_pinned(database, m)
                }))
            }
            [database, measurement] => self.influx_columns(database, measurement),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        if self.sql {
            format!("\"{}\"", name.replace('"', "\"\""))
        } else {
            influxql_name(name)
        }
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match (self.sql, path) {
            (true, [table]) => Some(self.quote_ident(table)),
            // `"db".."m"`: the database's default retention policy.
            (false, [database, measurement]) => {
                Some(format!("{}..{}", influxql_name(database), influxql_name(measurement)))
            }
            _ => None,
        }
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let relation = self.relation_sql(path)?;
        Some(format!("SELECT * FROM {relation} LIMIT {PREVIEW_LIMIT}"))
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(self.query_language(), text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.run(text.to_string(), self.database.clone(), limits.row_cap, limits.timeout)
    }

    fn query_language(&self) -> QueryLanguage {
        if self.sql {
            QueryLanguage::Sql
        } else {
            QueryLanguage::InfluxQl
        }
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

    fn influx(sql: bool) -> InfluxDb {
        let creds = Credentials {
            tls: Default::default(),
            base_url: "http://127.0.0.1:1".into(),
            authorization: None,
            trust_server_certificate: false,
        };
        InfluxDb::new("i".into(), creds, sql, Some("telegraf".into()), &[])
    }

    #[test]
    fn relations_are_quoted_for_each_language() {
        let path = ["tele\"graf".to_string(), "cpu".to_string()];
        let influxql = influx(false);
        assert_eq!(influxql.relation_sql(&path).unwrap(), "\"tele\\\"graf\"..\"cpu\"");
        let preview = influxql.preview_sql(&path).unwrap();
        assert!(
            guard::classify_in(QueryLanguage::InfluxQl, &preview).allowed_read_only(),
            "{preview}"
        );
        let sql = influx(true);
        assert_eq!(sql.relation_sql(&["we\"ird".to_string()]).unwrap(), "\"we\"\"ird\"");
        assert!(sql.relation_sql(&path).is_none());
    }
}
