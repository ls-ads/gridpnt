//! The guard for DynamoDB's PartiQL. (DB-022, D-035)
//!
//! DynamoDB runs one statement per request, and only `SELECT` reads. The rules,
//! all fail closed:
//!
//! - The statement starts with `SELECT`.
//! - Words that write or manage (INSERT, UPDATE, DELETE, REMOVE, SET, ...) are
//!   refused anywhere, unless they are double-quoted or follow `.` as part of
//!   an attribute path (`address.set`).
//! - Text DynamoDB could read differently is refused by the lexer: `;`,
//!   comments, Ion literals in backticks, control characters, Unicode line
//!   separators, and unquoted non-ASCII names.

use super::{Kind, Verdict};

/// Words that change data or manage the database.
const REFUSED: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "REMOVE", "SET", "REPLACE", "UPSERT", "MERGE", "CREATE", "DROP", "ALTER", "BEGIN",
    "COMMIT", "ROLLBACK", "EXEC", "EXECUTE", "VALUE",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    /// An unquoted word, such as a keyword or a plain attribute name.
    Word(&'a str),
    /// A double-quoted name: always a name, never a keyword.
    Name,
    /// A string or number.
    Literal,
    Symbol(&'a str),
}

pub(super) fn classify(text: &str) -> Verdict {
    let tokens = match lex(text) {
        Ok(tokens) => tokens,
        Err(reason) => return Verdict::new(Kind::Unknown, reason),
    };
    let Some(first) = tokens.first() else {
        return Verdict::new(Kind::Empty, "nothing to run");
    };
    if !matches!(first, Token::Word(w) if w.eq_ignore_ascii_case("SELECT")) {
        return Verdict::new(Kind::Unknown, "a PartiQL read starts with SELECT");
    }
    for (i, token) in tokens.iter().enumerate() {
        let Token::Word(word) = token else { continue };
        let after_dot = i > 0 && tokens[i - 1] == Token::Symbol(".");
        let upper = word.to_ascii_uppercase();
        if !after_dot && REFUSED.contains(&upper.as_str()) {
            return Verdict::new(Kind::Write, format!("{upper} is not a read"));
        }
    }
    Verdict::new(Kind::Read, "read")
}

fn lex(text: &str) -> Result<Vec<Token<'_>>, &'static str> {
    if text
        .chars()
        .any(|c| (c.is_control() && !matches!(c, '\t' | '\n' | '\r')) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("unsupported control character or line separator");
    }
    let b = text.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let c = b[i];
        i += 1;
        let token = match c {
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'\'' => {
                i = quoted(b, i, b'\'').ok_or("unterminated PartiQL string")?;
                Token::Literal
            }
            b'"' => {
                i = quoted(b, i, b'"').ok_or("unterminated PartiQL quoted name")?;
                Token::Name
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
                    i += 1;
                }
                Token::Word(&text[start..i])
            }
            b'0'..=b'9' => {
                while b.get(i).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                    i += 1;
                }
                if matches!(b.get(i), Some(b'e' | b'E')) {
                    i += 1;
                    if matches!(b.get(i), Some(b'+' | b'-')) {
                        i += 1;
                    }
                    while b.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                }
                Token::Literal
            }
            b'-' if b.get(i) == Some(&b'-') => return Err("comments are not accepted in PartiQL"),
            b'/' if b.get(i) == Some(&b'*') => return Err("comments are not accepted in PartiQL"),
            b';' => return Err("only one PartiQL statement may be run at a time"),
            b'<' | b'>' | b'!' => {
                if matches!(b.get(i), Some(b'=' | b'<' | b'>')) {
                    i += 1;
                }
                Token::Symbol(&text[start..i])
            }
            b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b'.' | b'*' | b'=' | b'+' | b'-' | b'/' | b'%' | b'?'
            | b':' | b'|' => Token::Symbol(&text[start..i]),
            _ => return Err("unsupported PartiQL character; double-quote names that are not plain ASCII"),
        };
        tokens.push(token);
    }
    Ok(tokens)
}

/// The index just past a string or name that started before `i`. A doubled
/// quote inside is an escaped quote. `None` if it never ends.
fn quoted(b: &[u8], mut i: usize, quote: u8) -> Option<usize> {
    while let Some(&c) = b.get(i) {
        i += 1;
        if c == quote {
            if b.get(i) == Some(&quote) {
                i += 1;
            } else {
                return Some(i);
            }
        }
    }
    None
}
