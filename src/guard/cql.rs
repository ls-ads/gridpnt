//! The guard for CQL, the query language of Cassandra and ScyllaDB.
//! (DB-020, D-032)
//!
//! The server runs one statement per request, and only `SELECT` and the
//! server-side `DESCRIBE` read. Everything else (writes, `BATCH`, schema and
//! permission changes, `USE`, `LIST`, and cqlsh-only commands such as `COPY`)
//! is refused.
//!
//! CQL strings have no backslash escapes; `''` is the only one. Comments are
//! `--`, `//` and unnested `/* */`, and `$$...$$` is a string too. As in the
//! SQL guard, anything the server could split differently is refused.

use super::{Kind, Verdict};

#[derive(Debug, PartialEq)]
enum Token {
    /// A bare word, upper-cased.
    Word(String),
    Semicolon,
    /// Strings, quoted names, numbers and operators.
    Other,
}

pub(super) fn classify(text: &str) -> Verdict {
    let tokens = match lex(text) {
        Ok(tokens) => tokens,
        Err(reason) => return Verdict::new(Kind::Unknown, reason),
    };
    let statements: Vec<&[Token]> = tokens
        .split(|t| *t == Token::Semicolon)
        .filter(|s| !s.is_empty())
        .collect();
    let only = match statements.as_slice() {
        [] => return Verdict::new(Kind::Empty, "nothing to run"),
        [only] => only,
        _ => return Verdict::new(Kind::Multiple, "only one statement may be run at a time"),
    };
    let Some(Token::Word(first)) = only.first() else {
        return Verdict::new(Kind::Unknown, "does not start with a keyword");
    };
    match first.as_str() {
        "SELECT" | "DESCRIBE" | "DESC" => Verdict::new(Kind::Read, "read"),
        "INSERT" | "UPDATE" | "DELETE" | "BEGIN" | "APPLY" => {
            Verdict::new(Kind::Write, format!("{first} changes data"))
        }
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "GRANT" | "REVOKE" => {
            Verdict::new(Kind::Ddl, format!("{first} changes structure or permissions"))
        }
        "USE" => Verdict::new(Kind::Session, "USE changes the session"),
        _ => Verdict::new(Kind::Unknown, format!("{first} is not a CQL read")),
    }
}

/// Turn CQL text into tokens, dropping comments and whitespace.
/// An `Err` carries the reason the text is refused outright.
fn lex(text: &str) -> Result<Vec<Token>, String> {
    if text.contains('\0') {
        return Err("contains a control character".into());
    }
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c.is_whitespace() {
            i += 1;
        } else if c.is_control() {
            return Err("contains a control character".into());
        } else if (c == '-' && next == Some('-')) || (c == '/' && next == Some('/')) {
            i = skip_line_comment(&chars, i)?;
        } else if c == '/' && next == Some('*') {
            i = skip_block_comment(&chars, i)?;
        } else if c == '\'' || c == '"' {
            i = skip_quoted(&chars, i)?;
            tokens.push(Token::Other);
        } else if c == '$' && next == Some('$') {
            i = skip_dollar_string(&chars, i)?;
            tokens.push(Token::Other);
        } else if c == ';' {
            tokens.push(Token::Semicolon);
            i += 1;
        } else if c.is_alphanumeric() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            tokens.push(Token::Word(chars[start..i].iter().collect::<String>().to_uppercase()));
        } else {
            tokens.push(Token::Other);
            i += 1;
        }
    }
    Ok(tokens)
}

/// Cassandra ends `--` and `//` comments at `\n` or `\r`. Refuse a bare `\r`
/// and the separators other readers treat as line ends, so no reader can
/// see text this guard skipped.
fn skip_line_comment(chars: &[char], start: usize) -> Result<usize, String> {
    let mut i = start + 2;
    while i < chars.len() && chars[i] != '\n' {
        match chars[i] {
            '\r' if chars.get(i + 1) == Some(&'\n') => return Ok(i),
            '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}' => {
                return Err("a line separator inside a comment ends it in some readers and not others".into());
            }
            _ => i += 1,
        }
    }
    Ok(i)
}

fn skip_block_comment(chars: &[char], start: usize) -> Result<usize, String> {
    let mut i = start + 2;
    while i < chars.len() {
        match (chars[i], chars.get(i + 1).copied()) {
            ('*', Some('/')) => return Ok(i + 2),
            ('/', Some('*')) => return Err("nested block comments end differently across readers".into()),
            _ => i += 1,
        }
    }
    Err("unterminated block comment".into())
}

/// `'...'` or `"..."`, where a doubled quote is the only escape.
fn skip_quoted(chars: &[char], start: usize) -> Result<usize, String> {
    let quote = chars[start];
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == quote {
            if chars.get(i + 1) == Some(&quote) {
                i += 2;
                continue;
            }
            return Ok(i + 1);
        }
        i += 1;
    }
    Err(format!("unterminated {quote} quote"))
}

/// `$$...$$` holds anything up to the next `$$`.
fn skip_dollar_string(chars: &[char], start: usize) -> Result<usize, String> {
    let mut i = start + 2;
    while i + 1 < chars.len() {
        if chars[i] == '$' && chars[i + 1] == '$' {
            return Ok(i + 2);
        }
        i += 1;
    }
    Err("unterminated $$ string".into())
}
