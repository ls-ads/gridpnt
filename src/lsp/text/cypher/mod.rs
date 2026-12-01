//! The Cypher language service, for Neo4j and Aura, Amazon Neptune's
//! openCypher and FalkorDB. (EDIT-005, D-052)
//!
//! - `lexer` and `parser`: a tolerant parser of the whole language.
//! - `scope`: the variables each statement binds and uses.
//! - `complete`: completion; `format`: the layout; `docs`: the functions,
//!   procedures and clauses.
//!
//! The catalog a connection keeps for a graph lists "Node labels" and
//! "Relationship types", and under each the properties seen in a sample;
//! completion, hover and diagnostics read names from there.

mod complete;
pub mod docs;
mod format;
mod lexer;
pub mod parser;
pub mod scope;
#[cfg(test)]
mod tests;

use std::ops::Range;
use std::sync::Arc;

use crate::backend::NodeKind;
use crate::guard::QueryLanguage;
use crate::lsp::features::{KindTable, Symbol, SymbolKind, TokenType};
use crate::lsp::service::{
    CodeAction, CompletionList, Diagnostic, Edit, Features, Highlight, Hover, InlayHint, LanguageService, Query,
    Severity, SignatureHelp,
};
use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{At, Bias, Element, Node, SyntaxKind, Token};
use crate::lsp::text::binding::Bindings;
use crate::lsp::text::docs as shared_docs;
use crate::lsp::text::kinds::{
    ARGS, CALL, COMMA, CONSTANT, DOT, FIELD, FUNCTION, KEYWORD, LABEL, LIST, MAP, OPERATOR, PARAMETER, TYPE, VARIABLE,
};
use crate::lsp::text::printer;
use crate::lsp::text::support::{self, Unknown, code};

use parser::{ACCESS, BLOCK, CASE, COMPREHENSION, MAP_PROJECTION, NODE, PROCEDURE, QUANTIFIED, REDUCE, REL};
use scope::{VarKind, unquote};

/// The catalog's two groups, as the Neo4j and Neptune backends name them.
pub const LABELS_GROUP: &str = "Node labels";
pub const TYPES_GROUP: &str = "Relationship types";

pub static CYPHER_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (CONSTANT, TokenType::Keyword),
        (VARIABLE, TokenType::Variable),
        (FUNCTION, TokenType::Function),
        (LABEL, TokenType::Class),
        (FIELD, TokenType::Property),
        (PARAMETER, TokenType::Parameter),
        (TYPE, TokenType::Type),
        (OPERATOR, TokenType::Operator),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::BLOCK_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[
        SyntaxKind::STATEMENT,
        BLOCK,
        LIST,
        MAP,
        MAP_PROJECTION,
        CASE,
        COMPREHENSION,
    ],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

pub struct CypherService;

impl LanguageService for CypherService {
    fn features(&self) -> Features {
        Features::COMPLETION
            .union(Features::HOVER)
            .union(Features::SIGNATURE_HELP)
            .union(Features::DEFINITION)
            .union(Features::REFERENCES)
            .union(Features::HIGHLIGHT)
            .union(Features::RENAME)
            .union(Features::FORMATTING)
            .union(Features::RANGE_FORMATTING)
            .union(Features::INLAY_HINTS)
    }

    fn parse_statement(&self, text: &str, _language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        parser::parse(text)
    }

    fn kinds(&self) -> &'static KindTable {
        &CYPHER_KINDS
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        complete::complete(q, at)
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        if let Some(doc) = docs::function(label) {
            return Some(doc.card("cypher"));
        }
        if let Some(procedure) = docs::PROCEDURES
            .iter()
            .find(|p| p.doc.name == label || p.doc.name.rsplit('.').next() == Some(label))
        {
            return Some(procedure_card(procedure));
        }
        shared_docs::find(docs::CLAUSES, label, true).map(|d| d.syntax_card("cypher"))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        let (statement, rel) = support::statement_at(q, at, false)?;
        let tree = &statement.tree;
        let token = word_at(tree, rel)?;
        let start = statement.range.start;
        let range = Some(start + token.start..start + token.start + token.item.len());
        let markdown = match token.item.kind {
            FUNCTION => {
                let name = called_name(tree, token.start);
                match docs::procedure(&name) {
                    Some(procedure) => procedure_card(procedure),
                    None => docs::function(&name)?.card("cypher"),
                }
            }
            LABEL => {
                let relationship = in_relationship(tree, token.start);
                label_card(q, &unquote(&token.item.text), relationship)
            }
            FIELD => property_card(q, tree, &token)?,
            VARIABLE => {
                let scopes = scope::analyze(tree);
                let (name, info) = scopes.at(token.start)?;
                format!("**{name}** — {}", info.describe())
            }
            KEYWORD => clause_card(tree, &token)?,
            PARAMETER => format!(
                "{} is a parameter. gridpnt runs Cypher without parameters, so the server has no value for it: write the value itself.",
                code(&token.item.text)
            ),
            _ => return None,
        };
        Some(Hover { markdown, range })
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        let (statement, rel) = support::statement_at(q, at, false)?;
        let tree = &statement.tree;
        let cover = tree.covering(rel, Bias::Left)?;
        for ancestor in cover.ancestors() {
            let node = ancestor.item;
            let end = ancestor.start + node.len();
            let closed = node
                .children()
                .last()
                .is_some_and(|c| c.kind() == crate::lsp::text::kinds::R_PAREN);
            let open_at = open_paren(node, ancestor.start);
            let inside = open_at.is_some_and(|open| open < rel && (rel < end || !closed));
            match node.kind {
                ARGS if inside => {
                    let name = called_name(tree, ancestor.start);
                    let doc = docs::function(&name).or_else(|| docs::procedure(&name).map(|p| &p.doc))?;
                    let argument = commas_before(node, ancestor.start, rel);
                    return Some(shared_docs::signature_help(doc, argument));
                }
                QUANTIFIED | REDUCE if inside => {
                    let name = called_name(tree, ancestor.start);
                    return docs::function(&name).map(|doc| shared_docs::signature_help(doc, 0));
                }
                _ => {}
            }
        }
        None
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        bindings_at(q, at).map_or_else(Vec::new, |b| b.definition(at))
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        bindings_at(q, at).map_or_else(Vec::new, |b| b.references(at, include_declaration))
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        bindings_at(q, at).map_or_else(Vec::new, |b| b.highlights(at))
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        bindings_at(q, at)?.at(at).map(|o| o.range.clone())
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        let Some((statement, _)) = support::statement_at(q, at, false) else {
            return Ok(Vec::new());
        };
        let Some(bindings) = bindings_at(q, at) else {
            return Ok(Vec::new());
        };
        let mut edits = bindings.rename(at, new_name, spell)?;
        // A column `YIELD` names is the procedure's: it keeps its name and
        // takes the new one with `AS`.
        let start = statement.range.start;
        for item in yield_items(&statement.tree) {
            let binder = start + item.binder.start..start + item.binder.end;
            let Some(edit) = edits.iter_mut().find(|e| e.range == binder) else {
                continue;
            };
            match item.column {
                None => edit.new_text = format!("{} AS {}", &statement.text[item.binder.clone()], edit.new_text),
                Some(column) if unquote(&statement.text[column.clone()]) == new_name.trim() => {
                    // Its own name again: the alias goes.
                    edit.range = start + column.start..binder.end;
                    edit.new_text = statement.text[column].to_string();
                }
                Some(_) => {}
            }
        }
        Ok(edits)
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        problems(q).iter().filter_map(|p| p.fix(&range)).collect()
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        printer::format_document(q, range, &format::CypherStyle)
    }

    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        let mut out = Vec::new();
        for statement in &q.analysis.statements {
            if statement.range.end < range.start || statement.range.start > range.end {
                continue;
            }
            out.extend(support::parameter_hints(
                &statement.tree,
                statement.range.start,
                q.text(),
                &range,
                docs::function,
            ));
        }
        out
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = support::syntax_diagnostics(q);
        out.extend(problems(q).iter().map(Unknown::diagnostic));
        out
    }

    /// Each statement, with the variables it binds.
    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        let mut symbols = crate::lsp::features::symbols(&q.analysis.tree, q.text(), &CYPHER_KINDS);
        for (symbol, statement) in symbols.iter_mut().zip(&q.analysis.statements) {
            let scopes = scope::analyze(&statement.tree);
            let start = statement.range.start;
            for occurrence in scopes.bindings.occurrences.iter().filter(|o| o.definition) {
                let range = start + occurrence.range.start..start + occurrence.range.end;
                symbol.children.push(Symbol {
                    name: scopes.bindings.symbols[occurrence.symbol].name.clone(),
                    detail: scopes.info[occurrence.symbol].describe(),
                    kind: SymbolKind::Variable,
                    selection: range.clone(),
                    range,
                    children: Vec::new(),
                });
            }
        }
        symbols
    }
}

/// The bindings of the statement at `at`, in document offsets.
fn bindings_at(q: &Query<'_>, at: usize) -> Option<Bindings> {
    let (statement, _) = support::statement_at(q, at, false)?;
    let mut bindings = scope::analyze(&statement.tree).bindings;
    bindings.shift(statement.range.start);
    Some(bindings)
}

/// One item of a `YIELD`, in statement offsets: the name it binds, and the
/// procedure's column it renames, when it has `AS`.
struct YieldItem {
    binder: Range<usize>,
    column: Option<Range<usize>>,
}

/// The items of every `YIELD` in a statement's tree.
fn yield_items(tree: &Node) -> Vec<YieldItem> {
    let mut out = Vec::new();
    for clause in tree.nodes(0) {
        if clause.item.kind != crate::lsp::text::kinds::CLAUSE {
            continue;
        }
        // The clause's own first word, written as a token of its own.
        let first = clause.item.children().iter().find(|c| !c.kind().is_trivia());
        let starts_yield =
            matches!(first, Some(Element::Token(t)) if t.kind == KEYWORD && t.text.eq_ignore_ascii_case("YIELD"));
        if !starts_yield {
            continue;
        }
        for item in clause.item.nodes(clause.start) {
            if item.item.kind != parser::PROJECTION {
                continue;
            }
            let tokens = item.item.tokens(item.start);
            let Some(binder) = tokens.iter().find(|t| t.item.kind == VARIABLE) else {
                continue;
            };
            let column = tokens.iter().find(|t| t.item.kind == FIELD);
            out.push(YieldItem {
                binder: binder.start..binder.start + binder.item.len(),
                column: column.map(|t| t.start..t.start + t.item.len()),
            });
        }
    }
    out
}

/// A name as Cypher writes it: bare when it can be, else in backticks.
fn spell(name: &str) -> Result<String, String> {
    let mut chars = name.chars();
    let plain = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
        && !parser::is_reserved(name)
        && !parser::is_clause_word(name);
    Ok(if plain {
        name.to_string()
    } else {
        format!("`{}`", name.replace('`', "``"))
    })
}

/// The word under the cursor, or the one just before it.
fn word_at(tree: &Node, at: usize) -> Option<At<'_, Token>> {
    let is_word = |kind: SyntaxKind| complete::is_word(kind) || kind == PARAMETER;
    [Bias::Right, Bias::Left]
        .into_iter()
        .filter_map(|bias| tree.covering(at, bias))
        .map(|cover| cover.token)
        .find(|token| is_word(token.item.kind))
}

/// The dotted name of the call or procedure whose node holds the token
/// at `start` (or starts there).
fn called_name(tree: &Node, start: usize) -> String {
    let Some(cover) = tree.covering(start, Bias::Right) else {
        return String::new();
    };
    let Some(call) = cover
        .ancestors()
        .find(|a| matches!(a.item.kind, CALL | PROCEDURE | QUANTIFIED | REDUCE))
    else {
        return String::new();
    };
    call.item
        .tokens(call.start)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia())
        .take_while(|t| t.item.kind == FUNCTION || t.item.kind == DOT)
        .map(|t| t.item.text.to_string())
        .collect()
}

fn in_relationship(tree: &Node, start: usize) -> bool {
    support::ancestors_at(tree, start)
        .iter()
        .find(|a| matches!(a.item.kind, NODE | REL))
        .is_some_and(|a| a.item.kind == REL)
}

/// Where the `(` of a call's arguments is.
fn open_paren(node: &Node, start: usize) -> Option<usize> {
    let mut offset = start;
    for child in node.children() {
        if child.kind() == crate::lsp::text::kinds::L_PAREN {
            return Some(offset);
        }
        offset += child.len();
    }
    None
}

/// How many argument-separating commas come before `at`.
fn commas_before(args: &Node, start: usize, at: usize) -> usize {
    let mut offset = start;
    let mut count = 0;
    for child in args.children() {
        if offset >= at {
            break;
        }
        if child.kind() == COMMA {
            count += 1;
        }
        offset += child.len();
    }
    count
}

fn procedure_card(procedure: &docs::Procedure) -> String {
    let outputs: Vec<String> = procedure
        .outputs
        .iter()
        .map(|(name, ty)| format!("{name} :: {ty}"))
        .collect();
    format!(
        "```cypher\nCALL {}() YIELD {}\n```\n\n{}",
        procedure.doc.name,
        outputs.join(", "),
        procedure.doc.summary
    )
}

/// A label's or relationship type's card: its properties as the catalog
/// cache knows them.
fn label_card(q: &Query<'_>, name: &str, relationship: bool) -> String {
    let (group, what, written) = if relationship {
        (TYPES_GROUP, "relationship type", format!("[:{name}]"))
    } else {
        (LABELS_GROUP, "label", format!("(:{name})"))
    };
    let mut md = format!("```cypher\n{written}\n```\n\n{what}");
    if let Some(found) = support::cached(q.catalog, &[group])
        .and_then(|nodes| support::find_node(&nodes, name).map(|n| n.detail.clone()))
        && !found.is_empty()
        && found != what
    {
        md.push_str(&format!(": {found}"));
    }
    if let Some(properties) = support::listing(q.catalog, &[group, name]) {
        let lines: Vec<String> = properties
            .iter()
            .filter(|p| p.kind == NodeKind::Column)
            .take(40)
            .map(|p| {
                if p.detail.is_empty() {
                    format!("- `{}`", p.name)
                } else {
                    format!("- `{}` {}", p.name, p.detail)
                }
            })
            .collect();
        if !lines.is_empty() {
            md.push_str("\n\nProperties seen in a sample:\n");
            md.push_str(&lines.join("\n"));
        }
    }
    md
}

/// A property's card: its types under the labels of the variable it is
/// read from.
fn property_card(q: &Query<'_>, tree: &Node, token: &At<'_, Token>) -> Option<String> {
    let name = unquote(&token.item.text);
    let scopes = scope::analyze(tree);
    let ancestors = support::ancestors_at(tree, token.start);
    // The variable the property belongs to: `n.name`, `n {.name}`, or the
    // node or relationship whose map holds it.
    let mut labels = std::collections::BTreeSet::new();
    let mut relationship = false;
    if let Some(owner) = ancestors
        .iter()
        .find(|a| matches!(a.item.kind, ACCESS | MAP_PROJECTION | NODE | REL))
    {
        match owner.item.kind {
            NODE | REL => {
                relationship = owner.item.kind == REL;
                for t in owner.item.tokens(owner.start) {
                    if t.item.kind == LABEL {
                        labels.insert(unquote(&t.item.text));
                    }
                }
            }
            _ => {
                let variable = owner
                    .item
                    .tokens(owner.start)
                    .into_iter()
                    .find(|t| t.item.kind == VARIABLE);
                if let Some((_, info)) = variable.and_then(|v| scopes.at(v.start)) {
                    labels = info.labels.clone();
                    relationship = info.kind == VarKind::Relationship;
                }
            }
        }
    }
    let group = if relationship { TYPES_GROUP } else { LABELS_GROUP };
    let mut lines = Vec::new();
    for label in &labels {
        if let Some(properties) = support::listing(q.catalog, &[group, label])
            && let Some(found) = support::find_node(&properties, &name)
        {
            lines.push(format!(
                "- on {}: {}",
                if relationship {
                    format!("[:{label}]")
                } else {
                    format!(":{label}")
                },
                found.detail
            ));
        }
    }
    let mut md = format!("**{name}** — property");
    if !lines.is_empty() {
        md.push_str("\n\n");
        md.push_str(&lines.join("\n"));
    }
    Some(md)
}

/// The card of a clause keyword: its syntax and what it does.
fn clause_card(tree: &Node, token: &At<'_, Token>) -> Option<String> {
    let word = token.item.text.to_ascii_uppercase();
    let ancestors = support::ancestors_at(tree, token.start);
    let clause = ancestors
        .iter()
        .find(|a| a.item.kind == crate::lsp::text::kinds::CLAUSE)?;
    if clause.start != token.start && !matches!(word.as_str(), "MATCH" | "BY") {
        return None;
    }
    let name = match word.as_str() {
        "OPTIONAL" | "MATCH" if complete::clause_word(clause.item) == "OPTIONAL" => "OPTIONAL MATCH",
        "ORDER" | "BY" => "ORDER BY",
        "DETACH" => "DELETE",
        other => other,
    };
    shared_docs::find(docs::CLAUSES, name, true).map(|d| d.syntax_card("cypher"))
}

/// What the language itself finds wrong, beyond syntax: names the catalog
/// does not have, variables used where none is bound, calls with the
/// wrong number of arguments, and parameters, which gridpnt never sends.
fn problems(q: &Query<'_>) -> Vec<Unknown> {
    let mut out = Vec::new();
    let labels = support::complete(q.catalog, &[LABELS_GROUP]);
    let types = support::complete(q.catalog, &[TYPES_GROUP]);
    let connection = q.context.connection_name().unwrap_or("this connection").to_string();
    for statement in &q.analysis.statements {
        if q.cancel.is_cancelled() {
            break;
        }
        let start = statement.range.start;
        let tree = &statement.tree;
        for token in tree.tokens(0) {
            let range = start + token.start..start + token.start + token.item.len();
            match token.item.kind {
                LABEL => {
                    let relationship = in_relationship(tree, token.start);
                    let (known, what) = if relationship {
                        (&types, "relationship type")
                    } else {
                        (&labels, "label")
                    };
                    let Some(known) = known else { continue };
                    let name = unquote(&token.item.text);
                    if known.iter().any(|n| n.name == name) {
                        continue;
                    }
                    let suggestion = support::closest(&name, known.iter().map(|n| n.name.as_str()))
                        .map(|s| spell(s).unwrap_or_else(|_| s.to_string()));
                    out.push(Unknown {
                        range,
                        message: format!("no {what} {} in the catalog cache of `{connection}`", code(&name)),
                        severity: Severity::Warning,
                        suggestion,
                        code: support::UNKNOWN_NAME,
                    });
                }
                PARAMETER => out.push(Unknown {
                    range,
                    message: format!(
                        "{} has no value: gridpnt runs Cypher without parameters, so write the value itself",
                        code(&token.item.text)
                    ),
                    severity: Severity::Warning,
                    suggestion: None,
                    code: support::UNSET_PARAMETER,
                }),
                _ => {}
            }
        }
        // Calls with the wrong number of arguments.
        for call in tree.nodes(0) {
            if call.item.kind != CALL {
                continue;
            }
            let name = called_name(tree, call.start);
            let Some(doc) = docs::function(&name) else { continue };
            let Some(args) = call.item.children().iter().find_map(|c| match c {
                Element::Node(n) if n.kind == ARGS => Some(n),
                _ => None,
            }) else {
                continue;
            };
            let star = args.children().iter().any(|c| c.kind() == OPERATOR);
            let given = if star { 1 } else { count_arguments(args) };
            let (min, max) = (doc.min_args(), doc.max_args());
            if given < min || max.is_some_and(|max| given > max) {
                let range = start + call.start..start + call.start + call.item.len();
                out.push(Unknown {
                    range,
                    message: support::arity_message(&code(doc.name), min, max, given),
                    severity: Severity::Error,
                    suggestion: None,
                    code: support::ARITY,
                });
            }
        }
        // Variables used where none is bound.
        if statement.errors.is_empty() {
            for undefined in scope::analyze(tree).undefined {
                let suggestion = support::closest(&undefined.name, undefined.in_scope.iter().map(String::as_str))
                    .map(str::to_string);
                out.push(Unknown {
                    range: start + undefined.range.start..start + undefined.range.end,
                    message: format!("{} is not defined here", code(&undefined.name)),
                    severity: Severity::Warning,
                    suggestion,
                    code: support::UNBOUND_VARIABLE,
                });
            }
        }
    }
    out
}

/// How many arguments a call's `ARGS` node holds.
fn count_arguments(args: &Node) -> usize {
    let mut count = 0;
    let mut pending = false;
    for child in args.children() {
        let kind = child.kind();
        if kind.is_trivia() || crate::lsp::text::kinds::is_open(kind) || (kind == KEYWORD && is_distinct(child)) {
            continue;
        }
        if kind == COMMA || crate::lsp::text::kinds::is_close(kind) {
            if pending {
                count += 1;
            }
            pending = false;
        } else {
            pending = true;
        }
    }
    count + usize::from(pending)
}

fn is_distinct(element: &Element) -> bool {
    matches!(element, Element::Token(t) if t.text.eq_ignore_ascii_case("DISTINCT"))
}
