//! The guard for InfluxDB's InfluxQL. (DB-031, D-035)
//!
//! One statement, and only a read:
//!
//! - `SELECT` without `INTO` (which writes its result into a measurement);
//! - `SHOW` followed by one of InfluxQL's read forms;
//! - `EXPLAIN [ANALYZE]` of such a `SELECT`.
//!
//! A `/` starts a regex where InfluxDB's parser expects a value (after
//! SELECT, FROM, WHERE, AND, OR, BY, DISTINCT, an operator, `(` or `,`) and
//! divides after a value, a field name or a `*` wildcard. InfluxQL has no NOT
//! keyword, so `not` is a field name. Should the guard and the server still
//! read a `/` differently, a regex may not hold quotes, `;`, `--` or line
//! breaks, so neither reading can hide a quote, a comment or a second
//! statement from the other. `INTO` is refused anywhere outside strings and
//! quoted names, even inside a regex. The lexer refuses `;`, comments,
//! backticks, control characters, Unicode line separators, stray backslashes
//! and unquoted non-ASCII text.

use super::{Kind, Verdict};

/// The word after `SHOW` in InfluxQL's read forms.
const SHOW_FORMS: &[&str] = &[
    "DATABASES",
    "MEASUREMENTS",
    "MEASUREMENT",
    "SERIES",
    "TAG",
    "FIELD",
    "RETENTION",
    "SHARDS",
    "SHARD",
    "STATS",
    "DIAGNOSTICS",
    "QUERIES",
    "USERS",
    "GRANTS",
    "CONTINUOUS",
    "SUBSCRIPTIONS",
];

/// Statements that change data, structure or the server.
const CHANGES: &[(&str, Kind)] = &[
    ("DELETE", Kind::Write),
    ("CREATE", Kind::Ddl),
    ("DROP", Kind::Ddl),
    ("ALTER", Kind::Ddl),
    ("GRANT", Kind::Ddl),
    ("REVOKE", Kind::Ddl),
    ("SET", Kind::Session),
    ("KILL", Kind::Session),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    /// An unquoted word: a keyword or a plain name.
    Word(&'a str),
    /// A double-quoted name.
    Name,
    /// A string, number, duration or bound parameter.
    Literal,
    /// A `/regex/`; `true` when its text holds the word INTO.
    Regex(bool),
    /// A `*` where a value is expected: every field, not multiplication.
    Wildcard,
    Symbol(&'a str),
}

pub(super) fn classify(text: &str) -> Verdict {
    let tokens = match lex(text) {
        Ok(tokens) => tokens,
        Err(reason) => return Verdict::new(Kind::Unknown, reason),
    };
    if tokens.is_empty() {
        return Verdict::new(Kind::Empty, "nothing to run");
    }
    let into = tokens.iter().any(|t| match t {
        Token::Word(w) => w.eq_ignore_ascii_case("INTO"),
        Token::Regex(into) => *into,
        _ => false,
    });
    if into {
        return Verdict::new(Kind::Write, "INTO writes the result into a measurement");
    }
    let word = |i: usize| match tokens.get(i) {
        Some(Token::Word(w)) => Some(w.to_ascii_uppercase()),
        _ => None,
    };
    match word(0).as_deref() {
        Some("SELECT") => Verdict::new(Kind::Read, "read"),
        Some("SHOW") => match word(1) {
            Some(form) if SHOW_FORMS.contains(&form.as_str()) => Verdict::new(Kind::Read, "read"),
            _ => Verdict::new(Kind::Unknown, "not one of InfluxQL's SHOW reads"),
        },
        Some("EXPLAIN") => {
            let next = if word(1).as_deref() == Some("ANALYZE") { 2 } else { 1 };
            if word(next).as_deref() == Some("SELECT") {
                Verdict::new(Kind::Read, "read")
            } else {
                Verdict::new(Kind::Unknown, "EXPLAIN works only on a SELECT")
            }
        }
        Some(first) => match CHANGES.iter().find(|(w, _)| *w == first) {
            Some((w, kind)) => Verdict::new(*kind, format!("{w} changes the database")),
            None => Verdict::new(Kind::Unknown, "an InfluxQL read starts with SELECT, SHOW or EXPLAIN"),
        },
        None => Verdict::new(Kind::Unknown, "an InfluxQL read starts with SELECT, SHOW or EXPLAIN"),
    }
}

/// Whether a token ends an operand, after which `/` divides.
fn operand_end(token: Option<&Token>) -> bool {
    match token {
        Some(Token::Name | Token::Literal | Token::Regex(_) | Token::Wildcard) => true,
        Some(Token::Symbol(s)) => *s == ")",
        Some(Token::Word(w)) => !KEYWORDS_BEFORE_REGEX.iter().any(|k| k.eq_ignore_ascii_case(w)),
        None => false,
    }
}

/// Keywords after which a `/` starts a regex rather than dividing.
const KEYWORDS_BEFORE_REGEX: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "AND",
    "OR",
    "BY",
    "DISTINCT",
    "ON",
    "WITH",
    "KEY",
    "MEASUREMENT",
    "IN",
];

fn lex(text: &str) -> Result<Vec<Token<'_>>, &'static str> {
    if text
        .chars()
        .any(|c| (c.is_control() && !matches!(c, '\t' | '\n' | '\r')) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("unsupported control character or line separator");
    }
    let b = text.as_bytes();
    let mut tokens: Vec<Token> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let c = b[i];
        i += 1;
        let token = match c {
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'\'' => {
                i = escaped(b, i, b'\'').ok_or("unterminated InfluxQL string")?;
                Token::Literal
            }
            b'"' => {
                i = escaped(b, i, b'"').ok_or("unterminated InfluxQL quoted name")?;
                Token::Name
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
                    i += 1;
                }
                Token::Word(&text[start..i])
            }
            // Numbers and durations such as 1.5e3, 10m or 1h30m.
            b'0'..=b'9' | b'.' if c != b'.' || b.get(i).is_some_and(u8::is_ascii_digit) => {
                while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'.') {
                    i += 1;
                }
                if matches!(b.get(i - 1), Some(b'e' | b'E')) && matches!(b.get(i), Some(b'+' | b'-')) {
                    i += 1;
                    while b.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                }
                Token::Literal
            }
            b'$' => {
                while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
                    i += 1;
                }
                if i == start + 1 {
                    return Err("a bound parameter needs a name after `$`");
                }
                Token::Literal
            }
            b'/' if b.get(i) == Some(&b'*') => return Err("comments are not accepted in InfluxQL"),
            b'/' if !operand_end(tokens.last()) => {
                let end = escaped(b, i, b'/').ok_or("unterminated InfluxQL regex")?;
                let body = &text[i..end - 1];
                if body.contains(['\'', '"', ';', '\n', '\r']) || body.contains("--") {
                    return Err(
                        "an InfluxQL regex may not hold quotes, `;`, `--` or line breaks (write \\x27 or \\x22 for a quote)",
                    );
                }
                i = end;
                Token::Regex(has_word(body, "INTO"))
            }
            b'*' if !operand_end(tokens.last()) => Token::Wildcard,
            b'-' if b.get(i) == Some(&b'-') => return Err("comments are not accepted in InfluxQL"),
            b';' => return Err("only one InfluxQL statement may be run at a time"),
            b'=' | b'!' | b'<' | b'>' => {
                if matches!(b.get(i), Some(b'=' | b'~' | b'>')) {
                    i += 1;
                }
                Token::Symbol(&text[start..i])
            }
            b'(' | b')' | b',' | b'.' | b'*' | b'+' | b'-' | b'/' | b'%' | b':' | b'&' | b'|' | b'^' => {
                Token::Symbol(&text[start..i])
            }
            _ => return Err("unsupported InfluxQL character; double-quote names that are not plain ASCII"),
        };
        tokens.push(token);
    }
    Ok(tokens)
}

/// The index just past a quoted string, name or regex that started before
/// `i`; a backslash escapes the next character. `None` if it never ends.
fn escaped(b: &[u8], mut i: usize, quote: u8) -> Option<usize> {
    while let Some(&c) = b.get(i) {
        i += 1;
        if c == b'\\' {
            i += 1;
        } else if c == quote {
            return Some(i);
        }
    }
    None
}

/// Whether `text` holds `word` as a whole word, in any case.
fn has_word(text: &str, word: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    let b = upper.as_bytes();
    let w = word.as_bytes();
    let boundary = |i: usize| b.get(i).is_none_or(|c| !(c.is_ascii_alphanumeric() || *c == b'_'));
    (0..b.len()).any(|i| b[i..].starts_with(w) && (i == 0 || boundary(i - 1)) && boundary(i + w.len()))
}
