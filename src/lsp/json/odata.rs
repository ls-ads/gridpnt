//! Azure Table's OData filter, inside the `filter` string: comparisons of
//! properties with values, joined by `and`, `or`, `not` and parentheses.
//! (EDIT-005)
//!
//! This reads the same grammar as the guard (`guard::azuretable`), but
//! keeps where each token is, so completion knows what may come next and a
//! problem is shown where it is. The guard still decides; its reason is
//! the one shown.

use std::ops::Range;

use crate::guard::azuretable;

/// One token of a filter, with where it is in the filter's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub range: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Open,
    Close,
    /// `and`, `or` or `not`.
    Joiner,
    /// `eq`, `ne`, `gt`, `ge`, `lt` or `le`.
    Operator,
    Property,
    /// A quoted, typed, numeric or boolean value.
    Literal,
    /// Text the filter cannot hold.
    Bad,
}

/// The filter's tokens. Text the guard would refuse is still a token, so
/// the rest can be read.
pub fn lex(filter: &str) -> Vec<Token> {
    let bytes = filter.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let start = i;
        let kind = if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
            continue;
        } else if b == b'(' {
            i += 1;
            TokenKind::Open
        } else if b == b')' {
            i += 1;
            TokenKind::Close
        } else if b == b'\'' {
            i = quoted_end(bytes, i);
            TokenKind::Literal
        } else if b.is_ascii_digit() || (b == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            i += 1;
            while bytes
                .get(i)
                .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
            {
                i += 1;
            }
            TokenKind::Literal
        } else if b.is_ascii_alphabetic() || b == b'_' {
            while bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
                i += 1;
            }
            let word = &filter[start..i];
            if bytes.get(i) == Some(&b'\'') {
                i = quoted_end(bytes, i);
                TokenKind::Literal
            } else if word == "true" || word == "false" {
                TokenKind::Literal
            } else if azuretable::OPERATORS.contains(&word) {
                TokenKind::Operator
            } else if matches!(word, "and" | "or" | "not") {
                TokenKind::Joiner
            } else {
                TokenKind::Property
            }
        } else {
            i += filter[i..].chars().next().map_or(1, char::len_utf8);
            TokenKind::Bad
        };
        out.push(Token { kind, range: start..i });
    }
    out
}

/// Past a quoted value from its opening quote; `''` is a quote inside it.
fn quoted_end(bytes: &[u8], open: usize) -> usize {
    let mut i = open + 1;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if bytes.get(i + 1) == Some(&b'\'') {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

/// What may come at `cursor`, by the token before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// A property, `not`, or `(`.
    Operand,
    /// A comparison operator.
    Operator,
    /// A value (or a property) to compare with.
    Value,
    /// `and`, `or` or `)`.
    Joiner,
}

/// What is expected at `cursor`, and the word being written there.
pub fn expect(filter: &str, cursor: usize) -> (Expect, Range<usize>) {
    let tokens = lex(filter);
    let word_start = filter[..cursor]
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map_or(0, |at| at + 1);
    let word = word_start..cursor;
    let before: Vec<&Token> = tokens.iter().filter(|t| t.range.end <= word.start).collect();
    // How many operands the comparison in progress has, counting back to
    // its start.
    let mut expect = Expect::Operand;
    for token in before {
        expect = match (token.kind, expect) {
            (TokenKind::Open | TokenKind::Joiner, _) => Expect::Operand,
            (TokenKind::Operator, _) => Expect::Value,
            (TokenKind::Property | TokenKind::Literal, Expect::Value) => Expect::Joiner,
            (TokenKind::Property | TokenKind::Literal, _) => Expect::Operator,
            (TokenKind::Close, _) => Expect::Joiner,
            (TokenKind::Bad, current) => current,
        };
    }
    (expect, word)
}

/// The first place the filter goes wrong, by the guard's grammar: where,
/// if anywhere. The message is the guard's own.
pub fn problem(filter: &str) -> Option<(Range<usize>, String)> {
    let reason = azuretable::check_filter(filter).err()?;
    Some((first_bad(filter).unwrap_or(0..filter.len()), reason))
}

/// The first token that does not fit where it stands.
fn first_bad(filter: &str) -> Option<Range<usize>> {
    let tokens = lex(filter);
    let mut expect = Expect::Operand;
    let mut depth = 0usize;
    for token in &tokens {
        let fits = match (token.kind, expect) {
            (TokenKind::Bad, _) => false,
            (TokenKind::Open, Expect::Operand) => {
                depth += 1;
                true
            }
            (TokenKind::Joiner, Expect::Operand) => filter[token.range.clone()] == *"not",
            (TokenKind::Property | TokenKind::Literal, Expect::Operand | Expect::Value) => true,
            (TokenKind::Operator, Expect::Operator) => true,
            (TokenKind::Joiner, Expect::Joiner) => filter[token.range.clone()] != *"not",
            (TokenKind::Close, Expect::Joiner) if depth > 0 => {
                depth -= 1;
                true
            }
            _ => false,
        };
        if !fits {
            return Some(token.range.clone());
        }
        expect = match (token.kind, expect) {
            (TokenKind::Open | TokenKind::Joiner, _) => Expect::Operand,
            (TokenKind::Operator, _) => Expect::Value,
            (TokenKind::Property | TokenKind::Literal, Expect::Value) => Expect::Joiner,
            (TokenKind::Property | TokenKind::Literal, _) => Expect::Operator,
            (_, current) => {
                if token.kind == TokenKind::Close {
                    Expect::Joiner
                } else {
                    current
                }
            }
        };
    }
    // Something is missing at the end.
    (expect != Expect::Joiner || depth > 0).then_some(filter.len()..filter.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_name_properties_operators_and_values() {
        let kinds: Vec<TokenKind> = lex("not (Age gt 30) and Name eq 'O''Brien' or T ge datetime'2024-01-01'")
            .into_iter()
            .map(|t| t.kind)
            .collect();
        use TokenKind::*;
        assert_eq!(
            kinds,
            [
                Joiner, Open, Property, Operator, Literal, Close, Joiner, Property, Operator, Literal, Joiner,
                Property, Operator, Literal
            ]
        );
    }

    #[test]
    fn what_comes_next_follows_the_comparison_in_progress() {
        for (text, expected) in [
            ("", Expect::Operand),
            ("Ag", Expect::Operand),
            ("Age ", Expect::Operator),
            ("Age g", Expect::Operator),
            ("Age gt ", Expect::Value),
            ("Age gt 30 ", Expect::Joiner),
            ("Age gt 30 and ", Expect::Operand),
            ("not (", Expect::Operand),
        ] {
            assert_eq!(expect(text, text.len()).0, expected, "{text:?}");
        }
        assert_eq!(expect("Age gt 30 an", 12).1, 10..12);
    }

    #[test]
    fn problems_carry_the_guards_reason_where_they_are() {
        let (range, reason) = problem("Age gt 30 and").unwrap();
        assert_eq!(range, 13..13);
        assert_eq!(reason, "the filter ends before its comparison does");
        let (range, _) = problem("Age eq 1 AND b eq 2").unwrap();
        assert_eq!(range, 9..12);
        assert!(problem("Age gt 30 and not (b eq 'x')").is_none());
    }
}
