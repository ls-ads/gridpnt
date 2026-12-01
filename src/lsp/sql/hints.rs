//! Inlay hints: the parameter names of a call's arguments, and the columns
//! a `*` or `t.*` stands for. (EDIT-005)
//!
//! Parameter names show only for calls of two or more arguments, where an
//! argument is not already written as its parameter's name, and only for
//! functions whose list names their parameters. A `*` shows its columns
//! when they are all known: from the catalog cache, or on a local file
//! (SQLite, DuckDB, Access), which answers at once, read from the file
//! (`Lookup::cached_or_local`). Hints never wait on a network database for
//! a listing. The function list is the connection's own once it has come
//! (`Query::functions`): the first request on a connection that can list
//! its functions asks for them in the background, and on a local file
//! waits for them.

use std::ops::Range;

use super::catalog::Lookup;
use super::complete::parameter_name;
use super::model;
use super::service::statements;
use super::syntax::*;
use crate::lsp::functions::FunctionList;
use crate::lsp::service::{InlayHint, Query};
use crate::lsp::syntax::{Element, Node};

/// Most columns a `*` hint lists before saying how many more there are.
const MAX_STAR_COLUMNS: usize = 8;

pub fn inlay_hints(q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
    let functions = q.functions();
    let lookup = Lookup::cached_or_local(q.catalog);
    let mut out = Vec::new();
    for statement in statements(q) {
        if statement.end() < range.start || statement.start > range.end {
            continue;
        }
        let mut calls = Vec::new();
        collect_calls(statement.tree, 0, &mut calls);
        for (call, at) in calls {
            parameter_hints(&functions, call, at, statement.start, &mut out);
        }
        let model = statement.model();
        for (s, scope) in model.scopes.iter().enumerate() {
            for output in &scope.outputs {
                let Some(qualifier) = &output.star else { continue };
                let columns = model.star_columns(s, qualifier, &lookup);
                if !columns.complete || columns.list.is_empty() {
                    continue;
                }
                let names: Vec<&str> = columns
                    .list
                    .iter()
                    .map(|c| c.name.as_str())
                    .take(MAX_STAR_COLUMNS)
                    .collect();
                let more = columns.list.len().saturating_sub(MAX_STAR_COLUMNS);
                let mut label = names.join(", ");
                if more > 0 {
                    label.push_str(&format!(", +{more} more"));
                }
                out.push(InlayHint {
                    offset: statement.start + output.expr.end,
                    label: format!(" {label}"),
                });
            }
        }
    }
    out.retain(|hint| range.start <= hint.offset && hint.offset <= range.end);
    out
}

fn collect_calls<'a>(node: &'a Node, start: usize, out: &mut Vec<(&'a Node, usize)>) {
    if node.kind == CALL_EXPR {
        out.push((node, start));
    }
    let mut at = start;
    for child in node.children() {
        if let Element::Node(inner) = child {
            collect_calls(inner, at, out);
        }
        at += child.len();
    }
}

/// `name: ` before each argument of a call, where it helps.
fn parameter_hints(functions: &FunctionList, call: &Node, start: usize, base: usize, out: &mut Vec<InlayHint>) {
    let Some(callee) = child(call, OBJECT_NAME) else { return };
    let Some(name) = model::names(callee, 0).pop() else {
        return;
    };
    let mut at = start;
    let mut arguments: Vec<(usize, String)> = Vec::new();
    for element in call.children() {
        if let Element::Node(args) = element
            && args.kind == ARG_LIST
        {
            let mut offset = at;
            for part in args.children() {
                if let Element::Node(argument) = part {
                    let range = model::trimmed(argument, offset);
                    arguments.push((range.start, argument.text().trim().to_string()));
                }
                offset += part.len();
            }
        }
        at += element.len();
    }
    if arguments.len() < 2 {
        return;
    }
    let found = functions.find(&name.text);
    let signature = found
        .iter()
        .flat_map(|f| f.signatures.iter())
        .find(|s| s.parameters.len() == arguments.len());
    let Some(signature) = signature else { return };
    for ((offset, text), parameter) in arguments.iter().zip(&signature.parameters) {
        let parameter = parameter_name(parameter);
        // A parameter written with its keyword (`INTERVAL n unit`) is
        // spelled out by the argument itself.
        let generic = parameter.is_empty()
            || parameter.contains("...")
            || parameter.contains(' ')
            || (parameter.starts_with("arg") && parameter[3..].chars().all(|c| c.is_ascii_digit()));
        if generic || text.eq_ignore_ascii_case(parameter) {
            continue;
        }
        out.push(InlayHint {
            offset: base + offset,
            label: format!("{parameter}: "),
        });
    }
}
