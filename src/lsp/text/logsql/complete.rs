//! What LogsQL completion offers where:
//!
//! - where a filter starts: `field:` for the fields the catalog cache and
//!   the document know (`_time:`, `_stream:`, `_msg:` always), `*`, `NOT`;
//! - after `_time:`: durations; after `_stream:`: stream filters the cache
//!   knows (`{app="nginx"}`); after another `field:`: the filter calls
//!   (`in(`, `range(` …) and, for a stream field, its values;
//! - in a stream filter: stream fields, then their values;
//! - after a filter: `AND`, `OR`, `NOT` and the pipes (`| stats` …);
//! - after `|`: the pipes; after a pipe's name, what it takes (fields for
//!   `fields`, `by` and the functions for `stats` …); in `by (...)`,
//!   `fields (...)` and a function's brackets: fields;
//! - on the `# range` line: durations.

use std::collections::BTreeSet;

use crate::backend::NodeKind;
use crate::lsp::complete::{completion_list, match_rank};
use crate::lsp::service::{Completion, CompletionKind, CompletionList, Query};
use crate::lsp::syntax::{At, Bias, Node, SyntaxKind, Token};
use crate::lsp::text::docs as shared_docs;
use crate::lsp::text::header;
use crate::lsp::text::kinds::{
    ARGS, CLAUSE, COLON, COMMA, DURATION, FIELD, FUNCTION, KEYWORD, L_BRACE, L_PAREN, NAME, NAMES, OPERATOR, PAREN,
    PIPE, R_BRACE, R_PAREN, VARIABLE,
};
use crate::lsp::text::support::{self, Typing};

use super::docs::{self, BUILT_IN_FIELDS, FILTERS as FILTER_CALLS, MATH, PIPES, STATS};
use super::parser::{FIELD_FILTER, FILTERS, MATCHER, STREAM};
use super::unquote;

const NAMES_RANK: u8 = 0;
const CALLS: u8 = 2;
const WORDS: u8 = 4;

/// The pipes offered after a filter, most used first.
const COMMON_PIPES: &[&str] = &[
    "stats",
    "fields",
    "sort",
    "limit",
    "filter",
    "uniq",
    "top",
    "unpack_json",
];

pub fn is_word(kind: SyntaxKind) -> bool {
    matches!(kind, NAME | KEYWORD | FIELD | FUNCTION | VARIABLE)
}

fn is_typed(kind: SyntaxKind) -> bool {
    is_word(kind) || kind == SyntaxKind::NUMBER || kind == DURATION
}

pub fn complete(q: &Query<'_>, at: usize) -> CompletionList {
    if let Some(line) = header::header_at(q, at, false, false) {
        return completion_list(header::complete_range(&q.text()[line.range.start..at], false));
    }
    let Some((statement, rel)) = support::statement_at(q, at, true) else {
        if support::in_comment_or_string(q, at) {
            return CompletionList::default();
        }
        return completion_list(Completer::new(q, None, 0).filter_starts(""));
    };
    let tree = &statement.tree;
    let mut c = Completer::new(q, Some(tree), statement.range.start);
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

struct Completer<'a, 'q> {
    q: &'a Query<'q>,
    tree: Option<&'a Node>,
    start: usize,
    typed: Option<usize>,
}

impl<'a, 'q> Completer<'a, 'q> {
    fn new(q: &'a Query<'q>, tree: Option<&'a Node>, start: usize) -> Self {
        Completer {
            q,
            tree,
            start,
            typed: None,
        }
    }

    fn items(&self, typing: &Typing<'_>) -> Vec<Completion> {
        let prefix = typing.prefix.as_str();
        let Some(anchor) = typing.anchor() else {
            return self.filter_starts(prefix);
        };
        let tree = self.tree.expect("a statement");
        let ancestors = support::ancestors_at(tree, anchor.start);
        let inside = |kind| ancestors.iter().any(|a| a.item.kind == kind);
        let kind = anchor.item.kind;
        let text: &str = &anchor.item.text;
        let lower = text.to_ascii_lowercase();
        let pipe = ancestors
            .iter()
            .find(|a| a.item.kind == CLAUSE)
            .and_then(|c| pipe_name(c.item));
        if inside(STREAM) {
            if matches!(kind, L_BRACE | COMMA) || (kind == KEYWORD && lower == "or") {
                return self.stream_fields(prefix);
            }
            if kind == OPERATOR {
                let field = field_of(&ancestors, MATCHER);
                return self.values(field.as_deref(), prefix, true, None);
            }
        }
        if kind == COLON && inside(FIELD_FILTER) {
            let field = field_of(&ancestors, FIELD_FILTER).unwrap_or_default();
            return self.after_colon(&field, prefix);
        }
        if kind == PIPE {
            return shared_docs::completions(PIPES, prefix, CompletionKind::Keyword, NAMES_RANK);
        }
        // Right after a pipe's name.
        if kind == KEYWORD
            && let Some(clause) = ancestors.iter().find(|a| a.item.kind == CLAUSE)
            && first_keyword_start(clause) == Some(anchor.start)
        {
            return self.after_pipe(&lower, prefix);
        }
        if kind == KEYWORD && matches!(lower.as_str(), "from" | "at") {
            return self.fields(prefix);
        }
        if kind == KEYWORD && matches!(lower.as_str(), "as" | "by" | "fields") {
            return Vec::new();
        }
        if matches!(kind, L_PAREN | COMMA) && ancestors.first().is_some_and(|a| a.item.kind == NAMES) {
            return self.fields(prefix);
        }
        if matches!(kind, L_PAREN | COMMA) && ancestors.first().is_some_and(|a| a.item.kind == ARGS) {
            let mut out = self.fields(prefix);
            if matches!(pipe.as_deref(), Some("math" | "eval")) {
                out.extend(shared_docs::completions(MATH, prefix, CompletionKind::Function, CALLS));
            }
            return out;
        }
        if kind == COMMA && matches!(pipe.as_deref(), Some("stats" | "running_stats" | "total_stats")) {
            return shared_docs::completions(STATS, prefix, CompletionKind::Function, NAMES_RANK);
        }
        // Where a filter starts.
        let in_filters = inside(FILTERS) || pipe.as_deref().is_some_and(|p| p == "filter" || p == "where");
        let joins = (kind == KEYWORD && matches!(lower.as_str(), "and" | "or" | "not"))
            || (kind == OPERATOR && matches!(text, "-" | "!"))
            || (kind == L_PAREN && ancestors.first().is_some_and(|a| a.item.kind == PAREN));
        if joins {
            return self.filter_starts(prefix);
        }
        if in_filters && ends_filter(anchor) {
            return self.after_filter(prefix, pipe.is_none());
        }
        // After a stats function's brackets.
        if kind == R_PAREN
            && ancestors.first().is_some_and(|a| a.item.kind == ARGS)
            && matches!(pipe.as_deref(), Some("stats" | "running_stats" | "total_stats"))
        {
            return shared_docs::keywords(&["as", "if"], prefix, WORDS);
        }
        if let Some(pipe) = pipe {
            return self.in_pipe(&pipe, prefix);
        }
        Vec::new()
    }

    /// Where a filter starts: `field:` for the known fields, `*`, `NOT`.
    fn filter_starts(&self, prefix: &str) -> Vec<Completion> {
        let mut out: Vec<Completion> = self
            .field_names(prefix)
            .into_iter()
            .filter_map(|(name, detail, rank)| {
                let label = format!("{name}:");
                match_rank(&label, prefix).map(|r| Completion {
                    label,
                    kind: CompletionKind::Field,
                    detail,
                    filter_text: None,
                    rank: r + rank,
                    snippet: None,
                })
            })
            .collect();
        out.extend(shared_docs::keywords(&["*", "NOT"], prefix, WORDS));
        out
    }

    /// After `field:`.
    fn after_colon(&self, field: &str, prefix: &str) -> Vec<Completion> {
        match field {
            "_time" => header::durations(prefix),
            "_stream" => self.stream_filters(prefix),
            _ => {
                let mut out = self.values(Some(field), prefix, true, None);
                out.extend(shared_docs::completions(
                    FILTER_CALLS,
                    prefix,
                    CompletionKind::Function,
                    CALLS,
                ));
                out
            }
        }
    }

    /// After a filter: the words that join filters, the pipes, and another
    /// filter (side by side, filters are joined by AND) — first when a word
    /// is being typed, last otherwise.
    fn after_filter(&self, prefix: &str, offer_pipes: bool) -> Vec<Completion> {
        let mut out = shared_docs::keywords(&["AND", "OR", "NOT"], prefix, WORDS);
        let later = if prefix.is_empty() {
            WORDS + 2 + COMMON_PIPES.len() as u8
        } else {
            0
        };
        out.extend(self.filter_starts(prefix).into_iter().map(|mut c| {
            c.rank += later;
            c
        }));
        if offer_pipes {
            for (i, name) in COMMON_PIPES.iter().enumerate() {
                let label = format!("| {name}");
                let Some(doc) = docs::pipe(name) else { continue };
                if let Some(rank) = match_rank(&label, prefix).or_else(|| match_rank(name, prefix)) {
                    out.push(Completion {
                        label,
                        kind: CompletionKind::Keyword,
                        detail: shared_docs::first_sentence(doc.summary),
                        filter_text: Some((*name).to_string()),
                        rank: rank + WORDS + 1 + i as u8,
                        snippet: None,
                    });
                }
            }
        }
        out
    }

    /// Right after a pipe's name: what that pipe takes first.
    fn after_pipe(&self, pipe: &str, prefix: &str) -> Vec<Completion> {
        match pipe {
            "fields" | "keep" | "delete" | "del" | "rm" | "drop" | "copy" | "cp" | "rename" | "mv" | "field_values"
            | "decolorize" | "set_stream_fields" | "unroll" => self.fields(prefix),
            "stats" | "running_stats" | "total_stats" => {
                let mut out = shared_docs::keywords(&["by"], prefix, NAMES_RANK);
                out.extend(shared_docs::completions(STATS, prefix, CompletionKind::Function, CALLS));
                out
            }
            "sort" | "uniq" | "first" | "last" | "top" | "join" => shared_docs::keywords(&["by"], prefix, NAMES_RANK),
            "filter" | "where" => self.filter_starts(prefix),
            "math" | "eval" => {
                let mut out = self.fields(prefix);
                out.extend(shared_docs::completions(MATH, prefix, CompletionKind::Function, CALLS));
                out
            }
            "unpack_json" | "unpack_logfmt" | "unpack_syslog" | "unpack_words" => shared_docs::keywords(
                &[
                    "from",
                    "fields",
                    "result_prefix",
                    "keep_original_fields",
                    "skip_empty_results",
                ],
                prefix,
                NAMES_RANK,
            ),
            "collapse_nums" => shared_docs::keywords(&["at", "prettify"], prefix, NAMES_RANK),
            "stream_context" => shared_docs::keywords(&["before", "after", "time_window"], prefix, NAMES_RANK),
            "extract" | "extract_regexp" | "format" => shared_docs::keywords(&["if"], prefix, WORDS),
            _ => Vec::new(),
        }
    }

    /// Elsewhere in a pipe: fields, and the pipe's own words.
    fn in_pipe(&self, pipe: &str, prefix: &str) -> Vec<Completion> {
        let mut out = self.fields(prefix);
        let words: &[&str] = match pipe {
            "sort" => &["desc", "limit", "offset", "partition", "rank"],
            "uniq" => &["with", "hits", "limit"],
            "top" => &["hits", "rank"],
            "extract" | "extract_regexp" => &["from", "keep_original_fields", "skip_empty_results"],
            "format" => &["as", "keep_original_fields", "skip_empty_results"],
            "replace" | "replace_regexp" => &["at", "limit"],
            "join" => &["inner", "prefix"],
            "copy" | "cp" | "rename" | "mv" | "math" | "eval" | "len" | "hash" => &["as"],
            _ => &[],
        };
        out.extend(shared_docs::keywords(words, prefix, WORDS));
        out
    }

    /// Every field name known, with what it is and how high it ranks.
    fn field_names(&self, prefix: &str) -> Vec<(String, String, u8)> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for field in BUILT_IN_FIELDS {
            if seen.insert(field.name.to_string()) {
                out.push((
                    field.name.to_string(),
                    shared_docs::first_sentence(field.summary),
                    NAMES_RANK,
                ));
            }
        }
        if let Some(streams) = support::listing(self.q.catalog, &[]) {
            for (_, field) in crate::lsp::complete::best(streams.iter(), |n| &n.name, prefix).0 {
                if seen.insert(field.name.clone()) {
                    out.push((field.name.clone(), "stream field".into(), NAMES_RANK));
                }
            }
        }
        for (path, nodes) in self.q.catalog.listings() {
            if path.len() != 2 {
                continue;
            }
            for node in nodes.iter().filter(|n| n.kind == NodeKind::Column) {
                if seen.insert(node.name.clone()) {
                    out.push((node.name.clone(), node.detail.clone(), NAMES_RANK));
                }
            }
        }
        for statement in &self.q.analysis.statements {
            for token in statement.tree.tokens(statement.range.start) {
                let detail = match token.item.kind {
                    FIELD => "field",
                    VARIABLE => "field named by the query",
                    _ => continue,
                };
                if Some(token.start) == self.typed {
                    continue;
                }
                let name = unquote(&token.item.text);
                if seen.insert(name.clone()) {
                    out.push((name, detail.into(), NAMES_RANK + 1));
                }
            }
        }
        out
    }

    fn fields(&self, prefix: &str) -> Vec<Completion> {
        self.field_names(prefix)
            .into_iter()
            .filter_map(|(name, detail, rank)| {
                match_rank(&name, prefix).map(|r| Completion {
                    label: name,
                    kind: CompletionKind::Field,
                    detail,
                    filter_text: None,
                    rank: r + rank,
                    snippet: None,
                })
            })
            .collect()
    }

    fn stream_fields(&self, prefix: &str) -> Vec<Completion> {
        let Some(streams) = support::listing(self.q.catalog, &[]) else {
            return Vec::new();
        };
        crate::lsp::complete::best(streams.iter(), |n| &n.name, prefix)
            .0
            .into_iter()
            .map(|(r, field)| Completion {
                label: field.name.clone(),
                kind: CompletionKind::Field,
                detail: "stream field".into(),
                filter_text: None,
                rank: r,
                snippet: None,
            })
            .collect()
    }

    /// `{field="value"}` for the stream values the cache holds.
    fn stream_filters(&self, prefix: &str) -> Vec<Completion> {
        let mut out = Vec::new();
        for (path, values) in self.q.catalog.listings() {
            let [name] = path.as_slice() else { continue };
            let Some(field) = self.q.catalog.cached_child(&[], name, true) else {
                continue;
            };
            for value in values.iter() {
                let label = format!("{{{}={}}}", field.name, quote(&value.name));
                if let Some(rank) = match_rank(&label, prefix).or_else(|| match_rank(&value.name, prefix)) {
                    out.push(Completion {
                        label,
                        kind: CompletionKind::Class,
                        detail: "stream".into(),
                        filter_text: Some(value.name.clone()),
                        rank,
                        snippet: None,
                    });
                }
            }
        }
        out
    }

    /// A stream field's values, from the cache and the document (but for
    /// the value at `skip`, being typed); `quoted` writes them in quotes.
    fn values(&self, field: Option<&str>, prefix: &str, quoted: bool, skip: Option<usize>) -> Vec<Completion> {
        let Some(field) = field else { return Vec::new() };
        let mut values: BTreeSet<String> = BTreeSet::new();
        if let Some(listed) = support::cached(self.q.catalog, &[field]) {
            values.extend(listed.iter().map(|n| n.name.clone()));
        }
        for statement in &self.q.analysis.statements {
            for matcher in statement.tree.nodes(statement.range.start) {
                if matcher.item.kind != MATCHER {
                    continue;
                }
                let tokens = matcher.item.tokens(matcher.start);
                let named = tokens
                    .iter()
                    .any(|t| t.item.kind == FIELD && unquote(&t.item.text) == field);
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
                    detail: "value".into(),
                    filter_text: None,
                    rank,
                    snippet: None,
                })
            })
            .collect()
    }

    /// Inside a stream matcher's quoted value: that field's values.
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
        if !ancestors.iter().any(|a| a.item.kind == MATCHER) {
            return None;
        }
        // The field's own quoted name is not a value.
        let field_token = ancestors
            .iter()
            .find(|a| a.item.kind == MATCHER)
            .and_then(|m| m.item.tokens(m.start).into_iter().find(|t| t.item.kind == FIELD));
        if field_token.is_some_and(|f| f.start == token.start) {
            return Some(Vec::new());
        }
        let field = field_of(&ancestors, MATCHER);
        let typed = token.item.text.get(1..rel - token.start).unwrap_or("");
        Some(self.values(field.as_deref(), typed, false, Some(self.start + token.start)))
    }
}

/// A value as LogsQL writes it, in double quotes.
pub fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The field of the innermost node of `kind` around the anchor.
fn field_of(ancestors: &[At<'_, Node>], kind: SyntaxKind) -> Option<String> {
    let holder = ancestors.iter().find(|a| a.item.kind == kind)?;
    holder
        .item
        .tokens(0)
        .into_iter()
        .find(|t| t.item.kind == FIELD)
        .map(|t| unquote(&t.item.text))
}

/// A pipe's name, in lower case.
pub fn pipe_name(clause: &Node) -> Option<String> {
    clause
        .tokens(0)
        .into_iter()
        .find(|t| t.item.kind == KEYWORD)
        .map(|t| t.item.text.to_ascii_lowercase())
}

fn first_keyword_start(clause: &At<'_, Node>) -> Option<usize> {
    clause
        .item
        .tokens(clause.start)
        .into_iter()
        .find(|t| t.item.kind == KEYWORD)
        .map(|t| t.start)
}

/// Whether the anchor ends a filter, so another filter or a pipe may come.
fn ends_filter(anchor: &At<'_, Token>) -> bool {
    match anchor.item.kind {
        NAME | FIELD | SyntaxKind::STRING | SyntaxKind::NUMBER | DURATION | R_PAREN | R_BRACE => true,
        crate::lsp::text::kinds::R_BRACKET => true,
        OPERATOR => anchor.item.text.as_ref() == "*",
        _ => false,
    }
}
