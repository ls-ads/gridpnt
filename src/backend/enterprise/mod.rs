//! Common catalog and execution contract for the enterprise SQL transports.

pub(super) mod cli;
pub(super) mod http;
pub(super) mod rows;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result, ResultSet, RowLimit, Value};
use crate::guard;

/// Borrowed at connection open and never serialized or printed.
#[derive(Default)]
pub struct Credentials {
    pub password: Option<String>,
    pub token: Option<String>,
}

impl Credentials {
    pub(super) fn env(password: &[&str], token: &[&str]) -> Self {
        let first = |names: &[&str]| {
            names
                .iter()
                .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        };
        Self {
            password: first(password),
            token: first(token),
        }
    }

    pub(super) fn authorization(&self, user: Option<&str>, hint: &str) -> Result<String> {
        if let Some(token) = &self.token {
            return Ok(format!("Bearer {token}"));
        }
        let (user, pw) = user.zip(self.password.as_deref()).ok_or_else(|| hint.to_string())?;
        if user.contains(':') {
            return Err("HTTP Basic username contains a colon".into());
        }
        Ok(format!(
            "Basic {}",
            super::cloud_auth::base64_encode(format!("{user}:{pw}").as_bytes())
        ))
    }
}

#[derive(Clone)]
pub(super) struct Operation {
    epoch: Arc<AtomicU64>,
    initial: u64,
    start: Instant,
    timeout: Duration,
}

impl Operation {
    pub(super) fn new(epoch: &Arc<AtomicU64>, timeout: Duration) -> Self {
        Self {
            initial: epoch.load(Ordering::SeqCst),
            epoch: epoch.clone(),
            start: Instant::now(),
            timeout,
        }
    }

    pub(super) fn remaining(&self) -> Result<Duration> {
        if self.epoch.load(Ordering::SeqCst) != self.initial {
            return Err("cancelled".into());
        }
        self.timeout
            .checked_sub(self.start.elapsed())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| self.timed_out())
    }

    // Keep a submission alive briefly past the caller's deadline to collect
    // the job handle needed for remote cancellation.
    pub(super) fn submission_timeout(&self) -> Result<Duration> {
        Ok(self.remaining()?.saturating_add(Duration::from_secs(2)))
    }

    pub(super) fn timed_out(&self) -> String {
        format!("timed out after {} s", self.timeout.as_secs())
    }
}

pub(super) trait Sql: Send {
    fn run(&mut self, sql: &str, cap: usize, read_only: bool, op: &Operation) -> Result<ResultSet>;
}

pub(super) struct Catalog {
    pub schemas: &'static str,
    pub relations: fn(&str) -> String,
    /// Returns name, type, nullable, PK flag, and optional FK schema/table/column.
    pub columns: fn(&str, &str) -> String,
    pub non_comparable: &'static [&'static str],
    /// How the database's SQL reads only the first rows: Oracle and Db2
    /// have no `LIMIT`, and Teradata has `TOP` instead.
    pub row_limit: RowLimit,
}

pub struct EnterpriseBackend {
    label: String,
    sql: Box<dyn Sql>,
    catalog: &'static Catalog,
    pins: Vec<String>,
    write: bool,
    epoch: Arc<AtomicU64>,
}

impl EnterpriseBackend {
    pub(super) fn new(
        label: String,
        sql: Box<dyn Sql>,
        catalog: &'static Catalog,
        pins: Vec<String>,
        write: bool,
    ) -> Self {
        Self {
            label,
            sql,
            catalog,
            pins,
            write,
            epoch: Arc::default(),
        }
    }

    fn pinned(&self, path: &[String]) -> bool {
        let Some((schema, rest)) = path.split_first() else {
            return true;
        };
        self.pins.is_empty()
            || self.pins.iter().any(|pin| {
                if pin == schema {
                    return true;
                }
                pin.split_once('.')
                    .is_some_and(|(s, t)| s == schema && rest.first().is_none_or(|r| r == t))
            })
    }

    fn listing(&self, query: String, schema: Option<&str>) -> String {
        // Apply pins before the server's result limit, including when a large
        // catalog would otherwise fill the entire metadata page.
        let names: std::collections::BTreeSet<_> = self
            .pins
            .iter()
            .filter_map(|pin| {
                let (s, table) = pin.split_once('.').map_or((pin.as_str(), None), |(s, t)| (s, Some(t)));
                match schema {
                    None => Some(s),
                    Some(parent) if parent == s => table,
                    _ => None,
                }
            })
            .collect();
        if names.is_empty() || schema.is_some_and(|s| self.pins.iter().any(|pin| pin == s)) {
            return format!("{query} ORDER BY 1");
        }
        let names: Vec<_> = names.into_iter().map(literal).collect();
        // Older Oracle releases accept up to 1000 values in each IN list.
        let predicate = names
            .chunks(1000)
            .map(|c| format!("entry_name IN ({})", c.join(", ")))
            .collect::<Vec<_>>()
            .join(" OR ");
        let cols = if schema.is_some() {
            "entry_name, entry_kind"
        } else {
            "entry_name"
        };
        format!("WITH entries ({cols}) AS ({query}) SELECT {cols} FROM entries WHERE {predicate} ORDER BY entry_name")
    }

    fn execute(&mut self, sql: &str, limits: &Limits, read_only: bool) -> Result<ResultSet> {
        let op = Operation::new(&self.epoch, limits.timeout);
        self.sql.run(sql, limits.row_cap, read_only, &op)
    }
}

fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

impl Backend for EnterpriseBackend {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.label.clone()
    }
    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }
    fn ident_needs_quoting(&self, name: &str) -> bool {
        name.chars().any(char::is_lowercase)
    }
    fn is_comparable_type(&self, detail: &str) -> bool {
        let detail = detail.split(" fk -> ").next().unwrap_or(detail).to_ascii_uppercase();
        let ty = detail
            .trim_end_matches(" NOT NULL")
            .trim_end_matches(" PK")
            .split('(')
            .next()
            .unwrap()
            .trim();
        let base = ty.rsplit('.').next().unwrap_or(ty);
        !self.catalog.non_comparable.contains(&base) && crate::profile::is_comparable_type(&detail)
    }
    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        if !self.pinned(path) {
            return Ok(Vec::new());
        }
        let query = match path {
            [] => self.listing(self.catalog.schemas.to_owned(), None),
            [s] => self.listing((self.catalog.relations)(&literal(s)), Some(s)),
            [s, t] => (self.catalog.columns)(&literal(s), &literal(t)),
            _ => return Ok(Vec::new()),
        };
        let rs = self.execute(
            &query,
            &Limits {
                row_cap: 50_000,
                timeout: Duration::from_secs(30),
            },
            true,
        )?;
        let mut nodes: Vec<CatalogNode> = Vec::new();
        for row in &rs.rows {
            let cell = |i: usize| match row.get(i) {
                Some(Value::Text(s)) => s.as_str(),
                _ => "",
            };
            let name = cell(0);
            if name.is_empty() {
                continue;
            }
            let (kind, detail) = match path {
                [] => {
                    if !self.pinned(&[name.into()]) {
                        continue;
                    }
                    (NodeKind::Schema, String::new())
                }
                [schema] => {
                    if !self.pinned(&[schema.clone(), name.into()]) {
                        continue;
                    }
                    (
                        if cell(1).eq_ignore_ascii_case("V") {
                            NodeKind::View
                        } else {
                            NodeKind::Table
                        },
                        String::new(),
                    )
                }
                _ => {
                    let mut detail = cell(1).to_ascii_lowercase();
                    if cell(3) == "P" {
                        detail.push_str(" pk");
                    }
                    if cell(2) == "N" {
                        detail.push_str(" not null");
                    }
                    let fk = (!cell(5).is_empty()).then(|| format!("{}.{}.{}", cell(4), cell(5), cell(6)));
                    if let Some(last) = nodes.last_mut().filter(|n| n.name == name) {
                        if let Some(fk) = fk {
                            last.detail.push_str(&format!(", {fk}"));
                        }
                        continue;
                    }
                    if let Some(fk) = fk {
                        detail.push_str(&format!(" fk -> {fk}"));
                    }
                    (NodeKind::Column, detail)
                }
            };
            nodes.push(CatalogNode {
                name: name.into(),
                kind,
                detail,
                has_children: kind != NodeKind::Column,
            });
        }
        Ok(nodes)
    }
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [schema, table] = path else { return None };
        Some(format!("{}.{}", self.quote_ident(schema), self.quote_ident(table)))
    }
    fn row_limit(&self) -> RowLimit {
        self.catalog.row_limit
    }
    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify(sql);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        self.execute(sql, limits, true)
    }
    fn execute_write(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        if !self.write {
            return Err("refused (read-only): writes are not enabled on this connection".into());
        }
        let verdict = guard::classify(sql);
        if !verdict.is_confirmed_write() {
            return Err(format!("refused: {}", verdict.reason));
        }
        self.execute(sql, limits, false)
    }
    fn canceller(&self) -> Cancel {
        let epoch = self.epoch.clone();
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}
