//! The SQL engine's own diagnostics: syntax errors, and tables and
//! columns the catalog does not have. (EDIT-005, EDIT-007, D-052)
//!
//! A syntax error is the first problem the parser found in a statement;
//! what follows it is usually a consequence. A name is reported unknown
//! only when the cached catalog lists everything it could be (the schema a
//! qualified table is in, every schema for an unqualified one, a table's
//! columns), never from a fetch, and never for the engine's own tables or
//! for tables the document creates. The guard's verdict is the server's to
//! report, not repeated here.

use std::cell::OnceCell;

use super::catalog::{self, Lookup};
use super::grammar::expr::is_unit;
use super::model::{ColumnUse, Model, Name, Resolved, TableUse};
use super::profile::Profile;
use super::service::{Stmt, statements};
use crate::backend::NodeKind;
use crate::lsp::catalog::{Fetch, View};
use crate::lsp::service::{Diagnostic, Query, Severity};

/// Most containers walked to find whether the whole catalog is cached.
const MAX_CONTAINERS: usize = 10_000;

pub fn diagnostics(profile: &'static Profile, q: &Query<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let all: Vec<Stmt<'_>> = statements(q).collect();
    for statement in &all {
        if let Some(error) = statement.errors.first() {
            out.push(Diagnostic {
                range: statement.doc(error.range.clone()),
                severity: Severity::Error,
                message: error.message.clone(),
                code: Some("syntax".into()),
            });
        }
    }
    if q.catalog.source().is_some() {
        let mut names = Names {
            profile,
            view: q.catalog,
            lookup: Lookup::new(q.catalog, Fetch::Never),
            complete: OnceCell::new(),
            created: Vec::new(),
        };
        let models: Vec<Model> = all.iter().map(Stmt::model).collect();
        for model in &models {
            for (name, _) in &model.created {
                names.created.push(name.iter().map(|n| n.text.clone()).collect());
            }
        }
        for (statement, model) in all.iter().zip(&models) {
            if q.cancel.is_cancelled() {
                break;
            }
            names.check(statement, model, &mut out);
        }
    }
    out
}

struct Names<'a> {
    profile: &'static Profile,
    view: &'a View,
    lookup: Lookup<'a>,
    /// Whether every schema is cached, worked out once.
    complete: OnceCell<bool>,
    /// Tables and views the document creates.
    created: Vec<Vec<String>>,
}

impl Names<'_> {
    fn check(&self, statement: &Stmt<'_>, model: &Model, out: &mut Vec<Diagnostic>) {
        for table in &model.tables {
            if table.cte.is_none()
                && let Some(message) = self.table_problem(table)
            {
                let first = &table.path[0];
                let last = &table.path[table.path.len() - 1];
                out.push(Diagnostic {
                    range: statement.doc(first.range.start..last.range.end),
                    severity: Severity::Warning,
                    message,
                    code: Some("unknown-table".into()),
                });
            }
        }
        for column in &model.columns {
            if let Some(message) = self.column_problem(model, column) {
                let last = column.parts.last().expect("a column has a name");
                out.push(Diagnostic {
                    range: statement.doc(last.range.clone()),
                    severity: Severity::Warning,
                    message,
                    code: Some("unknown-column".into()),
                });
            }
        }
    }

    fn is_system(&self, path: &[String]) -> bool {
        path.iter().any(|part| {
            let lower = part.to_lowercase();
            self.profile.system_names.iter().any(|system| {
                if system.ends_with('_') {
                    lower.starts_with(system)
                } else {
                    lower == *system
                }
            })
        })
    }

    fn table_problem(&self, table: &TableUse) -> Option<String> {
        let written: Vec<String> = table.path.iter().map(|n| n.text.clone()).collect();
        if written.iter().any(String::is_empty) || self.is_system(&written) {
            return None;
        }
        // BigQuery's wildcard table (`events_*`) names every table it matches.
        if written.last().is_some_and(|last| last.ends_with('*')) {
            return None;
        }
        if self
            .created
            .iter()
            .any(|name| catalog::ends_with(name, &written) || catalog::ends_with(&written, name))
        {
            return None;
        }
        let last = written.last()?;
        let known = self
            .view
            .relation_paths(last)
            .iter()
            .any(|path| catalog::ends_with(path, &written));
        if known {
            return None;
        }
        match written.split_last() {
            Some((name, container)) if !container.is_empty() => {
                let container = self.view.canonical(container);
                let listing = self.view.cached(&container)?;
                // The container is listed: it holds no table of that name.
                if listing.iter().any(|n| n.name.eq_ignore_ascii_case(name)) {
                    return None;
                }
                Some(format!("no table or view `{name}` in `{}`", container.join(".")))
            }
            _ => self
                .whole_catalog_cached()
                .then(|| format!("unknown table or view `{last}`")),
        }
    }

    /// Whether every catalog and schema is listed in the cache, so a table
    /// named without its schema is surely not there when none matches.
    fn whole_catalog_cached(&self) -> bool {
        *self.complete.get_or_init(|| {
            let mut pending = vec![Vec::<String>::new()];
            let mut seen = 0;
            while let Some(path) = pending.pop() {
                seen += 1;
                if seen > MAX_CONTAINERS {
                    return false;
                }
                let Some(listing) = self.view.cached(&path) else {
                    return false;
                };
                for node in listing.iter() {
                    if matches!(node.kind, NodeKind::Catalog | NodeKind::Schema) {
                        let mut child = path.clone();
                        child.push(node.name.clone());
                        pending.push(child);
                    }
                }
            }
            true
        })
    }

    fn column_problem(&self, model: &Model, column: &ColumnUse) -> Option<String> {
        let chain = model.chain(column.scope);
        // Nothing in scope: a value with no table to read (`SELECT a`, a
        // setting) is not checked.
        if chain.iter().all(|&s| model.scopes[s].relations.is_empty()) {
            return None;
        }
        if let [single] = column.parts.as_slice()
            && self.is_free_word(model, column, single)
        {
            return None;
        }
        match model.resolve(column.scope, &column.parts, &self.lookup) {
            Resolved::Unknown { complete: true } => {
                let (name, qualifier) = column.parts.split_last()?;
                Some(match qualifier {
                    [] => format!("unknown column `{}`", name.text),
                    _ => {
                        let shown: Vec<&str> = qualifier.iter().map(|n| n.text.as_str()).collect();
                        format!("no column `{}` in `{}`", name.text, shown.join("."))
                    }
                })
            }
            _ => None,
        }
    }

    /// Words that stand where a column would without being one: the
    /// engine's own columns (`rowid`), date parts (`DAY` in `DATEDIFF`),
    /// a table named as a whole row, and lambda parameters.
    fn is_free_word(&self, model: &Model, column: &ColumnUse, name: &Name) -> bool {
        let lower = name.text.to_lowercase();
        self.profile.pseudo_columns.contains(&lower.as_str())
            || (!name.quoted && (is_unit(&name.text) || self.profile.is_bare_function(&name.text)))
            || model.relation_named(column.scope, &name.text).is_some()
            || model.bound.iter().any(|(range, bound)| {
                range.start <= name.range.start && name.range.end <= range.end && bound.is(&name.text)
            })
    }
}
