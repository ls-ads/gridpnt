//! The parser the text languages write their grammars with: the shared
//! event parser (`syntax::parser`), plus what these grammars need on top.
//!
//! - Words are matched by text: a lexer gives every word as `NAME`, and a
//!   rule asks `at_word("MATCH")` and takes it with `keyword()`.
//! - Rules may look ahead any distance, by kind or by text (`nth`,
//!   `nth_text`), without wearing out the toolkit's patience: this parser
//!   keeps its own copy of the tokens and its own count of looks.
//! - Nesting is counted (`enter`, `leave`), so a grammar can stop
//!   descending at `MAX_DEPTH` and read deeper brackets flat. The stack
//!   stays small whatever the text, and so does the tree.

use std::cell::Cell;
use std::sync::Arc;

use super::kinds::{self, NAME};
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme, Marker, Parser, SyntaxError};
use crate::lsp::syntax::{Node, SyntaxKind};

/// How deep rules may nest before brackets are read flat.
pub const MAX_DEPTH: usize = 64;

/// How many times rules may look at one token without taking it before
/// they are shown the end, so a rule that forgets to take a token cannot
/// loop forever.
const PATIENCE: u32 = 1024;

pub struct P<'t> {
    inner: Parser<'t>,
    tokens: Vec<(SyntaxKind, &'t str)>,
    pos: usize,
    looks: Cell<u32>,
    depth: usize,
}

impl<'t> P<'t> {
    pub fn new(text: &'t str, lexemes: &'t [Lexeme]) -> Self {
        let mut tokens = Vec::new();
        let mut offset = 0;
        for lexeme in lexemes {
            if !lexeme.kind.is_trivia() {
                tokens.push((lexeme.kind, &text[offset..offset + lexeme.len]));
            }
            offset += lexeme.len;
        }
        P {
            inner: Parser::new(text, lexemes),
            tokens,
            pos: 0,
            looks: Cell::new(0),
            depth: 0,
        }
    }

    /// The kind of the token `n` places ahead, or `EOF`.
    pub fn nth(&self, n: usize) -> SyntaxKind {
        let looks = self.looks.get() + 1;
        self.looks.set(looks);
        if looks > PATIENCE {
            return SyntaxKind::EOF;
        }
        self.tokens.get(self.pos + n).map_or(SyntaxKind::EOF, |t| t.0)
    }

    /// The text of the token `n` places ahead (empty at the end).
    pub fn nth_text(&self, n: usize) -> &'t str {
        self.tokens.get(self.pos + n).map_or("", |t| t.1)
    }

    pub fn current(&self) -> SyntaxKind {
        self.nth(0)
    }

    pub fn text(&self) -> &'t str {
        self.nth_text(0)
    }

    pub fn at(&self, kind: SyntaxKind) -> bool {
        self.current() == kind
    }

    pub fn at_end(&self) -> bool {
        self.at(SyntaxKind::EOF)
    }

    /// Whether the token `n` ahead is the word `word`, in any case.
    pub fn nth_word(&self, n: usize, word: &str) -> bool {
        self.nth(n) == NAME && self.nth_text(n).eq_ignore_ascii_case(word)
    }

    pub fn at_word(&self, word: &str) -> bool {
        self.nth_word(0, word)
    }

    /// Whether the next token is one of `words`.
    pub fn at_any_word(&self, words: &[&str]) -> bool {
        self.at(NAME) && words.iter().any(|w| self.text().eq_ignore_ascii_case(w))
    }

    /// Whether the next token is the operator or punctuation `text`.
    pub fn at_text(&self, text: &str) -> bool {
        self.current() != SyntaxKind::EOF && self.text() == text
    }

    /// How many tokens are left.
    pub fn remaining(&self) -> usize {
        self.tokens.len().saturating_sub(self.pos)
    }

    /// Where the next token is among the significant tokens.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// The kind the lexer gave the last token taken, or `EOF` before the
    /// first.
    pub fn previous(&self) -> SyntaxKind {
        self.pos
            .checked_sub(1)
            .and_then(|at| self.tokens.get(at))
            .map_or(SyntaxKind::EOF, |t| t.0)
    }

    pub fn bump(&mut self) {
        let kind = self.tokens.get(self.pos).map_or(SyntaxKind::EOF, |t| t.0);
        self.bump_as(kind);
    }

    /// Take the next token as `kind`.
    pub fn bump_as(&mut self, kind: SyntaxKind) {
        if self.pos < self.tokens.len() {
            self.inner.bump_as(kind);
            self.pos += 1;
            self.looks.set(0);
        }
    }

    pub fn keyword(&mut self) {
        self.bump_as(kinds::KEYWORD);
    }

    pub fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Take the word `word` as a keyword, if it is next.
    pub fn eat_word(&mut self, word: &str) -> bool {
        if self.at_word(word) {
            self.keyword();
            true
        } else {
            false
        }
    }

    /// Take a token of `kind`, or report that `what` was expected.
    pub fn expect(&mut self, kind: SyntaxKind, what: &str) -> bool {
        if self.eat(kind) {
            return true;
        }
        self.error(format!("expected {what}"));
        false
    }

    /// Take the keyword `word`, or report it missing.
    pub fn expect_word(&mut self, word: &str) -> bool {
        if self.eat_word(word) {
            return true;
        }
        self.error(format!("expected {word}"));
        false
    }

    /// Report a problem at the next token.
    pub fn error(&mut self, message: impl Into<String>) {
        self.inner.error(message);
    }

    /// Report a problem with the next token, and take it in an `ERROR`
    /// node.
    pub fn err_and_bump(&mut self, message: impl Into<String>) {
        self.error(message);
        if self.at_end() {
            return;
        }
        let m = self.start();
        self.bump();
        self.complete(m, SyntaxKind::ERROR);
    }

    /// Report a problem, then take tokens into an `ERROR` node until
    /// `stop` holds (at a bracket depth of zero) or the text ends.
    pub fn recover(&mut self, message: impl Into<String>, stop: impl Fn(&P<'_>) -> bool) {
        self.error(message);
        if self.at_end() || stop(self) {
            return;
        }
        let m = self.start();
        let mut depth = 0usize;
        while !self.at_end() && (depth > 0 || !stop(self)) {
            if kinds::is_open(self.current()) {
                depth += 1;
            } else if kinds::is_close(self.current()) {
                depth = depth.saturating_sub(1);
            }
            self.bump();
        }
        self.complete(m, SyntaxKind::ERROR);
    }

    pub fn start(&mut self) -> Marker {
        self.inner.start()
    }

    pub fn complete(&mut self, m: Marker, kind: SyntaxKind) -> CompletedMarker {
        m.complete(&mut self.inner, kind)
    }

    pub fn abandon(&mut self, m: Marker) {
        m.abandon(&mut self.inner);
    }

    pub fn precede(&mut self, done: CompletedMarker) -> Marker {
        done.precede(&mut self.inner)
    }

    /// Go a level deeper; false (without going) when `MAX_DEPTH` is
    /// reached, when the rule should read flat instead.
    pub fn enter(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            return false;
        }
        self.depth += 1;
        true
    }

    pub fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Take a bracketed group whole, brackets inside included, as one
    /// `TOKENS` node: for brackets past `MAX_DEPTH`, and for text a grammar
    /// does not read in detail.
    pub fn flat_group(&mut self) {
        let m = self.start();
        let mut depth = 0usize;
        loop {
            let kind = self.current();
            if kind == SyntaxKind::EOF {
                break;
            }
            if kinds::is_open(kind) {
                depth += 1;
            } else if kinds::is_close(kind) {
                depth = depth.saturating_sub(1);
            }
            self.bump();
            if depth == 0 {
                break;
            }
        }
        self.complete(m, kinds::TOKENS);
    }

    /// The position of the bracket that closes the one `n` places ahead,
    /// counted from here, or `None` when it never closes (looking no
    /// further than `limit` tokens).
    pub fn closing(&self, n: usize, limit: usize) -> Option<usize> {
        let mut depth = 0usize;
        for (i, (kind, _)) in self.tokens.iter().enumerate().skip(self.pos + n).take(limit) {
            if kinds::is_open(*kind) {
                depth += 1;
            } else if kinds::is_close(*kind) {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i - self.pos);
                }
            }
        }
        None
    }

    /// Take whatever is left in an `ERROR` node, reporting `message`.
    pub fn rest_as_error(&mut self, message: &str) {
        if !self.at_end() {
            self.recover(message.to_string(), |_| false);
        }
    }

    pub fn finish(self) -> (Arc<Node>, Vec<SyntaxError>) {
        self.inner.finish()
    }
}

/// Parse `text` with `rule`, under one `STATEMENT` node; whatever the rule
/// leaves is reported and kept in an `ERROR` node.
pub fn statement(text: &str, lexemes: &[Lexeme], rule: impl FnOnce(&mut P<'_>)) -> (Arc<Node>, Vec<SyntaxError>) {
    let mut p = P::new(text, lexemes);
    let root = p.start();
    rule(&mut p);
    p.rest_as_error("unexpected text at the end of the query");
    p.complete(root, SyntaxKind::STATEMENT);
    p.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::text::lex::Scanner;

    fn lex(text: &str) -> Vec<Lexeme> {
        let mut s = Scanner::new(text);
        while !s.at_end() {
            if s.whitespace() {
                continue;
            }
            match s.peek() {
                Some('(') => s.push(kinds::L_PAREN, 1),
                Some(')') => s.push(kinds::R_PAREN, 1),
                Some(c) if c.is_alphabetic() => {
                    let len = s.run(char::is_alphabetic);
                    s.push(NAME, len);
                }
                _ => s.unknown(),
            }
        }
        s.finish()
    }

    #[test]
    fn words_are_matched_by_text_and_looked_ahead() {
        let text = "Optional match (a (b)) x";
        let lexemes = lex(text);
        let (tree, errors) = statement(text, &lexemes, |p| {
            assert!(p.at_word("OPTIONAL") && p.nth_word(1, "MATCH"));
            assert_eq!(p.closing(2, 100), Some(7));
            // Reading text ahead many times does not wear out patience.
            for _ in 0..5000 {
                assert_eq!(p.nth_text(8), "x");
            }
            assert_eq!(p.nth(8), NAME);
            p.keyword();
            p.keyword();
            p.flat_group();
        });
        assert_eq!(tree.text(), text);
        // `x` was left over and reported.
        assert_eq!(errors.len(), 1);
    }
}
