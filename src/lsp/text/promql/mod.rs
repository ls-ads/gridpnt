//! The PromQL language service, for Prometheus and the services that
//! speak it (Amazon Managed Service for Prometheus, Google Managed
//! Prometheus, Azure Monitor managed Prometheus, Grafana Mimir and Cortex
//! tenants), and MetricsQL for VictoriaMetrics. (EDIT-005, D-052)
//!
//! - `lexer`, `parser`: one tolerant parser for both dialects.
//! - `check`: types, names and arguments, as Prometheus checks them.
//! - `complete`, `format`, `docs`: completion, layout, and the functions
//!   with their types.
//!
//! A Prometheus connection's catalog lists metric names (with their type:
//! counter, gauge, histogram, summary), and under each its label names.

pub mod check;
mod complete;
pub mod docs;
mod format;
pub mod lexer;
pub mod parser;
#[cfg(test)]
mod tests;

use std::ops::Range;
use std::sync::Arc;

use crate::backend::NodeKind;
use crate::guard::QueryLanguage;
use crate::lsp::features::{KindTable, SymbolKind, TokenType};
use crate::lsp::service::{
    CodeAction, CompletionList, Diagnostic, Edit, Features, Hover, InlayHint, LanguageService, Query, SignatureHelp,
};
use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{Bias, Node, SyntaxKind};
use crate::lsp::text::docs as shared_docs;
use crate::lsp::text::header;
use crate::lsp::text::kinds::{
    ARGS, CALL, COMMA, CONSTANT, DURATION, FIELD, FUNCTION, KEYWORD, OPERATOR, PAREN, TABLE,
};
use crate::lsp::text::printer;
use crate::lsp::text::support::{self, code};

use check::{Checker, NOT_LABELS, Problem};
use parser::{LABEL_LIST, MATCHERS, SELECTOR};

pub static PROMQL_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (CONSTANT, TokenType::Number),
        (FUNCTION, TokenType::Function),
        (TABLE, TokenType::Class),
        (FIELD, TokenType::Property),
        (OPERATOR, TokenType::Operator),
        (DURATION, TokenType::Number),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, ARGS, PAREN, MATCHERS],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

pub struct PromQlService {
    /// VictoriaMetrics' MetricsQL rather than Prometheus's PromQL.
    pub metricsql: bool,
}

pub static PROMQL: PromQlService = PromQlService { metricsql: false };
pub static METRICSQL: PromQlService = PromQlService { metricsql: true };

impl PromQlService {
    fn fence(&self) -> &'static str {
        if self.metricsql { "metricsql" } else { "promql" }
    }

    fn problems(&self, q: &Query<'_>) -> Vec<Problem> {
        let mut out = Vec::new();
        let connection = q.context.connection_name().unwrap_or("this connection").to_string();
        let listing = support::complete(q.catalog, &[]);
        let metrics = listing.as_deref().map(|nodes| check::metric_names(nodes));
        for statement in &q.analysis.statements {
            if q.cancel.is_cancelled() {
                break;
            }
            let range_query = !header::headers(statement, false, true).is_empty();
            let mut checker = Checker {
                metricsql: self.metricsql,
                view: q.catalog,
                metrics: metrics.as_ref(),
                connection: connection.clone(),
                start: statement.range.start,
                out: Vec::new(),
            };
            checker.statement(&statement.tree, range_query);
            out.extend(checker.out);
        }
        out
    }
}

impl LanguageService for PromQlService {
    fn features(&self) -> Features {
        Features::COMPLETION
            .union(Features::HOVER)
            .union(Features::SIGNATURE_HELP)
            .union(Features::FORMATTING)
            .union(Features::RANGE_FORMATTING)
            .union(Features::INLAY_HINTS)
    }

    fn parse_statement(&self, text: &str, _language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        parser::parse(text, self.metricsql)
    }

    fn kinds(&self) -> &'static KindTable {
        &PROMQL_KINDS
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        complete::complete(q, at, self.metricsql)
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        if let Some(function) = docs::function(label, self.metricsql) {
            return Some(function.doc.card(self.fence()));
        }
        shared_docs::find(docs::KEYWORDS, label, true).map(|d| d.syntax_card(self.fence()))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        if let Some(line) = header::header_at(q, at, false, true) {
            return Some(Hover {
                markdown: header::describe_range(&q.text()[line.range.clone()]),
                range: Some(line.range),
            });
        }
        let (statement, rel) = support::statement_at(q, at, true)?;
        let tree = &statement.tree;
        let token = [Bias::Right, Bias::Left]
            .into_iter()
            .filter_map(|bias| tree.covering(rel.min(tree.len()), bias))
            .map(|cover| cover.token)
            .find(|t| complete::is_word(t.item.kind) || t.item.kind == DURATION || t.item.text.as_ref() == "@")?;
        let start = statement.range.start;
        let range = Some(start + token.start..start + token.start + token.item.len());
        let text: &str = &token.item.text;
        let markdown = match token.item.kind {
            TABLE => metric_card(q, text),
            FIELD => label_card(tree, token.start, text),
            FUNCTION => {
                let function = docs::function(text, self.metricsql)?;
                let mut card = function.doc.card(self.fence());
                if function.aggregation {
                    card.push_str(
                        "\n\nGroup with `by (label, ...)` or `without (label, ...)`, before or after the arguments.",
                    );
                }
                card
            }
            DURATION => format!("{text}: {}", lexer::describe_duration(text)?),
            KEYWORD | OPERATOR | CONSTANT => {
                shared_docs::find(docs::KEYWORDS, text, true).map(|d| d.syntax_card(self.fence()))?
            }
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
            let function = docs::function(&name.item.text, self.metricsql)?;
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
            return Some(shared_docs::signature_help(&function.doc, argument));
        }
        None
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        let mut out = Vec::new();
        for problem in self.problems(q) {
            out.extend(problem.unknown.fix(&range));
            let touches = problem.unknown.range.start <= range.end && range.start <= problem.unknown.range.end;
            if let Some(at) = problem.add_range_at
                && touches
            {
                out.push(CodeAction {
                    title: "Add a range: `[5m]`".into(),
                    kind: "quickfix",
                    edits: vec![Edit {
                        range: at..at,
                        new_text: "[5m]".into(),
                    }],
                    command: None,
                });
            }
        }
        out
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        printer::format_document(q, range, &format::PromStyle::new())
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
                |name| docs::function(name, self.metricsql).map(|f| &f.doc),
            ));
        }
        out
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = support::syntax_diagnostics(q);
        out.extend(self.problems(q).iter().map(|p| p.unknown.diagnostic()));
        out
    }
}

/// A metric's card: its type and its labels, as the catalog cache has
/// them.
fn metric_card(q: &Query<'_>, name: &str) -> String {
    let mut md = format!("```promql\n{name}\n```");
    if let Some(found) = support::cached(q.catalog, &[]).and_then(|m| support::find_node(&m, name).cloned()) {
        md.push_str(&format!(
            "\n\n{}",
            if found.detail.is_empty() {
                "metric"
            } else {
                &found.detail
            }
        ));
    }
    if let Some(labels) = support::listing(q.catalog, &[name]) {
        let names: Vec<String> = labels
            .iter()
            .filter(|l| l.kind == NodeKind::Column && !NOT_LABELS.contains(&l.name.as_str()))
            .map(|l| format!("`{}`", l.name))
            .collect();
        if !names.is_empty() {
            md.push_str(&format!("\n\nLabels: {}", names.join(", ")));
        }
    }
    md
}

/// A label's card: the metric it belongs to, and the values the document
/// gives it.
fn label_card(tree: &Node, at: usize, label: &str) -> String {
    let ancestors = support::ancestors_at(tree, at);
    let metric = ancestors
        .iter()
        .find(|a| a.item.kind == SELECTOR)
        .and_then(|s| s.item.tokens(0).into_iter().find(|t| t.item.kind == TABLE))
        .map(|t| t.item.text.to_string());
    let in_list = ancestors.iter().any(|a| a.item.kind == LABEL_LIST);
    match (metric, in_list) {
        (Some(metric), _) => format!("label {} of {}", code(label), code(&metric)),
        (None, true) => format!("label {}: the groups keep (`by`) or drop (`without`) it", code(label)),
        (None, false) => format!("label {}", code(label)),
    }
}
