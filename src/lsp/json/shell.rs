//! What MongoDB's shell methods and constructors take: signature help
//! while their arguments are written, and the parameters' names as inlay
//! hints before the arguments of those that take more than one. (EDIT-005)

use std::ops::Range;

use super::lang::mql::{self, Method};
use super::lexer::{ARGUMENTS, CALL, COMMA, CONSTRUCTION, CONSTRUCTOR, METHOD, R_PAREN, SHELL};
use super::stmt::{self, Stmt};
use super::tree::{self, NodeAt};
use crate::lsp::service::{InlayHint, Query, SignatureHelp, SignatureInfo};
use crate::lsp::syntax::Bias;

/// The method (or constructor) whose arguments `arguments` are, given the
/// nodes around it.
fn method_of(chain: &[NodeAt<'_>], arguments: NodeAt<'_>) -> Option<&'static Method> {
    let at = chain
        .iter()
        .position(|n| n.start == arguments.start && n.item.kind == ARGUMENTS)?;
    let owner = *chain.get(at.checked_sub(1)?)?;
    let first_token = |kind| {
        tree::children(owner)
            .into_iter()
            .find_map(|part| part.token().filter(|t| t.item.kind == kind))
    };
    match owner.item.kind {
        CALL => {
            let name = first_token(METHOD)?;
            let shell = chain[..at].iter().rev().find(|n| n.item.kind == SHELL)?;
            let main = tree::shell(*shell).calls.first().map(|c| c.node.start);
            mql::method(&name.item.text, main != Some(owner.start))
        }
        CONSTRUCTION => mql::constructor(&first_token(CONSTRUCTOR)?.item.text),
        _ => None,
    }
}

fn signature(method: &Method) -> SignatureInfo {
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
    let mut documentation = method.doc.to_string();
    for parameter in method.parameters {
        documentation.push_str(&format!("\n\n`{}`: {}", parameter.name, parameter.doc));
    }
    SignatureInfo {
        label: format!("{}({})", method.name, parameters.join(", ")),
        documentation,
        parameters,
    }
}

/// Signature help for the call whose arguments the cursor is in.
pub fn signature_help(q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
    let stmt = stmt::at(q, at)?;
    let rel = at.checked_sub(stmt.start())?;
    let cover = stmt.tree().covering(rel, Bias::Left)?;
    let chain = cover.nodes.clone();
    for arguments in chain.iter().rev().filter(|n| n.item.kind == ARGUMENTS) {
        let parts = tree::children(*arguments);
        let closed_before = parts
            .last()
            .is_some_and(|p| p.kind() == R_PAREN && p.range().end <= rel);
        if arguments.start >= rel || closed_before {
            continue;
        }
        let Some(method) = method_of(&chain, *arguments) else {
            continue;
        };
        let active = parts
            .iter()
            .filter(|p| p.kind() == COMMA && p.range().end <= rel)
            .count();
        return Some(SignatureHelp {
            signatures: vec![signature(method)],
            active_signature: 0,
            active_parameter: active.min(method.parameters.len().saturating_sub(1)),
        });
    }
    None
}

/// The parameters' names before the arguments of calls that take more than
/// one, within `range`.
pub fn inlay_hints(q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
    let mut out = Vec::new();
    for stmt in stmt::all(q) {
        let span = stmt.statement.range.clone();
        if span.end < range.start || span.start > range.end || !stmt.language.shell {
            continue;
        }
        hints(&stmt, &mut out);
    }
    out.retain(|hint| range.start <= hint.offset && hint.offset <= range.end);
    out
}

fn hints(stmt: &Stmt<'_>, out: &mut Vec<InlayHint>) {
    for node in stmt.root().item.nodes(0) {
        if node.item.kind != ARGUMENTS {
            continue;
        }
        let Some(cover) = stmt.tree().covering(node.start, Bias::Right) else {
            continue;
        };
        let Some(method) = method_of(&cover.nodes, node) else {
            continue;
        };
        if method.parameters.len() < 2 {
            continue;
        }
        for (argument, parameter) in tree::elements(node).iter().zip(method.parameters) {
            out.push(InlayHint {
                offset: stmt.start() + argument.range().start,
                label: format!("{}: ", parameter.name),
            });
        }
    }
}
