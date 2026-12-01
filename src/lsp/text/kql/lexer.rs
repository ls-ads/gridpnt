//! KQL's lexemes, where strings, comments and names end as Kusto ends
//! them (the guard's lexer follows the same rules).
//!
//! - Strings: `'...'` and `"..."` with escapes, `@'...'` verbatim, and
//!   ```` ```...``` ```` over lines; an `h` or `H` before any of them
//!   hides the text from logs and is part of the string.
//! - Numbers take a timespan unit when one touches them: `1d`, `100ms`.
//! - A hyphenated operator name (`project-away`, `mv-expand`) is one word,
//!   as is `in~`; `!has`, `!contains` and the other negated operators are
//!   one operator each.
//! - A typed literal keeps its text raw up to `)`: in
//!   `datetime(2024-01-31 10:00)` the date is one lexeme.

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Lexeme;
use crate::lsp::text::kinds::{
    COLON, COMMA, DOT, DURATION, L_BRACE, L_BRACKET, L_PAREN, NAME, OPERATOR, PIPE, R_BRACE, R_BRACKET, R_PAREN,
};
use crate::lsp::text::lex::{Escape, Scanner, number_len};

/// Names written with hyphens, which lex as one word.
pub const HYPHENATED: &[&str] = &[
    "assert-schema",
    "graph-mark-components",
    "graph-match",
    "graph-shortest-paths",
    "graph-to-table",
    "graph-where-edges",
    "graph-where-nodes",
    "macro-expand",
    "make-graph",
    "make-series",
    "mv-apply",
    "mv-expand",
    "parse-kv",
    "parse-where",
    "project-away",
    "project-by-names",
    "project-keep",
    "project-rename",
    "project-reorder",
    "sample-distinct",
    "top-hitters",
    "top-nested",
    "materialized-views",
    "partitioned-by",
    "granny-asc",
    "granny-desc",
];

/// Words that a `!` touching them negates, as one operator.
const NEGATABLE: &[&str] = &[
    "between",
    "contains",
    "contains_cs",
    "endswith",
    "endswith_cs",
    "has",
    "has_all",
    "has_any",
    "has_cs",
    "hasprefix",
    "hasprefix_cs",
    "hassuffix",
    "hassuffix_cs",
    "in",
    "startswith",
    "startswith_cs",
];

/// Keywords whose `(...)` Kusto reads raw up to the first `)`.
pub const TYPED_LITERALS: &[&str] = &[
    "bool", "date", "datetime", "decimal", "double", "guid", "int", "int32", "int64", "long", "real", "time",
    "timespan",
];

pub fn lex(text: &str) -> Vec<Lexeme> {
    let mut s = Scanner::new(text);
    while !s.at_end() {
        if s.whitespace() || s.line_comment("//") {
            continue;
        }
        let Some(c) = s.peek() else { break };
        let next = s.peek_nth(1);
        match c {
            '\'' | '"' => s.quoted(
                0,
                &c.to_string(),
                &c.to_string(),
                Escape::Backslash,
                false,
                SyntaxKind::STRING,
            ),
            '@' if matches!(next, Some('\'' | '"')) => {
                let quote = next.unwrap_or('"').to_string();
                s.quoted(1, &quote, &quote, Escape::Doubled, false, SyntaxKind::STRING);
            }
            '`' if s.starts_with("```") => s.quoted(0, "```", "```", Escape::None, true, SyntaxKind::STRING),
            '~' if s.starts_with("~~~") => s.quoted(0, "~~~", "~~~", Escape::None, true, SyntaxKind::STRING),
            'h' | 'H' if matches!(next, Some('\'' | '"' | '@' | '`')) && string_follows(&s.rest()[1..]) => {
                hidden_string(&mut s)
            }
            c if c.is_ascii_digit() || (c == '.' && next.is_some_and(|d| d.is_ascii_digit())) => {
                let len = number_len(s.rest()).max(1);
                let with_unit = s.run_from(len, |c| c.is_ascii_alphanumeric() || c == '_');
                let kind = if with_unit > len && !s.rest()[..with_unit].starts_with("0x") {
                    DURATION
                } else {
                    SyntaxKind::NUMBER
                };
                s.push(kind, with_unit);
            }
            c if c.is_ascii_alphabetic() || c == '_' || c == '$' => word(&mut s),
            '!' if next.is_some_and(|n| n.is_ascii_alphabetic()) && negated_operator(&s.rest()[1..]).is_some() => {
                let len = 1 + negated_operator(&s.rest()[1..]).unwrap_or(0);
                s.push(OPERATOR, len);
            }
            '(' => s.push(L_PAREN, 1),
            ')' => s.push(R_PAREN, 1),
            '[' => s.push(L_BRACKET, 1),
            ']' => s.push(R_BRACKET, 1),
            '{' => s.push(L_BRACE, 1),
            '}' => s.push(R_BRACE, 1),
            ',' => s.push(COMMA, 1),
            ';' => s.push(SyntaxKind::SEPARATOR, 1),
            ':' => s.push(COLON, 1),
            '|' => s.push(PIPE, 1),
            '.' if s.starts_with("..") => s.push(OPERATOR, 2),
            '.' => s.push(DOT, 1),
            '=' | '!' | '<' | '>' => {
                let two = ["==", "=~", "=>", "!=", "!~", "<=", "<>", "<|", ">="]
                    .iter()
                    .any(|op| s.starts_with(op));
                s.push(OPERATOR, if two { 2 } else { 1 });
            }
            '+' | '-' | '*' | '/' | '%' => s.push(OPERATOR, 1),
            _ => s.unknown(),
        }
    }
    s.finish()
}

/// Whether a string starts `text` (after an `h` or `H`).
fn string_follows(text: &str) -> bool {
    text.starts_with('\'')
        || text.starts_with('"')
        || text.starts_with("@'")
        || text.starts_with("@\"")
        || text.starts_with("```")
}

/// `h'...'`, `H@"..."`, ```` h```...``` ````: a string Kusto keeps out of its
/// logs.
fn hidden_string(s: &mut Scanner<'_>) {
    let rest = &s.rest()[1..];
    if rest.starts_with("```") {
        s.quoted(1, "```", "```", Escape::None, true, SyntaxKind::STRING);
    } else if let Some(after) = rest.strip_prefix('@') {
        let quote = after.chars().next().unwrap_or('"').to_string();
        s.quoted(2, &quote, &quote, Escape::Doubled, false, SyntaxKind::STRING);
    } else {
        let quote = rest.chars().next().unwrap_or('"').to_string();
        s.quoted(1, &quote, &quote, Escape::Backslash, false, SyntaxKind::STRING);
    }
}

/// A name, a hyphenated name, `in~`, or a typed literal with its raw text.
fn word(s: &mut Scanner<'_>) {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut len = s.run_from(1, is_part);
    // `project-away`: words joined by touching hyphens, when the whole is
    // a name KQL has.
    loop {
        let rest = &s.rest()[len..];
        if !rest.starts_with('-') || !rest[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            break;
        }
        let more = 1 + rest[1..]
            .char_indices()
            .find(|&(_, c)| !is_part(c))
            .map_or(rest.len() - 1, |(at, _)| at);
        let joined = &s.rest()[..len + more];
        if HYPHENATED
            .iter()
            .any(|h| h.eq_ignore_ascii_case(joined) || h.starts_with(&joined.to_ascii_lowercase()))
        {
            len += more;
        } else {
            break;
        }
    }
    let word = &s.rest()[..len];
    if !HYPHENATED.iter().any(|h| h.eq_ignore_ascii_case(word)) && word.contains('-') {
        // A prefix of a hyphenated name that never finished: take the
        // first word only.
        len = s.run_from(1, is_part);
    }
    let word = &s.rest()[..len];
    if word.eq_ignore_ascii_case("in") && s.rest()[len..].starts_with('~') {
        len += 1;
    }
    let typed = TYPED_LITERALS.iter().any(|t| t.eq_ignore_ascii_case(word)) && s.rest()[len..].starts_with('(');
    s.push(NAME, len);
    if typed {
        s.push(L_PAREN, 1);
        let raw = s.run(|c| c != ')' && c != '\n' && c != '\r');
        if raw > 0 && !s.rest()[..raw].trim().is_empty() {
            s.push(SyntaxKind::STRING, raw);
        }
    }
}

/// The length of the negatable operator word at the front of `text`, if
/// one is there and ends there (`!has` but not `!hasx`).
fn negated_operator(text: &str) -> Option<usize> {
    let len = text
        .char_indices()
        .find(|&(_, c)| !(c.is_ascii_alphanumeric() || c == '_'))
        .map_or(text.len(), |(at, _)| at);
    let word = &text[..len];
    if !NEGATABLE.iter().any(|w| w.eq_ignore_ascii_case(word)) {
        return None;
    }
    // `!in~`
    if word.eq_ignore_ascii_case("in") && text[len..].starts_with('~') {
        return Some(len + 1);
    }
    Some(len)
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

    fn texts(text: &str) -> Vec<&str> {
        pieces(text).into_iter().map(|(_, t)| t).collect()
    }

    #[test]
    fn strings_end_where_kusto_ends_them() {
        assert_eq!(
            texts(r"print 'a\'b', @'c\', @'d''e', ```f`g```, h'x', H@'y', T"),
            [
                "print",
                r"'a\'b'",
                ",",
                r"@'c\'",
                ",",
                "@'d''e'",
                ",",
                "```f`g```",
                ",",
                "h'x'",
                ",",
                "H@'y'",
                ",",
                "T"
            ]
        );
    }

    #[test]
    fn names_operators_numbers_and_typed_literals() {
        assert_eq!(
            texts("T | project-away a !in~ (1.5e3, 1d) | where b !has 'x' and c-d > 1"),
            [
                "T",
                "|",
                "project-away",
                "a",
                "!in~",
                "(",
                "1.5e3",
                ",",
                "1d",
                ")",
                "|",
                "where",
                "b",
                "!has",
                "'x'",
                "and",
                "c",
                "-",
                "d",
                ">",
                "1"
            ]
        );
        assert_eq!(
            texts("datetime(2024-01-31 10:00), timespan(1.02:03:04), guid(null)"),
            [
                "datetime",
                "(",
                "2024-01-31 10:00",
                ")",
                ",",
                "timespan",
                "(",
                "1.02:03:04",
                ")",
                ",",
                "guid",
                "(",
                "null",
                ")"
            ]
        );
        assert_eq!(pieces("1d")[0].0, DURATION);
        assert_eq!(pieces("0x1F")[0].0, SyntaxKind::NUMBER);
        // A hyphenated name only when the whole is one.
        assert_eq!(texts("project-whatever"), ["project", "-", "whatever"]);
    }
}
