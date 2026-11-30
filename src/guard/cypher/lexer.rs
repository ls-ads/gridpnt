//! Only tokenize spellings whose boundaries are unambiguous across Neo4j versions.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Token<'a> {
    Word(&'a str),
    Name,
    Literal,
    Number,
    Symbol(&'a str),
}

pub(super) fn lex(text: &str) -> Result<Vec<Token<'_>>, &'static str> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Some Cypher parsers expand Unicode escapes before looking for a quote
    // or comment end. Inspect the original bytes, even inside comments.
    if text.contains("\\u") || text.contains("\\U") {
        return Err("Unicode escapes in Cypher are ambiguous; enter the character itself");
    }
    if text
        .chars()
        .any(|c| (c.is_control() && !matches!(c, '\t' | '\r' | '\n')) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("unsupported control character or line separator");
    }

    let b = text.as_bytes();
    let mut tokens = Vec::new();
    let mut closes = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let c = b[i];
        i += 1;
        let token = match c {
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'/' if b.get(i) == Some(&b'/') => {
                i += 1;
                while i < b.len() && b[i] != b'\n' {
                    if b[i] == b'\r' && b.get(i + 1) != Some(&b'\n') {
                        return Err("bare carriage return in a Cypher comment");
                    }
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i) == Some(&b'*') => {
                let body = &text[i + 1..];
                let (comment, _) = body.split_once("*/").ok_or("unterminated Cypher comment")?;
                if comment.contains("/*") {
                    return Err("nested Cypher comments are not accepted");
                }
                i += 1 + comment.len() + 2;
                continue;
            }
            b'\'' | b'"' | b'`' => {
                i = quoted(b, i, c)?;
                if c == b'`' { Token::Name } else { Token::Literal }
            }
            b'$' => {
                if !b.get(i).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_') {
                    return Err("expected a parameter name after $");
                }
                i = end_word(b, i);
                Token::Literal
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                i = end_word(b, i);
                Token::Word(&text[start..i])
            }
            b'0'..=b'9' => {
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                    while b.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                }
                if matches!(b.get(i), Some(b'e' | b'E')) {
                    i += 1;
                    if matches!(b.get(i), Some(b'+' | b'-')) {
                        i += 1;
                    }
                    let digits = i;
                    while b.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                    if i == digits {
                        return Err("invalid Cypher number");
                    }
                }
                Token::Number
            }
            b'(' | b'[' | b'{' => {
                if closes.len() >= 32 {
                    return Err("Cypher nesting is too deep");
                }
                closes.push(match c {
                    b'(' => b')',
                    b'[' => b']',
                    _ => b'}',
                });
                Token::Symbol(&text[start..i])
            }
            b')' | b']' | b'}' => {
                if closes.pop() != Some(c) {
                    return Err("unmatched Cypher delimiter");
                }
                Token::Symbol(&text[start..i])
            }
            b';' | b':' | b',' | b'|' | b'&' | b'!' | b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'=' | b'.' | b'<'
            | b'>' => {
                if matches!(
                    (c, b.get(i)),
                    (b'.', Some(b'.'))
                        | (b'<' | b'>' | b'!', Some(b'='))
                        | (b'<' | b'-', Some(b'>'))
                        | (b'<', Some(b'-'))
                        | (b'=', Some(b'~'))
                ) {
                    i += 1;
                }
                Token::Symbol(&text[start..i])
            }
            _ => return Err("unsupported Cypher character; quote non-ASCII names with backticks"),
        };
        tokens.push(token);
    }
    if !closes.is_empty() {
        return Err("unclosed Cypher delimiter");
    }
    Ok(tokens)
}

fn end_word(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
        i += 1;
    }
    i
}

fn quoted(b: &[u8], mut i: usize, quote: u8) -> Result<usize, &'static str> {
    while let Some(&c) = b.get(i) {
        i += 1;
        if c == quote {
            if quote != b'`' || b.get(i) != Some(&b'`') {
                return Ok(i);
            }
            i += 1;
        } else if c == b'\\' {
            if quote == b'`' || !matches!(b.get(i), Some(b't' | b'b' | b'f' | b'n' | b'r' | b'\\' | b'\'' | b'"')) {
                return Err("unsupported escape in a Cypher string or name");
            }
            i += 1;
        }
    }
    Err("unterminated Cypher string or quoted name")
}
