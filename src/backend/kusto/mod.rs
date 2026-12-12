//! Azure Data Explorer (Kusto) and Microsoft Fabric Eventhouse over their
//! REST API, queried with KQL. (DB-024, D-035)
//!
//! - Read-only twice over: the KQL guard checks every query (here as well
//!   as in `exec`), and every request asks the server to run it read-only
//!   (`request_readonly` and the `x-ms-readonly` header), with callouts,
//!   external data, other clusters and sandboxed code turned off.
//!   (SAFE-002, SAFE-004)
//! - Queries go to `/v2/rest/query`; the six `.show` commands the guard
//!   allows, and gridpnt's own catalog commands, go to `/v1/rest/mgmt`.
//! - Caps: the server is asked for at most one row past the cap, reading
//!   stops there (or at 16 MiB of cells) and the rest of the reply is
//!   dropped. The server's timeout matches gridpnt's. (SAFE-005)
//! - Cancel and timeout: every request carries a unique
//!   `x-ms-client-request-id`, and cancel sends `.cancel query "<id>"`.
//!   Users may always cancel their own queries; the client stops waiting
//!   either way.
//! - Credentials come from the environment or the Azure CLI, never the
//!   config. (SAFE-009)

mod client;
pub(crate) mod rows;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use client::{ADMIN_TIMEOUT, Call, Client, Endpoint};
pub use client::{Auth, Credentials};

use super::enterprise::Operation;
use super::enterprise::http;
use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, QueryLanguage, Result, ResultSet, Value};
use crate::config;
use crate::exec::PREVIEW_ROWS;
use crate::guard;

/// The most databases, tables or columns listed in one catalog step.
const CATALOG_CAP: usize = 10_000;

/// Words that read as KQL keywords where a column name stands, so a
/// generated query quotes them.
const KEYWORDS: &[&str] = &[
    "alias",
    "and",
    "as",
    "asc",
    "between",
    "by",
    "cluster",
    "contains",
    "count",
    "database",
    "datatable",
    "declare",
    "desc",
    "distinct",
    "entity_group",
    "evaluate",
    "extend",
    "external_table",
    "externaldata",
    "false",
    "find",
    "from",
    "has",
    "in",
    "inline_external_table",
    "join",
    "kind",
    "let",
    "limit",
    "not",
    "null",
    "of",
    "on",
    "or",
    "order",
    "print",
    "project",
    "range",
    "restrict",
    "search",
    "set",
    "sort",
    "step",
    "summarize",
    "table",
    "take",
    "to",
    "top",
    "true",
    "typeof",
    "union",
    "where",
    "with",
];

pub struct Kusto {
    client: Client,
    label: String,
    /// The database queries run in.
    database: String,
    /// Database names, or `database.table`, to list instead of everything.
    pins: Vec<String>,
    /// Raised by cancel; a running request notices within one poll.
    epoch: Arc<AtomicU64>,
}

impl Kusto {
    pub fn new(label: String, creds: Credentials, pins: &[String]) -> Self {
        Kusto {
            database: creds.database.clone(),
            client: Client::new(creds),
            label,
            pins: pins.to_vec(),
            epoch: Arc::default(),
        }
    }

    pub fn from_config(label: String, cfg: &config::Kusto) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, &cfg.pins))
    }

    /// Send `text` to `endpoint` in `database` and read at most `cap` rows.
    fn run(&self, endpoint: Endpoint, database: &str, text: String, cap: usize, op: &Operation) -> Result<ResultSet> {
        let client = self.client.clone();
        let database = database.to_string();
        http::run(op, move |op, job| {
            let id = client::request_id();
            let (stopper, stop_database, stop_id) = (client.clone(), database.clone(), id.clone());
            // Cancel and timeout ask the server to stop the query as well.
            job.track(move || stopper.cancel(&stop_database, &stop_id))?;
            let timeout = op.remaining()?;
            let options = match endpoint {
                Endpoint::Query => client::query_options(cap, timeout),
                Endpoint::Mgmt => client::command_options(timeout),
            };
            let call = Call {
                endpoint,
                database: &database,
                csl: &text,
                request_id: &id,
                options,
                read_only: true,
            };
            let reply = client.send(&call, cap, timeout);
            // A query gridpnt gave up on is cancelled on the server too.
            job.finished(&op, &reply);
            reply
        })
    }

    /// One of gridpnt's own catalog requests.
    fn catalog(&self, endpoint: Endpoint, database: &str, text: String) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, ADMIN_TIMEOUT);
        self.run(endpoint, database, text, CATALOG_CAP, &op)
    }

    /// Run a guarded query or `.show` command in `database`.
    fn guarded(&self, database: &str, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Kql, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let endpoint = if guard::kql::is_command(text) {
            Endpoint::Mgmt
        } else {
            Endpoint::Query
        };
        let op = Operation::new(&self.epoch, limits.timeout);
        self.run(endpoint, database, text.to_string(), limits.row_cap, &op)
    }

    /// The databases to list: those pinned (or all the server shows), and
    /// always the configured one. Without the right to list databases,
    /// the configured and pinned ones.
    fn databases(&self) -> Result<Vec<String>> {
        let pinned: Vec<&str> = self
            .pins
            .iter()
            .map(|pin| pin.split_once('.').map_or(pin.as_str(), |(db, _)| db))
            .collect();
        let mut names: Vec<String> = match self.catalog(Endpoint::Mgmt, &self.database, ".show databases".into()) {
            Ok(result) => column(&result, "DatabaseName")
                .into_iter()
                .map(|(name, _)| name)
                .filter(|name| pinned.is_empty() || pinned.contains(&name.as_str()))
                .collect(),
            Err(e) if e.starts_with("[Kusto Forbidden]") || e.starts_with("[Kusto http_403]") => {
                pinned.iter().map(|db| db.to_string()).collect()
            }
            Err(e) => return Err(e),
        };
        names.push(self.database.clone());
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// Tables and materialized views of `database`, with their comments.
    fn relations(&self, database: &str) -> Result<Vec<CatalogNode>> {
        let pinned: Vec<&str> = self
            .pins
            .iter()
            .filter_map(|pin| pin.split_once('.'))
            .filter(|(db, _)| *db == database)
            .map(|(_, table)| table)
            .collect();
        let tables = self.catalog(Endpoint::Mgmt, database, ".show tables".into())?;
        let views = self.catalog(Endpoint::Mgmt, database, ".show materialized-views".into())?;
        let mut nodes = Vec::new();
        for (result, name_column, kind) in [
            (&tables, "TableName", NodeKind::Table),
            (&views, "Name", NodeKind::View),
        ] {
            let mut entries = column(result, name_column);
            entries.sort();
            nodes.extend(
                entries
                    .into_iter()
                    .filter(|(name, _)| pinned.is_empty() || pinned.contains(&name.as_str()))
                    .map(|(name, comment)| CatalogNode {
                        name,
                        kind,
                        detail: comment,
                        has_children: true,
                    }),
            );
        }
        Ok(nodes)
    }

    /// The columns of a table or materialized view, with their Kusto types.
    fn columns(&self, database: &str, relation: &str) -> Result<Vec<CatalogNode>> {
        let text = format!("{} | getschema | project ColumnName, ColumnType", quote(relation));
        let result = self.catalog(Endpoint::Query, database, text)?;
        Ok(result
            .rows
            .into_iter()
            .filter_map(|row| {
                let mut cells = row.into_iter();
                let (Some(Value::Text(name)), Some(Value::Text(ty))) = (cells.next(), cells.next()) else {
                    return None;
                };
                Some(CatalogNode {
                    name,
                    kind: NodeKind::Column,
                    detail: ty,
                    has_children: false,
                })
            })
            .collect())
    }
}

/// The text of `name_column` and `DocString` (the comment, if any) in each
/// row of a management command's result.
fn column(result: &ResultSet, name_column: &str) -> Vec<(String, String)> {
    let index = |name: &str| result.columns.iter().position(|c| c == name);
    let Some(name_at) = index(name_column) else {
        return Vec::new();
    };
    let doc_at = index("DocString");
    result
        .rows
        .iter()
        .filter_map(|row| {
            let Some(Value::Text(name)) = row.get(name_at) else {
                return None;
            };
            let comment = match doc_at.and_then(|i| row.get(i)) {
                Some(Value::Text(doc)) => doc.clone(),
                _ => String::new(),
            };
            Some((name.clone(), comment))
        })
        .collect()
}

/// A Kusto name in brackets, `['name']`, which any name may use.
fn quote(name: &str) -> String {
    format!("['{}']", name.replace('\\', "\\\\").replace('\'', "\\'"))
}

impl Backend for Kusto {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => Ok(self
                .databases()?
                .into_iter()
                .map(|name| CatalogNode {
                    name,
                    kind: NodeKind::Schema,
                    detail: String::new(),
                    has_children: true,
                })
                .collect()),
            [database] => self.relations(database),
            [database, relation] => self.columns(database, relation),
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        quote(name)
    }

    fn ident_needs_quoting(&self, name: &str) -> bool {
        KEYWORDS.contains(&name.to_ascii_lowercase().as_str())
    }

    /// `['T']` in the configured database, `database('d').['T']` elsewhere.
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [database, relation] if *database == self.database => Some(quote(relation)),
            [database, relation] => Some(format!("database({}).{}", string(database), quote(relation))),
            _ => None,
        }
    }

    /// `['T'] | take N`, run in the table's own database. One row more than
    /// a preview keeps, so a larger table shows as truncated.
    fn preview_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [_, relation] => Some(format!("{} | take {}", quote(relation), PREVIEW_ROWS + 1)),
            _ => None,
        }
    }

    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() {
            format!("{relation}\n| take 100")
        } else {
            format!("{relation}\n| project {}\n| take 100", columns.join(", "))
        }
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        self.guarded(&self.database, text, limits)
    }

    fn query_preview(&mut self, path: &[String], text: &str, limits: &Limits) -> Result<ResultSet> {
        let database = path.first().unwrap_or(&self.database);
        self.guarded(database, text, limits)
    }

    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Kql
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}

/// A KQL string literal holding `text`.
fn string(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn backend() -> Kusto {
        let creds = Credentials {
            tls: Default::default(),
            base_url: "http://127.0.0.1:1".into(),
            database: "Logs".into(),
            auth: Auth::None,
            trust_server_certificate: false,
        };
        Kusto::new("logs".into(), creds, &[])
    }

    fn path(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn names_are_quoted_and_generated_text_passes_the_guard() {
        let kusto = backend();
        assert_eq!(quote(r"it's a \ name"), r"['it\'s a \\ name']");
        assert_eq!(
            kusto.relation_sql(&path(&["Logs", "we\"ird"])).unwrap(),
            r#"['we"ird']"#
        );
        assert_eq!(
            kusto.relation_sql(&path(&["Other", "T"])).unwrap(),
            "database('Other').['T']"
        );
        assert_eq!(
            kusto.preview_sql(&path(&["Other", "T"])).unwrap(),
            format!("['T'] | take {}", PREVIEW_ROWS + 1)
        );
        assert!(kusto.relation_sql(&path(&["Logs"])).is_none());
        assert!(kusto.ident_needs_quoting("Where") && !kusto.ident_needs_quoting("State"));
        for text in [
            kusto.preview_sql(&path(&["Logs", "evaluate python()"])).unwrap(),
            kusto.select_skeleton(&kusto.relation_sql(&path(&["Other", "T"])).unwrap(), &[]),
            kusto.select_skeleton("['T']", &["a".into(), quote("evaluate"), quote("we ird")]),
            format!("{} | getschema | project ColumnName, ColumnType", quote("set")),
        ] {
            let verdict = guard::classify_in(QueryLanguage::Kql, &text);
            assert!(verdict.allowed_read_only(), "{text}: {}", verdict.reason);
        }
    }

    #[test]
    fn a_direct_query_is_guarded_too() {
        let mut kusto = backend();
        let limits = Limits {
            row_cap: 10,
            timeout: Duration::from_secs(1),
        };
        for text in [
            ".drop table T",
            "T | evaluate python(typeof(*), '')",
            "set notruncation; T",
        ] {
            let error = kusto.query(text, &limits).unwrap_err();
            assert!(error.starts_with("refused (read-only)"), "{error}");
            let error = kusto.query_preview(&path(&["Logs", "T"]), text, &limits).unwrap_err();
            assert!(error.starts_with("refused (read-only)"), "{error}");
        }
    }
}
