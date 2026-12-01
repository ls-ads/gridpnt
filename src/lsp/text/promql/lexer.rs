//! PromQL's lexemes (MetricsQL's too): names with `:` (`job:rate5m`),
//! numbers, durations (`5m`, `1h30m`; MetricsQL also `1.5h` and `5i`),
//! three kinds of strings, operators and `#` comments.

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Lexeme;
use crate::lsp::text::kinds::{
    COLON, COMMA, DURATION, L_BRACE, L_BRACKET, L_PAREN, NAME, OPERATOR, R_BRACE, R_BRACKET, R_PAREN,
};
use crate::lsp::text::lex::{Escape, Scanner, number_len};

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
            c if c.is_ascii_alphabetic()
                || c == '_'
                || (c == ':' && next.is_some_and(|n| n.is_ascii_alphabetic() || n == '_' || n == ':')) =>
            {
                let len = s.run(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':');
                s.push(NAME, len);
            }
            '(' => s.push(L_PAREN, 1),
            ')' => s.push(R_PAREN, 1),
            '[' => s.push(L_BRACKET, 1),
            ']' => s.push(R_BRACKET, 1),
            '{' => s.push(L_BRACE, 1),
            '}' => s.push(R_BRACE, 1),
            ',' => s.push(COMMA, 1),
            ':' => s.push(COLON, 1),
            '=' | '!' | '<' | '>' => {
                let two = ["==", "!=", "<=", ">=", "=~", "!~"].iter().any(|op| s.starts_with(op));
                s.push(OPERATOR, if two { 2 } else { 1 });
            }
            '+' | '-' | '*' | '/' | '%' | '^' | '@' => s.push(OPERATOR, 1),
            _ => s.unknown(),
        }
    }
    s.finish()
}

/// A number, or a duration when units follow (`5m`, `1h30m`, `250ms`).
fn number(s: &mut Scanner<'_>) {
    let rest = s.rest();
    let len = number_len(rest).max(1);
    let hex = rest.starts_with("0x") || rest.starts_with("0X");
    let after = &rest[len..];
    if !hex && after.starts_with(|c: char| c.is_ascii_alphabetic()) {
        // A duration: digits and units, any number of times.
        let with_units = s.run(|c| c.is_ascii_alphanumeric() || c == '.');
        s.push(DURATION, with_units);
    } else {
        s.push(SyntaxKind::NUMBER, len);
    }
}

/// A duration in milliseconds, when `text` is one (`1h30m`, `250ms`;
/// fractions such as `1.5h` and steps such as `5i` are MetricsQL's).
pub fn duration_millis(text: &str) -> Option<f64> {
    let mut rest = text;
    let mut total = 0.0;
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let number: f64 = rest[..digits].parse().ok()?;
        let after = &rest[digits..];
        let (unit, millis) = [
            ("ms", 1.0),
            ("s", 1_000.0),
            ("m", 60_000.0),
            ("h", 3_600_000.0),
            ("d", 86_400_000.0),
            ("w", 604_800_000.0),
            ("y", 31_536_000_000.0),
            ("i", 0.0),
        ]
        .into_iter()
        .find(|(u, _)| after.starts_with(u) && !(*u == "m" && after.starts_with("ms")))?;
        total += number * millis;
        rest = &after[unit.len()..];
    }
    Some(total)
}

/// A duration as people say it: `1h30m` is "1 hour 30 minutes".
pub fn describe_duration(text: &str) -> Option<String> {
    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let number = &rest[..digits];
        let after = &rest[digits..];
        let (unit, name) = [
            ("ms", "millisecond"),
            ("s", "second"),
            ("m", "minute"),
            ("h", "hour"),
            ("d", "day"),
            ("w", "week"),
            ("y", "year"),
            ("i", "step"),
        ]
        .into_iter()
        .find(|(u, _)| after.starts_with(u) && !(*u == "m" && after.starts_with("ms")))?;
        let plural = if number == "1" { "" } else { "s" };
        parts.push(format!("{number} {name}{plural}"));
        rest = &after[unit.len()..];
    }
    (!parts.is_empty()).then(|| parts.join(" "))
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
    fn selectors_ranges_and_durations() {
        let found = pieces("rate(job:http_total{a=~\"5..\"}[1h30m]) offset -5m # x");
        let texts: Vec<&str> = found.iter().map(|(_, t)| *t).collect();
        assert_eq!(
            texts,
            [
                "rate",
                "(",
                "job:http_total",
                "{",
                "a",
                "=~",
                "\"5..\"",
                "}",
                "[",
                "1h30m",
                "]",
                ")",
                "offset",
                "-",
                "5m",
                "# x"
            ]
        );
        assert_eq!(found[9].0, DURATION);
        assert_eq!(pieces("1e3 0x1f .5")[0].0, SyntaxKind::NUMBER);
        assert_eq!(pieces("0x1f")[0].0, SyntaxKind::NUMBER);
    }

    #[test]
    fn durations_read_and_describe() {
        assert_eq!(duration_millis("1h30m"), Some(5_400_000.0));
        assert_eq!(duration_millis("250ms"), Some(250.0));
        assert_eq!(duration_millis("5x"), None);
        assert_eq!(describe_duration("1h30m").unwrap(), "1 hour 30 minutes");
        assert_eq!(describe_duration("5i").unwrap(), "5 steps");
    }
}
