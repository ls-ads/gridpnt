//! What PromQL completion offers where: metric names, functions and
//! aggregations where a value goes; a metric's label names inside its
//! `{...}` and in `by (...)`, `without (...)`, `on (...)`; label values
//! after `=` and inside the value's quotes; durations in `[...]`, after
//! `offset` and on the `# range` line; `start()` and `end()` after `@`;
//! and the operators and modifiers that may follow a value. MetricsQL's
//! functions and modifiers are offered only in a MetricsQL document.
//!
//! Metric names and each metric's label names come from the catalog
//! cache. Prometheus's catalog keeps no label values, so values come from
//! the document's other matchers for the same label (and from the cache,
//! should a listing hold them).

use std::collections::BTreeSet;

use crate::backend::NodeKind;
use crate::lsp::complete::{completion_list, match_rank};
use crate::lsp::service::{Completion, CompletionKind, CompletionList, Query};
use crate::lsp::syntax::{At, Bias, Node, SyntaxKind};
use crate::lsp::text::docs as shared_docs;
use crate::lsp::text::header;
use crate::lsp::text::kinds::{
    ARGS, COLON, COMMA, CONSTANT, DURATION, FIELD, FUNCTION, KEYWORD, L_BRACE, L_BRACKET, L_PAREN, NAME, OPERATOR,
    R_BRACE, R_BRACKET, R_PAREN, TABLE,
};
use crate::lsp::text::support::{self, Typing};

use super::check::NOT_LABELS;
use super::docs;
use super::parser::{GROUPING, LABEL_LIST, MATCHER, MATCHERS, MATCHING, RANGE, SELECTOR};

const NAMES: u8 = 0;
const CALLS: u8 = 2;
const WORDS: u8 = 4;

pub fn is_word(kind: SyntaxKind) -> bool {
    matches!(kind, NAME | KEYWORD | FIELD | FUNCTION | TABLE | CONSTANT)
}

/// What completion counts as being typed: words, and numbers and
/// durations (`offset 1` is on its way to `offset 1h`).
fn is_typed(kind: SyntaxKind) -> bool {
    is_word(kind) || kind == SyntaxKind::NUMBER || kind == DURATION
}

pub fn complete(q: &Query<'_>, at: usize, metricsql: bool) -> CompletionList {
    if let Some(line) = header::header_at(q, at, false, true) {
        return completion_list(header::complete_range(&q.text()[line.range.start..at], true));
    }
    let Some((statement, rel)) = support::statement_at(q, at, true) else {
        if support::in_comment_or_string(q, at) {
            return CompletionList::default();
        }
        let c = Completer::new(q, None, metricsql);
        return completion_list(c.values(""));
    };
    let tree = &statement.tree;
    let c = Completer::new(q, Some(tree), metricsql);
    if let Some(values) = c.inside_value(rel) {
        return completion_list(values);
    }
    let typing = support::typing(tree, rel, is_typed);
    if typing.in_literal {
        return CompletionList::default();
    }
    let mut c = c;
    c.typed = typing.word.map(|i| statement.range.start + typing.tokens[i].start);
    completion_list(c.items(&typing))
}

struct Completer<'a, 'q> {
    q: &'a Query<'q>,
    tree: Option<&'a Node>,
    metricsql: bool,
    /// Where the word being typed starts in the document: the document's
    /// own names leave it out.
    typed: Option<usize>,
}

impl<'a, 'q> Completer<'a, 'q> {
    fn new(q: &'a Query<'q>, tree: Option<&'a Node>, metricsql: bool) -> Self {
        Completer {
            q,
            tree,
            metricsql,
            typed: None,
        }
    }

    fn items(&self, typing: &Typing<'_>) -> Vec<Completion> {
        let prefix = typing.prefix.as_str();
        let Some(anchor) = typing.anchor() else {
            return self.values(prefix);
        };
        let tree = self.tree.expect("a statement");
        let ancestors = support::ancestors_at(tree, anchor.start);
        let inside = |kind| ancestors.iter().any(|a| a.item.kind == kind);
        let kind = anchor.item.kind;
        let text: &str = &anchor.item.text;
        if inside(MATCHERS) && (matches!(kind, L_BRACE | COMMA) || (kind == KEYWORD && text.eq_ignore_ascii_case("or")))
        {
            let metric = metric_of(&ancestors);
            return self.labels(metric.as_deref(), prefix);
        }
        if inside(MATCHER) && kind == OPERATOR {
            let label = matcher_label(&ancestors);
            let metric = metric_of(&ancestors);
            return self.label_values(metric.as_deref(), label.as_deref(), prefix, true, None);
        }
        if inside(LABEL_LIST) && matches!(kind, L_PAREN | COMMA) {
            let metrics = self.metrics_near(&ancestors);
            return self.labels_of_all(&metrics, prefix);
        }
        if inside(RANGE) && matches!(kind, L_BRACKET | COLON) {
            return header::durations(prefix);
        }
        if kind == KEYWORD && text.eq_ignore_ascii_case("offset") {
            return header::durations(prefix);
        }
        if kind == OPERATOR && text == "@" {
            return shared_docs::keywords(&["start()", "end()"], prefix, NAMES);
        }
        if kind == FUNCTION && docs::all(true).any(|f| f.aggregation && f.doc.name.eq_ignore_ascii_case(text)) {
            return shared_docs::keywords(&["by", "without"], prefix, WORDS);
        }
        // Inside `{...}` a matcher is followed by `,` or `}` alone:
        // MetricsQL's `or` between matchers is refused by the read-only
        // check, which reads every query as PromQL.
        if inside(MATCHERS) && ends_value(kind, text) {
            return Vec::new();
        }
        if ends_value(kind, text) {
            return self.after_value(&ancestors, anchor);
        }
        let mut out = self.values(prefix);
        // After a binary operator: its modifiers.
        if matches!(kind, OPERATOR | KEYWORD) && !matches!(text, "(" | "@") {
            let mut words = vec!["on", "ignoring", "group_left", "group_right"];
            if ["==", "!=", "<", ">", "<=", ">="].contains(&text) {
                words.insert(0, "bool");
            }
            out.extend(shared_docs::keywords(&words, prefix, WORDS));
        }
        out
    }

    /// Where a value goes: metrics, functions and aggregations.
    fn values(&self, prefix: &str) -> Vec<Completion> {
        let mut out = self.metrics(prefix);
        for function in docs::all(self.metricsql) {
            if let Some(rank) = match_rank(function.doc.name, prefix) {
                out.push(Completion {
                    label: function.doc.name.to_string(),
                    kind: CompletionKind::Function,
                    detail: function.doc.signature(),
                    filter_text: None,
                    rank: rank + CALLS,
                    snippet: None,
                });
            }
        }
        out
    }

    /// After a value: the operators and modifiers that may follow it.
    /// MetricsQL's own (`default`, `if`, `ifnot`, `limit`,
    /// `keep_metric_names`) are left out: the read-only check reads every
    /// query as PromQL and refuses them.
    fn after_value(&self, ancestors: &[At<'_, Node>], anchor: &At<'_, crate::lsp::syntax::Token>) -> Vec<Completion> {
        let mut words = vec!["and", "or", "unless", "offset"];
        // `sum(...)` may take `by` or `without` after its arguments.
        let closes_args = anchor.item.kind == R_PAREN && ancestors.first().is_some_and(|a| a.item.kind == ARGS);
        if closes_args {
            let call = ancestors.get(1).map(|a| a.item);
            let aggregation = call
                .and_then(|c| c.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION))
                .is_some_and(|f| docs::all(true).any(|d| d.aggregation && d.doc.name == &*f.item.text));
            let grouped = call.is_some_and(|c| c.children().iter().any(|e| e.kind() == GROUPING));
            if aggregation && !grouped {
                words.extend(["by", "without"]);
            }
        }
        shared_docs::keywords(&words, "", WORDS)
    }

    /// Metric names: the catalog's, then the document's own.
    fn metrics(&self, prefix: &str) -> Vec<Completion> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        if let Some(nodes) = support::listing(self.q.catalog, &[]) {
            let tables = nodes.iter().filter(|n| n.kind == NodeKind::Table);
            for (rank, node) in crate::lsp::complete::best(tables, |n| &n.name, prefix).0 {
                if seen.insert(node.name.clone()) {
                    out.push(Completion {
                        label: node.name.clone(),
                        kind: CompletionKind::Class,
                        detail: if node.detail.is_empty() {
                            "metric".into()
                        } else {
                            node.detail.clone()
                        },
                        filter_text: None,
                        rank: rank + NAMES,
                        snippet: None,
                    });
                }
            }
        }
        for name in self.document_tokens(TABLE) {
            if seen.insert(name.clone())
                && let Some(rank) = match_rank(&name, prefix)
            {
                out.push(Completion {
                    label: name,
                    kind: CompletionKind::Class,
                    detail: "metric".into(),
                    filter_text: None,
                    rank: rank + NAMES + 1,
                    snippet: None,
                });
            }
        }
        out
    }

    /// A metric's label names (every cached metric's, when `metric` is
    /// unknown), with `__name__`.
    fn labels(&self, metric: Option<&str>, prefix: &str) -> Vec<Completion> {
        match metric {
            Some(metric) => self.labels_of_all(&[metric.to_string()], prefix),
            None => self.labels_of_all(&[], prefix),
        }
    }

    fn labels_of_all(&self, metrics: &[String], prefix: &str) -> Vec<Completion> {
        let mut names: BTreeSet<String> = BTreeSet::new();
        if metrics.is_empty() {
            for (path, nodes) in self.q.catalog.listings() {
                if path.len() == 1 {
                    names.extend(label_names(nodes));
                }
            }
        } else {
            for metric in metrics {
                if let Some(nodes) = support::listing(self.q.catalog, &[metric.as_str()]) {
                    names.extend(label_names(&nodes));
                }
            }
        }
        let from_document = self.document_tokens(FIELD);
        let mut out: Vec<Completion> = names
            .iter()
            .filter_map(|n| item(n, CompletionKind::Field, "label", prefix, NAMES))
            .collect();
        out.extend(
            from_document
                .iter()
                .filter(|n| !names.contains(*n) && !n.starts_with(['"', '\'', '`']))
                .filter_map(|n| item(n, CompletionKind::Field, "label", prefix, NAMES + 1)),
        );
        out.extend(item(
            "__name__",
            CompletionKind::Field,
            "the metric name",
            prefix,
            NAMES + 2,
        ));
        out
    }

    /// A label's values: the cache's, if it holds any, and the values the
    /// document's other matchers give that label. `quoted` writes them in
    /// quotes (when the quote is not typed yet).
    fn label_values(
        &self,
        metric: Option<&str>,
        label: Option<&str>,
        prefix: &str,
        quoted: bool,
        skip: Option<usize>,
    ) -> Vec<Completion> {
        let Some(label) = label else { return Vec::new() };
        let mut values: BTreeSet<String> = BTreeSet::new();
        if let Some(metric) = metric
            && let Some(nodes) = support::cached(self.q.catalog, &[metric, label])
        {
            values.extend(nodes.iter().map(|n| n.name.clone()));
        }
        for statement in &self.q.analysis.statements {
            for matcher in statement
                .tree
                .nodes(statement.range.start)
                .into_iter()
                .filter(|n| n.item.kind == MATCHER)
            {
                let tokens = matcher.item.tokens(matcher.start);
                let named = tokens
                    .iter()
                    .find(|t| t.item.kind == FIELD)
                    .is_some_and(|t| &*t.item.text == label);
                let value = tokens
                    .iter()
                    .find(|t| t.item.kind == SyntaxKind::STRING && Some(t.start) != skip);
                if named && let Some(value) = value {
                    values.insert(unquote(&value.item.text));
                }
            }
        }
        values
            .iter()
            .filter(|v| !v.is_empty())
            .filter_map(|v| {
                let label = if quoted { format!("\"{v}\"") } else { v.clone() };
                match_rank(&label, prefix).map(|rank| Completion {
                    label,
                    kind: CompletionKind::Keyword,
                    detail: "label value".into(),
                    filter_text: None,
                    rank,
                    snippet: None,
                })
            })
            .collect()
    }

    /// Inside a matcher's quoted value: that label's values.
    fn inside_value(&self, rel: usize) -> Option<Vec<Completion>> {
        let tree = self.tree?;
        let cover = tree.covering(rel.min(tree.len()), Bias::Left)?;
        let token = cover.token;
        let end = token.start + token.item.len();
        let open = match token.item.kind {
            SyntaxKind::STRING => token.start < rel && rel < end,
            SyntaxKind::UNTERMINATED => token.start < rel && rel <= end,
            _ => false,
        };
        let matcher = cover.ancestors().find(|a| a.item.kind == MATCHER)?;
        if !open {
            return None;
        }
        let ancestors: Vec<At<'_, Node>> = cover.ancestors().copied().collect();
        let label = matcher
            .item
            .tokens(matcher.start)
            .into_iter()
            .find(|t| t.item.kind == FIELD)
            .map(|t| t.item.text.to_string())?;
        // The label's own quoted name is not a value.
        if matcher
            .item
            .tokens(matcher.start)
            .first()
            .is_some_and(|t| t.start == token.start)
        {
            return Some(Vec::new());
        }
        let typed = &token.item.text[1..rel - token.start];
        let metric = metric_of(&ancestors);
        Some(self.label_values(metric.as_deref(), Some(&label), typed, false, Some(token.start)))
    }

    /// The metrics named in the aggregation or binary expression around a
    /// label list, for `by (...)` and `on (...)`.
    fn metrics_near(&self, ancestors: &[At<'_, Node>]) -> Vec<String> {
        let Some(at) = ancestors
            .iter()
            .position(|a| matches!(a.item.kind, GROUPING | MATCHING))
        else {
            return Vec::new();
        };
        let Some(owner) = ancestors.get(at + 1) else {
            return Vec::new();
        };
        owner
            .item
            .tokens(0)
            .into_iter()
            .filter(|t| t.item.kind == TABLE)
            .map(|t| t.item.text.to_string())
            .collect()
    }

    /// The distinct texts of the document's tokens of `kind`, but for the
    /// word being typed.
    fn document_tokens(&self, kind: SyntaxKind) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for statement in &self.q.analysis.statements {
            for token in statement.tree.tokens(statement.range.start) {
                if token.item.kind == kind && Some(token.start) != self.typed {
                    out.insert(token.item.text.to_string());
                }
            }
        }
        out
    }
}

fn label_names(nodes: &[crate::backend::CatalogNode]) -> impl Iterator<Item = String> + '_ {
    nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Column && !NOT_LABELS.contains(&n.name.as_str()))
        .map(|n| n.name.clone())
}

/// The metric of the selector around the anchor, if it names one.
fn metric_of(ancestors: &[At<'_, Node>]) -> Option<String> {
    let selector = ancestors.iter().find(|a| a.item.kind == SELECTOR)?;
    selector
        .item
        .tokens(0)
        .into_iter()
        .find(|t| t.item.kind == TABLE)
        .map(|t| t.item.text.to_string())
}

/// The label of the matcher around the anchor.
fn matcher_label(ancestors: &[At<'_, Node>]) -> Option<String> {
    let matcher = ancestors.iter().find(|a| a.item.kind == MATCHER)?;
    matcher
        .item
        .tokens(0)
        .into_iter()
        .find(|t| t.item.kind == FIELD)
        .map(|t| t.item.text.to_string())
}

fn ends_value(kind: SyntaxKind, text: &str) -> bool {
    matches!(
        kind,
        TABLE | R_BRACE | R_BRACKET | R_PAREN | SyntaxKind::NUMBER | SyntaxKind::STRING | DURATION | CONSTANT
    ) || (kind == KEYWORD && text.eq_ignore_ascii_case("keep_metric_names"))
}

fn item(name: &str, kind: CompletionKind, detail: &str, prefix: &str, rank: u8) -> Option<Completion> {
    match_rank(name, prefix).map(|r| Completion {
        label: name.to_string(),
        kind,
        detail: detail.to_string(),
        filter_text: None,
        rank: r + rank,
        snippet: None,
    })
}

/// A string's text without its quotes and escapes.
pub fn unquote(text: &str) -> String {
    let inner = text.get(1..text.len().saturating_sub(1)).unwrap_or("");
    if text.starts_with('`') {
        inner.to_string()
    } else {
        inner.replace("\\\"", "\"").replace("\\'", "'").replace("\\\\", "\\")
    }
}
