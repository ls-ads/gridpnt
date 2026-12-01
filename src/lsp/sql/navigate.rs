//! Definition, references, highlights and rename for the names a
//! statement binds itself: CTEs, table aliases, the columns of CTEs and
//! subqueries, select-list aliases and windows. (EDIT-005, D-052)
//!
//! Catalog tables and columns are not renamed (the statement does not own
//! them), but a table created by a `CREATE TABLE` or `CREATE VIEW` in the
//! same document is found as the definition of the name.

use std::ops::Range;

use super::catalog::Lookup;
use super::model::{self, ColumnUse, Model, Name, Resolved, Source};
use super::profile::{Case, Profile};
use super::service::{Stmt, statement_at, statements};
use crate::lsp::service::{Edit, Highlight, Query};

/// A name the statement binds.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Binding {
    Cte(usize),
    /// A relation's alias: scope and relation.
    Relation(usize, usize),
    /// Column `n` of a CTE.
    CteColumn(usize, usize),
    /// Column `n` of a subquery in `FROM`.
    QueryColumn(usize, usize),
    /// An alias in a select list, named again in `ORDER BY` and its kin.
    Output(usize, usize),
    Window(usize, String),
}

/// One place a binding is written.
#[derive(Debug, Clone)]
struct Occurrence {
    range: Range<usize>,
    definition: bool,
    quoted: bool,
    /// A select item without an alias that defines a column: renaming it
    /// adds an alias after `expr` instead of changing what it reads.
    add_alias: Option<Range<usize>>,
}

struct Here<'a> {
    statement: Stmt<'a>,
    model: Model,
    lookup: Lookup<'a>,
}

impl<'a> Here<'a> {
    fn of(q: &'a Query<'_>, at: usize) -> Option<(Here<'a>, usize)> {
        let statement = statement_at(q, at)?;
        let rel = at - statement.start;
        Some((
            Here {
                model: statement.model(),
                statement,
                lookup: Lookup::cached_or_local(q.catalog),
            },
            rel,
        ))
    }

    fn binding_at(&self, rel: usize) -> Option<Binding> {
        let m = &self.model;
        if let Some(cte) = m.cte_at(rel) {
            return Some(Binding::Cte(cte));
        }
        for (s, scope) in m.scopes.iter().enumerate() {
            for (r, relation) in scope.relations.iter().enumerate() {
                if relation.alias.as_ref().is_some_and(|a| model::contains(&a.range, rel)) {
                    return Some(Binding::Relation(s, r));
                }
            }
            for (o, output) in scope.outputs.iter().enumerate() {
                if output.aliased && output.name.as_ref().is_some_and(|n| model::contains(&n.range, rel)) {
                    return Some(self.output_binding(s, o));
                }
                if let Some(star) = &output.star
                    && let Some(qualifier) = star.last()
                    && model::contains(&qualifier.range, rel)
                {
                    return self.qualifier_binding(Some(s), star);
                }
            }
            if let Some(window) = scope.windows.iter().find(|w| model::contains(&w.range, rel)) {
                return Some(Binding::Window(s, window.text.to_lowercase()));
            }
        }
        for (c, cte) in m.ctes.iter().enumerate() {
            if let Some(i) = cte.columns.iter().position(|n| model::contains(&n.range, rel)) {
                return Some(Binding::CteColumn(c, i));
            }
        }
        if let Some(window) = m.windows.iter().find(|w| model::contains(&w.name.range, rel)) {
            let scope = self.window_scope(window.scope, &window.name.text)?;
            return Some(Binding::Window(scope, window.name.text.to_lowercase()));
        }
        let column = m
            .columns
            .iter()
            .find(|c| c.parts.iter().any(|p| model::contains(&p.range, rel)))?;
        let index = column.parts.iter().position(|p| model::contains(&p.range, rel))?;
        if index + 1 < column.parts.len() {
            return self.qualifier_binding(column.scope, &column.parts[..=index]);
        }
        self.column_binding(column)
    }

    /// What a qualifier (`o` in `o.total`) names.
    fn qualifier_binding(&self, scope: Option<usize>, qualifier: &[Name]) -> Option<Binding> {
        let (s, r) = self.model.relation_for(scope, qualifier)?;
        let relation = &self.model.scopes[s].relations[r];
        match (&relation.alias, &relation.source) {
            (Some(_), _) => Some(Binding::Relation(s, r)),
            (None, Source::Cte(cte)) => Some(Binding::Cte(*cte)),
            _ => None,
        }
    }

    /// What the column a reference reads is, if the statement binds it.
    fn column_binding(&self, column: &ColumnUse) -> Option<Binding> {
        match self.model.resolve(column.scope, &column.parts, &self.lookup) {
            Resolved::Column {
                scope,
                relation,
                column,
            } => {
                let relation = &self.model.scopes[scope].relations[relation];
                match relation.source {
                    Source::Cte(cte) => {
                        let index = self
                            .model
                            .cte_columns(cte, &self.lookup)
                            .list
                            .iter()
                            .position(|c| c.name.eq_ignore_ascii_case(&column.name))?;
                        Some(Binding::CteColumn(cte, index))
                    }
                    Source::Query(query) => {
                        let index = self
                            .model
                            .query_columns(query, &self.lookup)
                            .list
                            .iter()
                            .position(|c| c.name.eq_ignore_ascii_case(&column.name))?;
                        Some(Binding::QueryColumn(query, index))
                    }
                    _ => None,
                }
            }
            Resolved::Alias { scope, output } => Some(self.output_binding(scope, output)),
            Resolved::Unknown { .. } => None,
        }
    }

    /// A select item's alias: the column of the CTE or subquery the select
    /// is the body of, or an alias of its own.
    fn output_binding(&self, scope: usize, output: usize) -> Binding {
        let m = &self.model;
        if let Some(query) = m.queries.iter().position(|q| q.first == Some(scope)) {
            if let Some(cte) = m
                .ctes
                .iter()
                .position(|c| c.query == Some(query) && c.columns.is_empty())
            {
                return Binding::CteColumn(cte, output);
            }
            let derived = m
                .scopes
                .iter()
                .any(|s| s.relations.iter().any(|r| r.source == Source::Query(query)));
            if derived {
                return Binding::QueryColumn(query, output);
            }
        }
        Binding::Output(scope, output)
    }

    /// The scope whose `WINDOW` clause defines `name`, seen from `scope`.
    fn window_scope(&self, scope: Option<usize>, name: &str) -> Option<usize> {
        self.model
            .chain(scope)
            .into_iter()
            .find(|&s| self.model.scopes[s].windows.iter().any(|w| w.is(name)))
    }

    /// Every place `binding` is written.
    fn occurrences(&self, binding: &Binding) -> Vec<Occurrence> {
        let m = &self.model;
        let mut out = Vec::new();
        let plain = |name: &Name, definition: bool| Occurrence {
            range: name.range.clone(),
            definition,
            quoted: name.quoted,
            add_alias: None,
        };
        match binding {
            Binding::Cte(cte) => {
                out.push(plain(&m.ctes[*cte].name, true));
                for table in m.tables.iter().filter(|t| t.cte == Some(*cte)) {
                    if let Some(last) = table.path.last() {
                        out.push(plain(last, false));
                    }
                }
                for (scope, parts) in self.qualifiers() {
                    if self.qualifier_binding(scope, &parts) == Some(binding.clone()) {
                        out.push(plain(parts.last().expect("a qualifier has a name"), false));
                    }
                }
            }
            Binding::Relation(s, r) => {
                if let Some(alias) = &m.scopes[*s].relations[*r].alias {
                    out.push(plain(alias, true));
                }
                for (scope, parts) in self.qualifiers() {
                    if self.qualifier_binding(scope, &parts) == Some(binding.clone()) {
                        out.push(plain(parts.last().expect("a qualifier has a name"), false));
                    }
                }
            }
            Binding::CteColumn(cte, index) => {
                let definition = &m.ctes[*cte];
                if let Some(name) = definition.columns.get(*index) {
                    out.push(plain(name, true));
                } else if let Some(query) = definition.query {
                    out.extend(self.output_definition(query, *index));
                }
                out.extend(self.column_references(binding));
            }
            Binding::QueryColumn(query, index) => {
                out.extend(self.output_definition(*query, *index));
                out.extend(self.column_references(binding));
            }
            Binding::Output(scope, output) => {
                if let Some(name) = &m.scopes[*scope].outputs[*output].name {
                    out.push(plain(name, true));
                }
                out.extend(self.column_references(binding));
            }
            Binding::Window(scope, name) => {
                for window in m.scopes[*scope].windows.iter().filter(|w| w.is(name)) {
                    out.push(plain(window, true));
                }
                for window in m.windows.iter().filter(|w| w.name.is(name)) {
                    if self.window_scope(window.scope, name) == Some(*scope) {
                        out.push(plain(&window.name, false));
                    }
                }
            }
        }
        out.sort_by_key(|o| o.range.start);
        out.dedup_by_key(|o| o.range.clone());
        out
    }

    /// Every qualifier written in the statement, with its scope: those of
    /// column references and of `t.*`.
    fn qualifiers(&self) -> Vec<(Option<usize>, Vec<Name>)> {
        let m = &self.model;
        let mut out: Vec<(Option<usize>, Vec<Name>)> = Vec::new();
        for column in &m.columns {
            for end in 1..column.parts.len() {
                out.push((column.scope, column.parts[..end].to_vec()));
            }
        }
        for (s, scope) in m.scopes.iter().enumerate() {
            for output in &scope.outputs {
                if let Some(star) = &output.star
                    && !star.is_empty()
                {
                    out.push((Some(s), star.clone()));
                }
            }
        }
        out
    }

    /// Where output `index` of `query` is defined: its alias, or the
    /// column it reads (renaming that adds an alias).
    fn output_definition(&self, query: usize, index: usize) -> Option<Occurrence> {
        let scope = self.model.queries[query].first?;
        let output = self.model.scopes[scope].outputs.get(index)?;
        let name = output.name.as_ref()?;
        Some(Occurrence {
            range: name.range.clone(),
            definition: true,
            quoted: name.quoted,
            add_alias: (!output.aliased).then(|| output.expr.clone()),
        })
    }

    /// The column references that read `binding`.
    fn column_references(&self, binding: &Binding) -> Vec<Occurrence> {
        self.model
            .columns
            .iter()
            .filter(|c| self.column_binding(c).as_ref() == Some(binding))
            .filter_map(|c| c.parts.last())
            .map(|name| Occurrence {
                range: name.range.clone(),
                definition: false,
                quoted: name.quoted,
                add_alias: None,
            })
            .collect()
    }
}

pub fn definition(q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
    let Some((here, rel)) = Here::of(q, at) else {
        return Vec::new();
    };
    if let Some(binding) = here.binding_at(rel) {
        return here
            .occurrences(&binding)
            .into_iter()
            .filter(|o| o.definition)
            .map(|o| here.statement.doc(o.range))
            .collect();
    }
    created_definition(q, &here, rel)
}

/// A table named in this statement that another statement of the document
/// creates.
fn created_definition(q: &Query<'_>, here: &Here<'_>, rel: usize) -> Vec<Range<usize>> {
    let Some(table) = here
        .model
        .tables
        .iter()
        .find(|t| t.cte.is_none() && t.path.iter().any(|p| model::contains(&p.range, rel)))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for statement in statements(q) {
        for (name, _) in statement.model().created {
            let same = name.len() >= table.path.len()
                && name[name.len() - table.path.len()..]
                    .iter()
                    .zip(&table.path)
                    .all(|(a, b)| a.is(&b.text));
            if same && let Some(last) = name.last() {
                out.push(statement.doc(last.range.clone()));
            }
        }
    }
    out
}

pub fn references(q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
    let Some((here, rel)) = Here::of(q, at) else {
        return Vec::new();
    };
    let Some(binding) = here.binding_at(rel) else {
        return Vec::new();
    };
    here.occurrences(&binding)
        .into_iter()
        .filter(|o| include_declaration || !o.definition)
        .map(|o| here.statement.doc(o.range))
        .collect()
}

pub fn highlights(q: &Query<'_>, at: usize) -> Vec<Highlight> {
    let Some((here, rel)) = Here::of(q, at) else {
        return Vec::new();
    };
    let Some(binding) = here.binding_at(rel) else {
        return Vec::new();
    };
    here.occurrences(&binding)
        .into_iter()
        .map(|o| Highlight {
            range: here.statement.doc(o.range),
            write: o.definition,
        })
        .collect()
}

pub fn prepare_rename(q: &Query<'_>, at: usize) -> Option<Range<usize>> {
    let (here, rel) = Here::of(q, at)?;
    let binding = here.binding_at(rel)?;
    let occurrence = here
        .occurrences(&binding)
        .into_iter()
        .find(|o| model::contains(&o.range, rel))?;
    Some(here.statement.doc(occurrence.range))
}

pub fn rename(profile: &Profile, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err("a name cannot be empty".into());
    }
    let Some((here, rel)) = Here::of(q, at) else {
        return Ok(Vec::new());
    };
    let Some(binding) = here.binding_at(rel) else {
        return Err("only CTEs, aliases and the columns a statement defines can be renamed".into());
    };
    let bare = renamed(profile, new_name);
    let quoted = quote(profile, new_name);
    Ok(here
        .occurrences(&binding)
        .into_iter()
        .map(|o| {
            let written = if o.quoted { quoted.clone() } else { bare.clone() };
            match o.add_alias {
                Some(expr) => Edit {
                    range: here.statement.doc(expr.end..expr.end),
                    new_text: format!(" AS {written}"),
                },
                None => Edit {
                    range: here.statement.doc(o.range),
                    new_text: written,
                },
            }
        })
        .collect())
}

/// `name` as the dialect writes it: bare when it can be, quoted otherwise.
pub fn quote_if_needed(profile: &Profile, name: &str) -> String {
    if let Some(bare) = profile.grammar.bare_name(name) {
        return if bare { name.to_string() } else { quote(profile, name) };
    }
    let plain = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain && !profile.is_reserved(name) {
        name.to_string()
    } else {
        quote(profile, name)
    }
}

/// A name typed for a rename, as the dialect writes it: bare when it
/// reads back as typed, quoted otherwise (CQL's `Ord`), but bare when
/// typed in lower case where bare names read in upper case (Snowflake's
/// `ord`), as its users write them.
fn renamed(profile: &Profile, name: &str) -> String {
    let written = quote_if_needed(profile, name);
    let upper = name.to_uppercase();
    if written != name && !name.chars().any(char::is_uppercase) && quote_if_needed(profile, &upper) == upper {
        return name.to_string();
    }
    written
}

/// A name the statement itself gives (an alias, a CTE, a column it
/// names) as the dialect may write it: bare when some case of it may
/// stand bare. The user's own bare `total` means what it says even where
/// a catalog name stored as `total` needs quotes (Snowflake's).
pub fn quote_local(profile: &Profile, name: &str) -> String {
    let bare = [name.to_string(), name.to_uppercase(), name.to_lowercase()]
        .iter()
        .any(|written| quote_if_needed(profile, written) == *written);
    if bare {
        name.to_string()
    } else {
        quote_if_needed(profile, name)
    }
}

/// `name` as the statement writes it: quoted if it was, otherwise as
/// `quote_local` would.
pub fn as_written(profile: &Profile, name: &Name) -> String {
    if name.quoted {
        quote(profile, &name.text)
    } else {
        quote_local(profile, &name.text)
    }
}

/// A name the catalog stores, as the dialect must write it to name it:
/// quoted where `quote_if_needed` quotes it, and in a dialect that folds
/// unquoted names to one case (`Grammar::unquoted_case`), also where it
/// has letters of the other.
pub fn catalog_name(profile: &Profile, name: &str) -> String {
    let other_case = match profile.grammar.unquoted_case() {
        Some(Case::Upper) => name.chars().any(char::is_lowercase),
        Some(Case::Lower) => name.chars().any(char::is_uppercase),
        _ => false,
    };
    if other_case {
        quote(profile, name)
    } else {
        quote_if_needed(profile, name)
    }
}

/// `name`, written without quotes, in the dialect's quotes so that it
/// still names the same thing: in the case the dialect folds it to.
pub fn quote_as_read(profile: &Profile, name: &str) -> String {
    match profile.grammar.unquoted_case() {
        Some(Case::Upper) => quote(profile, &name.to_uppercase()),
        Some(Case::Lower) => quote(profile, &name.to_lowercase()),
        _ => quote(profile, name),
    }
}

/// `name` in the dialect's quotes, a quote inside doubled.
pub fn quote(profile: &Profile, name: &str) -> String {
    let (open, close) = profile.style.quote;
    let doubled: String = [close, close].iter().collect();
    format!("{open}{}{close}", name.replace(close, &doubled))
}
