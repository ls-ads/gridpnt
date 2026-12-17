//! The questions SQL features ask of the catalog: the columns of a table,
//! the names under a path, the cards hover shows. (EDIT-003)
//!
//! Requests never wait on a database for more than the catalog's own
//! bounded fetch: columns not cached are fetched only where `Fetch` says
//! (completion and hover, as before M5); diagnostics and inlay hints read
//! the cache alone.

use super::model::{self, Column};
use crate::backend::{CatalogNode, NodeKind};
use crate::lsp::catalog::{Fetch, Rank, View};
use crate::lsp::complete::{MAX_COMPLETIONS, best, kind_label, match_rank, node_kind};
use crate::lsp::service::{Completion, CompletionKind};
use crate::lsp::words;

/// How a dialect writes a name in a query: as it is, or quoted its way
/// (`"sales-2026"`, `` `travel-sample` ``).
pub type Write<'a> = &'a dyn Fn(&str) -> String;

/// A completion of `name`, written the dialect's way, when the name
/// matches `prefix`; an editor filters a quoted one by the name itself.
pub fn name_candidate(
    name: &str,
    kind: CompletionKind,
    detail: String,
    prefix: &str,
    write: Write<'_>,
) -> Option<Completion> {
    let rank = match_rank(name, prefix)?;
    let label = write(name);
    Some(Completion {
        filter_text: (label != name).then(|| name.to_string()),
        label,
        kind,
        detail,
        rank,
        snippet: None,
    })
}

/// Most columns shown in one table's hover card.
pub const MAX_HOVER_COLUMNS: usize = 40;

/// The catalog as one request sees it, and how far it may fetch.
pub struct Lookup<'a> {
    pub view: &'a View,
    pub fetch: Fetch,
}

impl<'a> Lookup<'a> {
    pub fn new(view: &'a View, fetch: Fetch) -> Self {
        Lookup { view, fetch }
    }

    /// The cache alone, or for a local file (which answers at once) a
    /// fetch: for requests that must stay quick.
    pub fn cached_or_local(view: &'a View) -> Self {
        let local = view.source().is_some_and(|source| source.is_local());
        Lookup {
            view,
            fetch: if local { Fetch::Always } else { Fetch::Never },
        }
    }

    pub fn is_local(&self) -> bool {
        self.view.source().is_some_and(|source| source.is_local())
    }

    /// The catalog path of a table named `written`: the cached path that
    /// matches it in any case, or, for a name not found where written, the
    /// one table of that name the cache knows anywhere (`orders` for
    /// `main.sales.orders`).
    pub fn table_path(&self, written: &[String]) -> Vec<String> {
        let canonical = self.view.canonical(written);
        if self.view.cached(&canonical).is_some() {
            return canonical;
        }
        let Some(last) = written.last() else {
            return canonical;
        };
        if let Some(stem) = last.strip_suffix('*') {
            return self
                .wildcard_path(&written[..written.len() - 1], stem)
                .unwrap_or(canonical);
        }
        // A name may also say more than the catalog holds above it:
        // BigQuery's project before the dataset, Redshift's database before
        // the schema.
        let matching: Vec<Vec<String>> = self
            .view
            .relation_paths(last)
            .into_iter()
            .filter(|path| ends_with(path, written) || ends_with(written, path))
            .collect();
        match matching.as_slice() {
            [only] => only.clone(),
            _ => canonical,
        }
    }

    /// The first table BigQuery's wildcard `stem*` matches in `container`
    /// (or in the part of it the catalog holds), whose columns stand for
    /// every table it matches.
    fn wildcard_path(&self, container: &[String], stem: &str) -> Option<Vec<String>> {
        let stem = stem.to_lowercase();
        (0..=container.len()).find_map(|skip| {
            let parent = self.view.canonical(&container[skip..]);
            let listing = self.view.cached(&parent)?;
            let mut names: Vec<&CatalogNode> = listing
                .iter()
                .filter(|n| matches!(n.kind, NodeKind::Table | NodeKind::View))
                .filter(|n| n.name.to_lowercase().starts_with(&stem))
                .collect();
            names.sort_by(|a, b| a.name.cmp(&b.name));
            let first = names.first()?;
            Some(parent.iter().cloned().chain([first.name.clone()]).collect())
        })
    }

    /// The catalog's entries at `path`, fetched as this lookup allows.
    pub fn children(&self, path: &[String]) -> Vec<CatalogNode> {
        self.view.children(path, self.fetch)
    }

    /// The node at `path`, from its parent's cached listing.
    pub fn node(&self, path: &[String]) -> Option<CatalogNode> {
        let (name, parent) = path.split_last()?;
        self.view.cached_child(parent, name, false).cloned()
    }
}

impl model::Catalog for Lookup<'_> {
    fn columns(&self, path: &[String]) -> Option<Vec<Column>> {
        let resolved = self.table_path(path);
        let listing = self.view.listing(&resolved, self.fetch)?;
        let columns: Vec<Column> = listing
            .iter()
            .filter(|n| n.kind == NodeKind::Column)
            .map(|n| Column {
                name: n.name.clone(),
                detail: n.detail.clone(),
                def: None,
            })
            .collect();
        // A table always has columns: none means they are not known yet.
        (!columns.is_empty()).then_some(columns)
    }
}

/// Whether `path` ends with `tail`, in any case.
pub fn ends_with(path: &[String], tail: &[String]) -> bool {
    path.len() >= tail.len()
        && path[path.len() - tail.len()..]
            .iter()
            .zip(tail)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// The names under the catalog path `chain` matching `prefix` (`main.` or
/// `main.sales.ord`); true when more matched than fit.
pub fn complete_path(
    lookup: &Lookup<'_>,
    chain: &[String],
    prefix: &str,
    write: Write<'_>,
    out: &mut Vec<Completion>,
) -> bool {
    let view = lookup.view;
    // A local file is always listed; a remote one only for a path already
    // shown in its parent, or a table the connection knows.
    let resolved = view.canonical(chain);
    let fetch = if lookup.is_local() || view.is_cached_child(&resolved) {
        Fetch::Always
    } else {
        Fetch::IfRelation
    };
    let Some(listing) = view.listing(&resolved, fetch) else {
        return false;
    };
    let (found, more) = best(listing.iter(), |node: &CatalogNode| &node.name, prefix);
    for (rank, node) in found {
        let label = write(&node.name);
        out.push(Completion {
            filter_text: (label != node.name).then(|| node.name.clone()),
            label,
            kind: node_kind(node.kind),
            detail: detail_of(node),
            rank,
            snippet: None,
        });
    }
    more
}

/// Tables for `FROM` and its kin: the catalog's top level, and tables and
/// views anywhere in it, so `FROM ord` offers `main.sales.orders` without
/// typing `main.sales.` first. True when more matched than fit.
pub fn complete_tables(
    lookup: &Lookup<'_>,
    prefix: &str,
    write: Write<'_>,
    out: &mut Vec<Completion>,
    indexed_root: bool,
) -> bool {
    // The relation index already covers cached root tables and views. For
    // flat catalogs, avoid cloning and formatting all of them before the
    // bounded index lookup. Still offer databases and other containers.
    // A listing fetched during this request isn't in this View's index.
    let indexed = indexed_root && lookup.view.cached(&[]).is_some();
    if let Some(nodes) = lookup.view.listing(&[], Fetch::Always) {
        for node in nodes.iter() {
            if indexed && matches!(node.kind, NodeKind::Table | NodeKind::View) {
                continue;
            }
            out.extend(name_candidate(
                &node.name,
                node_kind(node.kind),
                detail_of(node),
                prefix,
                write,
            ));
        }
    }
    let (hits, more) = lookup.view.search_relations(prefix, MAX_COMPLETIONS);
    for hit in hits {
        let qualified = hit.path.join(".");
        let label: Vec<String> = hit.path.iter().map(|part| write(part)).collect();
        let label = label.join(".");
        let filter_text = if qualified != hit.node.name {
            Some(format!("{} {qualified}", hit.node.name))
        } else {
            (label != qualified).then(|| qualified.clone())
        };
        out.push(Completion {
            label,
            kind: node_kind(hit.node.kind),
            detail: detail_of(&hit.node),
            filter_text,
            rank: match hit.rank {
                Rank::Exact | Rank::Prefix => 0,
                Rank::Substring => 1,
                Rank::Subsequence => 2,
            },
            snippet: None,
        });
    }
    more
}

/// The catalog's top level, as completion offers it where no table is in
/// scope yet.
pub fn complete_root(lookup: &Lookup<'_>, prefix: &str, write: Write<'_>, out: &mut Vec<Completion>) {
    for node in lookup.view.children(&[], Fetch::Always) {
        out.extend(name_candidate(
            &node.name,
            node_kind(node.kind),
            kind_label(node.kind).to_string(),
            prefix,
            write,
        ));
    }
}

fn detail_of(node: &CatalogNode) -> String {
    if node.detail.is_empty() {
        kind_label(node.kind).to_string()
    } else {
        node.detail.clone()
    }
}

/// A column's card: `**column** `name` (`type`) — in `table``.
pub fn column_card(name: &str, detail: &str, table: &str) -> String {
    let type_part = if detail.is_empty() {
        String::new()
    } else {
        format!(" (`{detail}`)")
    };
    format!("**column** `{name}`{type_part} — in `{table}`")
}

/// A table or view's card: its kind, name, description and columns.
pub fn relation_card(lookup: &Lookup<'_>, path: &[String], alias: Option<&str>) -> Option<String> {
    let columns: Vec<CatalogNode> = lookup
        .view
        .children(path, Fetch::Always)
        .into_iter()
        .filter(|n| n.kind == NodeKind::Column)
        .collect();
    let node = lookup.node(path);
    if columns.is_empty() && node.is_none() {
        return None;
    }
    let kind = node.as_ref().map_or("table", |n| kind_label(n.kind));
    let mut md = match alias {
        Some(a) if !path.last().is_some_and(|last| last.eq_ignore_ascii_case(a)) => {
            format!("**{kind}** `{}` *(alias `{a}`)*", path.join("."))
        }
        _ => format!("**{kind}** `{}`", path.join(".")),
    };
    if let Some(node) = node
        && !node.detail.is_empty()
    {
        md.push_str(&format!("\n\n{}", node.detail));
    }
    push_columns(&mut md, columns.iter().map(|c| (c.name.as_str(), c.detail.as_str())));
    Some(md.trim_end().to_string())
}

/// Columns as a hover card's list, at most `MAX_HOVER_COLUMNS`.
pub fn push_columns<'a>(md: &mut String, columns: impl ExactSizeIterator<Item = (&'a str, &'a str)>) {
    let total = columns.len();
    if total == 0 {
        return;
    }
    md.push_str("\n\n");
    for (name, detail) in columns.take(MAX_HOVER_COLUMNS) {
        if detail.is_empty() {
            md.push_str(&format!("- `{name}`\n"));
        } else {
            md.push_str(&format!("- `{name}`: `{detail}`\n"));
        }
    }
    if total > MAX_HOVER_COLUMNS {
        md.push_str(&format!(
            "\n*… and {}*",
            words::count(total - MAX_HOVER_COLUMNS, "more column", "more columns")
        ));
    }
}

/// The card of whatever the catalog holds at `path`: a catalog, schema,
/// table, view or column.
pub fn object_card(lookup: &Lookup<'_>, path: &[String]) -> Option<String> {
    let (name, parent) = path.split_last()?;
    let fetch = if parent.is_empty() { Fetch::Always } else { Fetch::Never };
    let Some(node) = lookup
        .view
        .children(parent, fetch)
        .into_iter()
        .find(|n| n.name.eq_ignore_ascii_case(name))
    else {
        // A table can be described from its columns even when its schema
        // has not been listed.
        let known = lookup.view.cached(path).is_some() || !lookup.view.children(path, Fetch::IfRelation).is_empty();
        return if known { relation_card(lookup, path, None) } else { None };
    };
    match node.kind {
        NodeKind::Table | NodeKind::View => relation_card(lookup, path, None),
        NodeKind::Column => Some(column_card(&node.name, &node.detail, &parent.join("."))),
        NodeKind::Catalog | NodeKind::Schema => {
            let mut md = format!("**{}** `{}`", kind_label(node.kind), path.join("."));
            if !node.detail.is_empty() {
                md.push_str(&format!("\n\n{}", node.detail));
            }
            if let Some(children) = lookup.view.cached(path) {
                md.push_str(&format!("\n\n*{} cached entries*", children.len()));
            }
            Some(md)
        }
    }
}

/// A column of a catalog table, as completion offers it.
pub fn column_completion(column: &Column, tag: &str, prefix: &str, write: Write<'_>) -> Option<Completion> {
    let detail = if column.detail.is_empty() {
        tag.to_string()
    } else {
        format!("{} ({tag})", column.detail)
    };
    name_candidate(&column.name, CompletionKind::Field, detail, prefix, write)
}
