//! The KQL language service, for Azure Data Explorer and Fabric
//! Eventhouse, Azure Monitor Logs (Log Analytics workspaces) and
//! Application Insights. (EDIT-005, D-052)
//!
//! - `lexer`, `parser`: a tolerant parser of statements and pipelines.
//! - `analysis`: `let` names, and the columns each pipeline stage has.
//! - `complete`, `format`, `docs`: completion, layout, and the operators,
//!   plugins and functions.
//!
//! A Kusto connection's catalog lists databases, their tables and
//! materialized views, and each one's columns with their types; an Azure
//! Monitor connection's lists tables and their columns.

pub mod analysis;
mod complete;
pub mod docs;
mod format;
mod lexer;
pub mod parser;
#[cfg(test)]
mod tests;

use std::ops::Range;
use std::sync::Arc;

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
    ARGS, ASSIGNMENT, CALL, CLAUSE, COMMA, CONSTANT, DOT, DURATION, FIELD, FUNCTION, KEYWORD, LIST, MAP, OPERATOR,
    PAREN, PIPE, PIPELINE, TABLE, TYPE, VARIABLE,
};
use crate::lsp::text::printer;
use crate::lsp::text::support::{self, Unknown, code};

use analysis::{Flow, Lets, unquote};
use parser::{BODY, BRACKETED, FUNCTION_DECL, LET, NAME_PATTERN, PARAM, PARAMS, PARSE_PATTERN};

pub static KQL_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (CONSTANT, TokenType::Keyword),
        (VARIABLE, TokenType::Variable),
        (FUNCTION, TokenType::Function),
        (TABLE, TokenType::Class),
        (FIELD, TokenType::Property),
        (TYPE, TokenType::Type),
        (OPERATOR, TokenType::Operator),
        (DURATION, TokenType::Number),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, BODY, PAREN, LIST, MAP],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

/// Words KQL writes in lower case only: Kusto is case-sensitive, and
/// `Where` is not `where`.
const LOWER_CASE_WORDS: &[&str] = &[
    "by", "on", "and", "or", "with", "of", "asc", "desc", "nulls", "first", "last", "let", "to", "from", "step",
];

pub struct KqlService;

impl LanguageService for KqlService {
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
        &KQL_KINDS
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        complete::complete(q, at)
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        if let Some(doc) = docs::operator(label).or_else(|| docs::SOURCES.iter().find(|d| d.name == label)) {
            return Some(doc.syntax_card("kusto"));
        }
        docs::function(label).map(|d| d.card("kusto"))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        let (statement, rel) = support::statement_at(q, at, true)?;
        let tree = &statement.tree;
        let token = word_at(tree, rel)?;
        let start = statement.range.start;
        let range = Some(start + token.start..start + token.start + token.item.len());
        let lets = analysis::lets(tree);
        let name = unquote(&token.item.text);
        let bound = lets
            .bindings
            .at(token.start)
            .map(|o| lets.bindings.symbols[o.symbol].clone());
        let markdown = match token.item.kind {
            VARIABLE | TABLE | FIELD | FUNCTION if bound.is_some() => {
                let symbol = bound?;
                let found = lets.lets.iter().find(|l| l.name == symbol.name);
                match found {
                    Some(l) => format!("```kusto\n{}\n```", first_line(&statement.text[l.range.clone()])),
                    None => format!("**{}** — {}", symbol.name, symbol.detail),
                }
            }
            TABLE => table_card(q, &name)?,
            KEYWORD => keyword_card(tree, &token)?,
            FUNCTION => docs::function(&token.item.text)?.card("kusto"),
            FIELD => column_card(q, tree, &lets, &token, &name)?,
            _ => return None,
        };
        Some(Hover { markdown, range })
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        let (statement, rel) = support::statement_at(q, at, true)?;
        let tree = &statement.tree;
        let cover = tree.covering(rel.min(tree.len()), Bias::Left)?;
        for ancestor in cover.ancestors() {
            let node = ancestor.item;
            if node.kind == ARGS {
                let end = ancestor.start + node.len();
                let closed = node
                    .children()
                    .last()
                    .is_some_and(|c| c.kind() == crate::lsp::text::kinds::R_PAREN);
                if rel > ancestor.start && (rel < end || !closed) {
                    let name = call_name(tree, ancestor.start)?;
                    let doc = docs::function(&name)?;
                    return Some(shared_docs::signature_help(
                        doc,
                        commas_before(node, ancestor.start, rel),
                    ));
                }
            }
            if node.kind == CLAUSE {
                // An operator's syntax, its part by where the cursor is.
                let word = analysis::operator_word(node);
                let doc = docs::operator(&word)?;
                let seen: Vec<String> = node
                    .tokens(ancestor.start)
                    .into_iter()
                    .filter(|t| t.item.kind == KEYWORD && t.start < rel)
                    .map(|t| t.item.text.to_ascii_lowercase())
                    .collect();
                let active = doc
                    .params
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, part)| {
                        let first = part.trim_start_matches('[').split([' ', '=']).next().unwrap_or("");
                        seen.iter().skip(1).any(|w| w == first)
                    })
                    .map_or(0, |(i, _)| i);
                return Some(crate::lsp::service::SignatureHelp {
                    signatures: vec![crate::lsp::service::SignatureInfo {
                        label: doc.syntax(),
                        documentation: doc.summary.to_string(),
                        parameters: doc.params.iter().map(|p| (*p).to_string()).collect(),
                    }],
                    active_signature: 0,
                    active_parameter: active,
                });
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
        match bindings_at(q, at) {
            Some(bindings) => bindings.rename(at, new_name, spell),
            None => Ok(Vec::new()),
        }
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        problems(q).iter().filter_map(|p| p.fix(&range)).collect()
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        printer::format_document(q, range, &format::KqlStyle)
    }

    /// The names Kusto gives `summarize`'s unnamed aggregates, such as
    /// `count_`, before each.
    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        let mut out = Vec::new();
        for statement in &q.analysis.statements {
            let start = statement.range.start;
            if statement.range.end < range.start || start > range.end {
                continue;
            }
            for stage in statement.tree.nodes(start) {
                if stage.item.kind != CLAUSE || analysis::operator_word(stage.item) != "summarize" {
                    continue;
                }
                for aggregate in analysis::aggregates(stage.item, stage.start) {
                    if !aggregate.named && range.contains(&aggregate.start) {
                        out.push(InlayHint {
                            offset: aggregate.start,
                            label: format!("{} =", aggregate.name),
                        });
                    }
                }
            }
        }
        out
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = support::syntax_diagnostics(q);
        out.extend(problems(q).iter().map(Unknown::diagnostic));
        out
    }

    /// Each statement, with its `let` names.
    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        let mut symbols = crate::lsp::features::symbols(&q.analysis.tree, q.text(), &KQL_KINDS);
        for (symbol, statement) in symbols.iter_mut().zip(&q.analysis.statements) {
            let start = statement.range.start;
            for l in analysis::lets(&statement.tree).lets {
                let range = start + l.range.start..start + l.range.end;
                let name_at = statement.text[l.range.clone()].find(&*l.name).unwrap_or(0);
                let selection = range.start + name_at..range.start + name_at + l.name.len();
                symbol.children.push(Symbol {
                    name: l.name.clone(),
                    detail: if l.function { "function".into() } else { "let".into() },
                    kind: if l.function {
                        SymbolKind::Function
                    } else {
                        SymbolKind::Variable
                    },
                    selection: selection.start.min(range.end)..selection.end.min(range.end),
                    range,
                    children: Vec::new(),
                });
            }
        }
        symbols
    }
}

fn bindings_at(q: &Query<'_>, at: usize) -> Option<Bindings> {
    let (statement, _) = support::statement_at(q, at, true)?;
    let mut bindings = analysis::lets(&statement.tree).bindings;
    bindings.shift(statement.range.start);
    Some(bindings)
}

/// A `let` name as KQL writes it: bare, or in brackets.
fn spell(name: &str) -> Result<String, String> {
    let mut chars = name.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain {
        Ok(name.to_string())
    } else {
        Ok(format!("['{}']", name.replace('\\', "\\\\").replace('\'', "\\'")))
    }
}

fn word_at(tree: &Node, at: usize) -> Option<At<'_, Token>> {
    [Bias::Right, Bias::Left]
        .into_iter()
        .filter_map(|bias| tree.covering(at.min(tree.len()), bias))
        .map(|cover| cover.token)
        .find(|token| complete::is_word(token.item.kind))
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("").trim_end()
}

/// The name of the function whose arguments start at `args`.
fn call_name(tree: &Node, args: usize) -> Option<String> {
    let cover = tree.covering(args, Bias::Right)?;
    let call = cover.ancestors().find(|a| a.item.kind == CALL)?;
    call.item
        .tokens(call.start)
        .into_iter()
        .find(|t| t.item.kind == FUNCTION)
        .map(|t| t.item.text.to_string())
}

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

/// A table's card: where it is, its comment and its columns.
fn table_card(q: &Query<'_>, name: &str) -> Option<String> {
    let (path, node) = analysis::table_path(q.catalog, name)?;
    let what = if node.kind == crate::backend::NodeKind::View {
        "materialized view"
    } else {
        "table"
    };
    let mut md = format!("```kusto\n{}\n```\n\n{what}", node.name);
    if path.len() > 1 {
        md.push_str(&format!(" in database `{}`", path[path.len() - 2]));
    }
    if !node.detail.is_empty() {
        md.push_str(&format!("\n\n{}", node.detail));
    }
    let parts: Vec<&str> = path.iter().map(String::as_str).collect();
    if let Some(columns) = support::listing(q.catalog, &parts) {
        let lines: Vec<String> = columns
            .iter()
            .take(40)
            .map(|c| format!("- `{}` {}", c.name, c.detail))
            .collect();
        if !lines.is_empty() {
            md.push_str("\n\n");
            md.push_str(&lines.join("\n"));
        }
    }
    Some(md)
}

/// An operator's or source command's card.
fn keyword_card(tree: &Node, token: &At<'_, Token>) -> Option<String> {
    let word = token.item.text.to_ascii_lowercase();
    let ancestors = support::ancestors_at(tree, token.start);
    let clause = ancestors.iter().find(|a| a.item.kind == CLAUSE);
    let first = clause.and_then(|c| {
        c.item
            .tokens(c.start)
            .into_iter()
            .find(|t| t.item.kind == KEYWORD)
            .map(|t| t.start)
    });
    if first == Some(token.start) {
        if let Some(doc) = docs::operator(&word) {
            return Some(doc.syntax_card("kusto"));
        }
        if let Some(doc) = docs::SOURCES.iter().find(|d| d.name == word) {
            return Some(doc.syntax_card("kusto"));
        }
    }
    if word == "let" {
        return docs::SOURCES
            .iter()
            .find(|d| d.name == "let")
            .map(|d| d.syntax_card("kusto"));
    }
    None
}

/// A column's card: its type, and the table or operator it comes from.
fn column_card(q: &Query<'_>, tree: &Node, lets: &Lets, token: &At<'_, Token>, name: &str) -> Option<String> {
    let columns = columns_at(q, tree, lets, token.start)?;
    let column = columns.get(name)?;
    let mut md = format!("**{}**", column.name);
    if !column.ty.is_empty() {
        md.push_str(&format!(": {}", column.ty));
    }
    if !column.origin.is_empty() {
        md.push_str(&format!(" — from {}", column.origin));
    }
    Some(md)
}

/// The columns the stage holding `offset` receives (for an assignment's
/// own name, the columns after it are not needed: the card says what the
/// name will be).
fn columns_at(q: &Query<'_>, tree: &Node, lets: &Lets, offset: usize) -> Option<analysis::Columns> {
    let ancestors = support::ancestors_at(tree, offset);
    let pipeline = ancestors.iter().find(|a| a.item.kind == PIPELINE)?;
    let stage = ancestors.iter().find(|a| a.item.kind == CLAUSE);
    let index = match stage {
        Some(stage) => analysis::children(pipeline.item, pipeline.start)
            .iter()
            .filter(|c| !c.element.kind().is_trivia())
            .position(|c| c.start == stage.start)
            .unwrap_or(0),
        None => 0,
    };
    let mut flow = Flow::new(tree, q.catalog, lets);
    let mut columns = flow.into_stage(pipeline.item, pipeline.start, index.saturating_sub(1));
    // A column made in this very stage is described by its stage too.
    if stage.is_some() {
        let after = flow.into_stage(pipeline.item, pipeline.start, index);
        for column in after.list {
            if columns.get(&column.name).is_none() {
                columns.list.push(column);
            }
        }
    }
    Some(columns)
}

/// What KQL itself finds wrong beyond syntax: words in the wrong case,
/// tables and columns the cached catalog does not have, and calls with
/// the wrong number of arguments.
fn problems(q: &Query<'_>) -> Vec<Unknown> {
    let mut out = Vec::new();
    let every_table = analysis::every_table_listed(q.catalog);
    // A miss can search the entire catalog. Reuse the suggestion only within
    // this snapshot, while retaining the range of every occurrence.
    let mut suggestions = std::collections::HashMap::new();
    let connection = q.context.connection_name().unwrap_or("this connection").to_string();
    for statement in &q.analysis.statements {
        if q.cancel.is_cancelled() {
            break;
        }
        let start = statement.range.start;
        let tree = &statement.tree;
        let lets = analysis::lets(tree);
        let mut let_names: Vec<String> = lets.bindings.symbols.iter().map(|s| s.name.clone()).collect();
        // `| as Name` names its input, as `let` would: no table.
        for clause in tree.nodes(0).into_iter().filter(|n| n.item.kind == CLAUSE) {
            if analysis::operator_word(clause.item) == "as" {
                let_names.extend(
                    clause
                        .item
                        .tokens(0)
                        .into_iter()
                        .filter(|t| t.item.kind == TABLE)
                        .map(|t| unquote(&t.item.text)),
                );
            }
        }
        for token in tree.tokens(0) {
            let range = start + token.start..start + token.start + token.item.len();
            let text: &str = &token.item.text;
            match token.item.kind {
                KEYWORD if text.chars().any(|c| c.is_ascii_uppercase()) => {
                    let lower = text.to_ascii_lowercase();
                    let known = docs::operator(&lower).is_some()
                        || docs::SOURCES.iter().any(|d| d.name == lower)
                        || LOWER_CASE_WORDS.contains(&lower.as_str());
                    if known {
                        out.push(Unknown {
                            range,
                            message: format!("KQL is case-sensitive: write {}", code(&lower)),
                            severity: Severity::Error,
                            suggestion: Some(lower),
                            code: support::CASE,
                        });
                    }
                }
                TABLE if every_table => {
                    let name = unquote(text);
                    if let_names.contains(&name) || analysis::table_path(q.catalog, &name).is_some() {
                        continue;
                    }
                    let in_union_pattern = support::ancestors_at(tree, token.start).iter().any(|a| {
                        a.item.kind == NAME_PATTERN && a.item.tokens(0).iter().any(|t| t.item.kind == OPERATOR)
                    });
                    if in_union_pattern {
                        continue;
                    }
                    let suggestion = suggestions
                        .entry(name.clone())
                        .or_insert_with(|| {
                            let near = analysis::near_tables(q.catalog, &name);
                            support::closest(&name, near.iter().map(String::as_str)).map(str::to_string)
                        })
                        .clone();
                    out.push(Unknown {
                        range,
                        message: format!(
                            "no table or view {} in the catalog cache of `{connection}`",
                            code(&name)
                        ),
                        severity: Severity::Warning,
                        suggestion,
                        code: support::UNKNOWN_NAME,
                    });
                }
                _ => {}
            }
        }
        out.extend(unknown_columns(q, tree, &lets, start));
        out.extend(arity(tree, start));
    }
    out
}

/// Calls of functions gridpnt knows, with too few or too many arguments.
fn arity(tree: &Node, start: usize) -> Vec<Unknown> {
    let mut out = Vec::new();
    for call in tree.nodes(0).into_iter().filter(|n| n.item.kind == CALL) {
        let Some(name) = call.item.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION) else {
            continue;
        };
        let Some(doc) = docs::function(&name.item.text) else {
            continue;
        };
        if docs::PLUGINS.iter().any(|p| p.name == doc.name) || doc.name == "dynamic" || doc.name == "typeof" {
            continue;
        }
        let Some(args) = call.item.children().iter().find_map(|c| match c {
            Element::Node(n) if n.kind == ARGS => Some(n),
            _ => None,
        }) else {
            continue;
        };
        let given = support::arguments(args, 0, &args.text()).len();
        let (min, max) = (doc.min_args(), doc.max_args());
        if given < min || max.is_some_and(|max| given > max) {
            out.push(Unknown {
                range: start + call.start..start + call.start + call.item.len(),
                message: support::arity_message(&code(doc.name), min, max, given),
                severity: Severity::Error,
                suggestion: None,
                code: support::ARITY,
            });
        }
    }
    out
}

/// Operators whose column names are checked against the columns they
/// receive, when those are all known.
const CHECKED: &[&str] = &[
    "where",
    "filter",
    "extend",
    "project",
    "summarize",
    "order",
    "sort",
    "top",
    "distinct",
    "project-away",
    "project-keep",
    "project-reorder",
    "mv-expand",
];

/// Columns named in a stage that the stage does not receive.
fn unknown_columns(q: &Query<'_>, tree: &Node, lets: &Lets, start: usize) -> Vec<Unknown> {
    let mut out = Vec::new();
    let names: Vec<&str> = lets.bindings.symbols.iter().map(|s| s.name.as_str()).collect();
    for pipeline in tree.nodes(0).into_iter().filter(|n| n.item.kind == PIPELINE) {
        let stages: Vec<_> = analysis::children(pipeline.item, pipeline.start)
            .into_iter()
            .filter(|c| !c.element.kind().is_trivia())
            .collect();
        let checked = |stage: &analysis::Child<'_>| match stage.element {
            Element::Node(clause) => CHECKED.contains(&analysis::operator_word(clause).as_str()),
            Element::Token(_) => false,
        };
        if !stages.iter().skip(1).any(checked) {
            continue;
        }
        // The columns after each stage, in one pass over the pipeline.
        let flows = Flow::judging(tree, q.catalog, lets).each_stage(pipeline.item, pipeline.start);
        for (index, stage) in stages.iter().enumerate().skip(1) {
            let Element::Node(clause) = stage.element else { continue };
            let word = analysis::operator_word(clause);
            if !CHECKED.contains(&word.as_str()) {
                continue;
            }
            let columns = &flows[index - 1];
            if !columns.exact || columns.list.is_empty() {
                continue;
            }
            // Columns this stage makes may be used later in it (`extend
            // a = 1, b = a + 1`).
            let made = &flows[index];
            for token in column_references(clause, stage.start) {
                let name = unquote(&token.item.text);
                if name.starts_with('$') || names.contains(&name.as_str()) || columns.get(&name).is_some() {
                    continue;
                }
                if word == "extend" && made.get(&name).is_some() {
                    continue;
                }
                let suggestion = support::closest(&name, columns.list.iter().map(|c| c.name.as_str()))
                    .map(|s| spell(s).unwrap_or_else(|_| s.to_string()));
                out.push(Unknown {
                    range: start + token.start..start + token.start + token.item.len(),
                    message: format!("no column {} here", code(&name)),
                    severity: Severity::Warning,
                    suggestion,
                    code: support::UNKNOWN_NAME,
                });
            }
        }
    }
    out
}

/// The column names a stage reads (not the ones it makes): `FIELD`
/// tokens outside assignments' left sides, member names, bags and nested
/// pipelines.
fn column_references(clause: &Node, start: usize) -> Vec<At<'_, Token>> {
    let mut out = Vec::new();
    collect_references(clause, start, &mut out);
    out
}

fn collect_references<'a>(node: &'a Node, start: usize, out: &mut Vec<At<'a, Token>>) {
    let parts = analysis::children(node, start);
    let mut equals_seen = node.kind != ASSIGNMENT;
    for (i, child) in parts.iter().enumerate() {
        match child.element {
            Element::Node(inner) => {
                if matches!(
                    inner.kind,
                    PIPELINE | PAREN | MAP | PARAMS | PARSE_PATTERN | LET | FUNCTION_DECL | PARAM
                ) && !(inner.kind == PAREN && !holds_pipeline(inner))
                {
                    continue;
                }
                if inner.kind == BRACKETED && equals_seen {
                    if let Some(t) = inner.tokens(child.start).into_iter().find(|t| t.item.kind == FIELD) {
                        out.push(t);
                    }
                    continue;
                }
                collect_references(inner, child.start, out);
            }
            Element::Token(token) => {
                if token.kind == OPERATOR && &*token.text == "=" {
                    equals_seen = true;
                }
                let after_dot = i > 0
                    && parts[..i]
                        .iter()
                        .rev()
                        .map(|c| c.element.kind())
                        .find(|k| !k.is_trivia())
                        == Some(DOT);
                if token.kind == FIELD && equals_seen && !after_dot && !has_wildcard(&parts) {
                    out.push(At {
                        item: token,
                        start: child.start,
                    });
                }
            }
        }
    }
}

fn holds_pipeline(paren: &Node) -> bool {
    paren
        .children()
        .iter()
        .any(|c| matches!(c, Element::Node(n) if n.kind == PIPELINE && has_pipe(n)))
}

fn has_pipe(pipeline: &Node) -> bool {
    pipeline.children().iter().any(|c| c.kind() == CLAUSE) || pipeline.tokens(0).iter().any(|t| t.item.kind == PIPE)
}

/// Whether a name pattern has a `*` (`raw*`), which matches, not names.
fn has_wildcard(parts: &[analysis::Child<'_>]) -> bool {
    parts
        .iter()
        .any(|c| c.element.kind() == OPERATOR && matches!(c.element, Element::Token(t) if &*t.text == "*"))
        && parts.iter().any(|c| c.element.kind() == FIELD)
}
