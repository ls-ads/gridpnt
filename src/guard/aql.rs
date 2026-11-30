//! The guard for ArangoDB's AQL. (DB-035, D-035)
//!
//! A query starts with FOR, RETURN, LET or WITH, and AQL's data-modification
//! operations (INSERT, UPDATE, REPLACE, REMOVE, UPSERT) are refused anywhere
//! outside strings and quoted names, unless the word follows `.` as an
//! attribute name. A leading WITH only declares collections, so it must be
//! followed by their names, separated by commas, and then FOR, LET or RETURN.
//! User-defined functions (`group::name`) are JavaScript the guard cannot
//! see, and CALL and APPLY call functions named in strings, so all three are
//! refused. AQL's functions cannot change data. The lexer refuses
//! `;`, comments, control characters, Unicode line separators and unquoted
//! non-ASCII.

use super::{Kind, Verdict};

const REFUSED: &[&str] = &["INSERT", "UPDATE", "REPLACE", "REMOVE", "UPSERT"];
/// The words a query may start with; WITH must come last.
const STARTS: &[&str] = &["FOR", "RETURN", "LET", "WITH"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Word(&'a str),
    /// A string, number, bind parameter or quoted name.
    Literal,
    Symbol(char),
}

pub(super) fn classify(text: &str) -> Verdict {
    let tokens = match lex(text) {
        Ok(tokens) => tokens,
        Err(reason) => return Verdict::new(Kind::Unknown, reason),
    };
    let Some(first) = tokens.first() else {
        return Verdict::new(Kind::Empty, "nothing to run");
    };
    for (i, token) in tokens.iter().enumerate() {
        if *token == Token::Symbol(':') && tokens.get(i + 1) == Some(&Token::Symbol(':')) {
            return Verdict::new(Kind::Unknown, "user-defined AQL functions are not accepted");
        }
        let Token::Word(word) = token else { continue };
        let after_dot = i > 0 && tokens[i - 1] == Token::Symbol('.');
        let call = tokens.get(i + 1) == Some(&Token::Symbol('('));
        if !after_dot && call && (word.eq_ignore_ascii_case("CALL") || word.eq_ignore_ascii_case("APPLY")) {
            return Verdict::new(Kind::Unknown, "CALL and APPLY run functions named in strings");
        }
        let upper = word.to_ascii_uppercase();
        if !after_dot && REFUSED.contains(&upper.as_str()) {
            return Verdict::new(Kind::Write, format!("{upper} changes data"));
        }
    }
    match first {
        Token::Word(w) if w.eq_ignore_ascii_case("WITH") => match after_with(&tokens[1..]) {
            Some(Token::Word(w)) if STARTS[..3].iter().any(|s| s.eq_ignore_ascii_case(w)) => {
                Verdict::new(Kind::Read, "read")
            }
            _ => Verdict::new(
                Kind::Unknown,
                "WITH names collections, separated by commas, before FOR, LET or RETURN",
            ),
        },
        Token::Word(w) if STARTS.iter().any(|s| s.eq_ignore_ascii_case(w)) => Verdict::new(Kind::Read, "read"),
        _ => Verdict::new(Kind::Unknown, "an AQL read starts with FOR, RETURN, LET or WITH"),
    }
}

/// The token after a WITH's collection list (`a, `b`, @@c`), or `None` if
/// the list is malformed or nothing follows it.
fn after_with<'a>(tokens: &[Token<'a>]) -> Option<Token<'a>> {
    let mut rest = tokens.iter();
    loop {
        // A collection: a name, a quoted name or a bind parameter.
        match rest.next()? {
            Token::Word(_) | Token::Literal => {}
            Token::Symbol(_) => return None,
        }
        match rest.next()? {
            Token::Symbol(',') => continue,
            next @ Token::Word(_) => return Some(*next),
            _ => return None,
        }
    }
}

/// Functions whose results may name attributes after stored values.
const NAMING_FUNCTIONS: &[&str] = &["ZIP", "JSON_PARSE"];

/// Whether a result of `text` may name attributes after stored values: a
/// computed attribute name (`{ [expr]: value }`), ZIP or JSON_PARSE. Privacy
/// mode then names columns by position. (D-024)
pub(crate) fn names_attributes_from_data(text: &str) -> bool {
    let Ok(tokens) = lex(text) else { return true };
    let mut open: Vec<char> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let before = i.checked_sub(1).and_then(|j| tokens.get(j));
        match token {
            Token::Symbol('[') if open.last() == Some(&'{') && matches!(before, Some(Token::Symbol('{' | ','))) => {
                return true;
            }
            Token::Symbol(c @ ('{' | '[' | '(')) => open.push(*c),
            Token::Symbol('}' | ']' | ')') => {
                open.pop();
            }
            Token::Word(word)
                if tokens.get(i + 1) == Some(&Token::Symbol('('))
                    && NAMING_FUNCTIONS.iter().any(|f| f.eq_ignore_ascii_case(word)) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn lex(text: &str) -> Result<Vec<Token<'_>>, &'static str> {
    if text
        .chars()
        .any(|c| (c.is_control() && !matches!(c, '\t' | '\n' | '\r')) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("unsupported control character or line separator");
    }
    let mut tokens = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let token = match c {
            ' ' | '\t' | '\r' | '\n' => continue,
            '\'' | '"' | '`' | '´' => {
                let mut closed = false;
                while let Some((_, n)) = chars.next() {
                    if n == '\\' {
                        chars.next();
                    } else if n == c {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err("unterminated AQL string or quoted name");
                }
                Token::Literal
            }
            'a'..='z' | 'A'..='Z' | '_' => {
                let mut end = start + 1;
                while let Some(&(i, n)) = chars.peek() {
                    if !(n.is_ascii_alphanumeric() || n == '_') {
                        break;
                    }
                    end = i + n.len_utf8();
                    chars.next();
                }
                Token::Word(&text[start..end])
            }
            '0'..='9' => {
                while let Some(&(_, n)) = chars.peek() {
                    // `1..3` is a range, not a number with two points.
                    let range = n == '.' && {
                        let mut ahead = chars.clone();
                        ahead.next();
                        ahead.peek().is_some_and(|(_, m)| *m == '.')
                    };
                    if range || !(n.is_ascii_alphanumeric() || n == '.') {
                        break;
                    }
                    chars.next();
                }
                Token::Literal
            }
            '@' => {
                if chars.peek().is_some_and(|(_, n)| *n == '@') {
                    chars.next();
                }
                let mut named = false;
                while chars
                    .peek()
                    .is_some_and(|(_, n)| n.is_ascii_alphanumeric() || *n == '_')
                {
                    chars.next();
                    named = true;
                }
                if !named {
                    return Err("an AQL bind parameter needs a name after `@`");
                }
                Token::Literal
            }
            '/' if chars.peek().is_some_and(|(_, n)| *n == '/' || *n == '*') => {
                return Err("comments are not accepted in AQL");
            }
            ';' => return Err("only one AQL query may be run at a time"),
            '.' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ':' | '=' | '!' | '<' | '>' | '+' | '-' | '*' | '/'
            | '%' | '?' | '&' | '|' | '~' => Token::Symbol(c),
            _ => return Err("unsupported AQL character; quote names that are not plain ASCII"),
        };
        tokens.push(token);
    }
    Ok(tokens)
}
