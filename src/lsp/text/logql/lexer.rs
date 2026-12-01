//! LogQL's lexemes: label names, numbers with their units (durations such
//! as `5m` and byte sizes such as `10KB`, one lexeme each), strings in
//! double quotes or backquotes, the line filter operators (`|=`, `|~`,
//! `|>`, `!=`, `!~`, `!>`), `logfmt`'s flags and `#` comments.

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Lexeme;
use crate::lsp::text::kinds::{
    COMMA, DURATION, L_BRACE, L_BRACKET, L_PAREN, NAME, OPERATOR, PIPE, R_BRACE, R_BRACKET, R_PAREN,
};
use crate::lsp::text::lex::{Escape, Scanner};

/// A `logfmt` flag: `--strict`, `--keep-empty`.
pub const FLAG: SyntaxKind = crate::lsp::text::kinds::language_node(60);

pub fn lex(text: &str) -> Vec<Lexeme> {
    let mut s = Scanner::new(text);
    while !s.at_end() {
        if s.whitespace() || s.line_comment("#") {
            continue;
        }
        let Some(c) = s.peek() else { break };
        let next = s.peek_nth(1);
        match c {
            '"' | '\'' => s.quoted(
                0,
                &c.to_string(),
                &c.to_string(),
                Escape::Backslash,
                false,
                SyntaxKind::STRING,
            ),
            '`' => s.quoted(0, "`", "`", Escape::None, true, SyntaxKind::STRING),
            c if c.is_ascii_digit() || (c == '.' && next.is_some_and(|d| d.is_ascii_digit())) => number(&mut s),
            c if c.is_ascii_alphabetic() || c == '_' => {
                let len = s.run(|c| c.is_ascii_alphanumeric() || c == '_');
                s.push(NAME, len);
            }
            // `--strict`, or a flag still being typed: `--` before a
            // letter, a space or the end.
            '-' if next == Some('-')
                && s.peek_nth(2)
                    .is_none_or(|c| c.is_ascii_alphabetic() || c.is_whitespace()) =>
            {
                let len = s.run_from(2, |c| c.is_ascii_alphabetic() || c == '-');
                s.push(FLAG, len);
            }
            '|' => {
                let two = ["|=", "|~", "|>"].iter().any(|op| s.starts_with(op));
                if two {
                    s.push(OPERATOR, 2);
                } else {
                    s.push(PIPE, 1);
                }
            }
            '!' | '=' | '<' | '>' => {
                let two = ["!=", "!~", "!>", "==", "=~", "<=", ">="]
                    .iter()
                    .any(|op| s.starts_with(op));
                s.push(OPERATOR, if two { 2 } else { 1 });
            }
            '(' => s.push(L_PAREN, 1),
            ')' => s.push(R_PAREN, 1),
            '[' => s.push(L_BRACKET, 1),
            ']' => s.push(R_BRACKET, 1),
            '{' => s.push(L_BRACE, 1),
            '}' => s.push(R_BRACE, 1),
            ',' => s.push(COMMA, 1),
            '+' | '-' | '*' | '/' | '%' | '^' => s.push(OPERATOR, 1),
            _ => s.unknown(),
        }
    }
    s.finish()
}

/// A number, or a duration or byte size when units follow it.
fn number(s: &mut Scanner<'_>) {
    let mut len = s.run(|c| c.is_ascii_alphanumeric() || c == '.');
    let rest = s.rest();
    // An exponent with a sign: `1e+3`.
    if matches!(rest.as_bytes().get(len), Some(b'+' | b'-'))
        && rest[..len].ends_with(['e', 'E'])
        && rest.as_bytes().get(len + 1).is_some_and(u8::is_ascii_digit)
    {
        len = s.run_from(len + 1, |c| c.is_ascii_digit());
    }
    let unit = rest[..len]
        .chars()
        .any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E');
    s.push(if unit { DURATION } else { SyntaxKind::NUMBER }, len);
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
    fn filters_flags_and_units() {
        let texts: Vec<&str> = pieces("{app=\"api\"} |= \"x\" != `y` | logfmt --strict | size > 10KB or d < 1.5s")
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(
            texts,
            [
                "{", "app", "=", "\"api\"", "}", "|=", "\"x\"", "!=", "`y`", "|", "logfmt", "--strict", "|", "size",
                ">", "10KB", "or", "d", "<", "1.5s"
            ]
        );
        assert_eq!(pieces("1e+3")[0], (SyntaxKind::NUMBER, "1e+3"));
        assert_eq!(pieces("5m")[0].0, DURATION);
    }
}
