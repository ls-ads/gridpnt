//! Entity-relationship diagrams of chosen tables, written as Mermaid
//! `erDiagram` text from the keys the catalog declares. (MODEL-001)
//!
//! A diagram is made from what the catalog pane shows and nothing else:
//! each column's type, and the `pk`, `not null` and `fk -> target` marks
//! every backend writes into a column's detail. No query is run. Only the
//! tables in the diagram are described, so a huge catalog costs no more
//! than the tables asked for.
//!
//! Mermaid takes plain names as they are. Other table names are quoted. A
//! column's name and type cannot be quoted, so they are spelled with `_`
//! for each run of characters Mermaid refuses, and a column whose name had
//! to change keeps its real name in its comment.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

#[cfg(not(target_family = "wasm"))]
use crate::backend::Backend;
use crate::backend::{CatalogNode, NodeKind, Result};

/// The most tables one diagram takes. Past this a diagram stops being
/// readable, and describing the tables one at a time gets slow.
pub const MAX_TABLES: usize = 200;

/// Lists the catalog entries under a path, as `Backend::children` does.
pub type List<'a> = dyn FnMut(&[String]) -> Result<Vec<CatalogNode>> + 'a;

/// Which tables a diagram shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// These tables or views, by catalog path.
    Tables(Vec<Vec<String>>),
    /// Every table directly under this catalog path: a schema, or the top
    /// of a database that has no schemas. Views are left out.
    Schema(Vec<String>),
}

/// A finished diagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagram {
    /// The Mermaid text, ending in a line break.
    pub text: String,
    pub tables: usize,
    /// Lines drawn: one for each foreign key between two tables of the
    /// diagram.
    pub relationships: usize,
    /// Foreign keys that point at tables left out of the diagram. Their
    /// columns say where, instead of a line being drawn.
    pub outside: usize,
    /// Whether any table in the diagram declares a foreign key at all.
    pub declares_foreign_keys: bool,
}

impl Diagram {
    /// What the diagram holds, in a few words for the status line.
    pub fn summary(&self) -> String {
        let mut summary = count(self.tables, "table");
        if !self.declares_foreign_keys {
            summary.push_str(", no foreign keys declared");
            return summary;
        }
        let _ = write!(summary, ", {}", count(self.relationships, "relationship"));
        match self.outside {
            0 => {}
            1 => summary.push_str(", 1 foreign key to a table not shown"),
            n => {
                let _ = write!(summary, ", {n} foreign keys to tables not shown");
            }
        }
        summary
    }
}

/// `1 table`, `2 tables`.
fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// The diagram `gridpnt erd` prints: the tables `names`, dotted the way the
/// catalog's `y` key copies a path, looked up under `schema` when one is
/// given; or, with no names, every table in `schema`, or at the top of a
/// database that has no schemas. Each part of the catalog is listed once.
#[cfg(not(target_family = "wasm"))]
pub fn from_names(backend: &mut dyn Backend, schema: Option<&str>, names: &[String]) -> Result<Diagram> {
    from_names_listed(schema, names, &mut |path: &[String]| backend.children(path))
}

/// The same, reading the catalog through `children`: an agent's session
/// passes its own view of the catalog, so the diagram shows only what the
/// agent may see. (MODEL-001, AGENT-005)
pub fn from_names_listed(schema: Option<&str>, names: &[String], children: &mut List<'_>) -> Result<Diagram> {
    let mut listed: HashMap<Vec<String>, Vec<CatalogNode>> = HashMap::new();
    let mut list = |path: &[String]| -> Result<Vec<CatalogNode>> {
        if let Some(nodes) = listed.get(path) {
            return Ok(nodes.clone());
        }
        let nodes = children(path)?;
        listed.insert(path.to_vec(), nodes.clone());
        Ok(nodes)
    };
    let scope = scope_for(schema, names, &mut list)?;
    build(&scope, &mut list)
}

/// Draw the diagram for `scope`, reading the catalog through `list`.
pub fn build(scope: &Scope, list: &mut List<'_>) -> Result<Diagram> {
    let paths = match scope {
        Scope::Tables(paths) if paths.is_empty() => return Err("no tables to draw".into()),
        Scope::Tables(paths) if paths.len() > MAX_TABLES => {
            return Err(format!(
                "an ERD takes at most {MAX_TABLES} tables, and {} were asked for",
                paths.len()
            ));
        }
        Scope::Tables(paths) => paths.clone(),
        Scope::Schema(path) => tables_in(path, list)?,
    };
    let mut tables = Vec::with_capacity(paths.len());
    for path in paths {
        let nodes = list(&path).map_err(|error| format!("{}: {error}", path.join(".")))?;
        let columns = nodes
            .iter()
            .filter(|node| node.kind == NodeKind::Column)
            .map(Column::read)
            .collect();
        tables.push(Table { path, columns });
    }
    Ok(draw(&tables))
}

/// Turn what `gridpnt erd` was given into a scope.
fn scope_for(schema: Option<&str>, names: &[String], list: &mut List<'_>) -> Result<Scope> {
    let base = match schema {
        Some(schema) => find(&[], schema, list, is_container)?.ok_or_else(|| format!("no schema called {schema}"))?,
        None => Vec::new(),
    };
    if names.is_empty() {
        if schema.is_none() {
            let top = list(&[])?;
            if !top.iter().any(|node| node.kind == NodeKind::Table) {
                return Err(match some_containers(&[], &top).as_slice() {
                    [] => "the database has no tables".into(),
                    some => format!(
                        "name the tables to draw, or a schema with --schema ({})",
                        some.join(", ")
                    ),
                });
            }
        }
        return Ok(Scope::Schema(base));
    }
    if names.len() > MAX_TABLES {
        return Err(format!(
            "an ERD takes at most {MAX_TABLES} tables, and {} were named",
            names.len()
        ));
    }
    let mut paths: Vec<Vec<String>> = Vec::new();
    for name in names {
        let Some(path) = find(&base, name, list, is_relation)? else {
            return Err(match schema {
                Some(schema) => format!("no table or view called {name} in {schema}"),
                None if list(&[])?.iter().any(|node| is_container(node.kind)) => format!(
                    "no table or view called {name}; name it with its schema, as in schema.table, or use --schema"
                ),
                None => format!("no table or view called {name}"),
            });
        };
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    Ok(Scope::Tables(paths))
}

/// The path of the entry called `name` under `base`, where `name` is dotted
/// the way the catalog's `y` key copies a path. A name may hold dots
/// itself, so each level is matched against the names it lists rather than
/// split blindly: the whole of `name` first, then each container whose name
/// starts it, longest first.
fn find(base: &[String], name: &str, list: &mut List<'_>, wanted: fn(NodeKind) -> bool) -> Result<Option<Vec<String>>> {
    let nodes = list(base)?;
    if let Some(node) = nodes.iter().find(|node| node.name == name && wanted(node.kind)) {
        return Ok(Some(child_path(base, node)));
    }
    let mut steps: Vec<&CatalogNode> = nodes
        .iter()
        .filter(|node| is_container(node.kind) && node.has_children)
        .filter(|node| {
            name.strip_prefix(node.name.as_str())
                .is_some_and(|rest| rest.starts_with('.'))
        })
        .collect();
    steps.sort_by_key(|node| std::cmp::Reverse(node.name.len()));
    for node in steps {
        let rest = &name[node.name.len() + 1..];
        if let Some(found) = find(&child_path(base, node), rest, list, wanted)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// Every table directly under `path`, at most `MAX_TABLES` of them.
fn tables_in(path: &[String], list: &mut List<'_>) -> Result<Vec<Vec<String>>> {
    let nodes = list(path)?;
    let tables: Vec<Vec<String>> = nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Table)
        .map(|node| child_path(path, node))
        .collect();
    let place = if path.is_empty() {
        "the database".to_string()
    } else {
        path.join(".")
    };
    if tables.is_empty() {
        return Err(match some_containers(path, &nodes).first() {
            Some(example) => format!("{place} has no tables of its own; choose one of its schemas, such as {example}"),
            None => format!("{place} has no tables"),
        });
    }
    if tables.len() > MAX_TABLES {
        return Err(format!(
            "{place} has {} tables, more than the {MAX_TABLES} an ERD takes; name the ones you want with gridpnt erd",
            tables.len()
        ));
    }
    Ok(tables)
}

/// A few of the schemas (or other containers) in `nodes`, the listing of
/// `path`, as dotted paths to suggest.
fn some_containers(path: &[String], nodes: &[CatalogNode]) -> Vec<String> {
    let containers: Vec<String> = nodes
        .iter()
        .filter(|node| is_container(node.kind))
        .map(|node| child_path(path, node).join("."))
        .collect();
    let mut some: Vec<String> = containers.iter().take(5).cloned().collect();
    if containers.len() > some.len() {
        some.push("…".into());
    }
    some
}

fn child_path(base: &[String], node: &CatalogNode) -> Vec<String> {
    let mut path = base.to_vec();
    path.push(node.name.clone());
    path
}

fn is_container(kind: NodeKind) -> bool {
    matches!(kind, NodeKind::Catalog | NodeKind::Schema)
}

fn is_relation(kind: NodeKind) -> bool {
    matches!(kind, NodeKind::Table | NodeKind::View)
}

/// A table or view and its columns.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Table {
    path: Vec<String>,
    columns: Vec<Column>,
}

impl Table {
    /// The path of the schema (or other container) the table is in.
    fn container(&self) -> &[String] {
        &self.path[..self.path.len().saturating_sub(1)]
    }
}

/// A column, as far as the diagram needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Column {
    name: String,
    data_type: String,
    primary_key: bool,
    not_null: bool,
    /// Where its foreign keys point, as the catalog writes them: `table.column`,
    /// with the schema (and catalog) in front for a table elsewhere, or just
    /// `table` for its primary key.
    references: Vec<String>,
}

impl Column {
    /// Read a column from its catalog entry. Its detail is the type, then
    /// the marks every backend writes the same way and in this order:
    /// `integer pk not null fk -> customers.id, regions.code`.
    fn read(node: &CatalogNode) -> Column {
        // With no type the marks start the detail; give them their space.
        // A comment, which comes last, is never part of the diagram.
        let detail = format!(" {}", crate::backend::without_comment(&node.detail));
        let (marked, references): (&str, Vec<String>) = match detail.split_once(" fk -> ") {
            Some((marked, targets)) => (
                marked,
                targets
                    .split(", ")
                    .filter(|target| !target.is_empty())
                    .map(str::to_string)
                    .collect(),
            ),
            None => (detail.as_str(), Vec::new()),
        };
        // Athena follows the type with the column's comment.
        let marked = marked.split(" -- ").next().unwrap_or(marked);
        let (marked, not_null) = strip_mark(marked, " not null");
        let (data_type, primary_key) = strip_mark(marked, " pk");
        Column {
            name: node.name.clone(),
            data_type: data_type.trim().to_string(),
            primary_key,
            not_null,
            references,
        }
    }
}

fn strip_mark<'a>(text: &'a str, mark: &str) -> (&'a str, bool) {
    match text.strip_suffix(mark) {
        Some(rest) => (rest, true),
        None => (text, false),
    }
}

/// One foreign key between two tables of the diagram.
struct Link {
    parent: usize,
    child: usize,
    /// Each child column (by index) and the parent column it points at:
    /// `None` when the catalog names only the table, meaning its primary key.
    columns: Vec<(usize, Option<String>)>,
}

/// Write `tables` as a Mermaid `erDiagram`.
fn draw(tables: &[Table]) -> Diagram {
    let names = entity_names(tables);
    // For each table, each column's targets outside the diagram.
    let mut away: Vec<Vec<Vec<&str>>> = tables.iter().map(|t| vec![Vec::new(); t.columns.len()]).collect();
    let mut links: Vec<Link> = Vec::new();
    let mut outside = 0;
    for (child, table) in tables.iter().enumerate() {
        let first = links.len();
        for (column, col) in table.columns.iter().enumerate() {
            for target in &col.references {
                let Some((parent, key)) = resolve(target, table.container(), tables) else {
                    away[child][column].push(target);
                    outside += 1;
                    continue;
                };
                // The catalog lists each column's targets, not the keys they
                // belong to. Columns that point at different columns of one
                // table are read as one composite key; a column that points
                // at a column already taken starts another key, as two
                // addresses of one order would.
                let joins = links[first..]
                    .iter_mut()
                    .find(|link| link.parent == parent && link.columns.iter().all(|(c, k)| *c != column && *k != key));
                match joins {
                    Some(link) => link.columns.push((column, key)),
                    None => links.push(Link {
                        parent,
                        child,
                        columns: vec![(column, key)],
                    }),
                }
            }
        }
    }
    let declares_foreign_keys = tables
        .iter()
        .any(|table| table.columns.iter().any(|column| !column.references.is_empty()));

    let mut text = String::from("erDiagram\n");
    if !declares_foreign_keys {
        let which = if tables.len() == 1 {
            "this table"
        } else {
            "these tables"
        };
        let _ = writeln!(
            text,
            "    %% No foreign keys are declared on {which}, so no relationships are drawn."
        );
    } else if outside == 1 {
        text.push_str("    %% 1 foreign key points at a table outside this diagram; its column says where.\n");
    } else if outside > 1 {
        let _ = writeln!(
            text,
            "    %% {outside} foreign keys point at tables outside this diagram; their columns say where."
        );
    }
    for (index, table) in tables.iter().enumerate() {
        if table.columns.is_empty() {
            let _ = writeln!(text, "    {}", names[index]);
            continue;
        }
        let _ = writeln!(text, "    {} {{", names[index]);
        for (column, col) in table.columns.iter().enumerate() {
            text.push_str(&attribute(col, &away[index][column]));
        }
        text.push_str("    }\n");
    }
    for link in &links {
        text.push_str(&relationship(link, tables, &names));
    }
    Diagram {
        text,
        tables: tables.len(),
        relationships: links.len(),
        outside,
        declares_foreign_keys,
    }
}

/// One line inside an entity's block: `type name`, its keys, and a comment
/// with the column's real name when it had to be spelled differently, and
/// where its foreign keys point when that is outside the diagram.
fn attribute(column: &Column, away: &[&str]) -> String {
    let (name, renamed) = attribute_name(&column.name);
    let mut line = format!("        {} {name}", attribute_type(&column.data_type));
    match (column.primary_key, !column.references.is_empty()) {
        (true, true) => line.push_str(" PK, FK"),
        (true, false) => line.push_str(" PK"),
        (false, true) => line.push_str(" FK"),
        (false, false) => {}
    }
    let mut comment = Vec::new();
    if renamed {
        comment.push(column.name.clone());
    }
    if !away.is_empty() {
        comment.push(format!("-> {}", away.join(", ")));
    }
    if !comment.is_empty() {
        let _ = write!(line, " \"{}\"", quoted(&comment.join(" ")));
    }
    line.push('\n');
    line
}

/// A relationship line, parent first: `customers ||..o{ orders : "customer_id"`.
///
/// - The parent's end is exactly one (`||`) when every column of the key is
///   required, else zero or one (`|o`).
/// - The child's end is zero or one (`o|`) when the key is the child's whole
///   primary key, else zero or more (`o{`).
/// - The line is solid (identifying) when the key is part of the child's
///   primary key, else dashed.
fn relationship(link: &Link, tables: &[Table], names: &[String]) -> String {
    let child = &tables[link.child];
    let columns: Vec<&Column> = link.columns.iter().map(|(index, _)| &child.columns[*index]).collect();
    let required = columns.iter().all(|column| column.not_null || column.primary_key);
    let identifying = columns.iter().all(|column| column.primary_key);
    let primary_key_size = child.columns.iter().filter(|column| column.primary_key).count();
    let one_to_one = identifying && columns.len() == primary_key_size;
    let parent_end = if required { "||" } else { "|o" };
    let line = if identifying { "--" } else { ".." };
    let child_end = if one_to_one { "o|" } else { "o{" };
    let label: Vec<&str> = columns.iter().map(|column| column.name.as_str()).collect();
    format!(
        "    {} {parent_end}{line}{child_end} {} : \"{}\"\n",
        names[link.parent],
        names[link.child],
        quoted(&label.join(", "))
    )
}

/// Which table of the diagram `target` points at, and which of its columns.
/// A backend writes a table in the child's own schema bare (`customers.id`)
/// and any other with as much of its path as it takes (`sales.customers.id`),
/// though some always qualify it. Names may hold dots, so every way of
/// reading the target is tried: one whose column exists wins, then the most
/// qualified, then the table nearest the child.
fn resolve(target: &str, container: &[String], tables: &[Table]) -> Option<(usize, Option<String>)> {
    // How good a reading is: whether its column exists, how many parts of
    // the table's path it names, and how many it shares with the child's.
    type Score = (bool, usize, usize);
    let mut best: Option<(Score, usize, Option<&str>)> = None;
    for (index, table) in tables.iter().enumerate() {
        let near = table
            .container()
            .iter()
            .zip(container)
            .take_while(|(a, b)| a == b)
            .count();
        for start in 0..table.path.len() {
            let bare = start + 1 == table.path.len();
            if bare && table.container() != container {
                continue;
            }
            let reference = table.path[start..].join(".");
            let column = if target == reference {
                None
            } else if let Some(rest) = target
                .strip_prefix(reference.as_str())
                .and_then(|rest| rest.strip_prefix('.'))
            {
                Some(rest)
            } else {
                continue;
            };
            let exists = column.is_none_or(|name| table.columns.iter().any(|c| c.name == name));
            let score = (exists, table.path.len() - start, near);
            if best.as_ref().is_none_or(|(top, _, _)| score > *top) {
                best = Some((score, index, column));
            }
        }
    }
    best.map(|(_, index, column)| (index, column.map(str::to_string)))
}

/// The name each table goes by: its path below the part every table
/// shares (`orders`, or `sales.orders` when the diagram spans schemas),
/// made unique, and quoted when Mermaid cannot take it bare.
fn entity_names(tables: &[Table]) -> Vec<String> {
    let shared = tables
        .iter()
        .map(Table::container)
        .reduce(|a, b| {
            let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
            &a[..same]
        })
        .map_or(0, <[String]>::len);
    let mut taken: HashSet<String> = HashSet::new();
    tables
        .iter()
        .map(|table| {
            let mut label = table.path[shared..].join(".");
            if label.is_empty() {
                label = "(no name)".into();
            }
            let mut name = label.clone();
            let mut n = 2;
            while !taken.insert(name.clone()) {
                name = format!("{label} ({n})");
                n += 1;
            }
            entity(&name)
        })
        .collect()
}

/// Words Mermaid's diagram reads as its own, in any case: a table called
/// one of these is quoted.
const RESERVED: &[&str] = &[
    "accdescr",
    "acctitle",
    "class",
    "classdef",
    "direction",
    "end",
    "erdiagram",
    "many",
    "one",
    "only",
    "optionally",
    "style",
    "subgraph",
    "to",
    "u",
    "zero",
];

/// A table's name as Mermaid takes it: bare when it is a plain word, else
/// in double quotes.
fn entity(name: &str) -> String {
    let mut chars = name.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !RESERVED.contains(&name.to_ascii_lowercase().as_str());
    if plain {
        name.to_string()
    } else {
        format!("\"{}\"", quoted(name))
    }
}

/// `text` made safe inside Mermaid's double quotes. The characters that
/// would end or break the string are written as Mermaid's entity codes,
/// such as `#34;` for `"`, which it turns back into the characters: `#`
/// itself (it starts a code), `%` and `\` (not allowed in a quoted name),
/// `<` (it could open an HTML tag), `~` (it marks a generic type in an
/// entity's block), and control characters.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '"' | '#' | '%' | '\\' | '<' | '~') || c.is_control() {
            let _ = write!(out, "#{};", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

/// A column's name as Mermaid's attribute word: as it is when Mermaid
/// takes it, otherwise spelled with `_` for each run of other characters,
/// and `true` to say it changed. Mermaid reads `PK`, `FK` and `UK` as keys,
/// in any case, so a column called one of those changes too.
fn attribute_name(name: &str) -> (String, bool) {
    let mut chars = name.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !starts_with_key(name);
    if plain {
        return (name.to_string(), false);
    }
    let mut word = spelled(name, |c| c.is_ascii_alphanumeric() || c == '_');
    if word.is_empty() || word.starts_with(|c: char| c.is_ascii_digit()) || starts_with_key(&word) {
        word.insert(0, '_');
    }
    (word, true)
}

/// A column's type as Mermaid's attribute word, which also allows `-`,
/// brackets and parentheses after its first letter: `character varying(255)`
/// becomes `character_varying(255)`. A column with no type is `untyped`.
fn attribute_type(data_type: &str) -> String {
    let mut word = spelled(data_type, |c| {
        c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '(' | ')' | '[' | ']')
    });
    if word.is_empty() {
        return "untyped".into();
    }
    if !word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') || starts_with_key(&word) {
        word.insert(0, '_');
    }
    word
}

/// Whether `word` starts with `PK`, `FK` or `UK` (any case) as a whole word,
/// which Mermaid would read as a key wherever an attribute word goes.
fn starts_with_key(word: &str) -> bool {
    let end = word
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(word.len());
    matches!(word[..end].to_ascii_lowercase().as_str(), "pk" | "fk" | "uk")
}

/// `text` with each run of characters that `allowed` refuses replaced by
/// one `_`, and none at either end.
fn spelled(text: &str, allowed: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut gap = false;
    for c in text.chars() {
        if allowed(c) {
            if gap && !out.is_empty() {
                out.push('_');
            }
            out.push(c);
            gap = false;
        } else {
            gap = true;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, detail: &str) -> CatalogNode {
        CatalogNode {
            name: name.into(),
            kind: NodeKind::Column,
            detail: detail.into(),
            has_children: false,
        }
    }

    fn node(name: &str, kind: NodeKind) -> CatalogNode {
        CatalogNode {
            name: name.into(),
            kind,
            detail: String::new(),
            has_children: true,
        }
    }

    /// A table at `path` (dotted) with `(name, detail)` columns.
    fn table(path: &[&str], columns: &[(&str, &str)]) -> Table {
        Table {
            path: path.iter().map(|part| part.to_string()).collect(),
            columns: columns
                .iter()
                .map(|(name, detail)| Column::read(&column(name, detail)))
                .collect(),
        }
    }

    fn path(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    /// A catalog in memory: each path's listing, and every path listed.
    struct Catalog {
        listings: HashMap<Vec<String>, Vec<CatalogNode>>,
        asked: Vec<Vec<String>>,
    }

    impl Catalog {
        fn new(listings: &[(&[&str], Vec<CatalogNode>)]) -> Self {
            Catalog {
                listings: listings.iter().map(|(at, nodes)| (path(at), nodes.clone())).collect(),
                asked: Vec::new(),
            }
        }

        fn list(&mut self) -> impl FnMut(&[String]) -> Result<Vec<CatalogNode>> + '_ {
            |at: &[String]| {
                self.asked.push(at.to_vec());
                Ok(self.listings.get(at).cloned().unwrap_or_default())
            }
        }
    }

    #[test]
    fn the_marks_are_read_from_a_columns_detail() {
        let read = |detail: &str| Column::read(&column("c", detail));
        let full = read("integer pk not null fk -> customers.id, sales.regions.code");
        assert_eq!(full.data_type, "integer");
        assert!(full.primary_key && full.not_null);
        assert_eq!(full.references, ["customers.id", "sales.regions.code"]);

        // SQLite columns may have no type, so the marks come first.
        let bare = read("pk");
        assert_eq!((bare.data_type.as_str(), bare.primary_key), ("", true));
        let bare = read("fk -> regions");
        assert_eq!(
            (bare.data_type.as_str(), bare.references.as_slice()),
            ("", &["regions".to_string()][..])
        );

        // A column's comment follows its marks; it never reaches the diagram.
        let commented = read("bigint fk -> customers.id -- who placed it: CANARY_FK_NOTE");
        assert_eq!(commented.references, ["customers.id"]);
        assert_eq!(commented.data_type, "bigint");

        let typed = read("character varying(255) not null");
        assert_eq!(typed.data_type, "character varying(255)");
        assert!(typed.not_null && !typed.primary_key && typed.references.is_empty());
        assert_eq!(read("decimal(10, 2)").data_type, "decimal(10, 2)");
        // DuckDB pairs each member of a composite key with its own target,
        // and a name may hold a comma.
        assert_eq!(read("integer not null fk -> parent.key,1").references, ["parent.key,1"]);
        // Athena's column comment is not part of the type.
        assert_eq!(read("string -- who placed it").data_type, "string");
    }

    #[test]
    fn names_mermaid_cannot_take_are_quoted_or_spelled_out() {
        assert_eq!(entity("orders"), "orders");
        assert_eq!(entity("Order_Items2"), "Order_Items2");
        for (name, written) in [
            ("order items", "\"order items\""),
            ("_staging", "\"_staging\""),
            ("2024_sales", "\"2024_sales\""),
            ("line-items", "\"line-items\""),
            ("End", "\"End\""),
            ("one", "\"one\""),
            ("sales.orders", "\"sales.orders\""),
            ("my \"view", "\"my #34;view\""),
            ("100%", "\"100#37;\""),
            ("a\\b", "\"a#92;b\""),
            ("list<int>", "\"list#60;int>\""),
            ("C#;", "\"C#35;;\""),
            ("tab\there", "\"tab#9;here\""),
            ("naïve", "\"naïve\""),
            ("team's data", "\"team's data\""),
        ] {
            assert_eq!(entity(name), written, "{name}");
        }

        assert_eq!(attribute_name("customer_id"), ("customer_id".into(), false));
        assert_eq!(attribute_name("_rowid"), ("_rowid".into(), false));
        for (name, word) in [
            ("first name", "first_name"),
            ("key,1", "key_1"),
            ("pk", "_pk"),
            ("FK", "_FK"),
            ("2fa", "_2fa"),
            ("名前", "_"),
            ("e-mail", "e_mail"),
            ("total (net)", "total_net"),
        ] {
            assert_eq!(attribute_name(name), (word.to_string(), true), "{name}");
        }
        // `pk_id` is not the key word, so it stays.
        assert_eq!(attribute_name("pk_id"), ("pk_id".into(), false));

        for (data_type, word) in [
            ("integer", "integer"),
            ("varchar(255)", "varchar(255)"),
            ("int[]", "int[]"),
            ("Nullable(String)", "Nullable(String)"),
            ("USER-DEFINED", "USER-DEFINED"),
            ("character varying(255)", "character_varying(255)"),
            ("timestamp with time zone", "timestamp_with_time_zone"),
            ("decimal(10, 2)", "decimal(10_2)"),
            (
                "struct<id: int, tags: array<string>>",
                "struct_id_int_tags_array_string",
            ),
            ("\"char\"", "char"),
            ("2d", "_2d"),
            ("uk(5)", "_uk(5)"),
            ("", "untyped"),
        ] {
            assert_eq!(attribute_type(data_type), word, "{data_type}");
        }
    }

    #[test]
    fn keys_set_the_markers_and_the_cardinality() {
        let tables = [
            table(&["customers"], &[("id", "integer pk"), ("email", "text not null")]),
            table(
                &["orders"],
                &[
                    ("id", "integer pk"),
                    ("customer_id", "integer not null fk -> customers.id"),
                    ("coupon", "text fk -> coupons.code"),
                ],
            ),
            // Its key is its whole primary key: one profile per customer.
            table(&["profiles"], &[("customer_id", "integer pk fk -> customers.id")]),
            // Its key is part of its primary key: an item belongs to its order.
            table(
                &["order_items"],
                &[
                    ("order_id", "integer pk not null fk -> orders.id"),
                    ("line", "integer pk not null"),
                    ("product_id", "integer fk -> products"),
                ],
            ),
            // A key that may be missing points at zero or one row.
            table(
                &["employees"],
                &[("id", "integer pk"), ("manager_id", "integer fk -> employees.id")],
            ),
        ];
        let diagram = draw(&tables);
        assert_eq!(
            diagram.text,
            "\
erDiagram
    %% 2 foreign keys point at tables outside this diagram; their columns say where.
    customers {
        integer id PK
        text email
    }
    orders {
        integer id PK
        integer customer_id FK
        text coupon FK \"-> coupons.code\"
    }
    profiles {
        integer customer_id PK, FK
    }
    order_items {
        integer order_id PK, FK
        integer line PK
        integer product_id FK \"-> products\"
    }
    employees {
        integer id PK
        integer manager_id FK
    }
    customers ||..o{ orders : \"customer_id\"
    customers ||--o| profiles : \"customer_id\"
    orders ||--o{ order_items : \"order_id\"
    employees |o..o{ employees : \"manager_id\"
"
        );
        assert_eq!((diagram.tables, diagram.relationships, diagram.outside), (5, 4, 2));
        assert!(diagram.declares_foreign_keys);
        assert_eq!(
            diagram.summary(),
            "5 tables, 4 relationships, 2 foreign keys to tables not shown"
        );
    }

    #[test]
    fn a_composite_key_is_one_line_and_a_repeated_target_another() {
        let tables = [
            table(&["addresses"], &[("id", "integer pk")]),
            // Two keys to the same column of one table: two lines.
            table(
                &["shipments"],
                &[
                    ("from_id", "integer not null fk -> addresses.id"),
                    ("to_id", "integer not null fk -> addresses.id"),
                ],
            ),
            table(&["parent"], &[("key,1", "integer pk"), ("b", "integer pk")]),
            // One key over two columns: one line, named by both.
            table(
                &["child"],
                &[
                    ("x", "integer not null fk -> parent.key,1"),
                    ("y", "integer fk -> parent.b"),
                ],
            ),
            // Two composite keys to one table, their columns interleaved.
            table(
                &["moves"],
                &[
                    ("a1", "integer not null fk -> parent.key,1"),
                    ("b1", "integer not null fk -> parent.key,1"),
                    ("a2", "integer not null fk -> parent.b"),
                    ("b2", "integer not null fk -> parent.b"),
                ],
            ),
        ];
        let diagram = draw(&tables);
        let lines: Vec<&str> = diagram.text.lines().filter(|line| line.contains(" : ")).collect();
        assert_eq!(
            lines,
            [
                "    addresses ||..o{ shipments : \"from_id\"",
                "    addresses ||..o{ shipments : \"to_id\"",
                "    parent |o..o{ child : \"x, y\"",
                "    parent ||..o{ moves : \"a1, a2\"",
                "    parent ||..o{ moves : \"b1, b2\"",
            ]
        );
        assert!(diagram.text.contains("        integer key_1 PK \"key,1\"\n"));
        assert_eq!(diagram.outside, 0);
        assert!(!diagram.text.contains("%%"));
    }

    #[test]
    fn targets_are_found_across_schemas_and_through_dotted_names() {
        // PostgreSQL and SQL Server qualify a table in another schema; a
        // bare name is the child's own schema, even when another schema has
        // a table of that name.
        let tables = [
            table(
                &["public", "orders"],
                &[
                    ("customer_id", "integer not null fk -> sales.customers.id"),
                    ("region", "text fk -> regions.code"),
                ],
            ),
            table(&["sales", "customers"], &[("id", "integer pk")]),
            table(&["public", "regions"], &[("code", "text pk")]),
            table(&["sales", "regions"], &[("code", "text pk")]),
        ];
        let diagram = draw(&tables);
        assert!(
            diagram
                .text
                .contains("    \"sales.customers\" ||..o{ \"public.orders\" : \"customer_id\"\n"),
            "{}",
            diagram.text
        );
        assert!(
            diagram
                .text
                .contains("    \"public.regions\" |o..o{ \"public.orders\" : \"region\"\n")
        );
        assert!(!diagram.text.contains("\"sales.regions\" |o"));

        // Oracle, Db2, SAP HANA and Teradata qualify every target, even in
        // the child's own schema; Databricks names a table in another
        // catalog in full.
        let tables = [
            table(&["APP", "ORDERS"], &[("CUSTOMER_ID", "integer fk -> APP.CUSTOMERS.ID")]),
            table(&["APP", "CUSTOMERS"], &[("ID", "integer pk not null")]),
        ];
        assert!(
            draw(&tables)
                .text
                .contains("    CUSTOMERS |o..o{ ORDERS : \"CUSTOMER_ID\"\n")
        );
        let tables = [
            table(
                &["main", "sales", "orders"],
                &[("customer_id", "bigint fk -> crm.core.customers.id")],
            ),
            table(&["crm", "core", "customers"], &[("id", "bigint pk")]),
        ];
        assert!(
            draw(&tables)
                .text
                .contains("    \"crm.core.customers\" |o..o{ \"main.sales.orders\" : \"customer_id\"\n")
        );

        // A table whose own name holds a dot, beside one that would match
        // the target if it were split at the first dot.
        let tables = [
            table(&["a.b"], &[("id", "integer pk")]),
            table(&["a"], &[("b.x", "integer")]),
            table(&["c"], &[("a_id", "integer fk -> a.b.id")]),
        ];
        assert!(draw(&tables).text.contains("    \"a.b\" |o..o{ c : \"a_id\"\n"));
    }

    #[test]
    fn a_diagram_without_foreign_keys_says_so() {
        let tables = [
            table(
                &["events"],
                &[("id", "UInt64 pk not null"), ("at", "DateTime not null")],
            ),
            table(&["users"], &[("id", "UInt64 pk not null")]),
        ];
        let diagram = draw(&tables);
        assert!(diagram.text.starts_with(
            "erDiagram\n    %% No foreign keys are declared on these tables, so no relationships are drawn.\n"
        ));
        assert!(!diagram.declares_foreign_keys);
        assert_eq!(diagram.relationships, 0);
        assert_eq!(diagram.summary(), "2 tables, no foreign keys declared");
        let one = draw(&tables[..1]);
        assert!(one.text.contains("declared on this table"));
        assert_eq!(one.summary(), "1 table, no foreign keys declared");
    }

    #[test]
    fn a_table_without_columns_is_still_drawn() {
        let diagram = draw(&[table(&["cold"], &[])]);
        assert!(diagram.text.ends_with("\n    cold\n"), "{}", diagram.text);
    }

    #[test]
    fn a_schema_describes_only_its_tables_and_is_capped() {
        let mut catalog = Catalog::new(&[
            (
                &["main"],
                vec![
                    node("customers", NodeKind::Table),
                    node("orders", NodeKind::Table),
                    node("recent", NodeKind::View),
                ],
            ),
            (&["main", "customers"], vec![column("id", "integer pk")]),
            (
                &["main", "orders"],
                vec![
                    column("id", "integer pk"),
                    column("customer_id", "integer fk -> customers.id"),
                ],
            ),
        ]);
        let diagram = build(&Scope::Schema(path(&["main"])), &mut catalog.list()).unwrap();
        assert!(diagram.text.contains("    customers |o..o{ orders : \"customer_id\"\n"));
        // Views are left out of a whole schema, and nothing else is read.
        assert_eq!(
            catalog.asked,
            [path(&["main"]), path(&["main", "customers"]), path(&["main", "orders"])]
        );

        let many: Vec<CatalogNode> = (0..=MAX_TABLES)
            .map(|n| node(&format!("t{n}"), NodeKind::Table))
            .collect();
        let mut catalog = Catalog::new(&[(&["big"], many)]);
        let error = build(&Scope::Schema(path(&["big"])), &mut catalog.list()).unwrap_err();
        assert_eq!(
            error,
            "big has 201 tables, more than the 200 an ERD takes; name the ones you want with gridpnt erd"
        );
        // Refused before a single table was described.
        assert_eq!(catalog.asked, [path(&["big"])]);

        let named = Scope::Tables((0..=MAX_TABLES).map(|n| path(&[&format!("t{n}")])).collect());
        let error = build(&named, &mut catalog.list()).unwrap_err();
        assert!(error.contains("at most 200 tables"), "{error}");

        // A catalog whose schemas hold the tables says to choose one.
        let mut catalog = Catalog::new(&[(&["main"], vec![node("sales", NodeKind::Schema)])]);
        let error = build(&Scope::Schema(path(&["main"])), &mut catalog.list()).unwrap_err();
        assert_eq!(
            error,
            "main has no tables of its own; choose one of its schemas, such as main.sales"
        );
    }

    #[test]
    fn names_are_found_level_by_level_even_with_dots_in_them() {
        let mut catalog = Catalog::new(&[
            (&[], vec![node("a", NodeKind::Schema), node("a.b", NodeKind::Schema)]),
            (&["a"], vec![node("b.c", NodeKind::Table), node("b.d", NodeKind::Table)]),
            (&["a.b"], vec![node("c", NodeKind::Table)]),
        ]);
        let mut list = catalog.list();
        let names = |given: &[&str]| given.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        // The longest schema name that fits is tried first, then the next.
        assert_eq!(
            scope_for(None, &names(&["a.b.c", "a.b.d", "a.b.c"]), &mut list).unwrap(),
            Scope::Tables(vec![path(&["a.b", "c"]), path(&["a", "b.d"])])
        );
        // With --schema, names are inside it, and no names means all of it.
        assert_eq!(
            scope_for(Some("a"), &names(&["b.c"]), &mut list).unwrap(),
            Scope::Tables(vec![path(&["a", "b.c"])])
        );
        assert_eq!(
            scope_for(Some("a.b"), &[], &mut list).unwrap(),
            Scope::Schema(path(&["a.b"]))
        );
        assert_eq!(
            scope_for(None, &names(&["c"]), &mut list).unwrap_err(),
            "no table or view called c; name it with its schema, as in schema.table, or use --schema"
        );
        assert_eq!(
            scope_for(Some("a"), &names(&["c"]), &mut list).unwrap_err(),
            "no table or view called c in a"
        );
        assert_eq!(scope_for(Some("z"), &[], &mut list).unwrap_err(), "no schema called z");
        assert_eq!(
            scope_for(None, &[], &mut list).unwrap_err(),
            "name the tables to draw, or a schema with --schema (a, a.b)"
        );

        // A database without schemas takes all of its tables.
        let mut flat = Catalog::new(&[(&[], vec![node("orders", NodeKind::Table)])]);
        assert_eq!(
            scope_for(None, &[], &mut flat.list()).unwrap(),
            Scope::Schema(Vec::new())
        );
        assert_eq!(
            scope_for(None, &names(&["nope"]), &mut flat.list()).unwrap_err(),
            "no table or view called nope"
        );
    }
}
