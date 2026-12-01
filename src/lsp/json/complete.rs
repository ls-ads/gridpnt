//! Completion for the JSON languages: the keys valid where the cursor is,
//! the words a value may be, catalog names, shell methods and
//! constructors, and the words of the languages inside strings (Azure
//! Table and Meilisearch filters, Solr query strings, MongoDB `$field`
//! paths). (EDIT-005)
//!
//! Every label replaces exactly the range `Found::range`, so names with
//! `$` or `-` in them complete whole, and keys outside quotes get theirs.

use std::ops::Range;

use super::catalog::{self, Named};
use super::lang::{mql, rtdb, solr, vector};
use super::parser::Syntax;
use super::schema::{Inner, Key, Names, Shape, Text, command_of, is_identifier};
use super::stmt::{self, Stmt, shape_at};
use super::tree::{self, Place, Spot};
use super::{bind, meili, odata};
use crate::backend::{CatalogNode, NodeKind};
use crate::lsp::catalog::{Fetch, View};
use crate::lsp::complete::{completion_list, match_rank};
use crate::lsp::service::{Completion, CompletionKind, CompletionList, Query};

/// A completion list and the text each item replaces, in document offsets.
pub struct Found {
    pub list: CompletionList,
    pub range: Range<usize>,
}

/// Collects items, ranked by how well their names match what is typed.
struct Items {
    typed: String,
    out: Vec<Completion>,
}

impl Items {
    fn push(&mut self, name: &str, label: String, kind: CompletionKind, detail: String, bias: u8) {
        let Some(rank) = match_rank(name, &self.typed) else {
            return;
        };
        let filter_text = (label != name).then(|| name.to_string());
        self.out.push(Completion {
            label,
            kind,
            detail,
            filter_text,
            rank: rank + bias,
            snippet: None,
        });
    }
}

/// The completions at `at`, if a JSON statement is there.
pub fn complete(q: &Query<'_>, at: usize) -> Option<Found> {
    let stmt = stmt::at(q, at)?;
    let rel = at.checked_sub(stmt.start())?;
    let spot = tree::locate(stmt.tree(), rel)?;
    let start = spot.range.start.min(rel);
    let mut items = Items {
        typed: stmt.text()[start..rel].trim_start_matches(['"', '\'']).to_string(),
        out: Vec::new(),
    };
    let mut range = spot.range.clone();
    // A vector store's filter is the store's own.
    let store = q.context.connection.as_ref().and_then(|connection| connection.store);
    match spot.place {
        Place::Key { quoted } => keys(q.catalog, &stmt, &spot, quoted, store, &mut items),
        Place::Value { quoted } => {
            if let Some(inner) = values(q.catalog, &stmt, &spot, quoted, rel, &mut items) {
                range = inner;
            }
        }
        Place::Collection => {
            for named in catalog::containers(q.catalog, &stmt, Fetch::Always) {
                push_container(&mut items, &named, true, &stmt);
            }
            let method = &mql::COLLECTION_NAMES;
            items.push(
                method.name,
                method.name.to_string(),
                CompletionKind::Function,
                "db method".into(),
                1,
            );
        }
        Place::Method => {
            for method in mql::METHODS.iter() {
                items.push(
                    method.name,
                    method.name.to_string(),
                    CompletionKind::Function,
                    "collection method".into(),
                    0,
                );
            }
        }
        Place::Modifier => {
            let shell = tree::shell(spot.shell?);
            if shell.calls.first().is_some_and(|call| call.name() == "find") {
                let used: Vec<&str> = shell.calls.iter().skip(1).map(|call| call.name()).collect();
                for method in mql::MODIFIERS.iter() {
                    let current = spot.token.is_some_and(|t| *t.item.text == *method.name);
                    if current || !used.contains(&method.name) {
                        items.push(
                            method.name,
                            method.name.to_string(),
                            CompletionKind::Function,
                            "find modifier".into(),
                            0,
                        );
                    }
                }
            }
        }
    }
    Some(Found {
        list: completion_list(items.out),
        range: stmt.absolute(range),
    })
}

/// How a key is written: inside quotes as it is; outside, quoted as JSON
/// unless the shell form can take it bare.
fn key_label(name: &str, quoted: bool, syntax: Syntax) -> String {
    if quoted || (syntax == Syntax::Shell && is_identifier(name)) {
        name.to_string()
    } else {
        serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""))
    }
}

/// How a string value is written: inside quotes as it is, outside as a
/// JSON string.
fn text_label(text: &str, quoted: bool) -> String {
    if quoted {
        text.to_string()
    } else {
        serde_json::to_string(text).unwrap_or_else(|_| format!("\"{text}\""))
    }
}

fn key_kind(name: &str) -> CompletionKind {
    if name.starts_with('$') {
        CompletionKind::Keyword
    } else {
        CompletionKind::Property
    }
}

fn push_key(items: &mut Items, key: &Key, quoted: bool, syntax: Syntax) {
    let mut detail = key.value.describe();
    if key.required {
        detail.push_str(" (required)");
    }
    items.push(
        key.name,
        key_label(key.name, quoted, syntax),
        key_kind(key.name),
        detail,
        0,
    );
}

fn push_container(items: &mut Items, named: &Named, quoted: bool, stmt: &Stmt<'_>) {
    let node = &named.node;
    let kind = match node.kind {
        NodeKind::Catalog | NodeKind::Schema => CompletionKind::Module,
        NodeKind::View => CompletionKind::Interface,
        _ => CompletionKind::Class,
    };
    let mut detail = if node.detail.is_empty() {
        stmt.language.container.to_string()
    } else {
        node.detail.clone()
    };
    if let [database] = named.parent.as_slice() {
        detail = format!("{detail} in {database}");
    }
    items.push(&node.name, text_label(&node.name, quoted), kind, detail, 0);
}

fn push_field(items: &mut Items, node: &CatalogNode, label: String, bias: u8) {
    let detail = if node.detail.is_empty() {
        "field".to_string()
    } else {
        node.detail.clone()
    };
    items.push(&node.name, label, CompletionKind::Field, detail, bias);
}

/// Keys for the object at the spot, without those it already has, and in
/// a vector store's filter only those `store` takes.
fn keys(view: &View, stmt: &Stmt<'_>, spot: &Spot<'_>, quoted: bool, store: Option<&str>, items: &mut Items) {
    let Some(object) = spot.object else { return };
    let members = tree::members(object);
    let writing = |member: &tree::Member<'_>| {
        spot.token
            .zip(member.key)
            .is_some_and(|(token, key)| token.start == key.start)
    };
    let present: Vec<String> = members
        .iter()
        .filter(|m| !writing(m))
        .filter_map(|m| m.name())
        .collect();
    let shape = shape_at(stmt.language, spot);
    if let Some(commands) = shape.commands() {
        let first = members.first().is_none_or(writing);
        if first {
            for command in commands {
                items.push(
                    command.name,
                    key_label(command.name, quoted, stmt.syntax),
                    CompletionKind::Keyword,
                    "read command".into(),
                    0,
                );
            }
        } else if let Some(command) = command_of(commands, object) {
            for key in command.options {
                if !present.iter().any(|name| name == key.name) {
                    push_key(items, key, quoted, stmt.syntax);
                }
            }
        }
        return;
    }
    let objects = shape.objects();
    for object in &objects {
        // An object of one key offers nothing more once it has it.
        if object.single && !present.is_empty() {
            continue;
        }
        for key in object.keys {
            if !present.iter().any(|name| name == key.name) && vector::filter_takes(store, object, key.name) {
                push_key(items, key, quoted, stmt.syntax);
            }
        }
    }
    let takes_fields = objects
        .iter()
        .any(|o| o.other.is_some_and(|other| other.names == Names::Fields) && vector::filter_takes_fields(store, o));
    if takes_fields {
        for node in catalog::fields(view, stmt, Fetch::Always) {
            if !present.contains(&node.name) {
                push_field(items, &node, key_label(&node.name, quoted, stmt.syntax), 1);
            }
        }
        // Fields an earlier stage of the pipeline made.
        for name in bind::fields_before(stmt, spot) {
            if !present.contains(&name) {
                items.push(
                    &name,
                    key_label(&name, quoted, stmt.syntax),
                    CompletionKind::Field,
                    "made by an earlier stage".into(),
                    1,
                );
            }
        }
    }
}

/// Values for the place at the spot. Returns the range to replace when a
/// language inside the string decides it.
fn values(
    view: &View,
    stmt: &Stmt<'_>,
    spot: &Spot<'_>,
    quoted: bool,
    rel: usize,
    items: &mut Items,
) -> Option<Range<usize>> {
    let shape = shape_at(stmt.language, spot);
    let mut inner_range = None;
    for text in shape.texts() {
        match text {
            Text::OneOf(words) => {
                for word in words {
                    items.push(
                        word.name,
                        text_label(word.name, quoted),
                        CompletionKind::Value,
                        "value".into(),
                        0,
                    );
                }
            }
            Text::Container => {
                for named in catalog::containers(view, stmt, Fetch::Always) {
                    push_container(items, &named, quoted, stmt);
                }
            }
            Text::Field => {
                for node in catalog::fields(view, stmt, Fetch::Always) {
                    push_field(items, &node, text_label(&node.name, quoted), 0);
                }
            }
            Text::ForeignField => {
                // The collection the same object's `from` names.
                let from = spot
                    .steps
                    .last()
                    .and_then(|step| tree::member_named(step.within, "from"))
                    .and_then(|member| member.value?.string());
                for node in from.map_or_else(Vec::new, |from| catalog::fields_of(view, stmt, &from, Fetch::Always)) {
                    push_field(items, &node, text_label(&node.name, quoted), 0);
                }
            }
            Text::Database => {
                for name in catalog::databases(view, Fetch::Always) {
                    items.push(
                        &name,
                        text_label(&name, quoted),
                        CompletionKind::Module,
                        "database".into(),
                        0,
                    );
                }
            }
            Text::Inner(inner) if quoted => {
                let token = spot.token?;
                let content = tree::content(token);
                let text = &stmt.text()[content.clone()];
                let cursor = rel.saturating_sub(content.start).min(text.len());
                let range = inner_items(inner, view, stmt, spot, text, cursor, items);
                inner_range = Some(range.start + content.start..range.end + content.start);
            }
            Text::Inner(_) | Text::Free => {}
        }
    }
    if !quoted && !matches!(shape, Shape::Any) {
        if shape.allows(super::schema::Kind::Boolean) {
            for word in ["true", "false"] {
                items.push(word, word.to_string(), CompletionKind::Constant, "boolean".into(), 1);
            }
        }
        if shape.allows(super::schema::Kind::Null) {
            items.push("null", "null".into(), CompletionKind::Constant, "null".into(), 1);
        }
    }
    if !quoted && stmt.syntax == Syntax::Shell && allows_any(shape) {
        for constructor in mql::CONSTRUCTORS.iter() {
            let name = if constructor.name == "Date" {
                "new Date"
            } else {
                constructor.name
            };
            items.push(
                name,
                name.to_string(),
                CompletionKind::Function,
                constructor.doc.into(),
                2,
            );
        }
    }
    inner_range
}

fn allows_any(shape: Shape) -> bool {
    match shape {
        Shape::Any => true,
        Shape::Either(options) => options.iter().any(|s| matches!(s, Shape::Any)),
        _ => false,
    }
}

/// Items for the language inside a string; returns the range (within the
/// string's text) they replace.
fn inner_items(
    inner: Inner,
    view: &View,
    stmt: &Stmt<'_>,
    spot: &Spot<'_>,
    text: &str,
    cursor: usize,
    items: &mut Items,
) -> Range<usize> {
    let fields = || catalog::fields(view, stmt, Fetch::Always);
    let word = |extra: &str| -> Range<usize> {
        let start = text[..cursor]
            .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || extra.contains(c)))
            .map_or(0, |at| at + 1);
        start..cursor
    };
    match inner {
        Inner::Path => {
            items.typed = text[..cursor].to_string();
            if text.starts_with("$$") {
                for variable in mql::SYSTEM_VARIABLES {
                    let label = format!("$${}", variable.name);
                    items.push(
                        &label.clone(),
                        label,
                        CompletionKind::Variable,
                        "system variable".into(),
                        1,
                    );
                }
                for name in bind::variables_at(stmt, spot) {
                    let label = format!("$${name}");
                    items.push(&label.clone(), label, CompletionKind::Variable, "variable".into(), 0);
                }
            } else if text.starts_with('$') || text.is_empty() {
                for node in fields() {
                    let label = format!("${}", node.name);
                    let detail = if node.detail.is_empty() {
                        "field".to_string()
                    } else {
                        node.detail.clone()
                    };
                    items.push(&label.clone(), label, CompletionKind::Field, detail, 0);
                }
                for name in bind::fields_before(stmt, spot) {
                    let label = format!("${name}");
                    items.push(
                        &label.clone(),
                        label,
                        CompletionKind::Field,
                        "made by an earlier stage".into(),
                        0,
                    );
                }
            }
            0..text.len()
        }
        Inner::OData => {
            let (expect, range) = odata::expect(text, cursor);
            items.typed = text[range.clone()].to_string();
            match expect {
                odata::Expect::Operand => {
                    for node in fields() {
                        push_field(items, &node, node.name.clone(), 0);
                    }
                    for name in ["PartitionKey", "RowKey", "Timestamp"] {
                        items.push(name, name.into(), CompletionKind::Field, "system property".into(), 1);
                    }
                    items.push(
                        "not",
                        "not".into(),
                        CompletionKind::Keyword,
                        "negates a condition".into(),
                        2,
                    );
                }
                odata::Expect::Operator => {
                    for (name, doc) in [
                        ("eq", "equal to"),
                        ("ne", "not equal to"),
                        ("gt", "greater than"),
                        ("ge", "greater than or equal to"),
                        ("lt", "less than"),
                        ("le", "less than or equal to"),
                    ] {
                        items.push(name, name.into(), CompletionKind::Keyword, doc.into(), 0);
                    }
                }
                odata::Expect::Value => {
                    for (name, doc) in [
                        ("true", "boolean"),
                        ("false", "boolean"),
                        ("datetime''", "a date: datetime'2024-01-31T00:00:00Z'"),
                        ("guid''", "a GUID"),
                        ("X''", "binary, as hex digits"),
                    ] {
                        items.push(name, name.into(), CompletionKind::Value, doc.into(), 0);
                    }
                }
                odata::Expect::Joiner => {
                    for name in ["and", "or"] {
                        items.push(name, name.into(), CompletionKind::Keyword, "joins conditions".into(), 0);
                    }
                }
            }
            range
        }
        Inner::MeiliFilter => {
            let (expect, range) = meili::expect(text, cursor);
            items.typed = text[range.clone()].to_string();
            match expect {
                meili::Expect::Condition => {
                    for node in fields() {
                        let bias = if node.detail.contains("filterable") { 0 } else { 2 };
                        push_field(items, &node, node.name.clone(), bias);
                    }
                    for (name, doc) in meili::GEO {
                        items.push(name, (*name).into(), CompletionKind::Function, (*doc).into(), 1);
                    }
                    items.push(
                        "NOT",
                        "NOT".into(),
                        CompletionKind::Keyword,
                        "negates a condition".into(),
                        1,
                    );
                }
                meili::Expect::Operator => {
                    for name in [
                        "=",
                        "!=",
                        ">",
                        ">=",
                        "<",
                        "<=",
                        "TO",
                        "EXISTS",
                        "NOT EXISTS",
                        "IS NULL",
                        "IS NOT NULL",
                        "IS EMPTY",
                        "IS NOT EMPTY",
                        "IN",
                        "NOT IN",
                        "CONTAINS",
                        "NOT CONTAINS",
                        "STARTS WITH",
                        "NOT STARTS WITH",
                    ] {
                        items.push(name, name.into(), CompletionKind::Keyword, "operator".into(), 0);
                    }
                }
                meili::Expect::Value => {}
                meili::Expect::Joiner => {
                    for name in ["AND", "OR", "TO"] {
                        items.push(name, name.into(), CompletionKind::Keyword, "joins conditions".into(), 0);
                    }
                }
            }
            range
        }
        Inner::MeiliSort => {
            let range = word(".:");
            let typed = &text[range.clone()];
            items.typed = typed.split(':').next().unwrap_or("").to_string();
            for node in fields() {
                let bias = if node.detail.contains("sortable") { 0 } else { 2 };
                for direction in ["asc", "desc"] {
                    let label = format!("{}:{direction}", node.name);
                    push_field(items, &node, label, bias);
                }
            }
            range
        }
        Inner::SolrQuery => {
            let before = &text[..cursor];
            let open = before.rfind("{!");
            let closed = open.is_some_and(|at| before[at..].contains('}'));
            if let Some(at) = open.filter(|_| !closed) {
                let range = word(".");
                items.typed = text[range.clone()].to_string();
                let block = &before[at + 2..range.start];
                let names_parser = block.trim().is_empty() || block.trim_end().ends_with("type=");
                if names_parser {
                    for parser in solr::PARSERS {
                        items.push(
                            parser.name,
                            parser.name.into(),
                            CompletionKind::Function,
                            "query parser".into(),
                            0,
                        );
                    }
                } else {
                    for name in crate::guard::solr::LOCAL_PARAMS {
                        let label = format!("{name}=");
                        items.push(name, label, CompletionKind::Property, "local parameter".into(), 0);
                    }
                }
                range
            } else {
                let range = word(".");
                items.typed = text[range.clone()].to_string();
                for node in fields() {
                    push_field(items, &node, format!("{}:", node.name), 0);
                }
                range
            }
        }
        Inner::SolrSort => {
            let range = word(".");
            items.typed = text[range.clone()].to_string();
            let segment = text[..range.start].rsplit(',').next().unwrap_or("");
            if segment.trim().is_empty() {
                for node in fields() {
                    push_field(items, &node, node.name.clone(), 0);
                }
                items.push("score", "score".into(), CompletionKind::Field, "relevance".into(), 1);
            } else {
                for name in ["asc", "desc"] {
                    items.push(name, name.into(), CompletionKind::Keyword, "direction".into(), 0);
                }
            }
            range
        }
        Inner::SolrFields => {
            let range = word(".*");
            items.typed = text[range.clone()].to_string();
            if text[..range.start].ends_with('[') {
                for transformer in solr::TRANSFORMERS {
                    items.push(
                        transformer.name,
                        transformer.name.into(),
                        CompletionKind::Function,
                        "result transformer".into(),
                        0,
                    );
                }
            } else {
                for node in fields() {
                    push_field(items, &node, node.name.clone(), 0);
                }
                items.push("score", "score".into(), CompletionKind::Field, "relevance".into(), 1);
            }
            range
        }
        Inner::RtdbOrder => {
            let range = 0..text.len();
            items.typed = text[..cursor].to_string();
            for word in rtdb::ORDER_SPECIAL {
                items.push(word.name, word.name.into(), CompletionKind::Value, word.doc.into(), 0);
            }
            for node in fields() {
                if !node.name.starts_with('$') {
                    push_field(items, &node, node.name.clone(), 1);
                }
            }
            range
        }
    }
}

/// The documentation of a completion item, by its label.
pub fn documentation(q: &Query<'_>, label: &str) -> Option<String> {
    let language = stmt::language_of(q)?;
    if let Some(card) = super::docs::card(language, label) {
        return Some(card);
    }
    let bare = label.trim_matches(|c| c == '"' || c == '\'').trim_start_matches('$');
    let stmt = stmt::all(q).into_iter().next()?;
    catalog::container_card(q.catalog, &stmt, bare).or_else(|| catalog::field_card(q.catalog, &stmt, bare))
}

/// Just the list, for the service.
pub fn list(q: &Query<'_>, at: usize) -> CompletionList {
    complete(q, at).map(|found| found.list).unwrap_or_default()
}
