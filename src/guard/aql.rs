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

/// Whether a result of `text` may name attributes after stored values, so
/// privacy mode must name columns by position. (D-024)
///
/// Names are safe only when the query writes them (`RETURN { a: x, b: y }`
/// with plain keys) or when they are a collection's own top-level attributes
/// (`FOR d IN coll ... RETURN d`), which the catalog shows anyway. Anything
/// else can name columns after data: a nested object (`RETURN
/// d.emailsByUser`, whose keys may be email addresses), MERGE, a computed
/// name (`{ [expr]: value }`), ZIP or JSON_PARSE.
pub(crate) fn names_attributes_from_data(text: &str) -> bool {
    let Ok(tokens) = lex(text) else { return true };
    computes_names(&tokens) || !names_written_or_documents(&tokens)
}

/// True for a top-level `RETURN` of an object literal up to the end of the
/// query, or of the variable of a top-level `FOR v IN coll` over a collection
/// or view named directly (not a variable the query binds itself).
fn names_written_or_documents(tokens: &[Token]) -> bool {
    let word = |i: usize, w: &str| matches!(tokens.get(i), Some(Token::Word(x)) if x.eq_ignore_ascii_case(w));
    // Whether each token stands outside every bracket.
    let mut depth = 0usize;
    let top: Vec<bool> = tokens
        .iter()
        .map(|token| {
            if let Token::Symbol('}' | ']' | ')') = token {
                depth = depth.saturating_sub(1);
            }
            let outside = depth == 0;
            if let Token::Symbol('{' | '[' | '(') = token {
                depth += 1;
            }
            outside
        })
        .collect();
    let Some(ret) = (0..tokens.len()).rev().find(|&i| top[i] && word(i, "RETURN")) else {
        return false;
    };
    let at = if word(ret + 1, "DISTINCT") { ret + 2 } else { ret + 1 };
    match tokens.get(at) {
        Some(Token::Symbol('{')) => (at + 1..tokens.len()).find(|&i| top[i]) == Some(tokens.len() - 1),
        Some(Token::Word(var)) if at + 1 == tokens.len() => {
            let bound_here = |name: &str| {
                tokens.iter().enumerate().any(|(i, t)| {
                    matches!(t, Token::Word(w) if *w == name)
                        && (["LET", "INTO", "COLLECT", "AGGREGATE"]
                            .iter()
                            .any(|k| i > 0 && word(i - 1, k))
                            || (tokens.get(i + 1) == Some(&Token::Symbol('='))
                                && tokens.get(i + 2) != Some(&Token::Symbol('='))))
                })
            };
            (0..ret).any(|i| {
                top[i]
                    && word(i, "FOR")
                    && matches!(tokens.get(i + 1), Some(Token::Word(v)) if v == var)
                    && word(i + 2, "IN")
                    && matches!(tokens.get(i + 3), Some(Token::Word(coll)) if !bound_here(coll))
                    && matches!(tokens.get(i + 4), None | Some(Token::Word(_)))
            })
        }
        _ => false,
    }
}

/// A computed attribute name (`{ [expr]: value }`), ZIP or JSON_PARSE.
fn computes_names(tokens: &[Token]) -> bool {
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

#[cfg(test)]
mod tests {
    use super::names_attributes_from_data as from_data;

    #[test]
    fn written_names_and_whole_documents_are_safe_and_nothing_else_is() {
        for safe in [
            "FOR d IN people RETURN d",
            "FOR d IN people FILTER d.age > 1 SORT d.name LIMIT 5 RETURN d",
            "WITH people FOR d IN people RETURN d",
            "FOR d IN people RETURN { name: d.name, home: d.address }",
            "FOR d IN people RETURN DISTINCT { city: d.city }",
            "FOR d IN people COLLECT city = d.city WITH COUNT INTO n RETURN { city, n }",
        ] {
            assert!(!from_data(safe), "{safe}");
        }
        for unsafe_ in [
            "FOR d IN people RETURN d.address",
            "FOR d IN people FOR a IN d.addresses RETURN a",
            "LET xs = (FOR d IN people RETURN d.address) FOR x IN xs RETURN x",
            "FOR d IN people COLLECT c = d.city INTO g RETURN g",
            "FOR v IN 1..2 OUTBOUND 'people/1' knows RETURN v",
            "FOR d IN people RETURN MERGE(d, { a: 1 })",
            "FOR d IN @@coll RETURN d",
            "FOR d IN people RETURN { a: 1 }.a",
            "FOR d IN people RETURN { [d.k]: 1 }",
        ] {
            assert!(from_data(unsafe_), "{unsafe_}");
        }
    }
}
