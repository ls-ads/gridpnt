//! What Logs Insights completion offers where:
//!
//! - where a command starts (the query's start, after `|`): the commands;
//! - after a command's name: what it takes (fields for `fields`, `sort`,
//!   `dedup` …; the aggregations for `stats`; fields and functions for
//!   `filter`);
//! - where a value goes: fields (the log groups' as the catalog cache has
//!   them, the built-in `@` fields, and the names the query gives), then
//!   functions; in `stats`, the aggregations first;
//! - after a value: what may follow it in that command (`as`, `by`, `and`,
//!   `like`, `asc`, `into` …);
//! - on the `-- log groups:` line: the log groups; on the `# range` line:
//!   durations.

use std::collections::BTreeSet;

use crate::backend::NodeKind;
use crate::lsp::complete::{completion_list, match_rank};
use crate::lsp::service::{Completion, CompletionKind, CompletionList, Query};
use crate::lsp::syntax::{At, Node, SyntaxKind, Token};
use crate::lsp::text::docs as shared_docs;
use crate::lsp::text::header::{self, Kind};
use crate::lsp::text::kinds::{
    CLAUSE, COMMA, DURATION, FIELD, FUNCTION, KEYWORD, L_BRACKET, L_PAREN, NAME, OPERATOR, PIPE, R_BRACKET, R_PAREN,
    REGEX, VARIABLE,
};
use crate::lsp::text::support::{self, Typing};

use super::docs::{AGGREGATIONS, BUILT_IN_FIELDS, COMMANDS, FUNCTIONS};
use super::parser::BY;
use super::unquote;

const NAMES: u8 = 0;
const CALLS: u8 = 2;
const WORDS: u8 = 4;

pub fn is_word(kind: SyntaxKind) -> bool {
    matches!(kind, NAME | KEYWORD | FIELD | FUNCTION | VARIABLE)
}

fn is_typed(kind: SyntaxKind) -> bool {
    is_word(kind) || matches!(kind, SyntaxKind::NUMBER | DURATION | SyntaxKind::QUOTED_NAME)
}

pub fn complete(q: &Query<'_>, at: usize) -> CompletionList {
    if let Some(line) = header::header_at(q, at, true, false) {
        let before = &q.text()[line.range.start..at];
        return completion_list(match line.kind {
            Kind::Range => header::complete_range(before, false),
            Kind::LogGroups => log_groups(q, before),
        });
    }
    let Some((statement, rel)) = support::statement_at(q, at, true) else {
        if support::in_comment_or_string(q, at) {
            return CompletionList::default();
        }
        return completion_list(shared_docs::completions(COMMANDS, "", CompletionKind::Keyword, NAMES));
    };
    let tree = &statement.tree;
    let typing = support::typing(tree, rel, is_typed);
    if typing.in_literal || in_regex(tree, rel) {
        return CompletionList::default();
    }
    let c = Completer {
        q,
        tree,
        typing: &typing,
        typed: typing.word.map(|i| statement.range.start + typing.tokens[i].start),
    };
    completion_list(c.items())
}

/// Whether the cursor is inside a regex.
fn in_regex(tree: &Node, rel: usize) -> bool {
    tree.tokens(0).iter().any(|t| {
        let end = t.start + t.item.len();
        t.item.kind == REGEX && t.start < rel && rel < end
    })
}

/// The log group names on a `-- log groups:` line: the cache's, but for
/// the ones the line already names.
fn log_groups(q: &Query<'_>, line_before_cursor: &str) -> Vec<Completion> {
    let Some(colon) = line_before_cursor.find(':') else {
        return Vec::new();
    };
    let list = &line_before_cursor[colon + 1..];
    let (named, typing) = match list.rfind(',') {
        Some(comma) => (&list[..comma], list[comma + 1..].trim_start()),
        None => ("", list.trim_start()),
    };
    let named: Vec<&str> = named.split(',').map(str::trim).collect();
    let Some(groups) = support::listing(q.catalog, &[]) else {
        return Vec::new();
    };
    let available = groups
        .iter()
        .filter(|g| g.kind == NodeKind::Table && !named.contains(&g.name.as_str()));
    crate::lsp::complete::best(available, |g| &g.name, typing)
        .0
        .into_iter()
        .map(|(rank, g)| Completion {
            label: g.name.clone(),
            kind: CompletionKind::Class,
            detail: if g.detail.is_empty() {
                "log group".into()
            } else {
                g.detail.clone()
            },
            filter_text: None,
            rank,
            snippet: None,
        })
        .collect()
}

struct Completer<'a, 'q> {
    q: &'a Query<'q>,
    tree: &'a Node,
    typing: &'a Typing<'a>,
    /// Where the word being typed starts in the document.
    typed: Option<usize>,
}

impl Completer<'_, '_> {
    fn prefix(&self) -> &str {
        &self.typing.prefix
    }

    fn items(&self) -> Vec<Completion> {
        let prefix = self.prefix();
        let Some(anchor) = self.typing.anchor() else {
            return shared_docs::completions(COMMANDS, prefix, CompletionKind::Keyword, NAMES);
        };
        let kind = anchor.item.kind;
        if kind == PIPE {
            return shared_docs::completions(COMMANDS, prefix, CompletionKind::Keyword, NAMES);
        }
        let ancestors = support::ancestors_at(self.tree, anchor.start);
        let clause = ancestors.iter().find(|a| a.item.kind == CLAUSE);
        let command = clause.and_then(|c| command_name(c.item)).unwrap_or_default();
        let lower = anchor.item.text.to_ascii_lowercase();
        // Right after the command's name.
        if kind == KEYWORD && clause.is_some_and(|c| first_keyword_start(c) == Some(anchor.start)) {
            return self.after_command(&command);
        }
        if kind == KEYWORD && matches!(lower.as_str(), "as" | "into") {
            return Vec::new();
        }
        let in_by = ancestors.iter().any(|a| a.item.kind == BY);
        if kind == KEYWORD && lower == "by" {
            return self.values(false, true);
        }
        if kind == COMMA {
            return match command.as_str() {
                "stats" if !in_by => self.values(true, false),
                "filter" | "where" | "fields" | "display" | "filterindex" => self.values(false, true),
                _ => self.values(false, in_by),
            };
        }
        if matches!(kind, L_PAREN | L_BRACKET | OPERATOR)
            || (kind == KEYWORD && matches!(lower.as_str(), "and" | "or" | "not" | "like" | "in"))
        {
            return self.values(false, true);
        }
        if ends_value(anchor) {
            return self.after_value(&command, in_by);
        }
        self.values(false, true)
    }

    fn after_command(&self, command: &str) -> Vec<Completion> {
        match command {
            "stats" => self.values(true, false),
            "filter" | "where" | "filterindex" => {
                let mut out = self.values(false, true);
                out.extend(shared_docs::keywords(&["not"], self.prefix(), WORDS));
                out
            }
            "fields" => self.values(false, true),
            "limit" | "diff" => Vec::new(),
            _ => self.fields(),
        }
    }

    /// Where a value goes: fields, then functions; with `aggregations`
    /// first, as in `stats`.
    fn values(&self, aggregations: bool, functions: bool) -> Vec<Completion> {
        let mut out = Vec::new();
        if aggregations {
            out.extend(shared_docs::completions(
                AGGREGATIONS,
                self.prefix(),
                CompletionKind::Function,
                NAMES,
            ));
            out.extend(self.fields().into_iter().map(|mut c| {
                c.rank += CALLS;
                c
            }));
            out.extend(shared_docs::completions(
                FUNCTIONS,
                self.prefix(),
                CompletionKind::Function,
                WORDS,
            ));
            return out;
        }
        out.extend(self.fields());
        if functions {
            out.extend(shared_docs::completions(
                FUNCTIONS,
                self.prefix(),
                CompletionKind::Function,
                CALLS,
            ));
        }
        out
    }

    /// After a value: what may follow it in the command.
    fn after_value(&self, command: &str, in_by: bool) -> Vec<Completion> {
        let words: &[&str] = match command {
            "fields" => &["as"],
            "stats" if in_by => &["as"],
            "stats" => &["as", "by"],
            "filter" | "where" | "filterindex" => &["and", "or", "like", "not like", "in", "not in"],
            "sort" => &["asc", "desc"],
            "parse" => &["as"],
            "unnest" => &["into"],
            _ => &[],
        };
        shared_docs::keywords(words, self.prefix(), WORDS)
    }

    /// The fields: the built-in ones, the log groups' (as the cache has
    /// them), then the names the query gives and reads.
    fn fields(&self) -> Vec<Completion> {
        let prefix = self.prefix();
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut add = |name: &str, detail: String, rank: u8, out: &mut Vec<Completion>| {
            if seen.insert(name.to_string())
                && let Some(r) = match_rank(name, prefix)
            {
                out.push(Completion {
                    label: name.to_string(),
                    kind: CompletionKind::Field,
                    detail,
                    filter_text: None,
                    rank: r + rank,
                    snippet: None,
                });
            }
        };
        for (path, nodes) in self.q.catalog.listings() {
            if path.len() != 1 {
                continue;
            }
            for node in nodes.iter().filter(|n| n.kind == NodeKind::Column) {
                add(&node.name, node.detail.clone(), NAMES, &mut out);
            }
        }
        for field in BUILT_IN_FIELDS {
            add(field.name, shared_docs::first_sentence(field.summary), NAMES, &mut out);
        }
        for statement in &self.q.analysis.statements {
            for token in statement.tree.tokens(statement.range.start) {
                let detail = match token.item.kind {
                    VARIABLE => "named by the query",
                    FIELD => "field",
                    _ => continue,
                };
                if Some(token.start) != self.typed {
                    add(&unquote(&token.item.text), detail.into(), NAMES + 1, &mut out);
                }
            }
        }
        out
    }
}

/// A command's name, in lower case.
pub fn command_name(clause: &Node) -> Option<String> {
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

fn ends_value(anchor: &At<'_, Token>) -> bool {
    matches!(
        anchor.item.kind,
        FIELD
            | VARIABLE
            | SyntaxKind::NUMBER
            | DURATION
            | SyntaxKind::STRING
            | SyntaxKind::QUOTED_NAME
            | REGEX
            | R_PAREN
            | R_BRACKET
    )
}
