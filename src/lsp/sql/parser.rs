//! The SQL parser's view of its tokens, over the shared event parser.
//! (D-052)
//!
//! `P` wraps `syntax::parser::Parser`, which records the events that build
//! the tree, and adds what SQL needs: keywords are words, checked by their
//! text in any case (`at_kw`), so a dialect can use a word as a keyword
//! without registering it anywhere; whether a word may be a name comes from
//! the dialect's reserved words; nesting is capped (`enter`); and for
//! completion the parser can note what it would have accepted where the
//! text ends (`expected`), which is how completion knows the keywords and
//! names valid at the cursor without a table of its own.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use super::lexer;
use super::profile::Profile;
use super::syntax::{
    COMMA, IDENT, KEYWORD, L_BRACE, L_BRACK, L_PAREN, NAME, OPERATOR, R_BRACE, R_BRACK, R_PAREN, SOFT_KEYWORD,
};
use crate::lsp::syntax::parser::{CompletedMarker, Marker, Parser, SyntaxError};
use crate::lsp::syntax::{Node, SyntaxKind};

/// How deeply brackets, subqueries and other nested parts may nest. Text
/// nested deeper is kept as plain tokens with one error, so no input can
/// exhaust a thread's stack here or in anything that walks the tree.
pub const MAX_DEPTH: u32 = 64;

/// How many times the parser may look without taking a token before it is
/// taken to be stuck and shown the end of the text. SQL's grammar tries
/// many words at one place, so this is far above the toolkit's own.
const PATIENCE: u32 = 4096;

/// What kind of name a place takes, for completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// A table, view or CTE being read.
    Table,
    /// An expression: a column, function or value.
    Column,
    /// A new name: an alias, a table being created. Nothing to complete.
    NewName,
    /// A column of the table a statement writes (`INSERT INTO t (`,
    /// `UPDATE t SET`).
    TargetColumn,
    Function,
    Type,
    /// A window defined in the `WINDOW` clause.
    Window,
    /// A setting or pragma.
    Setting,
    /// A schema or database (`USE`, `CREATE TABLE s.`).
    Schema,
}

/// Something the parser would have accepted where the text ends.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Expected {
    /// A keyword or a phrase of them, in upper case (`GROUP BY`).
    Keyword(String),
    Name(Role),
}

#[derive(Debug, Clone, Copy)]
struct Tok {
    kind: SyntaxKind,
    start: usize,
    end: usize,
    /// The keyword this word abbreviates in the dialect (`SEL`).
    alias: Option<&'static str>,
}

pub struct P<'t> {
    p: Parser<'t>,
    text: &'t str,
    /// The significant tokens (not whitespace or comments).
    toks: Vec<Tok>,
    pos: usize,
    looks: Cell<u32>,
    pub profile: &'static Profile,
    depth: u32,
    /// Set for completion: what was tried at the end of the text.
    expected: Option<RefCell<Vec<Expected>>>,
    /// Set once something required was missing at the end of the text:
    /// what the parser tries after that, as it recovers, could not follow
    /// what is there, so it is not offered.
    frozen: Cell<bool>,
    /// Inside `POSITION(a IN b)`, where `IN` is not the `IN` operator.
    pub no_in: bool,
    /// Inside `BETWEEN a AND b`, where `AND` ends the lower bound.
    pub no_and: bool,
}

impl<'t> P<'t> {
    pub fn new(text: &'t str, lexemes: &'t [crate::lsp::syntax::parser::Lexeme], profile: &'static Profile) -> Self {
        let mut toks = Vec::new();
        let mut at = 0;
        for lexeme in lexemes {
            if !lexeme.kind.is_trivia() {
                let end = at + lexeme.len;
                let alias = match lexeme.kind {
                    IDENT => profile.grammar.keyword_alias(&text[at..end]),
                    _ => None,
                };
                toks.push(Tok {
                    kind: lexeme.kind,
                    start: at,
                    end,
                    alias,
                });
            }
            at += lexeme.len;
        }
        P {
            p: Parser::new(text, lexemes),
            text,
            toks,
            pos: 0,
            looks: Cell::new(0),
            profile,
            depth: 0,
            expected: None,
            frozen: Cell::new(false),
            no_in: false,
            no_and: false,
        }
    }

    /// Note what is tried at the end of the text, for completion.
    pub fn collect_expected(&mut self) {
        self.expected = Some(RefCell::new(Vec::new()));
    }

    pub fn finish(self) -> (Arc<Node>, Vec<SyntaxError>, Vec<Expected>) {
        let expected = self.expected.map(RefCell::into_inner).unwrap_or_default();
        let (tree, errors) = self.p.finish();
        (tree, errors, expected)
    }

    // -- Looking -----------------------------------------------------------

    /// The kind of the significant token `n` places ahead, or `EOF`.
    pub fn nth(&self, n: usize) -> SyntaxKind {
        let looks = self.looks.get() + 1;
        self.looks.set(looks);
        if looks > PATIENCE {
            return SyntaxKind::EOF;
        }
        self.toks.get(self.pos + n).map_or(SyntaxKind::EOF, |t| t.kind)
    }

    pub fn current(&self) -> SyntaxKind {
        self.nth(0)
    }

    pub fn at(&self, kind: SyntaxKind) -> bool {
        self.current() == kind
    }

    pub fn at_end(&self) -> bool {
        self.at(SyntaxKind::EOF)
    }

    /// The text of the token `n` places ahead (empty at the end).
    pub fn nth_text(&self, n: usize) -> &'t str {
        if self.nth(n) == SyntaxKind::EOF {
            return "";
        }
        let tok = self.toks[self.pos + n];
        &self.text[tok.start..tok.end]
    }

    pub fn text(&self) -> &'t str {
        self.nth_text(0)
    }

    /// Where the next token starts in the text (its end at the end).
    pub fn offset(&self) -> usize {
        self.toks.get(self.pos).map_or(self.text.len(), |t| t.start)
    }

    /// Whether the parser stands at the end of the text, where completion
    /// asks what would be accepted.
    pub fn at_cursor(&self) -> bool {
        self.expected.is_some() && self.pos >= self.toks.len()
    }

    pub fn expecting(&self, what: Expected) {
        if self.at_cursor() {
            self.note(what);
        }
    }

    fn note(&self, what: Expected) {
        if self.frozen.get() {
            return;
        }
        if let Some(expected) = &self.expected {
            let mut list = expected.borrow_mut();
            if !list.contains(&what) {
                list.push(what);
            }
        }
    }

    /// Whether the token `n` ahead is the keyword `kw` (a word, any case,
    /// or the dialect's abbreviation of it).
    pub fn nth_kw(&self, n: usize, kw: &str) -> bool {
        self.nth(n) == IDENT
            && (self.nth_text(n).eq_ignore_ascii_case(kw)
                || self.toks[self.pos + n]
                    .alias
                    .is_some_and(|alias| alias.eq_ignore_ascii_case(kw)))
    }

    /// Whether the significant token `n` ahead is the first on its line
    /// (the first of the text counts). Past the last token: whether the
    /// text after it holds a line break, as where a new line was started
    /// at the end of the text.
    pub fn starts_line(&self, n: usize) -> bool {
        let i = self.pos + n;
        let from = match i.checked_sub(1).and_then(|before| self.toks.get(before)) {
            Some(before) => before.end,
            None => return true,
        };
        let to = self.toks.get(i).map_or(self.text.len(), |t| t.start);
        self.text[from..to].contains('\n')
    }

    /// Whether the significant token `n` ahead touches the one before it,
    /// with no space or comment between, as the pieces of psycopg's
    /// `%(name)s` or DuckDB's `#1` do.
    pub fn joined(&self, n: usize) -> bool {
        let i = self.pos + n;
        match (
            i.checked_sub(1).and_then(|before| self.toks.get(before)),
            self.toks.get(i),
        ) {
            (Some(before), Some(tok)) => before.end == tok.start,
            _ => false,
        }
    }

    /// The text of the last significant token taken, or empty.
    pub fn prev_text(&self) -> &'t str {
        match self.pos.checked_sub(1).and_then(|before| self.toks.get(before)) {
            Some(tok) => &self.text[tok.start..tok.end],
            None => "",
        }
    }

    /// Whether the next token is the keyword `kw`.
    pub fn at_kw(&self, kw: &str) -> bool {
        if self.at_cursor() {
            self.expecting(Expected::Keyword(kw.to_ascii_uppercase()));
            return false;
        }
        self.nth_kw(0, kw)
    }

    /// Whether the next tokens are the keywords of `phrase`. At the end
    /// of the text a phrase counts as noted from where it was cut off.
    pub fn at_kws(&self, phrase: &[&str]) -> bool {
        for (i, kw) in phrase.iter().enumerate() {
            if self.expected.is_some() && self.pos + i >= self.toks.len() {
                self.expect_phrase(&phrase[i..]);
                return false;
            }
            if !self.nth_kw(i, kw) {
                return false;
            }
        }
        true
    }

    fn expect_phrase(&self, phrase: &[&str]) {
        self.note(Expected::Keyword(phrase.join(" ").to_ascii_uppercase()));
    }

    pub fn at_any_kw(&self, kws: &[&str]) -> bool {
        let mut found = false;
        for kw in kws {
            found |= self.at_kw(kw);
        }
        found
    }

    /// Whether the next token is the operator `op`.
    pub fn at_op(&self, op: &str) -> bool {
        self.nth(0) == OPERATOR && self.nth_text(0) == op
    }

    pub fn nth_op(&self, n: usize, op: &str) -> bool {
        self.nth(n) == OPERATOR && self.nth_text(n) == op
    }

    /// Whether the word `n` ahead may be a name here: not reserved, or
    /// quoted.
    pub fn nth_is_name(&self, n: usize) -> bool {
        match self.nth(n) {
            SyntaxKind::QUOTED_NAME => true,
            IDENT => !self.profile.is_reserved(self.nth_text(n)),
            _ => false,
        }
    }

    /// Whether the next token may be a name taking `role`.
    pub fn at_name(&self, role: Role) -> bool {
        if self.at_cursor() {
            self.expecting(Expected::Name(role));
            return false;
        }
        self.nth_is_name(0)
    }

    /// Whether the next token is any word or quoted name, reserved or not,
    /// as after a dot.
    pub fn at_any_name(&self, role: Role) -> bool {
        if self.at_cursor() {
            self.expecting(Expected::Name(role));
            return false;
        }
        matches!(self.current(), IDENT | SyntaxKind::QUOTED_NAME)
    }

    // -- Taking ------------------------------------------------------------

    /// Take the next token as `kind`.
    pub fn bump_as(&mut self, kind: SyntaxKind) {
        if self.pos >= self.toks.len() {
            return;
        }
        self.p.bump_as(kind);
        self.pos += 1;
        self.looks.set(0);
    }

    /// Take the next token as it was lexed; a word becomes a keyword if
    /// the dialect reserves it.
    pub fn bump(&mut self) {
        let kind = match self.current() {
            IDENT if self.profile.is_reserved(self.text()) => KEYWORD,
            kind => kind,
        };
        self.bump_as(kind);
    }

    pub fn bump_kw(&mut self) {
        self.bump_as(KEYWORD);
    }

    pub fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    pub fn eat_kw(&mut self, kw: &str) -> bool {
        if self.at_kw(kw) {
            self.bump_kw();
            true
        } else {
            false
        }
    }

    pub fn eat_kws(&mut self, phrase: &[&str]) -> bool {
        if self.at_kws(phrase) {
            for _ in phrase {
                self.bump_kw();
            }
            true
        } else {
            false
        }
    }

    pub fn eat_op(&mut self, op: &str) -> bool {
        if self.at_op(op) {
            self.bump();
            true
        } else {
            false
        }
    }

    pub fn expect(&mut self, kind: SyntaxKind, what: &str) -> bool {
        if self.eat(kind) {
            return true;
        }
        self.error(format!("expected {what}"));
        false
    }

    pub fn expect_kw(&mut self, kw: &str) -> bool {
        if self.eat_kw(kw) {
            return true;
        }
        self.error(format!("expected `{kw}`"));
        false
    }

    /// Take a name as a `NAME` node. Returns whether there was one.
    pub fn name(&mut self, role: Role) -> bool {
        if !self.at_name(role) {
            return false;
        }
        let m = self.start();
        self.bump_as(self.name_kind());
        self.done(m, NAME);
        true
    }

    /// Take the name after a dot (`t.name`) as a `NAME` node. A reserved
    /// word is a name there too (`t.order`), but not one a clause starts
    /// with: in `SELECT o. FROM t o` the name is still to be typed.
    pub fn member(&mut self, role: Role) -> bool {
        if self.at_cursor() {
            self.expecting(Expected::Name(role));
            return false;
        }
        if self.at(IDENT) && is_structural(self.text()) {
            return false;
        }
        self.any_name(role)
    }

    /// Take any word or quoted name as a `NAME` node, as after `AS`.
    pub fn any_name(&mut self, role: Role) -> bool {
        if !self.at_any_name(role) {
            return false;
        }
        let m = self.start();
        self.bump_as(self.name_kind());
        self.done(m, NAME);
        true
    }

    fn name_kind(&self) -> SyntaxKind {
        match self.current() {
            SyntaxKind::QUOTED_NAME => SyntaxKind::QUOTED_NAME,
            _ => IDENT,
        }
    }

    pub fn expect_name(&mut self, role: Role, what: &str) -> bool {
        if self.name(role) {
            return true;
        }
        self.error(format!("expected {what}"));
        false
    }

    // -- Nodes -------------------------------------------------------------

    pub fn start(&mut self) -> Marker {
        self.p.start()
    }

    pub fn done(&mut self, m: Marker, kind: SyntaxKind) -> CompletedMarker {
        m.complete(&mut self.p, kind)
    }

    pub fn precede(&mut self, done: CompletedMarker) -> Marker {
        done.precede(&mut self.p)
    }

    pub fn abandon(&mut self, m: Marker) {
        m.abandon(&mut self.p);
    }

    // -- Errors ------------------------------------------------------------

    pub fn error(&mut self, message: impl Into<String>) {
        if self.expected.is_none() {
            self.p.error(message);
        } else if self.at_cursor() {
            self.frozen.set(true);
        }
    }

    /// What to call the next token in a message.
    pub fn describe(&self) -> String {
        match self.current() {
            SyntaxKind::EOF => "the end of the statement".into(),
            _ => {
                let text = self.text();
                let shown: String = text.chars().take(30).collect();
                format!("`{shown}`")
            }
        }
    }

    /// Report the next token as unexpected and take it into an `ERROR`.
    pub fn err_bump(&mut self, message: impl Into<String>) {
        self.error(message);
        if self.at_end() {
            return;
        }
        let m = self.start();
        self.bump_token();
        self.done(m, SyntaxKind::ERROR);
    }

    /// Report a problem, then take tokens up to where `stop` says the
    /// parser knows its place again (or a closing bracket of an outer
    /// group, or the end) into one `ERROR` node.
    pub fn recover(&mut self, message: impl Into<String>, stop: impl Fn(&P<'_>) -> bool) {
        self.error(message);
        if self.at_end() || stop(self) || is_close(self.current()) {
            return;
        }
        let m = self.start();
        while !self.at_end() && !stop(self) && !is_close(self.current()) {
            self.bump_balanced();
        }
        self.done(m, SyntaxKind::ERROR);
    }

    /// Take one token, or a whole bracketed run with what it holds.
    pub fn bump_balanced(&mut self) {
        if !is_open(self.current()) {
            self.bump_token();
            return;
        }
        let mut depth = 0usize;
        while !self.at_end() {
            let kind = self.current();
            if is_open(kind) {
                depth += 1;
            } else if is_close(kind) {
                depth -= 1;
            }
            self.bump_token();
            if depth == 0 {
                break;
            }
        }
    }

    /// Take the next token as text the grammar does not read in detail: a
    /// word the dialect reserves as a keyword, another word SQL uses as one
    /// as a soft keyword, anything else as it was lexed.
    pub fn bump_token(&mut self) {
        let kind = match self.current() {
            IDENT if self.profile.is_reserved(self.text()) => KEYWORD,
            IDENT if self.profile.ends_alias(self.text()) || super::keywords::is_keyword(self.text()) => SOFT_KEYWORD,
            kind => kind,
        };
        self.bump_as(kind);
    }

    // -- Nesting -----------------------------------------------------------

    /// Go one level deeper; false (with an error, the rest of the
    /// bracketed text taken as tokens) when that would be too deep.
    pub fn enter(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            self.error("nested too deeply to read");
            let m = self.start();
            let mut open = 0usize;
            while !self.at_end() {
                let kind = self.current();
                if is_close(kind) {
                    if open == 0 {
                        break;
                    }
                    open -= 1;
                } else if is_open(kind) {
                    open += 1;
                }
                self.bump_token();
            }
            self.done(m, SyntaxKind::ERROR);
            return false;
        }
        self.depth += 1;
        true
    }

    pub fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    pub fn at_comma(&self) -> bool {
        self.at(COMMA)
    }
}

/// Whether `word` starts a clause or condition, so it is never the name
/// after a dot: in `SELECT o. FROM t o` the name is still to be typed.
pub fn is_structural(word: &str) -> bool {
    STRUCTURAL.iter().any(|w| word.eq_ignore_ascii_case(w))
}

/// Words a clause or condition starts with, never taken as the name after
/// a dot.
const STRUCTURAL: &[&str] = &[
    "AND",
    "AS",
    "BETWEEN",
    "CASE",
    "CROSS",
    "ELSE",
    "END",
    "EXCEPT",
    "FETCH",
    "FOR",
    "FROM",
    "FULL",
    "GROUP",
    "HAVING",
    "IN",
    "INNER",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NATURAL",
    "NOT",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "RETURNING",
    "RIGHT",
    "SELECT",
    "SET",
    "THEN",
    "UNION",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "WINDOW",
];

pub fn is_open(kind: SyntaxKind) -> bool {
    matches!(kind, L_PAREN | L_BRACK | L_BRACE)
}

pub fn is_close(kind: SyntaxKind) -> bool {
    matches!(kind, R_PAREN | R_BRACK | R_BRACE)
}

/// The tokens of `text` by `profile`, kept for the parser to borrow.
pub fn lex(text: &str, profile: &Profile) -> Vec<crate::lsp::syntax::parser::Lexeme> {
    profile
        .grammar
        .lex(text, &profile.lexing)
        .unwrap_or_else(|| lexer::lex_with(text, &profile.lexing, profile.grammar))
}
