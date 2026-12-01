//! The lexer for the JSON languages: every byte lands in a token, so the
//! tree prints back to the text it came from.
//!
//! It reads more than JSON on purpose. MongoDB's shell form adds bare keys,
//! single-quoted strings and regular expressions, and a half-typed query
//! has quotes that never close. Reading them all lets the parser explain
//! what is wrong instead of giving up. Only the guard decides what runs.

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Lexeme;

const fn kind(n: u16) -> SyntaxKind {
    SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND + n)
}

// Tokens the lexer makes.
pub const L_BRACE: SyntaxKind = kind(0);
pub const R_BRACE: SyntaxKind = kind(1);
pub const L_BRACKET: SyntaxKind = kind(2);
pub const R_BRACKET: SyntaxKind = kind(3);
pub const L_PAREN: SyntaxKind = kind(4);
pub const R_PAREN: SyntaxKind = kind(5);
pub const COLON: SyntaxKind = kind(6);
pub const COMMA: SyntaxKind = kind(7);
pub const DOT: SyntaxKind = kind(8);
/// `true`, `false` and `null`.
pub const LITERAL: SyntaxKind = kind(9);
/// A regular expression, `/a.c/i`, in MongoDB's shell form.
pub const REGEX: SyntaxKind = kind(10);

// Tokens the parser renames by where they stand.
/// A member's name, quoted or bare.
pub const KEY: SyntaxKind = kind(16);
/// A member's name that starts with `$`: an operator, a stage or an
/// Extended JSON wrapper.
pub const OPERATOR: SyntaxKind = kind(17);
/// `db`, which a shell command starts with.
pub const DB: SyntaxKind = kind(18);
/// One dotted part of a collection's name in a shell command.
pub const COLLECTION: SyntaxKind = kind(19);
/// A shell method: `find`, `aggregate`, `sort`, ...
pub const METHOD: SyntaxKind = kind(20);
/// A value written as a call: `ObjectId`, `ISODate`, `new`, `Date`, ...
pub const CONSTRUCTOR: SyntaxKind = kind(21);

// Nodes.
pub const OBJECT: SyntaxKind = kind(32);
/// One `key: value` pair of an object.
pub const MEMBER: SyntaxKind = kind(33);
pub const ARRAY: SyntaxKind = kind(34);
/// A whole shell command: `db.people.find({...}).limit(5)`.
pub const SHELL: SyntaxKind = kind(35);
/// One method of a shell command and its arguments.
pub const CALL: SyntaxKind = kind(36);
/// `( ... )`: a call's arguments.
pub const ARGUMENTS: SyntaxKind = kind(37);
/// A value written as a call, such as `ObjectId('...')`.
pub const CONSTRUCTION: SyntaxKind = kind(38);

/// Split `text` into lexemes. With `shell`, a `/` where a value may start
/// begins a regular expression, as in MongoDB's shell.
pub fn lex(text: &str, shell: bool) -> Vec<Lexeme> {
    let mut out = Vec::new();
    let mut at = 0;
    // Whether a value may start here: at the start, and after `:`, `,`,
    // `(` or `[`. Only there can a `/` start a regular expression.
    let mut value_may_start = true;
    while at < text.len() {
        let rest = &text[at..];
        let (kind, len) = next(rest, shell && value_may_start);
        if !kind.is_trivia() {
            value_may_start = matches!(kind, COLON | COMMA | L_PAREN | L_BRACKET);
        }
        out.push(Lexeme { kind, len });
        at += len;
    }
    out
}

fn next(rest: &str, regex_may_start: bool) -> (SyntaxKind, usize) {
    let bytes = rest.as_bytes();
    match bytes[0] {
        // JSON's whitespace: a lone `\r` counts, as both guards read it.
        b' ' | b'\t' | b'\n' | b'\r' => (
            SyntaxKind::WHITESPACE,
            bytes
                .iter()
                .take_while(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
                .count(),
        ),
        b'/' if rest.starts_with("//") => (SyntaxKind::LINE_COMMENT, rest.find('\n').unwrap_or(rest.len())),
        b'/' if rest.starts_with("/*") => match rest[2..].find("*/") {
            Some(end) => (SyntaxKind::BLOCK_COMMENT, end + 4),
            None => (SyntaxKind::UNTERMINATED, rest.len()),
        },
        b'/' if regex_may_start => regex(rest),
        quote @ (b'"' | b'\'') => string(rest, quote),
        b'{' => (L_BRACE, 1),
        b'}' => (R_BRACE, 1),
        b'[' => (L_BRACKET, 1),
        b']' => (R_BRACKET, 1),
        b'(' => (L_PAREN, 1),
        b')' => (R_PAREN, 1),
        b':' => (COLON, 1),
        b',' => (COMMA, 1),
        b'.' if !bytes.get(1).is_some_and(u8::is_ascii_digit) => (DOT, 1),
        b'-' | b'.' | b'+' if bytes.get(1).is_some_and(|b| b.is_ascii_digit() || *b == b'.') => {
            (SyntaxKind::NUMBER, number(rest))
        }
        b'0'..=b'9' => (SyntaxKind::NUMBER, number(rest)),
        b if b.is_ascii_alphabetic() || b == b'_' || b == b'$' => {
            let len = bytes
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
                .count();
            match &rest[..len] {
                "true" | "false" | "null" => (LITERAL, len),
                _ => (SyntaxKind::WORD, len),
            }
        }
        _ => (SyntaxKind::PUNCT, rest.chars().next().map_or(1, char::len_utf8)),
    }
}

/// A quoted string from its opening quote. One that is not closed on its
/// line ends there, so a missing quote spoils one line, not the query.
fn string(rest: &str, quote: u8) -> (SyntaxKind, usize) {
    let bytes = rest.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if bytes.get(i + 1) == Some(&b'\n') => return (SyntaxKind::UNTERMINATED, i + 1),
            b'\\' => i += 2,
            b'\n' => return (SyntaxKind::UNTERMINATED, i),
            b if b == quote => return (SyntaxKind::STRING, i + 1),
            _ => i += 1,
        }
    }
    // A backslash at the very end steps past it; stay on a whole character.
    (SyntaxKind::UNTERMINATED, rest.len())
}

/// A number, read generously: a sign, digits, a fraction, an exponent, and
/// any letters stuck to it, so `1L` or `0x1F` is one token the parser can
/// name as a bad number.
fn number(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    let mut i = usize::from(matches!(bytes[0], b'-' | b'+'));
    while let Some(&b) = bytes.get(i) {
        let exponent_sign = matches!(b, b'+' | b'-') && matches!(bytes[i - 1], b'e' | b'E');
        if b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || exponent_sign {
            i += 1;
        } else {
            break;
        }
    }
    i
}

/// A regular expression literal: up to the `/` that closes it (not one in
/// a `[...]` class or after a backslash), then its flags. One that does not
/// close on its line ends there.
fn regex(rest: &str) -> (SyntaxKind, usize) {
    let bytes = rest.as_bytes();
    let mut i = 1;
    let mut in_class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if bytes.get(i + 1) == Some(&b'\n') => return (SyntaxKind::UNTERMINATED, i + 1),
            b'\\' => i += 2,
            b'\n' => return (SyntaxKind::UNTERMINATED, i),
            b'[' => {
                in_class = true;
                i += 1;
            }
            b']' => {
                in_class = false;
                i += 1;
            }
            b'/' if !in_class => {
                i += 1;
                while bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
                    i += 1;
                }
                return (REGEX, i);
            }
            _ => i += 1,
        }
    }
    (SyntaxKind::UNTERMINATED, rest.len())
}

/// Whether `kind` is a token the parser renames from a word or a string.
pub fn is_name(kind: SyntaxKind) -> bool {
    matches!(kind, KEY | OPERATOR | DB | COLLECTION | METHOD | CONSTRUCTOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(text: &str, shell: bool) -> Vec<(SyntaxKind, &str)> {
        let mut at = 0;
        lex(text, shell)
            .into_iter()
            .map(|lexeme| {
                let piece = &text[at..at + lexeme.len];
                at += lexeme.len;
                (lexeme.kind, piece)
            })
            .filter(|(kind, _)| *kind != SyntaxKind::WHITESPACE)
            .collect()
    }

    #[test]
    fn json_and_the_shell_form_lex_into_tokens_that_cover_the_text() {
        let text = r#"db.a.find({x: /a[/]b/i, 'y': -1.5e+3, z: null}) // c"#;
        let found = tokens(text, true);
        assert_eq!(found[0], (SyntaxKind::WORD, "db"));
        assert!(found.contains(&(REGEX, "/a[/]b/i")));
        assert!(found.contains(&(SyntaxKind::STRING, "'y'")));
        assert!(found.contains(&(SyntaxKind::NUMBER, "-1.5e+3")));
        assert!(found.contains(&(LITERAL, "null")));
        assert_eq!(found.last(), Some(&(SyntaxKind::LINE_COMMENT, "// c")));
        let total: usize = lex(text, true).iter().map(|l| l.len).sum();
        assert_eq!(total, text.len());
    }

    #[test]
    fn a_slash_is_a_regex_only_where_a_value_may_start() {
        assert_eq!(tokens("{a: /x/}", true)[3], (REGEX, "/x/"));
        assert_eq!(tokens("{a: /x/}", false)[3], (SyntaxKind::PUNCT, "/"));
        assert_eq!(tokens("1 /x/", true)[1], (SyntaxKind::PUNCT, "/"));
    }

    #[test]
    fn unclosed_strings_end_at_their_line() {
        let found = tokens("{\"a\n: 1}", false);
        assert_eq!(found[1], (SyntaxKind::UNTERMINATED, "\"a"));
        assert_eq!(tokens("\"ends in \\", false)[0].0, SyntaxKind::UNTERMINATED);
        assert_eq!(tokens("\"é", false)[0], (SyntaxKind::UNTERMINATED, "\"é"));
    }
}
