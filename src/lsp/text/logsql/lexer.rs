//! LogsQL's lexemes, cut where VictoriaLogs (and gridpnt's guard) cut
//! them: a word runs until a character LogsQL gives a meaning of its own
//! (quotes, `#`, brackets, `,`, `|`, `:`, `=`, `!`, `~`, `<`, `>`, `*`, `;`,
//! a backslash or whitespace), so `kube-system`, `10.0.0.1` and `1.5s` are
//! one word each. A `-` that starts a word in a filter negates it and is
//! cut off (`-debug`); inside a word it is part of it.
//!
//! A word made of digits is a number, and digits with units (`5m`,
//! `1h30m`, `10KiB`) a duration or size; any other word is a name.

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Lexeme;
use crate::lsp::text::kinds::{
    COLON, COMMA, DURATION, L_BRACE, L_BRACKET, L_PAREN, NAME, OPERATOR, PIPE, R_BRACE, R_BRACKET, R_PAREN,
};
use crate::lsp::text::lex::{Escape, Scanner};

/// Whether `c` may stand in an unquoted word, as the guard reads words
/// (plus letters beyond ASCII, so a word the guard refuses still reads as
/// one word here).
pub fn is_word_char(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_graphic() && !"\"'`#()[]{},|:=!~<>*;\\".contains(c)
    } else {
        c.is_alphanumeric()
    }
}

pub fn lex(text: &str) -> Vec<Lexeme> {
    let mut s = Scanner::new(text);
    // Whether the last lexeme was a word (or a closing quote), so a `-`
    // right after it belongs to the next word rather than negating it.
    let mut after_word = false;
    while !s.at_end() {
        if s.whitespace() || s.line_comment("#") {
            after_word = false;
            continue;
        }
        let Some(c) = s.peek() else { break };
        let next = s.peek_nth(1);
        let word_follows = next.is_some_and(|n| is_word_char(n) || matches!(n, '"' | '\'' | '`' | '('));
        match c {
            '"' | '\'' | '`' => {
                let quote = c.to_string();
                s.quoted(0, &quote, &quote, Escape::Backslash, c == '`', SyntaxKind::STRING);
                after_word = true;
                continue;
            }
            '-' if !after_word && word_follows && !next.is_some_and(|n| n.is_ascii_digit()) => {
                s.push(OPERATOR, 1);
                after_word = false;
                continue;
            }
            c if is_word_char(c) => {
                let len = s.run(is_word_char);
                let word = &s.rest()[..len];
                let kind = word_kind(word);
                s.push(kind, len);
                after_word = true;
                continue;
            }
            '(' => s.push(L_PAREN, 1),
            ')' => s.push(R_PAREN, 1),
            '[' => s.push(L_BRACKET, 1),
            ']' => s.push(R_BRACKET, 1),
            '{' => s.push(L_BRACE, 1),
            '}' => s.push(R_BRACE, 1),
            ',' => s.push(COMMA, 1),
            '|' => s.push(PIPE, 1),
            ':' => s.push(COLON, 1),
            '=' | '!' | '~' | '<' | '>' => {
                let two = ["!=", "!~", "=~", "<=", ">="].iter().any(|op| s.starts_with(op));
                s.push(OPERATOR, if two { 2 } else { 1 });
            }
            '*' => s.push(OPERATOR, 1),
            _ => s.unknown(),
        }
        after_word = false;
    }
    s.finish()
}

/// What a word is: a number, a duration or size, an operator (`/` and `+`
/// standing alone, as in `math a / b`), or a name.
fn word_kind(word: &str) -> SyntaxKind {
    if word.chars().all(|c| "+-/%^".contains(c)) {
        return OPERATOR;
    }
    let mut chars = word.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_digit()) {
        return NAME;
    }
    if word.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return SyntaxKind::NUMBER;
    }
    // Digits and units, any number of times: `1h30m`, `10KiB`, `1.5s`.
    let mut rest = word;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        if digits == 0 {
            return NAME;
        }
        let units = rest[digits..]
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len() - digits);
        if units == 0 {
            return NAME;
        }
        rest = &rest[digits + units..];
    }
    DURATION
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(text: &str) -> Vec<(SyntaxKind, &str)> {
        let mut at = 0;
        lex(text)
            .into_iter()
            .filter_map(|l| {
                let piece = &text[at..at + l.len];
                at += l.len;
                (l.kind != SyntaxKind::WHITESPACE).then_some((l.kind, piece))
            })
            .collect()
    }

    #[test]
    fn words_filters_and_pipes() {
        let texts: Vec<&str> = pieces("_time:5m -debug kube-system status:>=500 \"a b\"* | stats count() logs")
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(
            texts,
            [
                "_time",
                ":",
                "5m",
                "-",
                "debug",
                "kube-system",
                "status",
                ":",
                ">=",
                "500",
                "\"a b\"",
                "*",
                "|",
                "stats",
                "count",
                "(",
                ")",
                "logs"
            ]
        );
        assert_eq!(pieces("5m")[0].0, DURATION);
        assert_eq!(pieces("10KiB")[0].0, DURATION);
        assert_eq!(pieces("500")[0].0, SyntaxKind::NUMBER);
        assert_eq!(pieces("2024-01-01Z")[0].0, NAME);
        assert_eq!(pieces("-5")[0], (NAME, "-5"));
        // Arithmetic in `math`, where `/` stands alone.
        assert_eq!(pieces("a / 1000")[1], (OPERATOR, "/"));
        assert_eq!(pieces("a/b")[0], (NAME, "a/b"));
    }
}
