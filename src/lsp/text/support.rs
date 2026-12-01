//! What every text language's service needs besides its parser: the
//! statement at the cursor, the word being typed, syntax and unknown-name
//! diagnostics with their quick fixes, and reading catalog listings.

use std::ops::Range;
use std::sync::Arc;

use crate::backend::CatalogNode;
use crate::lsp::analysis::Statement;
use crate::lsp::catalog::{Fetch, View};
use crate::lsp::features::{self, KindTable, Symbol, SymbolKind};
use crate::lsp::service::{CodeAction, Diagnostic, Edit, InlayHint, Query, Severity};
use crate::lsp::syntax::{At, Bias, Element, Node, SyntaxKind, Token};
use crate::lsp::words;

use super::docs::Doc;
use super::kinds::{ARGS, CALL, COMMA, FUNCTION, VARIABLE};

/// The outline: each statement, as the kind table lists it, with the names
/// it binds (its `VARIABLE` tokens) under it, each described by `detail`.
pub fn outline_with_bound_names(
    q: &Query<'_>,
    table: &KindTable,
    detail: &str,
    name_of: impl Fn(&str) -> String,
) -> Vec<Symbol> {
    let mut symbols = features::symbols(&q.analysis.tree, q.text(), table);
    for symbol in &mut symbols {
        let Some(statement) =
            q.analysis.statements.iter().find(|s| {
                s.range.start <= symbol.range.start && symbol.range.start < s.range.end.max(s.range.start + 1)
            })
        else {
            continue;
        };
        for token in statement.tree.tokens(statement.range.start) {
            if token.item.kind == VARIABLE {
                let range = token.start..token.start + token.item.len();
                symbol.children.push(Symbol {
                    name: name_of(&token.item.text),
                    detail: detail.to_string(),
                    kind: SymbolKind::Field,
                    selection: range.clone(),
                    range,
                    children: Vec::new(),
                });
            }
        }
    }
    symbols
}

/// A problem with an optional fix that inserts text (rather than replacing
/// the problem's own text, as `Unknown`'s suggestion does).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub unknown: Unknown,
    /// Where to insert, what, and the action's title.
    pub insert: Option<(usize, String, String)>,
}

impl Problem {
    pub fn new(unknown: Unknown) -> Problem {
        Problem { unknown, insert: None }
    }

    /// The quick fixes for the problem, when it lies in `range`.
    pub fn fixes(&self, range: &Range<usize>) -> Vec<CodeAction> {
        let mut out: Vec<CodeAction> = self.unknown.fix(range).into_iter().collect();
        let touches = self.unknown.range.start <= range.end && range.start <= self.unknown.range.end;
        if let Some((at, text, title)) = &self.insert
            && touches
        {
            out.push(CodeAction {
                title: title.clone(),
                kind: "quickfix",
                edits: vec![Edit {
                    range: *at..*at,
                    new_text: text.clone(),
                }],
                command: None,
            });
        }
        out
    }
}

/// The statement a request at `at` is about, and the cursor's offset in
/// it (which may lie past the statement's end, in the whitespace after
/// it). Besides a statement around the cursor, a cursor in the whitespace
/// after a statement belongs to it while nothing could have ended it: in a
/// language split at blank lines, no empty line; in one split at `;`, no
/// `;`.
pub fn statement_at<'q>(q: &'q Query<'_>, at: usize, blank_lines_split: bool) -> Option<(&'q Statement, usize)> {
    let text = q.text();
    let at = at.min(text.len());
    if let Some(found) = q.analysis.statement_at(text, at) {
        return Some((found, at.saturating_sub(found.range.start)));
    }
    let before = q.analysis.statements.iter().rev().find(|s| s.range.end <= at)?;
    let gap = &text[before.range.end..at];
    let ended = if blank_lines_split {
        gap.matches('\n').count() > 1 || gap.trim() != ""
    } else {
        gap.contains(';') || gap.trim() != ""
    };
    (!ended).then(|| (before, at - before.range.start))
}

/// Whether the cursor at `at` is inside a comment or string of the
/// document, outside any statement (as in a document of comments only).
pub fn in_comment_or_string(q: &Query<'_>, at: usize) -> bool {
    q.analysis.tree.tokens(0).iter().any(|t| {
        let end = t.start + t.item.len();
        match t.item.kind {
            SyntaxKind::LINE_COMMENT | SyntaxKind::UNTERMINATED | SyntaxKind::DIRECTIVE => t.start < at && at <= end,
            SyntaxKind::BLOCK_COMMENT | SyntaxKind::STRING => t.start < at && at < end,
            _ => false,
        }
    })
}

/// The token at `offset` in `tree`: the one ending there when the cursor
/// sits right after a token (as when typing), else the one starting there.
pub fn token_at(tree: &Node, offset: usize) -> Option<At<'_, Token>> {
    tree.covering(offset, Bias::Left).map(|cover| cover.token)
}

/// The partial word just before `at` in `text`, taking characters `part`
/// accepts.
pub fn word_before(text: &str, at: usize, part: impl Fn(char) -> bool) -> &str {
    let before = text.get(..at).unwrap_or(text);
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| part(*c))
        .last()
        .map_or(before.len(), |(i, _)| i);
    &before[start..]
}

/// What the cursor is typing: the significant tokens of the statement, the
/// word under way (if any) and the token before it.
#[derive(Debug)]
pub struct Typing<'a> {
    pub tokens: Vec<At<'a, Token>>,
    /// The word the cursor is in or just after, as an index into `tokens`.
    pub word: Option<usize>,
    /// What of that word comes before the cursor.
    pub prefix: String,
    /// The last token before the word (or the cursor).
    pub anchor: Option<usize>,
    /// The cursor is inside a string or a comment, where nothing completes.
    pub in_literal: bool,
}

impl<'a> Typing<'a> {
    pub fn anchor(&self) -> Option<&At<'a, Token>> {
        self.anchor.map(|i| &self.tokens[i])
    }

    /// The token `n` places before the anchor.
    pub fn before_anchor(&self, n: usize) -> Option<&At<'a, Token>> {
        self.anchor.and_then(|i| i.checked_sub(n)).map(|i| &self.tokens[i])
    }

    pub fn anchor_kind(&self) -> SyntaxKind {
        self.anchor().map_or(SyntaxKind::EOF, |t| t.item.kind)
    }

    pub fn anchor_text(&self) -> &str {
        self.anchor().map_or("", |t| &t.item.text)
    }

    /// Where the anchor ends, or 0.
    pub fn anchor_end(&self) -> usize {
        self.anchor().map_or(0, |t| t.start + t.item.len())
    }
}

/// What is being typed at `at` in `tree`; `is_word` says which token kinds
/// are words a prefix can be part of.
pub fn typing(tree: &Node, at: usize, is_word: impl Fn(SyntaxKind) -> bool) -> Typing<'_> {
    let all = tree.tokens(0);
    let in_literal = all.iter().any(|t| {
        let end = t.start + t.item.len();
        match t.item.kind {
            SyntaxKind::LINE_COMMENT | SyntaxKind::UNTERMINATED => t.start < at && at <= end,
            SyntaxKind::BLOCK_COMMENT | SyntaxKind::STRING | SyntaxKind::QUOTED_NAME => t.start < at && at < end,
            _ => false,
        }
    });
    let tokens: Vec<At<'_, Token>> = all.into_iter().filter(|t| !t.item.kind.is_trivia()).collect();
    let word = tokens.iter().position(|t| {
        let end = t.start + t.item.len();
        t.start < at && at <= end && is_word(t.item.kind)
    });
    let prefix = word.map_or(String::new(), |i| {
        let t = &tokens[i];
        t.item.text[..at - t.start].to_string()
    });
    let limit = word.map_or(at, |i| tokens[i].start);
    let anchor = tokens
        .iter()
        .rposition(|t| t.start + t.item.len() <= limit && word.is_none_or(|w| t.start < tokens[w].start));
    Typing {
        tokens,
        word,
        prefix,
        anchor,
        in_literal,
    }
}

/// The nodes holding the token that starts at `start`, innermost first.
pub fn ancestors_at(tree: &Node, start: usize) -> Vec<At<'_, Node>> {
    match tree.covering(start, Bias::Right) {
        Some(cover) => cover.ancestors().copied().collect(),
        None => Vec::new(),
    }
}

/// Where each argument of the call `args` (an `ARGS` node starting at
/// `start`) begins, and the text of each.
pub fn arguments<'a>(args: &'a Node, start: usize, text: &'a str) -> Vec<(usize, &'a str)> {
    let mut out = Vec::new();
    let mut offset = start;
    let mut open: Option<usize> = None;
    let mut depth = 0usize;
    for element in args.children() {
        let len = element.len();
        let kind = element.kind();
        if kind.is_trivia() {
            offset += len;
            continue;
        }
        if depth == 0 && open.is_none() && super::kinds::is_open(kind) && out.is_empty() {
            depth = 1;
            offset += len;
            continue;
        }
        if kind == COMMA || super::kinds::is_close(kind) {
            if let Some(from) = open.take() {
                out.push((from, text.get(from..offset).unwrap_or("").trim_end()));
            }
            offset += len;
            continue;
        }
        if open.is_none() {
            open = Some(offset);
        }
        offset += len;
    }
    if let Some(from) = open {
        out.push((from, text.get(from..offset).unwrap_or("").trim_end()));
    }
    out
}

/// Parameter-name hints for the calls in `tree` (a statement starting at
/// `start` in `text`) that meet `range`: one before each argument of a
/// call with two or more parameters, unless the argument is that name.
pub fn parameter_hints(
    tree: &Node,
    start: usize,
    text: &str,
    range: &Range<usize>,
    find: impl Fn(&str) -> Option<&'static Doc>,
) -> Vec<InlayHint> {
    let mut out = Vec::new();
    for call in tree.nodes(start) {
        if call.item.kind != CALL {
            continue;
        }
        let end = call.start + call.item.len();
        if end < range.start || call.start > range.end {
            continue;
        }
        let mut name = String::new();
        let mut offset = call.start;
        let mut args = None;
        for element in call.item.children() {
            match element {
                Element::Token(token) if token.kind == FUNCTION || token.kind == super::kinds::DOT => {
                    name.push_str(&token.text);
                }
                Element::Node(node) if node.kind == ARGS => args = Some((node, offset)),
                _ => {}
            }
            offset += element.len();
        }
        let (Some(doc), Some((args, args_start))) = (find(&name), args) else {
            continue;
        };
        if doc.params.len() < 2 {
            continue;
        }
        for (i, (at, argument)) in arguments(args, args_start, text).into_iter().enumerate() {
            let Some(param) = doc.param_name(i) else { break };
            if argument.eq_ignore_ascii_case(param) || !range.contains(&at) {
                continue;
            }
            out.push(InlayHint {
                offset: at,
                label: format!("{param}:"),
            });
        }
    }
    out
}

/// The syntax errors of every statement, as error diagnostics.
pub fn syntax_diagnostics(q: &Query<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for statement in &q.analysis.statements {
        let start = statement.range.start;
        for error in statement.errors.iter() {
            out.push(Diagnostic {
                range: start + error.range.start..start + error.range.end,
                severity: Severity::Error,
                message: error.message.clone(),
                code: Some("syntax".into()),
            });
        }
    }
    out
}

// What a problem beyond syntax is, as its diagnostic's code says. Every
// engine uses the same code for the same kind of problem.

/// A name the cached catalog does not have.
pub const UNKNOWN_NAME: &str = "unknown-name";
/// A function the language does not have.
pub const UNKNOWN_FUNCTION: &str = "unknown-function";
/// A call given too few or too many arguments.
pub const ARITY: &str = "arity";
/// A value of the wrong type, such as an instant vector where PromQL wants
/// a range vector.
pub const TYPE: &str = "type";
/// A word in the wrong case, in a language that reads case.
pub const CASE: &str = "case";
/// What the database would refuse in a statement that parses.
pub const REFUSED: &str = "refused";
/// A parameter that has no value.
pub const UNSET_PARAMETER: &str = "unset-parameter";
/// A variable used where none is bound.
pub const UNBOUND_VARIABLE: &str = "unbound-variable";

/// A problem a language finds beyond syntax, with what would fix it, if
/// anything does: the closest name the catalog or the language has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unknown {
    pub range: Range<usize>,
    pub message: String,
    pub severity: Severity,
    /// The replacement to offer, written as the language writes it.
    pub suggestion: Option<String>,
    /// What kind of problem it is: `UNKNOWN_NAME`, `ARITY` and the like.
    pub code: &'static str,
}

impl Unknown {
    pub fn diagnostic(&self) -> Diagnostic {
        let mut message = self.message.clone();
        // A guess at the name meant; a word in the wrong case is told what
        // to write in the message itself.
        if let Some(suggestion) = &self.suggestion
            && self.code != CASE
        {
            message.push_str(&format!("; did you mean {}?", code(suggestion)));
        }
        Diagnostic {
            range: self.range.clone(),
            severity: self.severity,
            message,
            code: Some(self.code.into()),
        }
    }

    /// The quick fix that writes the suggestion, when the problem lies in
    /// `range`.
    pub fn fix(&self, range: &Range<usize>) -> Option<CodeAction> {
        let suggestion = self.suggestion.as_ref()?;
        let touches = self.range.start <= range.end && range.start <= self.range.end;
        touches.then(|| CodeAction {
            title: words::change_to(suggestion),
            kind: "quickfix",
            edits: vec![Edit {
                range: self.range.clone(),
                new_text: suggestion.clone(),
            }],
            command: None,
        })
    }
}

/// The known name closest to `name`, if it is close enough to be a typo:
/// the same apart from case, or a few edits away.
pub fn closest<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let lower = name.to_lowercase();
    // A name of one or two letters is too short to have typos: only its
    // case can be wrong.
    let allowed = match name.chars().count() {
        0..=2 => 0,
        3..=4 => 1,
        5..=8 => 2,
        _ => 3,
    };
    let mut best: Option<(usize, &str)> = None;
    for candidate in known {
        if candidate == name {
            return None;
        }
        let distance = if candidate.to_lowercase() == lower {
            0
        } else {
            edit_distance(&lower, &candidate.to_lowercase(), allowed + 1)
        };
        if distance <= allowed && best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, candidate));
        }
    }
    best.map(|(_, candidate)| candidate)
}

/// Levenshtein distance between `a` and `b`, giving up (with `limit`) once
/// it must be at least `limit`.
fn edit_distance(a: &str, b: &str, limit: usize) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) >= limit {
        return limit;
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        let mut row_best = current[0];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            current[j + 1] = (previous[j] + cost).min(previous[j + 1] + 1).min(current[j] + 1);
            row_best = row_best.min(current[j + 1]);
        }
        if row_best >= limit {
            return limit;
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()].min(limit)
}

/// The cached listing at `path`, without asking the connection.
pub fn cached(view: &View, path: &[&str]) -> Option<Arc<Vec<CatalogNode>>> {
    view.cached(&owned(path))
}

/// The cached listing at `path` when it holds every name there is, for
/// judging a name unknown (`View::complete`).
pub fn complete(view: &View, path: &[&str]) -> Option<Arc<Vec<CatalogNode>>> {
    view.complete(&owned(path))
}

/// The listing at `path`: cached, or asked of the connection (waiting a
/// bounded time) when the document's connection can be asked.
pub fn listing(view: &View, path: &[&str]) -> Option<Arc<Vec<CatalogNode>>> {
    view.listing(&owned(path), Fetch::Always)
}

fn owned(path: &[&str]) -> Vec<String> {
    path.iter().map(|p| (*p).to_string()).collect()
}

/// The catalog node called `name` in `nodes`, matched exactly, else
/// without regard to case.
pub fn find_node<'a>(nodes: &'a [CatalogNode], name: &str) -> Option<&'a CatalogNode> {
    nodes
        .iter()
        .find(|n| n.name == name)
        .or_else(|| nodes.iter().find(|n| n.name.eq_ignore_ascii_case(name)))
}

/// `name` as a code span, for messages and cards.
pub use crate::lsp::words::code;

/// What a call given the wrong number of arguments is told, such as "`f`
/// takes 2 arguments, not 1", where `what` names the function.
pub fn arity_message(what: &str, min: usize, max: Option<usize>, given: usize) -> String {
    let arguments = |n: usize| words::count(n, "argument", "arguments");
    let wanted = match max {
        Some(0) => "no arguments".to_string(),
        Some(max) if max == min => arguments(max),
        Some(max) if min == 0 => format!("at most {}", arguments(max)),
        Some(max) => format!("{min} to {max} arguments"),
        None => format!("at least {}", arguments(min)),
    };
    format!("{what} takes {wanted}, not {given}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typos_find_their_name() {
        let known = ["Person", "Movie", "ACTED_IN", "http_requests_total"];
        assert_eq!(closest("Persn", known.iter().copied()), Some("Person"));
        assert_eq!(closest("person", known.iter().copied()), Some("Person"));
        assert_eq!(closest("acted_in", known.iter().copied()), Some("ACTED_IN"));
        assert_eq!(
            closest("http_request_total", known.iter().copied()),
            Some("http_requests_total")
        );
        assert_eq!(closest("Car", known.iter().copied()), None);
        assert_eq!(closest("Person", known.iter().copied()), None);
    }

    #[test]
    fn arity_messages_count_in_words() {
        let m = |min, max, given| arity_message("`f`", min, max, given);
        assert_eq!(m(1, Some(1), 0), "`f` takes 1 argument, not 0");
        assert_eq!(m(2, Some(2), 1), "`f` takes 2 arguments, not 1");
        assert_eq!(m(2, Some(3), 1), "`f` takes 2 to 3 arguments, not 1");
        assert_eq!(m(0, Some(1), 2), "`f` takes at most 1 argument, not 2");
        assert_eq!(m(1, None, 0), "`f` takes at least 1 argument, not 0");
        assert_eq!(m(0, Some(0), 1), "`f` takes no arguments, not 1");
    }

    #[test]
    fn the_word_before_the_cursor() {
        assert_eq!(word_before("MATCH (n:Per", 12, |c| c.is_alphanumeric()), "Per");
        assert_eq!(word_before("a.", 2, |c| c.is_alphanumeric()), "");
    }
}
