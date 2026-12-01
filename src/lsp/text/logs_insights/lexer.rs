//! The Logs Insights query language's lexemes, cut where the guard cuts
//! them: names (`@timestamp`, `a.b`), numbers (`5m` in `bin(5m)` is a
//! duration), strings in single or double quotes, backquoted names, a
//! `/regex/` where a value may stand, operators, brackets and pipes. `#`
//! and `--` start a comment, as they do for gridpnt's header lines.
//!
//! A `/` opens a regex where a value may stand: at the start, after an
//! operator, `(`, `,`, `|` or a word such as `like`, and right after
//! `parse <field>`; after a value it divides. This is the guard's rule.

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Lexeme;
use crate::lsp::text::kinds::{COMMA, DURATION, L_BRACKET, L_PAREN, NAME, OPERATOR, PIPE, R_BRACKET, R_PAREN, REGEX};
use crate::lsp::text::lex::{Escape, Scanner};

use super::docs::COMMANDS;

/// Words after which a value (so a regex) may stand, besides commands.
const VALUE_WORDS: &[&str] = &["like", "and", "or", "not", "in", "by", "as"];

/// What the regex rule needs to know of a lexeme already read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    Name(String),
    Value,
    Symbol(char),
    Pipe,
}

pub fn lex(text: &str) -> Vec<Lexeme> {
    let mut s = Scanner::new(text);
    let mut seen: Vec<Seen> = Vec::new();
    while !s.at_end() {
        if s.whitespace() || s.line_comment("#") || s.line_comment("--") {
            continue;
        }
        let Some(c) = s.peek() else { break };
        match c {
            '"' | '\'' => {
                let quote = c.to_string();
                s.quoted(0, &quote, &quote, Escape::Backslash, false, SyntaxKind::STRING);
                seen.push(Seen::Value);
            }
            '`' => {
                s.quoted(0, "`", "`", Escape::Backslash, false, SyntaxKind::QUOTED_NAME);
                seen.push(Seen::Value);
            }
            '/' if regex_may_start(&seen) => {
                regex(&mut s);
                seen.push(Seen::Value);
            }
            c if c.is_ascii_alphabetic() || c == '_' || c == '@' => {
                let len = s.run(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@'));
                seen.push(Seen::Name(s.rest()[..len].to_ascii_lowercase()));
                s.push(NAME, len);
            }
            c if c.is_ascii_digit() => {
                let len = s.run(|c| c.is_ascii_alphanumeric() || c == '.');
                let kind = if s.rest()[..len].chars().all(|c| c.is_ascii_digit() || c == '.') {
                    SyntaxKind::NUMBER
                } else if is_duration(&s.rest()[..len]) {
                    DURATION
                } else {
                    SyntaxKind::NUMBER
                };
                s.push(kind, len);
                seen.push(Seen::Value);
            }
            '=' | '!' | '<' | '>' => {
                let two = ["!=", "<=", ">=", "=~", "!~", "=="].iter().any(|op| s.starts_with(op));
                s.push(OPERATOR, if two { 2 } else { 1 });
                seen.push(Seen::Symbol(c));
            }
            '|' => {
                s.push(PIPE, 1);
                seen.push(Seen::Pipe);
            }
            '(' | ')' | '[' | ']' | ',' => {
                let kind = match c {
                    '(' => L_PAREN,
                    ')' => R_PAREN,
                    '[' => L_BRACKET,
                    ']' => R_BRACKET,
                    _ => COMMA,
                };
                s.push(kind, 1);
                seen.push(Seen::Symbol(c));
            }
            '+' | '-' | '*' | '/' | '%' | '^' => {
                s.push(OPERATOR, 1);
                seen.push(Seen::Symbol(c));
            }
            _ => {
                s.unknown();
                seen.push(Seen::Symbol(c));
            }
        }
    }
    s.finish()
}

/// Digits and units, any number of times: `5m`, `1h30m`, `250ms`.
fn is_duration(word: &str) -> bool {
    let mut rest = word;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let units = rest[digits..]
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len() - digits);
        if digits == 0 || units == 0 {
            return false;
        }
        rest = &rest[digits + units..];
    }
    true
}

/// Whether a `/` after what was `seen` opens a regex rather than divides.
fn regex_may_start(seen: &[Seen]) -> bool {
    let command = seen
        .iter()
        .rposition(|t| *t == Seen::Pipe)
        .map_or(seen, |p| &seen[p + 1..]);
    if let [Seen::Name(word), _field] = command
        && word == "parse"
    {
        return true;
    }
    match seen.last() {
        None | Some(Seen::Pipe) => true,
        Some(Seen::Name(word)) => VALUE_WORDS
            .iter()
            .chain(COMMANDS.iter().map(|c| &c.name))
            .any(|w| w.eq_ignore_ascii_case(word)),
        Some(Seen::Value) => false,
        Some(Seen::Symbol(symbol)) => !matches!(symbol, ')' | ']'),
    }
}

/// `/regex/`: a backslash escapes the next character, `\/` included; the
/// regex ends at the line's end if it is never closed.
fn regex(s: &mut Scanner<'_>) {
    let rest = s.rest();
    let bytes = rest.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if bytes.get(i + 1).is_some_and(|b| !matches!(b, b'\n' | b'\r')) => i += 2,
            b'/' => {
                s.push(REGEX, i + 1);
                return;
            }
            b'\n' | b'\r' => break,
            _ => i += 1,
        }
    }
    // Never closed: up to the line's end, on a character boundary.
    let mut end = i.min(rest.len());
    while !rest.is_char_boundary(end) {
        end -= 1;
    }
    s.push(SyntaxKind::UNTERMINATED, end.max(1));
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
    fn a_slash_divides_after_a_value_and_opens_a_regex_elsewhere() {
        assert_eq!(pieces("fields a / b")[2], (OPERATOR, "/"));
        assert_eq!(pieces("stats sum(x) / 2")[5], (OPERATOR, "/"));
        assert_eq!(pieces("filter m like /a|b/")[3], (REGEX, "/a|b/"));
        assert_eq!(pieces("parse @message /(?<x>\\d+)/")[2], (REGEX, "/(?<x>\\d+)/"));
        assert_eq!(pieces("filter m =~ /a\\/b/ and n")[3], (REGEX, "/a\\/b/"));
        assert_eq!(pieces("filter m like /open")[3].0, SyntaxKind::UNTERMINATED);
    }

    #[test]
    fn names_numbers_comments_and_quotes() {
        let found = pieces("-- log groups: a\nstats count(*) by bin(5m) # note\n| fields `my-field`, @x.y");
        let kinds: Vec<SyntaxKind> = found.iter().map(|(k, _)| *k).collect();
        assert_eq!(kinds[0], SyntaxKind::LINE_COMMENT);
        assert!(found.contains(&(DURATION, "5m")));
        assert!(found.contains(&(SyntaxKind::QUOTED_NAME, "`my-field`")));
        assert!(found.contains(&(NAME, "@x.y")));
        assert!(found.contains(&(SyntaxKind::LINE_COMMENT, "# note")));
    }
}
