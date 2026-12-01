//! The catalog names a JSON statement can use: the collections (tables,
//! indexes, databases, key prefixes, nodes) at the top of its catalog, and
//! the fields of the one it reads. (EDIT-003)
//!
//! MongoDB's catalog has databases above its collections; a statement names
//! its database with `$db`, or else reads the connection's own, which the
//! language server does not know, so every cached database is looked in.

use super::lang::mql;
use super::stmt::{Stmt, top_string};
use super::tree::{self, Value};
use crate::backend::{CatalogNode, NodeKind};
use crate::lsp::catalog::{Fetch, View};

/// A name at the top of the catalog, with the path of the listing it is in.
#[derive(Debug, Clone)]
pub struct Named {
    pub node: CatalogNode,
    /// The listing it is in: `[]`, or `[database]` for MongoDB.
    pub parent: Vec<String>,
}

fn is_mongo(stmt: &Stmt<'_>) -> bool {
    std::ptr::eq(stmt.language, &mql::LANGUAGE)
}

/// The database a MongoDB command document names with `$db`.
pub fn mongo_database(stmt: &Stmt<'_>) -> Option<String> {
    top_string(stmt, crate::guard::mql::DATABASE_KEY)
}

/// The collection a statement reads: the shell command's, or the command
/// document's target.
pub fn collection(stmt: &Stmt<'_>) -> Option<String> {
    if !is_mongo(stmt) {
        return stmt
            .language
            .container_key
            .and_then(|key| top_string(stmt, key))
            .map(|name| match stmt.language.container {
                // A Realtime Database path's first key is what the catalog lists.
                "node" => name.split('/').next().unwrap_or("").to_string(),
                _ => name,
            });
    }
    match tree::top(stmt.tree())? {
        Value::Node(node) if node.item.kind == super::lexer::SHELL => tree::shell(node).collection(),
        value => {
            let object = value.object()?;
            let first = tree::members(object).into_iter().next()?;
            let command = first.name()?;
            let takes_collection = mql::COMMANDS
                .iter()
                .any(|c| c.name == command && matches!(c.target, super::schema::Shape::Text(_)));
            takes_collection.then(|| first.value?.string()).flatten()
        }
    }
}

/// The databases at the top of MongoDB's catalog.
fn databases(view: &View, fetch: Fetch) -> Vec<String> {
    view.children(&[], fetch)
        .into_iter()
        .filter(|node| node.kind == NodeKind::Schema)
        .map(|node| node.name)
        .collect()
}

/// The collections (or tables, indexes ...) a statement may name.
pub fn containers(view: &View, stmt: &Stmt<'_>, fetch: Fetch) -> Vec<Named> {
    if !is_mongo(stmt) {
        return view
            .children(&[], fetch)
            .into_iter()
            .map(|node| Named {
                node,
                parent: Vec::new(),
            })
            .collect();
    }
    let in_database = |database: &str, fetch: Fetch| {
        let parent = vec![database.to_string()];
        view.children(&parent, fetch)
            .into_iter()
            .map(|node| Named {
                node,
                parent: parent.clone(),
            })
            .collect::<Vec<_>>()
    };
    if let Some(database) = mongo_database(stmt) {
        return in_database(&database, fetch);
    }
    let all = databases(view, fetch);
    match all.as_slice() {
        [only] => in_database(only, fetch),
        _ => all.iter().flat_map(|db| in_database(db, Fetch::Never)).collect(),
    }
}

/// The fields of what a statement reads, as the catalog holds them.
pub fn fields(view: &View, stmt: &Stmt<'_>, fetch: Fetch) -> Vec<CatalogNode> {
    if stmt.language.container_key.is_none() && !is_mongo(stmt) {
        // etcd's catalog holds keys, whose columns are fixed.
        return Vec::new();
    }
    let named = collection(stmt);
    let listed = containers(view, stmt, if named.is_some() { Fetch::Never } else { fetch });
    let paths: Vec<Vec<String>> = match &named {
        Some(name) => {
            let mut found: Vec<Vec<String>> = listed.iter().filter(|n| &n.node.name == name).map(path_of).collect();
            if found.is_empty() {
                // Not listed yet: in its only database, or at the top.
                let mut path = if is_mongo(stmt) {
                    match mongo_database(stmt).map(|db| vec![db]).or_else(|| {
                        let all = databases(view, Fetch::Never);
                        (all.len() == 1).then_some(all)
                    }) {
                        Some(parent) => parent,
                        None => return Vec::new(),
                    }
                } else {
                    Vec::new()
                };
                path.push(name.clone());
                found.push(path);
            }
            found.truncate(1);
            found
        }
        None if listed.len() == 1 => vec![path_of(&listed[0])],
        // Not named: the fields of every collection already listed.
        None => listed.iter().map(path_of).collect(),
    };
    let one = paths.len() == 1;
    let mut out: Vec<CatalogNode> = Vec::new();
    for path in paths {
        let nodes = view.children(&path, if one { fetch } else { Fetch::Never });
        for node in nodes {
            if node.kind == NodeKind::Column && !out.iter().any(|seen| seen.name == node.name) {
                out.push(node);
            }
        }
    }
    out
}

fn path_of(named: &Named) -> Vec<String> {
    let mut path = named.parent.clone();
    path.push(named.node.name.clone());
    path
}

/// Whether `name` is missing from a cached listing that would hold it,
/// and if so what kind of name it should have been: only a complete,
/// cached listing can say a name does not exist.
pub fn unknown_container(view: &View, stmt: &Stmt<'_>, name: &str) -> Option<&'static str> {
    match stmt.language.container {
        // etcd prefixes and keys are anything at all.
        "key" => return None,
        // A Realtime Database path is checked by its first key.
        "node" => {
            let first = name.split('/').next().unwrap_or("");
            let listing = view.cached(&[])?;
            return (!first.is_empty() && !listing.iter().any(|n| n.name == first)).then_some("node");
        }
        _ => {}
    }
    if !is_mongo(stmt) {
        let listing = view.cached(&[])?;
        return (!listing.iter().any(|n| n.name == name)).then_some(stmt.language.container);
    }
    let parents: Vec<Vec<String>> = match mongo_database(stmt) {
        Some(database) => vec![vec![database]],
        None => {
            let all = view.cached(&[])?;
            all.iter()
                .filter(|n| n.kind == NodeKind::Schema)
                .map(|n| vec![n.name.clone()])
                .collect()
        }
    };
    if parents.is_empty() {
        return None;
    }
    let mut every_listing_cached = true;
    for parent in &parents {
        match view.cached(parent) {
            Some(listing) if listing.iter().any(|n| n.name == name) => return None,
            Some(_) => {}
            None => every_listing_cached = false,
        }
    }
    every_listing_cached.then_some("collection")
}

/// What the catalog says about a container, for hover.
pub fn container_card(view: &View, stmt: &Stmt<'_>, name: &str) -> Option<String> {
    let named = containers(view, stmt, Fetch::Never)
        .into_iter()
        .find(|n| n.node.name == name)?;
    let mut card = format!("**{}** `{}`", stmt.language.container, name);
    if let [database] = named.parent.as_slice() {
        card.push_str(&format!(" in `{database}`"));
    }
    if !named.node.detail.is_empty() && named.node.detail != stmt.language.container {
        card.push_str(&format!("\n\n{}", named.node.detail));
    }
    let fields: Vec<CatalogNode> = view
        .cached(&path_of(&named))
        .map(|nodes| nodes.iter().filter(|n| n.kind == NodeKind::Column).cloned().collect())
        .unwrap_or_default();
    if !fields.is_empty() {
        card.push_str("\n\n");
        for field in fields.iter().take(40) {
            if field.detail.is_empty() {
                card.push_str(&format!("- `{}`\n", field.name));
            } else {
                card.push_str(&format!("- `{}`: {}\n", field.name, field.detail));
            }
        }
        if fields.len() > 40 {
            card.push_str(&format!("\n*… and {} more fields*", fields.len() - 40));
        }
    }
    Some(card.trim_end().to_string())
}

/// What the catalog says about a field, for hover.
pub fn field_card(view: &View, stmt: &Stmt<'_>, name: &str) -> Option<String> {
    let head = name.split('.').next().unwrap_or(name);
    let field = fields(view, stmt, Fetch::Never).into_iter().find(|f| f.name == head)?;
    let owner = collection(stmt).map(|c| format!(" — in `{c}`")).unwrap_or_default();
    Some(if field.detail.is_empty() {
        format!("**field** `{}`{owner}", field.name)
    } else {
        format!("**field** `{}` ({}){owner}", field.name, field.detail)
    })
}
