//! The LogsQL language service, for VictoriaLogs. (EDIT-005, D-052)
//!
//! - `lexer`, `parser`: filters, then pipes.
//! - `complete`, `format`, `docs`: completion, layout, and the pipes,
//!   filters and functions.
//!
//! A VictoriaLogs connection's catalog lists its stream fields, under each
//! its values (each a stream filter), and under each of those the fields
//! of the logs it selects.

mod complete;
pub mod docs;
mod format;
pub mod lexer;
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
use crate::lsp::text::binding::{self, Bindings};
use crate::lsp::text::docs as shared_docs;
use crate::lsp::text::header;
use crate::lsp::text::kinds::{
    ARGS, CALL, CLAUSE, COMMA, DURATION, FIELD, FUNCTION, KEYWORD, OPERATOR, PAREN, SUBQUERY, VARIABLE,
};
use crate::lsp::text::printer;
use crate::lsp::text::promql;
use crate::lsp::text::support::{self, Problem, Unknown, code};

use parser::{MATCHER, STREAM};

pub static LOGSQL_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (FUNCTION, TokenType::Function),
        (FIELD, TokenType::Property),
        (VARIABLE, TokenType::Variable),
        (OPERATOR, TokenType::Operator),
        (DURATION, TokenType::Number),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, PAREN, SUBQUERY, ARGS],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

/// A field name as LogsQL reads it: a quoted name without its quotes.
pub fn unquote(text: &str) -> String {
    let quoted = text.len() >= 2 && text.starts_with(['"', '\'', '`']) && text.ends_with(&text[..1]);
    if !quoted {
        return text.to_string();
    }
    let inner = &text[1..text.len() - 1];
    if text.starts_with('`') {
        inner.to_string()
    } else {
        inner.replace("\\\"", "\"").replace("\\'", "'").replace("\\\\", "\\")
    }
}

/// A field name as LogsQL writes it: bare when every character may stand
/// in a word, else in double quotes.
fn spell(name: &str) -> Result<String, String> {
    if !name.is_empty() && name.chars().all(lexer::is_word_char) && !name.starts_with('-') {
        Ok(name.to_string())
    } else {
        Ok(complete::quote(name))
    }
}

fn fields_at(q: &Query<'_>, at: usize) -> Option<Bindings> {
    binding::pipeline_fields_at(q, at, unquote)
}

/// Pipes that take a number.
const NUMBER_PIPES: &[&str] = &["limit", "head", "offset", "skip", "sample", "generate_sequence"];
/// Pipes that take at least one field.
const FIELD_PIPES: &[&str] = &[
    "fields", "keep", "delete", "del", "rm", "drop", "copy", "cp", "rename", "mv",
];

pub struct LogsQlService;

impl LogsQlService {
    /// What VictoriaLogs would refuse in a query that parses: a pipe
    /// missing what it needs, calls with the wrong number of arguments,
    /// and stream fields the catalog cache does not have.
    fn problems(&self, q: &Query<'_>) -> Vec<Problem> {
        let mut out = Vec::new();
        let streams = support::cached(q.catalog, &[]);
        let connection = q.context.connection_name().unwrap_or("this connection");
        for statement in &q.analysis.statements {
            if q.cancel.is_cancelled() {
                break;
            }
            let start = statement.range.start;
            let tree = &statement.tree;
            for node in tree.nodes(start) {
                let range = node.start..node.start + node.item.len();
                match node.item.kind {
                    CLAUSE => {
                        let Some(pipe) = complete::pipe_name(node.item) else {
                            continue;
                        };
                        let has = |kind: SyntaxKind| node.item.tokens(0).iter().any(|t| t.item.kind == kind);
                        let has_node = |kind: SyntaxKind| {
                            node.item
                                .children()
                                .iter()
                                .any(|c| matches!(c, Element::Node(n) if n.kind == kind))
                        };
                        let message = if NUMBER_PIPES.contains(&pipe.as_str()) && !has(SyntaxKind::NUMBER) {
                            Some(format!("{} needs a number", code(&pipe)))
                        } else if FIELD_PIPES.contains(&pipe.as_str()) && !has(FIELD) && !has(SyntaxKind::STRING) {
                            Some(format!("{} needs at least one field", code(&pipe)))
                        } else if matches!(pipe.as_str(), "stats" | "running_stats" | "total_stats") && !has_node(CALL)
                        {
                            Some(format!("{} needs a function such as count()", code(&pipe)))
                        } else {
                            None
                        };
                        if let Some(message) = message {
                            out.push(problem(range, message, Severity::Error));
                        }
                    }
                    CALL => {
                        if let Some(p) = arity(tree, &node, start) {
                            out.push(p);
                        }
                    }
                    STREAM => {
                        let Some(streams) = &streams else { continue };
                        for matcher in node
                            .item
                            .nodes(node.start)
                            .into_iter()
                            .filter(|n| n.item.kind == MATCHER)
                        {
                            let Some(field) = matcher
                                .item
                                .tokens(matcher.start)
                                .into_iter()
                                .find(|t| t.item.kind == FIELD)
                            else {
                                continue;
                            };
                            let name = unquote(&field.item.text);
                            if streams.iter().any(|s| s.name == name) {
                                continue;
                            }
                            let suggestion = support::closest(&name, streams.iter().map(|s| s.name.as_str()))
                                .map(|s| spell(s).unwrap_or_else(|_| s.to_string()));
                            out.push(Problem::new(Unknown {
                                range: field.start..field.start + field.item.len(),
                                message: format!(
                                    "no stream field {} in the catalog cache of `{connection}`",
                                    code(&name)
                                ),
                                severity: Severity::Warning,
                                suggestion,
                            }));
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }
}

fn problem(range: Range<usize>, message: String, severity: Severity) -> Problem {
    Problem::new(Unknown {
        range,
        message,
        severity,
        suggestion: None,
    })
}

/// A call of a function with fixed arguments, given too few or too many.
fn arity(tree: &Node, call: &At<'_, Node>, start: usize) -> Option<Problem> {
    let name = call.item.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION)?;
    let pipe = pipe_at(tree, call.start - start);
    let doc = docs::function(&name.item.text, pipe.as_deref())?;
    // Only calls whose arguments are fixed: variadic and alternative
    // forms (`in(a, b, ...)`, `in(query)`) are left alone.
    if doc.params.iter().any(|p| p.contains("...") || p.contains('|')) && doc.name != "quantile" {
        return None;
    }
    let args = call.item.children().iter().find_map(|c| match c {
        Element::Node(n) if n.kind == ARGS => Some(n),
        _ => None,
    })?;
    let given = support::arguments(args, 0, &args.text()).len();
    let (min, max) = (doc.min_args(), doc.max_args());
    if given >= min && max.is_none_or(|max| given <= max) {
        return None;
    }
    let wanted = match max {
        Some(max) if max == min => format!("{min}"),
        Some(max) => format!("{min} to {max}"),
        None => format!("at least {min}"),
    };
    Some(problem(
        call.start..call.start + call.item.len(),
        format!("{} takes {wanted} arguments, not {given}", code(doc.name)),
        Severity::Error,
    ))
}

/// The pipe (by name) holding the statement offset `at`, if any.
fn pipe_at(tree: &Node, at: usize) -> Option<String> {
    support::ancestors_at(tree, at)
        .iter()
        .find(|a| a.item.kind == CLAUSE)
        .and_then(|c| complete::pipe_name(c.item))
}

impl LanguageService for LogsQlService {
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
        &LOGSQL_KINDS
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        complete::complete(q, at)
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        let name = label.trim_start_matches("| ").trim_end_matches(':');
        if let Some(pipe) = docs::pipe(name) {
            return Some(pipe.syntax_card("logsql"));
        }
        if let Some(field) = docs::BUILT_IN_FIELDS.iter().find(|d| d.name == name) {
            return Some(format!("**{}**\n\n{}", field.name, field.summary));
        }
        docs::function(name, Some(""))
            .or_else(|| docs::function(name, Some("stats")))
            .map(|d| d.card("logsql"))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        if let Some(line) = header::header_at(q, at, false, false) {
            return Some(Hover {
                markdown: header::describe_range(&q.text()[line.range.clone()]),
                range: Some(line.range),
            });
        }
        let (statement, rel) = support::statement_at(q, at, true)?;
        let tree = &statement.tree;
        let token = word_at(tree, rel)?;
        let start = statement.range.start;
        let range = Some(start + token.start..start + token.start + token.item.len());
        let text: &str = &token.item.text;
        let markdown = match token.item.kind {
            KEYWORD => {
                let lower = text.to_ascii_lowercase();
                let first_in_pipe = support::ancestors_at(tree, token.start)
                    .iter()
                    .find(|a| a.item.kind == CLAUSE)
                    .and_then(|c| c.item.tokens(c.start).into_iter().find(|t| t.item.kind == KEYWORD))
                    .is_some_and(|t| t.start == token.start);
                if first_in_pipe {
                    docs::pipe(&lower)?.syntax_card("logsql")
                } else {
                    let doc = shared_docs::find(docs::OPERATORS, text, true)?;
                    format!("**{}**\n\n{}", doc.name, doc.summary)
                }
            }
            FUNCTION => {
                let pipe = pipe_at(tree, token.start);
                docs::function(text, pipe.as_deref())?.card("logsql")
            }
            FIELD | VARIABLE => field_card(q, tree, start, &token),
            DURATION => format!("{text}: {}", promql::lexer::describe_duration(text)?),
            _ => return None,
        };
        Some(Hover { markdown, range })
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        let (statement, rel) = support::statement_at(q, at, true)?;
        let tree = &statement.tree;
        let cover = tree.covering(rel.min(tree.len()), Bias::Left)?;
        let mut ancestors = cover.ancestors().peekable();
        while let Some(ancestor) = ancestors.next() {
            if ancestor.item.kind != ARGS {
                continue;
            }
            let end = ancestor.start + ancestor.item.len();
            let closed = ancestor
                .item
                .children()
                .last()
                .is_some_and(|c| c.kind() == crate::lsp::text::kinds::R_PAREN);
            if !(rel > ancestor.start && (rel < end || !closed)) {
                continue;
            }
            let call = ancestors.peek().filter(|a| a.item.kind == CALL)?;
            let name = call.item.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION)?;
            let pipe = pipe_at(tree, call.start);
            let doc = docs::function(&name.item.text, pipe.as_deref())?;
            let mut offset = ancestor.start;
            let mut argument = 0;
            for child in ancestor.item.children() {
                if offset >= rel {
                    break;
                }
                if child.kind() == COMMA {
                    argument += 1;
                }
                offset += child.len();
            }
            return Some(shared_docs::signature_help(doc, argument));
        }
        None
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        fields_at(q, at).map_or_else(Vec::new, |b| b.definition(at))
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        fields_at(q, at).map_or_else(Vec::new, |b| b.references(at, include_declaration))
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        fields_at(q, at).map_or_else(Vec::new, |b| b.highlights(at))
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        let bindings = fields_at(q, at)?;
        let occurrence = bindings.at(at)?;
        bindings.defines(occurrence.symbol).then(|| occurrence.range.clone())
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        match fields_at(q, at) {
            Some(bindings) => binding::rename_pipeline_field(&bindings, at, new_name, spell),
            None => Ok(Vec::new()),
        }
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        self.problems(q).iter().flat_map(|p| p.fixes(&range)).collect()
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        printer::format_document(q, range, &format::LogsQlStyle::new())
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
                |name| docs::function(name, Some("stats")).or_else(|| docs::function(name, None)),
            ));
        }
        out
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = support::syntax_diagnostics(q);
        out.extend(self.problems(q).iter().map(|p| p.unknown.diagnostic()));
        out
    }

    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        support::outline_with_bound_names(q, &LOGSQL_KINDS, "field named by the query", unquote)
    }
}

fn word_at(tree: &Node, at: usize) -> Option<At<'_, Token>> {
    let wanted = |kind: SyntaxKind| complete::is_word(kind) || kind == DURATION;
    [Bias::Right, Bias::Left]
        .into_iter()
        .filter_map(|bias| tree.covering(at.min(tree.len()), bias))
        .map(|cover| cover.token)
        .find(|t| wanted(t.item.kind))
}

/// A field's card: a built-in field's meaning, a stream field's values, or
/// the pipe that names a field of the query's own.
fn field_card(q: &Query<'_>, tree: &Node, start: usize, token: &At<'_, Token>) -> String {
    let name = unquote(&token.item.text);
    if let Some(field) = docs::BUILT_IN_FIELDS.iter().find(|d| d.name == name) {
        return format!("**{}**\n\n{}", field.name, field.summary);
    }
    let bindings = binding::pipeline_fields(tree, start, unquote);
    let at = start + token.start;
    if bindings.at(at).is_some_and(|o| bindings.defines(o.symbol)) {
        let definition = bindings.definition(at).into_iter().next();
        let pipe = definition.and_then(|d| pipe_at(tree, d.start - start));
        return match pipe {
            Some(pipe) => format!("field {}, named by `{pipe}` in this query", code(&name)),
            None => format!("field {}, named by this query", code(&name)),
        };
    }
    let streams = support::cached(q.catalog, &[]);
    let stream = streams.as_ref().is_some_and(|s| s.iter().any(|f| f.name == name));
    let mut md = if stream {
        format!("stream field {}", code(&name))
    } else {
        format!("field {}", code(&name))
    };
    if stream && let Some(values) = support::cached(q.catalog, &[name.as_str()]) {
        let shown: Vec<String> = values.iter().take(10).map(|v| format!("`{}`", v.name)).collect();
        if !shown.is_empty() {
            md.push_str(&format!("\n\nValues: {}", shown.join(", ")));
            if values.len() > shown.len() {
                md.push_str(&format!(" and {} more", values.len() - shown.len()));
            }
        }
    }
    md
}
