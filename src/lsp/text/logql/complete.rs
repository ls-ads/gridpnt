//! What LogQL completion offers where:
//!
//! - where a query starts: stream selectors the catalog cache knows
//!   (`{app="api"}`), the range functions and the aggregations;
//! - in a selector: label names, then (after `=`, `!=`, `=~`, `!~`) the
//!   label's values, quoted, or unquoted inside the quotes;
//! - after a selector, a line filter or a stage: the line filters and the
//!   stages (`|= "…"`, `| json`, `| logfmt` …), and `[5m]` and the like
//!   when the log query is a range function's argument;
//! - after `|`: the stages, and labels for a label filter;
//! - after `logfmt`: its flags; after `unwrap`: labels and `bytes(`,
//!   `duration(`; after `drop` and `keep`: labels;
//! - in `[...]` and after `offset`: durations; in `by (...)`: labels;
//! - after an aggregation's name: `by` and `without`; after a metric
//!   expression: the set and grouping words;
//! - on the `# range` line: durations, and `step` for a metric query.
//!
//! Label names come from the catalog cache (the connection's labels) and
//! from the document; label values from the cache's listing of a label.

use std::collections::BTreeSet;

use crate::lsp::complete::{completion_list, match_rank};
use crate::lsp::service::{Completion, CompletionKind, CompletionList, Query};
use crate::lsp::syntax::{At, Bias, Node, SyntaxKind, Token};
use crate::lsp::text::docs as shared_docs;
use crate::lsp::text::header;
use crate::lsp::text::kinds::{
    ARGS, CALL, CLAUSE, COMMA, CONSTANT, DURATION, FIELD, FUNCTION, KEYWORD, L_BRACE, L_BRACKET, L_PAREN, NAME,
    OPERATOR, PIPE, R_PAREN, VARIABLE,
};
use crate::lsp::text::support::{self, Typing};

use super::check::unquote;
use super::docs::{self, AGGREGATIONS, CONVERSIONS, FUNCTIONS, RANGE_FUNCTIONS, STAGES};
use super::lexer::FLAG;
use super::parser::{GROUPING, LABEL_FILTER, LABEL_LIST, LINE_FILTER, LOG, MATCHER, RANGE, SELECTOR};

const NAMES: u8 = 0;
const CALLS: u8 = 2;
const WORDS: u8 = 4;

/// The line filters, written as they are typed.
const LINE_FILTERS: &[&str] = &["|=", "!=", "|~", "!~", "|>", "!>"];
/// The ranges offered as `[…]` after a range function's log query.
const RANGES: &[&str] = &["[1m]", "[5m]", "[15m]", "[1h]"];

pub fn is_word(kind: SyntaxKind) -> bool {
    matches!(kind, NAME | KEYWORD | FIELD | FUNCTION | VARIABLE | CONSTANT)
}

/// What completion counts as being typed: words, numbers and durations,
/// and flags.
fn is_typed(kind: SyntaxKind) -> bool {
    is_word(kind) || kind == SyntaxKind::NUMBER || kind == DURATION || kind == FLAG
}

pub fn complete(q: &Query<'_>, at: usize) -> CompletionList {
    if let Some(line) = header::header_at(q, at, false, false) {
        let metric = support::statement_at(q, at, true).is_some_and(|(s, _)| !is_log_query(&s.tree));
        return completion_list(header::complete_range(&q.text()[line.range.start..at], metric));
    }
    let Some((statement, rel)) = support::statement_at(q, at, true) else {
        if support::in_comment_or_string(q, at) {
            return CompletionList::default();
        }
        return completion_list(Completer::new(q, None).starts(""));
    };
    let tree = &statement.tree;
    let mut c = Completer::new(q, Some(tree));
    c.start = statement.range.start;
    if let Some(values) = c.inside_value(rel) {
        return completion_list(values);
    }
    let typing = support::typing(tree, rel, is_typed);
    if typing.in_literal {
        return CompletionList::default();
    }
    c.typed = typing.word.map(|i| statement.range.start + typing.tokens[i].start);
    completion_list(c.items(&typing))
}

/// Whether a statement is a log query (starts with a selector) rather
/// than a metric query.
pub fn is_log_query(tree: &Node) -> bool {
    tree.tokens(0)
        .into_iter()
        .find(|t| !t.item.kind.is_trivia())
        .is_some_and(|t| t.item.kind == L_BRACE)
}

struct Completer<'a, 'q> {
    q: &'a Query<'q>,
    tree: Option<&'a Node>,
    /// Where the statement starts in the document.
    start: usize,
    /// Where the word (or value) being typed starts in the document: the
    /// document's own names leave it out.
    typed: Option<usize>,
}

impl<'a, 'q> Completer<'a, 'q> {
    fn new(q: &'a Query<'q>, tree: Option<&'a Node>) -> Self {
        Completer {
            q,
            tree,
            start: 0,
            typed: None,
        }
    }

    fn items(&self, typing: &Typing<'_>) -> Vec<Completion> {
        let prefix = typing.prefix.as_str();
        let Some(anchor) = typing.anchor() else {
            return self.starts(prefix);
        };
        let tree = self.tree.expect("a statement");
        let ancestors = support::ancestors_at(tree, anchor.start);
        let inside = |kind| ancestors.iter().any(|a| a.item.kind == kind);
        let kind = anchor.item.kind;
        let text: &str = &anchor.item.text;
        // In a selector.
        if inside(SELECTOR) && matches!(kind, L_BRACE | COMMA) {
            return self.labels(prefix);
        }
        if (inside(MATCHER) || inside(LABEL_FILTER)) && kind == OPERATOR {
            let label = label_of(&ancestors);
            return self.values(label.as_deref(), prefix, true, None);
        }
        if inside(LINE_FILTER) && kind == OPERATOR {
            return shared_docs::keywords(&["ip(\"\")"], prefix, WORDS);
        }
        // A stage, or a label filter.
        if kind == PIPE {
            let mut out = shared_docs::completions(STAGES, prefix, CompletionKind::Keyword, NAMES);
            out.extend(self.labels_at(prefix, WORDS - 1));
            return out;
        }
        let log = ancestors.iter().find(|a| a.item.kind == LOG);
        if kind == KEYWORD {
            match text.to_ascii_lowercase().as_str() {
                "logfmt" => {
                    let mut out = self.flags(prefix, &[]);
                    if let Some(log) = log {
                        out.extend(self.continuations(log, anchor, &ancestors, prefix));
                    }
                    return out;
                }
                "unwrap" => {
                    let mut out = self.labels_at(prefix, NAMES);
                    out.extend(shared_docs::completions(
                        CONVERSIONS,
                        prefix,
                        CompletionKind::Function,
                        CALLS,
                    ));
                    return out;
                }
                "drop" | "keep" => return self.labels(prefix),
                "offset" => return header::durations(prefix),
                "by" | "without" => return Vec::new(),
                _ => {}
            }
        }
        if kind == FLAG {
            let given: Vec<String> = typing
                .tokens
                .iter()
                .filter(|t| t.item.kind == FLAG)
                .map(|t| t.item.text.to_string())
                .collect();
            let mut out = self.flags(prefix, &given);
            if let Some(log) = log {
                out.extend(self.continuations(log, anchor, &ancestors, prefix));
            }
            return out;
        }
        if inside(RANGE) && kind == crate::lsp::text::kinds::R_BRACKET {
            return shared_docs::keywords(&["offset"], prefix, WORDS);
        }
        if kind == COMMA
            && let Some(stage) = ancestors.iter().find(|a| a.item.kind == CLAUSE)
            && stage_word(stage.item).is_some_and(|w| w == "drop" || w == "keep")
        {
            return self.labels(prefix);
        }
        if inside(RANGE) && kind == L_BRACKET {
            return header::durations(prefix);
        }
        if inside(LABEL_LIST) && matches!(kind, L_PAREN | COMMA) {
            return self.labels_at(prefix, NAMES);
        }
        if kind == FUNCTION && docs::is_aggregation(text) {
            return shared_docs::keywords(&["by", "without"], prefix, WORDS);
        }
        // An argument of a function.
        if ancestors.first().is_some_and(|a| a.item.kind == ARGS) && matches!(kind, L_PAREN | COMMA) {
            let function = function_of(&ancestors);
            return match function.as_deref() {
                Some(f) if docs::is_range_function(f) => self.selectors(prefix),
                _ => self.metric_starts(prefix),
            };
        }
        // After a part of a log query: what may continue it.
        if let Some(log) = log
            && ends_part(log, anchor)
        {
            return self.continuations(log, anchor, &ancestors, prefix);
        }
        // After a whole metric expression.
        if matches!(kind, R_PAREN | SyntaxKind::NUMBER | DURATION) {
            return self.after_metric(&ancestors, anchor, prefix);
        }
        if matches!(kind, OPERATOR | KEYWORD) {
            return self.metric_starts(prefix);
        }
        Vec::new()
    }

    /// Where a query starts: selectors, then functions.
    fn starts(&self, prefix: &str) -> Vec<Completion> {
        let mut out = self.selectors(prefix);
        out.extend(self.metric_starts(prefix));
        out
    }

    /// Where a metric expression starts: the range functions first, then
    /// the aggregations and the rest.
    fn metric_starts(&self, prefix: &str) -> Vec<Completion> {
        let mut out = shared_docs::completions(RANGE_FUNCTIONS, prefix, CompletionKind::Function, CALLS);
        out.extend(shared_docs::completions(
            AGGREGATIONS,
            prefix,
            CompletionKind::Function,
            CALLS + 1,
        ));
        out.extend(shared_docs::completions(
            FUNCTIONS,
            prefix,
            CompletionKind::Function,
            CALLS + 1,
        ));
        out
    }

    /// Stream selectors for the label values the catalog cache holds, as
    /// `{label="value"}`.
    fn selectors(&self, prefix: &str) -> Vec<Completion> {
        let mut out = Vec::new();
        for (path, values) in self.q.catalog.listings() {
            let [name] = path.as_slice() else { continue };
            let Some(label) = self.q.catalog.cached_child(&[], name, true) else {
                continue;
            };
            for value in values.iter() {
                let selector = format!("{{{}={}}}", label.name, quote(&value.name));
                if let Some(rank) = match_rank(&selector, prefix).or_else(|| match_rank(&value.name, prefix)) {
                    out.push(Completion {
                        label: selector,
                        kind: CompletionKind::Class,
                        detail: "stream".into(),
                        filter_text: Some(value.name.clone()),
                        rank: rank + NAMES,
                        snippet: None,
                    });
                }
            }
        }
        out
    }

    /// Label names: the catalog's, then the document's.
    fn labels(&self, prefix: &str) -> Vec<Completion> {
        self.labels_at(prefix, NAMES)
    }

    fn labels_at(&self, prefix: &str, rank: u8) -> Vec<Completion> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        if let Some(labels) = support::listing(self.q.catalog, &[]) {
            for (_, label) in crate::lsp::complete::best(labels.iter(), |n| &n.name, prefix).0 {
                if seen.insert(label.name.clone()) {
                    out.extend(item(&label.name, "stream label", prefix, rank));
                }
            }
        }
        for statement in &self.q.analysis.statements {
            for token in statement.tree.tokens(statement.range.start) {
                let named = match token.item.kind {
                    FIELD => "label",
                    VARIABLE => "label named by the query",
                    _ => continue,
                };
                if Some(token.start) == self.typed {
                    continue;
                }
                let name = token.item.text.to_string();
                if seen.insert(name.clone()) {
                    out.extend(item(&name, named, prefix, rank + 1));
                }
            }
        }
        out
    }

    /// A label's values, from the cache's listing and the document's
    /// matchers (but for the value at `skip`, being typed); `quoted` writes
    /// them in quotes.
    fn values(&self, label: Option<&str>, prefix: &str, quoted: bool, skip: Option<usize>) -> Vec<Completion> {
        let Some(label) = label else { return Vec::new() };
        let mut values: BTreeSet<String> = BTreeSet::new();
        if let Some(listed) = support::listing(self.q.catalog, &[label]) {
            values.extend(listed.iter().map(|n| n.name.clone()));
        }
        for statement in &self.q.analysis.statements {
            let matchers = statement.tree.nodes(statement.range.start);
            for matcher in matchers.into_iter().filter(|n| n.item.kind == MATCHER) {
                let tokens = matcher.item.tokens(matcher.start);
                let named = tokens.iter().any(|t| t.item.kind == FIELD && &*t.item.text == label);
                let value = tokens
                    .iter()
                    .find(|t| t.item.kind == SyntaxKind::STRING && Some(t.start) != skip);
                if let Some(value) = value
                    && named
                {
                    values.insert(unquote(&value.item.text));
                }
            }
        }
        values
            .into_iter()
            .filter(|v| !v.is_empty())
            .filter_map(|v| {
                let label = if quoted { quote(&v) } else { v.clone() };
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

    /// Inside a matcher's quoted value: that label's values, unquoted.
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
        if !open {
            return None;
        }
        let ancestors: Vec<At<'_, Node>> = cover.ancestors().copied().collect();
        if !ancestors.iter().any(|a| matches!(a.item.kind, MATCHER | LABEL_FILTER)) {
            return None;
        }
        let label = label_of(&ancestors);
        let typed = token.item.text.get(1..rel - token.start).unwrap_or("");
        Some(self.values(label.as_deref(), typed, false, Some(self.start + token.start)))
    }

    fn flags(&self, prefix: &str, given: &[String]) -> Vec<Completion> {
        ["--strict", "--keep-empty"]
            .into_iter()
            .filter(|f| !given.iter().any(|g| g == f) || prefix == *f)
            .filter_map(|f| {
                let detail = if f == "--strict" {
                    "stop at a line that is not valid logfmt"
                } else {
                    "keep labels whose value is empty"
                };
                item(f, detail, prefix, NAMES)
            })
            .collect()
    }

    /// What may continue a log query after the anchor: line filters,
    /// stages, and a range when it is a range function's argument without
    /// one.
    fn continuations(
        &self,
        log: &At<'_, Node>,
        anchor: &At<'_, Token>,
        ancestors: &[At<'_, Node>],
        prefix: &str,
    ) -> Vec<Completion> {
        let mut out = Vec::new();
        let mut range_at = None;
        let mut offset = log.start;
        for child in log.item.children() {
            if child.kind() == RANGE {
                range_at = Some(offset);
            }
            offset += child.len();
        }
        let in_function = function_of(ancestors).is_some_and(|f| docs::is_range_function(&f));
        if in_function && range_at.is_none() {
            // Shortest first.
            for (i, range) in RANGES.iter().enumerate() {
                if let Some(rank) = match_rank(range, prefix) {
                    out.push(Completion {
                        label: (*range).to_string(),
                        kind: CompletionKind::Keyword,
                        detail: "the range the function reads".into(),
                        filter_text: None,
                        rank: rank + i as u8,
                        snippet: None,
                    });
                }
            }
        }
        let first = RANGES.len() as u8;
        if range_at.is_some_and(|at| at < anchor.start) {
            return shared_docs::keywords(&["offset"], prefix, WORDS);
        }
        // The line filters in the order people reach for them, then the
        // stages.
        for (i, filter) in LINE_FILTERS.iter().enumerate() {
            if let Some(rank) = match_rank(filter, prefix) {
                out.push(Completion {
                    label: (*filter).to_string(),
                    kind: CompletionKind::Keyword,
                    detail: docs::LINE_FILTERS[i].summary.to_string(),
                    filter_text: None,
                    rank: rank + first + i as u8,
                    snippet: None,
                });
            }
        }
        for stage in STAGES {
            let label = format!("| {}", stage.name);
            if let Some(rank) = match_rank(&label, prefix).or_else(|| match_rank(stage.name, prefix)) {
                out.push(Completion {
                    label,
                    kind: CompletionKind::Keyword,
                    detail: shared_docs::first_sentence(stage.summary),
                    filter_text: Some(stage.name.to_string()),
                    rank: rank + first + LINE_FILTERS.len() as u8,
                    snippet: None,
                });
            }
        }
        out
    }

    /// After a metric expression: grouping for an aggregation not yet
    /// grouped, and the set operators.
    fn after_metric(&self, ancestors: &[At<'_, Node>], anchor: &At<'_, Token>, prefix: &str) -> Vec<Completion> {
        let mut words = Vec::new();
        let closes_args = anchor.item.kind == R_PAREN && ancestors.first().is_some_and(|a| a.item.kind == ARGS);
        if closes_args && let Some(call) = ancestors.get(1).filter(|a| a.item.kind == CALL) {
            let name = call.item.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION);
            let aggregation = name.is_some_and(|n| docs::is_aggregation(&n.item.text));
            let grouped = call.item.children().iter().any(|c| c.kind() == GROUPING);
            if aggregation && !grouped {
                words.extend(["by", "without"]);
            }
        }
        words.extend(["and", "or", "unless"]);
        shared_docs::keywords(&words, prefix, WORDS)
    }
}

/// A value as LogQL writes it, in double quotes.
pub fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The label of the matcher or label filter around the anchor.
fn label_of(ancestors: &[At<'_, Node>]) -> Option<String> {
    let holder = ancestors
        .iter()
        .find(|a| matches!(a.item.kind, MATCHER | LABEL_FILTER))?;
    holder
        .item
        .tokens(0)
        .into_iter()
        .find(|t| t.item.kind == FIELD)
        .map(|t| t.item.text.to_string())
}

/// The function whose arguments hold the anchor.
fn function_of(ancestors: &[At<'_, Node>]) -> Option<String> {
    let args = ancestors.iter().position(|a| a.item.kind == ARGS)?;
    let call = ancestors.get(args + 1).filter(|a| a.item.kind == CALL)?;
    call.item
        .tokens(0)
        .into_iter()
        .find(|t| t.item.kind == FUNCTION)
        .map(|t| t.item.text.to_string())
}

/// The stage word of a `| ...` stage.
fn stage_word(stage: &Node) -> Option<String> {
    stage
        .tokens(0)
        .into_iter()
        .find(|t| t.item.kind == KEYWORD)
        .map(|t| t.item.text.to_ascii_lowercase())
}

/// Whether the anchor ends a part of the log query (its selector, a line
/// filter or a stage), so the query may go on after it.
fn ends_part(log: &At<'_, Node>, anchor: &At<'_, Token>) -> bool {
    if matches!(
        anchor.item.kind,
        PIPE | OPERATOR | COMMA | L_PAREN | L_BRACKET | L_BRACE
    ) {
        return false;
    }
    let anchor_end = anchor.start + anchor.item.len();
    let mut at = log.start;
    for child in log.item.children() {
        let end = at + child.len();
        if at <= anchor.start && anchor_end <= end {
            let last = match child {
                crate::lsp::syntax::Element::Node(n) => n
                    .tokens(at)
                    .into_iter()
                    .rev()
                    .find(|t| !t.item.kind.is_trivia())
                    .map(|t| t.start + t.item.len()),
                crate::lsp::syntax::Element::Token(_) => Some(end),
            };
            return last == Some(anchor_end) && !matches!(child.kind(), RANGE);
        }
        at = end;
    }
    false
}

fn item(name: &str, detail: &str, prefix: &str, rank: u8) -> Option<Completion> {
    match_rank(name, prefix).map(|r| Completion {
        label: name.to_string(),
        kind: CompletionKind::Field,
        detail: detail.to_string(),
        filter_text: None,
        rank: r + rank,
        snippet: None,
    })
}
