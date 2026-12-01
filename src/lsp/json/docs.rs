//! Documentation: hover cards for keys, operators, words, methods and
//! catalog names, and the documentation of completion items by label.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use super::catalog;
use super::lang::{self, Language, mql};
use super::lexer::{COLLECTION, CONSTRUCTOR, DB, KEY, METHOD, OPERATOR};

use super::schema::{Inner, Key, Object, Shape, Text};
use super::stmt::{self, Stmt, shape_at};
use super::tree::{self, Place};
use crate::lsp::catalog::View;
use crate::lsp::service::{Hover, Query};
use crate::lsp::syntax::{Bias, SyntaxKind};

/// A key's card: what it does, then what it takes.
pub fn key_card(key: &Key) -> String {
    let mut card = format!("**`{}`**", key.name);
    if key.required {
        card.push_str(" (required)");
    }
    card.push_str(&format!(" — {}", key.value.describe()));
    if !key.doc.is_empty() {
        card.push_str(&format!("\n\n{}", key.doc));
    }
    card
}

fn method_card(method: &mql::Method, owner: &str) -> String {
    let parameters: Vec<String> = method
        .parameters
        .iter()
        .map(|p| {
            if p.optional {
                format!("{}?", p.name)
            } else {
                p.name.to_string()
            }
        })
        .collect();
    let mut card = format!(
        "```js\n{owner}{}({})\n```\n\n{}",
        method.name,
        parameters.join(", "),
        method.doc
    );
    for parameter in method.parameters {
        card.push_str(&format!(
            "\n- `{}` — {}. {}",
            parameter.name,
            parameter.shape.describe(),
            parameter.doc
        ));
    }
    card
}

/// Every documented name of a language, with its card.
struct Index {
    cards: HashMap<&'static str, String>,
}

fn build(language: &Language) -> Index {
    let mut cards: HashMap<&'static str, String> = HashMap::new();
    let mut seen: HashSet<*const Object> = HashSet::new();
    let mut stack: Vec<Shape> = vec![language.root];
    if language.shell {
        for method in mql::METHODS
            .iter()
            .chain(&mql::MODIFIERS)
            .chain([&mql::COLLECTION_NAMES])
        {
            cards.entry(method.name).or_insert_with(|| method_card(method, "."));
            stack.extend(method.parameters.iter().map(|p| p.shape));
        }
        for constructor in mql::CONSTRUCTORS.iter() {
            cards
                .entry(constructor.name)
                .or_insert_with(|| method_card(constructor, ""));
        }
        stack.push(mql::PIPELINE);
    }
    // Shapes refer to themselves (an expression may be a list of
    // expressions), so every shared part is visited once.
    let mut shared: HashSet<usize> = HashSet::new();
    while let Some(shape) = stack.pop() {
        let first_visit = match shape {
            Shape::List(item) => shared.insert(item as *const Shape as usize),
            Shape::Tuple(items) | Shape::Either(items) => shared.insert(items.as_ptr() as usize),
            _ => true,
        };
        if !first_visit {
            continue;
        }
        match shape {
            Shape::Object(object) => {
                if !seen.insert(object as *const Object) {
                    continue;
                }
                for key in object.keys {
                    cards.entry(key.name).or_insert_with(|| key_card(key));
                    stack.push(key.value);
                }
                if let Some(other) = object.other {
                    stack.push(*other.value);
                }
            }
            Shape::List(item) => stack.push(*item),
            Shape::Tuple(items) | Shape::Either(items) => stack.extend(items.iter().copied()),
            Shape::Text(Text::OneOf(words)) => {
                for word in words {
                    cards
                        .entry(word.name)
                        .or_insert_with(|| format!("**`\"{}\"`** — {}", word.name, word.doc));
                }
            }
            Shape::Command(commands) => {
                for command in commands {
                    cards
                        .entry(command.name)
                        .or_insert_with(|| format!("**`{}`** — command\n\n{}", command.name, command.doc));
                    stack.push(command.target);
                    for key in command.options {
                        cards.entry(key.name).or_insert_with(|| key_card(key));
                        stack.push(key.value);
                    }
                }
            }
            _ => {}
        }
    }
    Index { cards }
}

fn index(language: &'static Language) -> &'static Index {
    static INDEXES: OnceLock<Vec<(usize, Index)>> = OnceLock::new();
    let all = INDEXES.get_or_init(|| {
        lang::ALL
            .iter()
            .filter_map(|l| lang::of(*l))
            .map(|l| (l as *const Language as usize, build(l)))
            .collect()
    });
    let wanted = language as *const Language as usize;
    &all.iter()
        .find(|(at, _)| *at == wanted)
        .expect("every JSON language has an index")
        .1
}

/// The card for a name anywhere in a language, for a completion item.
pub fn card(language: &'static Language, name: &str) -> Option<String> {
    let bare = name.trim_matches(|c| c == '"' || c == '\'');
    if let Some(found) = index(language).cards.get(bare) {
        return Some(found.clone());
    }
    if let Some(variable) = bare.strip_prefix("$$") {
        return mql::SYSTEM_VARIABLES
            .iter()
            .find(|v| v.name == variable)
            .map(|v| format!("**`$${}`** — {}", v.name, v.doc));
    }
    None
}

/// The card of a key in the object `shape` describes.
fn key_in(shape: Shape, object: tree::NodeAt<'_>, name: &str) -> Option<String> {
    if let Some(commands) = shape.commands() {
        let first = tree::members(object).into_iter().next().and_then(|m| m.name());
        if first.as_deref() == Some(name) {
            let command = commands.iter().find(|c| c.name == name)?;
            return Some(format!("**`{}`** — command\n\n{}", command.name, command.doc));
        }
        let command = super::schema::command_of(commands, object)?;
        return command.options.iter().find(|k| k.name == name).map(key_card);
    }
    shape.key(name).map(key_card)
}

/// Hover: the card of the key, word, method or catalog name under the
/// cursor.
pub fn hover(q: &Query<'_>, at: usize) -> Option<Hover> {
    let stmt = stmt::at(q, at)?;
    let rel = at.checked_sub(stmt.start())?;
    let cover = stmt.tree().covering(rel, Bias::Right)?;
    let token = cover.token;
    let range = token.range(token.item.len());
    if !range.contains(&rel) && rel != range.start {
        return None;
    }
    let inside = range.start + usize::from(range.len() > 1);
    let card = match token.item.kind {
        KEY | OPERATOR => key_hover(q.catalog, &stmt, inside)?,
        METHOD => {
            let spot = tree::locate(stmt.tree(), inside)?;
            let modifier = spot.place == Place::Modifier;
            let name = &*token.item.text;
            let method = mql::method(name, modifier)?;
            method_card(method, ".")
        }
        CONSTRUCTOR => method_card(mql::constructor(&token.item.text)?, ""),
        COLLECTION => {
            let name = catalog::collection(&stmt)?;
            catalog::container_card(q.catalog, &stmt, &name).unwrap_or_else(|| format!("**collection** `{name}`"))
        }
        DB => "**`db`** — the database the connection reads, or the one `$db` names".to_string(),
        SyntaxKind::STRING | SyntaxKind::UNTERMINATED => value_hover(q.catalog, &stmt, inside, &token.item.text)?,
        _ => return None,
    };
    Some(Hover {
        markdown: card,
        range: Some(stmt.absolute(range)),
    })
}

fn key_hover(view: &View, stmt: &Stmt<'_>, inside: usize) -> Option<String> {
    let spot = tree::locate(stmt.tree(), inside)?;
    let object = spot.object?;
    let name = spot.token.map(tree::key_text)?;
    let shape = shape_at(stmt.language, &spot);
    if let Some(card) = key_in(shape, object, name) {
        return Some(card);
    }
    let takes_fields = shape
        .objects()
        .iter()
        .any(|o| o.other.is_some_and(|other| other.names == super::schema::Names::Fields));
    if takes_fields && let Some(card) = catalog::field_card(view, stmt, name) {
        return Some(card);
    }
    // An update operator stands where gridpnt reads; say what it is.
    mql::UPDATE_OPERATORS
        .iter()
        .find(|w| w.name == name)
        .filter(|_| stmt.language.shell)
        .map(|w| {
            format!(
                "**`{}`** — {} gridpnt reads only: the guard refuses every update.",
                w.name, w.doc
            )
        })
}

fn value_hover(view: &View, stmt: &Stmt<'_>, inside: usize, written: &str) -> Option<String> {
    let spot = tree::locate(stmt.tree(), inside)?;
    if !matches!(spot.place, Place::Value { .. }) {
        return None;
    }
    let value = super::parser::unquote(written);
    let shape = shape_at(stmt.language, &spot);
    for text in shape.texts() {
        match text {
            Text::OneOf(words) => {
                if let Some(word) = words.iter().find(|w| w.name == value) {
                    return Some(format!("**`\"{}\"`** — {}", word.name, word.doc));
                }
            }
            Text::Container => {
                if let Some(card) = catalog::container_card(view, stmt, &value) {
                    return Some(card);
                }
            }
            Text::Field => {
                if let Some(card) = catalog::field_card(view, stmt, &value) {
                    return Some(card);
                }
            }
            Text::Inner(Inner::Path) => {
                if let Some(variable) = value.strip_prefix("$$") {
                    let name = variable.split('.').next().unwrap_or(variable);
                    if let Some(found) = mql::SYSTEM_VARIABLES.iter().find(|v| v.name == name) {
                        return Some(format!("**`$${}`** — {}", found.name, found.doc));
                    }
                    return Some(format!("**`$${name}`** — a variable"));
                }
                if let Some(field) = value.strip_prefix('$') {
                    return Some(
                        catalog::field_card(view, stmt, field)
                            .unwrap_or_else(|| format!("**`${field}`** — the value of field `{field}`")),
                    );
                }
            }
            Text::Inner(Inner::RtdbOrder) => {
                if let Some(word) = lang::rtdb::ORDER_SPECIAL.iter().find(|w| w.name == value) {
                    return Some(format!("**`\"{}\"`** — {}", word.name, word.doc));
                }
            }
            _ => {}
        }
    }
    None
}
