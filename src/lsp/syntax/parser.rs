//! A toolkit for tolerant recursive-descent parsers. (D-052)
//!
//! A language's lexer turns text into `Lexeme`s, whitespace and comments
//! included. The parser sees only the other ones, and records what it
//! decides as events: open a node, take a token, close the node, report an
//! error. `Parser::finish` replays the events into a lossless tree and puts
//! the whitespace and comments back between the tokens.
//!
//! A parser never gives up. When the text is not what it expects it
//! records an error, wraps what it cannot use in an `ERROR` node
//! (`recover`, `err_and_bump`) and carries on, so half-typed text still
//! has a tree that completion and the outline can use.
//!
//! A typical rule:
//!
//! ```text
//! fn group(p: &mut Parser) {
//!     let m = p.start();
//!     p.bump();                                   // `(`
//!     while !p.at(CLOSE) && !p.at_end() { item(p) }
//!     p.expect(CLOSE, "`)`");
//!     m.complete(p, SyntaxKind::GROUP);
//! }
//! ```

use std::cell::Cell;
use std::ops::Range;
use std::sync::Arc;

use super::{Builder, Node, SyntaxKind};

/// One token from a lexer: its kind and length in bytes. Lexemes cover the
/// text end to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lexeme {
    pub kind: SyntaxKind,
    pub len: usize,
}

/// A problem a parser found, with the text it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub range: Range<usize>,
    pub message: String,
}

#[derive(Debug)]
enum Event {
    /// Open a node. `forward_parent` points (as a distance) at a node that
    /// `CompletedMarker::precede` placed around this one afterwards.
    Start {
        kind: SyntaxKind,
        forward_parent: Option<usize>,
    },
    /// Take the next significant token, as `kind`.
    Token {
        kind: SyntaxKind,
    },
    Finish,
    Error {
        message: String,
        range: Range<usize>,
    },
    /// A node that was opened and then abandoned.
    Nothing,
}

/// How many times the parser may look at the same token before it is taken
/// to be stuck, and is shown the end of the text so its loops end.
const PATIENCE: u32 = 256;

/// A parser over one text's lexemes, recording events (see the module
/// documentation).
pub struct Parser<'t> {
    text: &'t str,
    lexemes: &'t [Lexeme],
    /// Where each lexeme starts in the text.
    starts: Vec<usize>,
    /// The lexemes that are not trivia, by index.
    significant: Vec<usize>,
    /// The next significant token, as an index into `significant`.
    pos: usize,
    events: Vec<Event>,
    looks: Cell<u32>,
}

impl<'t> Parser<'t> {
    pub fn new(text: &'t str, lexemes: &'t [Lexeme]) -> Self {
        let mut starts = Vec::with_capacity(lexemes.len());
        let mut offset = 0;
        for lexeme in lexemes {
            starts.push(offset);
            offset += lexeme.len;
        }
        let significant = (0..lexemes.len()).filter(|&i| !lexemes[i].kind.is_trivia()).collect();
        Parser {
            text,
            lexemes,
            starts,
            significant,
            pos: 0,
            events: Vec::new(),
            looks: Cell::new(0),
        }
    }

    /// The kind of the next significant token, or `EOF`.
    pub fn current(&self) -> SyntaxKind {
        self.nth(0)
    }

    /// The kind of the significant token `n` places ahead.
    pub fn nth(&self, n: usize) -> SyntaxKind {
        let looks = self.looks.get() + 1;
        self.looks.set(looks);
        if looks > PATIENCE {
            return SyntaxKind::EOF;
        }
        self.significant
            .get(self.pos + n)
            .map_or(SyntaxKind::EOF, |&i| self.lexemes[i].kind)
    }

    /// The text of the next significant token (empty at the end).
    pub fn current_text(&self) -> &'t str {
        match self.significant.get(self.pos) {
            Some(&i) => &self.text[self.starts[i]..self.starts[i] + self.lexemes[i].len],
            None => "",
        }
    }

    pub fn at(&self, kind: SyntaxKind) -> bool {
        self.current() == kind
    }

    pub fn at_any(&self, kinds: &[SyntaxKind]) -> bool {
        kinds.contains(&self.current())
    }

    pub fn at_end(&self) -> bool {
        self.at(SyntaxKind::EOF)
    }

    /// Take the next token as it is.
    pub fn bump(&mut self) {
        let kind = self.current();
        self.bump_as(kind);
    }

    /// Take the next token as `kind`, such as a word that is a keyword only
    /// in this place.
    pub fn bump_as(&mut self, kind: SyntaxKind) {
        if self.pos >= self.significant.len() {
            return;
        }
        self.events.push(Event::Token { kind });
        self.pos += 1;
        self.looks.set(0);
    }

    /// Take the next token if it is `kind`.
    pub fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Take the next token if it is `kind`; otherwise report that `what` was
    /// expected and take nothing.
    pub fn expect(&mut self, kind: SyntaxKind, what: &str) -> bool {
        if self.eat(kind) {
            return true;
        }
        self.error(format!("expected {what}"));
        false
    }

    /// Report a problem at the next token (or at the end).
    pub fn error(&mut self, message: impl Into<String>) {
        let range = self.current_range();
        self.events.push(Event::Error {
            message: message.into(),
            range,
        });
    }

    /// Report a problem with the next token and take it inside an `ERROR`
    /// node.
    pub fn err_and_bump(&mut self, message: impl Into<String>) {
        self.error(message);
        if self.at_end() {
            return;
        }
        let m = self.start();
        self.bump();
        m.complete(self, SyntaxKind::ERROR);
    }

    /// Report a problem, then take every token up to one of `until` (or the
    /// end) inside an `ERROR` node, so parsing carries on from a place the
    /// parser knows.
    pub fn recover(&mut self, until: &[SyntaxKind], message: impl Into<String>) {
        self.error(message);
        if self.at_end() || self.at_any(until) {
            return;
        }
        let m = self.start();
        while !self.at_end() && !self.at_any(until) {
            self.bump();
        }
        m.complete(self, SyntaxKind::ERROR);
    }

    /// Open a node here; its kind is given when it is completed.
    pub fn start(&mut self) -> Marker {
        self.events.push(Event::Start {
            kind: SyntaxKind::ERROR,
            forward_parent: None,
        });
        Marker {
            index: self.events.len() - 1,
        }
    }

    fn current_range(&self) -> Range<usize> {
        match self.significant.get(self.pos) {
            Some(&i) => self.starts[i]..self.starts[i] + self.lexemes[i].len,
            None => self.text.len()..self.text.len(),
        }
    }

    /// Build the tree. Whitespace and comments go between the tokens they
    /// stood between; at the start of a node they go before it, so a node
    /// starts at its first token. Tokens the parser never took are kept in
    /// an `ERROR` node at the end, so the tree is still lossless.
    pub fn finish(mut self) -> (Arc<Node>, Vec<SyntaxError>) {
        let mut builder = Builder::new();
        let mut errors = Vec::new();
        let mut next = 0; // the next lexeme to add to the tree
        let mut depth = 0usize;
        let mut kinds = Vec::new();
        for i in 0..self.events.len() {
            match std::mem::replace(&mut self.events[i], Event::Nothing) {
                Event::Start { kind, forward_parent } => {
                    // Collect the nodes that were later placed around this one.
                    kinds.push(kind);
                    let mut at = i;
                    let mut parent = forward_parent;
                    while let Some(distance) = parent {
                        at += distance;
                        parent = match std::mem::replace(&mut self.events[at], Event::Nothing) {
                            Event::Start { kind, forward_parent } => {
                                kinds.push(kind);
                                forward_parent
                            }
                            _ => None,
                        };
                    }
                    if depth > 0 {
                        next = self.add_trivia(&mut builder, next);
                    }
                    for kind in kinds.drain(..).rev() {
                        builder.start_node(kind);
                        depth += 1;
                    }
                }
                Event::Token { kind } => {
                    next = self.add_trivia(&mut builder, next);
                    if let Some(lexeme) = self.lexemes.get(next) {
                        builder.token(kind, self.slice(next, lexeme.len));
                        next += 1;
                    }
                }
                Event::Finish => {
                    if depth == 1 {
                        next = self.add_rest(&mut builder, next);
                    }
                    builder.finish_node();
                    depth = depth.saturating_sub(1);
                }
                Event::Error { message, range } => errors.push(SyntaxError { range, message }),
                Event::Nothing => {}
            }
        }
        if next < self.lexemes.len() {
            // The parser built no root: keep everything under one anyway.
            builder.start_node(SyntaxKind::ERROR);
            self.add_rest(&mut builder, next);
            builder.finish_node();
        }
        (builder.finish(), errors)
    }

    fn slice(&self, index: usize, len: usize) -> &'t str {
        &self.text[self.starts[index]..self.starts[index] + len]
    }

    fn add_trivia(&self, builder: &mut Builder, mut next: usize) -> usize {
        while let Some(lexeme) = self.lexemes.get(next)
            && lexeme.kind.is_trivia()
        {
            builder.token(lexeme.kind, self.slice(next, lexeme.len));
            next += 1;
        }
        next
    }

    fn add_rest(&self, builder: &mut Builder, mut next: usize) -> usize {
        next = self.add_trivia(builder, next);
        if next < self.lexemes.len() {
            builder.start_node(SyntaxKind::ERROR);
            while let Some(lexeme) = self.lexemes.get(next) {
                builder.token(lexeme.kind, self.slice(next, lexeme.len));
                next += 1;
            }
            builder.finish_node();
        }
        next
    }
}

/// An open node. Complete it with its kind, or abandon it.
#[must_use = "a marker must be completed or abandoned"]
pub struct Marker {
    index: usize,
}

impl Marker {
    pub fn complete(self, p: &mut Parser<'_>, kind: SyntaxKind) -> CompletedMarker {
        if let Event::Start { kind: slot, .. } = &mut p.events[self.index] {
            *slot = kind;
        }
        p.events.push(Event::Finish);
        CompletedMarker { index: self.index }
    }

    /// Forget the node; what was taken inside it stays where it is.
    pub fn abandon(self, p: &mut Parser<'_>) {
        if self.index == p.events.len() - 1 {
            p.events.pop();
        } else {
            p.events[self.index] = Event::Nothing;
        }
    }
}

/// A node that is closed; it can still be wrapped in a new one
/// (`precede`).
pub struct CompletedMarker {
    index: usize,
}

impl CompletedMarker {
    /// Open a node that will hold this completed one, as when `a` turns out
    /// to be the left side of `a + b`.
    pub fn precede(self, p: &mut Parser<'_>) -> Marker {
        let outer = p.start();
        if let Event::Start { forward_parent, .. } = &mut p.events[self.index] {
            *forward_parent = Some(outer.index - self.index);
        }
        outer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORD: SyntaxKind = SyntaxKind::WORD;
    const PLUS: SyntaxKind = SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND);
    const SUM: SyntaxKind = SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND + 1);
    const OPEN: SyntaxKind = SyntaxKind::OPEN_BRACKET;
    const CLOSE: SyntaxKind = SyntaxKind::CLOSE_BRACKET;

    /// A tiny lexer for the tests: words, `+`, brackets, spaces and `#`
    /// comments to the end of the line.
    fn lex(text: &str) -> Vec<Lexeme> {
        let mut out = Vec::new();
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let start = i;
            let kind = match bytes[i] {
                b' ' | b'\n' => {
                    while i < bytes.len() && matches!(bytes[i], b' ' | b'\n') {
                        i += 1;
                    }
                    SyntaxKind::WHITESPACE
                }
                b'#' => {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                    SyntaxKind::LINE_COMMENT
                }
                b'+' => {
                    i += 1;
                    PLUS
                }
                b'(' => {
                    i += 1;
                    OPEN
                }
                b')' => {
                    i += 1;
                    CLOSE
                }
                _ => {
                    while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                        i += 1;
                    }
                    if i == start {
                        i += 1;
                    }
                    WORD
                }
            };
            out.push(Lexeme { kind, len: i - start });
        }
        out
    }

    /// `sum := operand ('+' operand)*`, `operand := word | '(' sum ')'`.
    fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
        let lexemes = lex(text);
        let mut p = Parser::new(text, &lexemes);
        let root = p.start();
        while !p.at_end() {
            sum(&mut p);
            if !p.at_end() {
                p.err_and_bump("expected `+`");
            }
        }
        root.complete(&mut p, SyntaxKind::STATEMENT);
        p.finish()
    }

    fn sum(p: &mut Parser<'_>) {
        let Some(mut left) = operand(p) else { return };
        while p.at(PLUS) {
            let m = left.precede(p);
            p.bump();
            operand(p);
            left = m.complete(p, SUM);
        }
    }

    fn operand(p: &mut Parser<'_>) -> Option<CompletedMarker> {
        if p.at(WORD) {
            let m = p.start();
            p.bump();
            return Some(m.complete(p, SyntaxKind::WORD));
        }
        if p.at(OPEN) {
            let m = p.start();
            p.bump();
            sum(p);
            p.expect(CLOSE, "`)`");
            return Some(m.complete(p, SyntaxKind::GROUP));
        }
        p.recover(&[PLUS, CLOSE], "expected a word or `(`");
        None
    }

    fn shape(node: &Node) -> String {
        let inner: Vec<String> = node
            .children()
            .iter()
            .filter_map(|child| match child {
                super::super::Element::Node(n) => Some(shape(n)),
                super::super::Element::Token(t) if !t.kind.is_trivia() => Some(t.text.to_string()),
                _ => None,
            })
            .collect();
        format!("{}[{}]", node.kind.0, inner.join(" "))
    }

    #[test]
    fn events_replay_into_a_lossless_tree_with_trivia_in_place() {
        let text = " a + (b + c) # done\n";
        let (tree, errors) = parse(text);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(tree.text(), text);
        // `precede` put each sum around the operand parsed before it.
        assert_eq!(shape(&tree), "1[65[10[a] + 3[( 65[10[b] + 10[c]] )]]]");
        // Leading whitespace is inside the root, but a node starts at its
        // first token.
        let sum = tree.nodes(0)[1];
        assert_eq!(sum.start, 1);
    }

    #[test]
    fn errors_are_recorded_and_parsing_carries_on() {
        let text = "a + ) b + (c";
        let (tree, errors) = parse(text);
        assert_eq!(tree.text(), text);
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(messages, ["expected a word or `(`", "expected `+`", "expected `)`"]);
        assert_eq!(errors[0].range, 4..5);
        assert_eq!(errors[2].range, 12..12);
        assert!(tree.nodes(0).iter().any(|at| at.item.kind == SyntaxKind::ERROR));
    }

    #[test]
    fn a_stuck_parser_is_shown_the_end() {
        let text = "a b";
        let lexemes = lex(text);
        let mut p = Parser::new(text, &lexemes);
        let m = p.start();
        // A rule that never takes a token would loop forever without this.
        let mut looked = 0;
        while !p.at_end() {
            looked += 1;
        }
        assert!(looked <= PATIENCE as usize);
        m.complete(&mut p, SyntaxKind::STATEMENT);
        let (tree, _) = p.finish();
        assert_eq!(tree.text(), text);
    }
}
