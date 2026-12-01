//! Code actions for the JSON languages: add a key the object needs, quote
//! a key written without quotes, put a value the schema wants in a list
//! into one, and write a single-quoted JSON string with double quotes.
//! (EDIT-005)

use std::ops::Range;

use super::lexer::{KEY, OBJECT, OPERATOR};
use super::parser::Syntax;
use super::schema::{Key, Kind, Shape, Text, command_of, kind_of};
use super::stmt::{self, Stmt, shape_at};
use super::tree::{self, NodeAt, Place, Value};
use crate::lsp::service::{CodeAction, Edit, Query};
use crate::lsp::syntax::SyntaxKind;

pub fn code_actions(q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
    let mut out = Vec::new();
    for stmt in stmt::all(q) {
        let span = stmt.statement.range.clone();
        if span.end < range.start || span.start > range.end {
            continue;
        }
        let rel = range.start.saturating_sub(span.start)..range.end.saturating_sub(span.start);
        required_keys(&stmt, rel.clone(), &mut out);
        tokens(&stmt, rel, &mut out);
    }
    out
}

/// A placeholder value for a key, by what it takes.
fn placeholder(shape: Shape) -> &'static str {
    match shape {
        Shape::Object(_) | Shape::Command(_) => "{}",
        Shape::List(_) | Shape::Tuple(_) => "[]",
        Shape::Text(_) => "\"\"",
        Shape::Integer(_) | Shape::Number => "0",
        Shape::Boolean => "true",
        Shape::Null => "null",
        Shape::Either(options) => options.first().map_or("null", |s| placeholder(*s)),
        Shape::Any => "null",
    }
}

/// Keys an object needs but lacks: its schema's required keys, and one of
/// the keys of which a language needs one.
fn missing(stmt: &Stmt<'_>, shape: Shape, object: NodeAt<'_>, top: bool) -> Vec<&'static Key> {
    let present: Vec<String> = tree::members(object).iter().filter_map(|m| m.name()).collect();
    let has = |name: &str| present.iter().any(|p| p == name);
    let mut keys: Vec<&'static Key> = Vec::new();
    if let Some(commands) = shape.commands() {
        if let Some(command) = command_of(commands, object) {
            keys.extend(command.options.iter().filter(|k| k.required && !has(k.name)));
        }
        return keys;
    }
    if let [object] = shape.objects().as_slice() {
        keys.extend(object.keys.iter().filter(|k| k.required && !has(k.name)));
    }
    if top {
        for group in stmt.language.one_of {
            if !group.iter().any(|name| has(name))
                && let Some(key) = shape.key(group[0])
            {
                keys.push(key);
            }
        }
    }
    keys
}

/// "Add `selector`" for the object around the cursor, or the statement's
/// own object.
fn required_keys(stmt: &Stmt<'_>, range: Range<usize>, out: &mut Vec<CodeAction>) {
    let mut objects: Vec<(NodeAt<'_>, Shape, bool)> = Vec::new();
    if let Some(top) = tree::top(stmt.tree()).and_then(|v| v.object()) {
        let root = if stmt.syntax == Syntax::Shell {
            Shape::Any
        } else {
            stmt.language.root
        };
        objects.push((top, root, true));
    }
    // The innermost object around the cursor, by where its keys go.
    if let Some(cover) = stmt.tree().covering(range.start, crate::lsp::syntax::Bias::Right)
        && let Some(object) = cover.ancestors().find(|n| n.item.kind == OBJECT).copied()
        && let Some(spot) = tree::locate(stmt.tree(), object.start + 1)
        && spot.object.is_some_and(|o| o.start == object.start)
        && !objects.iter().any(|(o, _, _)| o.start == object.start)
    {
        objects.push((object, shape_at(stmt.language, &spot), false));
    }
    for (object, shape, top) in objects {
        for key in missing(stmt, shape, object, top) {
            let members = tree::members(object);
            let quoted = if stmt.syntax == Syntax::Shell && super::schema::is_identifier(key.name) {
                key.name.to_string()
            } else {
                serde_json::to_string(key.name).unwrap_or_default()
            };
            let pair = format!("{quoted}: {}", placeholder(key.value));
            let new_text = if members.is_empty() { pair } else { format!("{pair}, ") };
            let at = object.start + 1;
            out.push(CodeAction {
                title: format!("Add `{}`", key.name),
                kind: "quickfix",
                edits: vec![Edit {
                    range: stmt.absolute(at..at),
                    new_text,
                }],
                command: None,
            });
        }
    }
}

/// Actions on the tokens in `range`: quote a bare key, use double quotes,
/// put a value in a list.
fn tokens(stmt: &Stmt<'_>, range: Range<usize>, out: &mut Vec<CodeAction>) {
    for token in tree::significant_tokens(stmt.root()) {
        let span = token.range(token.item.len());
        if span.end < range.start || span.start > range.end {
            continue;
        }
        let text = &*token.item.text;
        let json = stmt.syntax == Syntax::Json;
        if json && matches!(token.item.kind, KEY | OPERATOR) && !text.starts_with(['"', '\'']) {
            out.push(CodeAction {
                title: format!("Quote the key `{text}`"),
                kind: "quickfix",
                edits: vec![Edit {
                    range: stmt.absolute(span.clone()),
                    new_text: serde_json::to_string(text).unwrap_or_default(),
                }],
                command: None,
            });
        }
        let string = matches!(token.item.kind, SyntaxKind::STRING | KEY | OPERATOR) && text.starts_with('\'');
        if json && string && text.len() > 1 && text.ends_with('\'') {
            let body = super::parser::unquote(text);
            out.push(CodeAction {
                title: "Use double quotes, as JSON does".into(),
                kind: "quickfix",
                edits: vec![Edit {
                    range: stmt.absolute(span.clone()),
                    new_text: serde_json::to_string(&body).unwrap_or_default(),
                }],
                command: None,
            });
        }
        if !matches!(token.item.kind, KEY | OPERATOR) {
            wrap(stmt, Value::Token(token), out);
        }
    }
}

/// "Put `x` in a list" for a value whose place takes a list of such
/// values.
fn wrap(stmt: &Stmt<'_>, value: Value<'_>, out: &mut Vec<CodeAction>) {
    let span = value.range();
    let Some(spot) = tree::locate(stmt.tree(), span.start + 1) else {
        return;
    };
    if !matches!(spot.place, Place::Value { .. }) {
        return;
    }
    let kind = kind_of(&value);
    let shape = shape_at(stmt.language, &spot);
    if shape.allows(kind) || matches!(kind, Kind::Broken | Kind::Special) {
        return;
    }
    let item = list_item(shape);
    if item.is_some_and(|item| item.allows(kind) || matches!(item, Shape::Text(Text::Inner(_)))) {
        let text = &stmt.text()[span.clone()];
        out.push(CodeAction {
            title: format!("Put {} in a list", crate::lsp::words::code(text)),
            kind: "quickfix",
            edits: vec![Edit {
                range: stmt.absolute(span),
                new_text: format!("[{text}]"),
            }],
            command: None,
        });
    }
}

fn list_item(shape: Shape) -> Option<Shape> {
    match shape {
        Shape::List(item) => Some(*item),
        Shape::Either(options) => options.iter().find_map(|s| list_item(*s)),
        _ => None,
    }
}
