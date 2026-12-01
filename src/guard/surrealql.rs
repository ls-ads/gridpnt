//! The guard for SurrealDB's SurrealQL. (DB-035, D-035)
//!
//! One statement, and only a read: `SELECT` (not `LIVE SELECT`), `INFO FOR
//! ...`, or `SHOW CHANGES FOR TABLE ...`. Words that write, define, or
//! change the session are refused anywhere outside strings and quoted names,
//! since a subquery such as `(CREATE person)` writes; so are custom functions
//! (`fn::`, which may write), embedded JavaScript (`function() { ... }`, which
//! can run any statement), network functions (`http::`), API calls (`api::`),
//! model functions (`ml::`), files in buckets (`file::`, file pointers, and
//! methods that write them, such as `.put()`) and sequences (`sequence::`).
//! The lexer refuses `;`, comments, control characters, Unicode line
//! separators and unquoted non-ASCII.
//!
//! Where a value can start, SurrealDB reads `/.../` as a regex; the guard
//! reads every `/` as division. The two readings agree unless the text up to
//! the next `/` holds a quote, `;`, a comment mark or a line break, which
//! would change how the rest is read, so such a `/` is refused unless it
//! follows a value (a literal, `)` or `]`), where it can only divide.

use super::{Kind, Verdict};

/// Words that write, define, or change the session or the connection.
const REFUSED: &[(&str, Kind)] = &[
    ("CREATE", Kind::Write),
    ("UPDATE", Kind::Write),
    ("UPSERT", Kind::Write),
    ("DELETE", Kind::Write),
    ("INSERT", Kind::Write),
    ("RELATE", Kind::Write),
    ("DEFINE", Kind::Ddl),
    ("REMOVE", Kind::Ddl),
    ("ALTER", Kind::Ddl),
    ("REBUILD", Kind::Ddl),
    ("ACCESS", Kind::Ddl),
    ("USE", Kind::Session),
    ("LET", Kind::Session),
    ("BEGIN", Kind::Session),
    ("COMMIT", Kind::Session),
    ("CANCEL", Kind::Session),
    ("KILL", Kind::Session),
    ("LIVE", Kind::Session),
    ("SLEEP", Kind::Session),
    ("OPTION", Kind::Session),
    ("THROW", Kind::Session),
];

/// Function namespaces that may write or reach outside the database.
const REFUSED_FUNCTIONS: &[&str] = &["fn", "http", "api", "ml", "file", "sequence"];

/// Methods that write a file in a bucket (`avatar.put('x')`), beside the
/// refused statement words such as `.delete()`.
const REFUSED_METHODS: &[&str] = &[
    "put",
    "put_if_not_exists",
    "copy",
    "copy_if_not_exists",
    "rename",
    "rename_if_not_exists",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Word(&'a str),
    /// A string, number, duration, parameter or quoted name.
    Literal,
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
    for (i, token) in tokens.iter().enumerate() {
        let Token::Word(word) = token else { continue };
        // A field after `.` (`person.update`) is a name, not a statement, but
        // a method (`avatar.delete()`) is a function call.
        if i > 0 && tokens[i - 1] == Token::Symbol(".") {
            let method = tokens.get(i + 1) == Some(&Token::Symbol("("));
            let upper = word.to_ascii_uppercase();
            if method
                && (REFUSED.iter().any(|(w, _)| *w == upper)
                    || REFUSED_METHODS.iter().any(|m| m.eq_ignore_ascii_case(word)))
            {
                return Verdict::new(Kind::Write, format!(".{word}() may write"));
            }
            continue;
        }
        if word.eq_ignore_ascii_case("function") {
            return Verdict::new(Kind::Unknown, "embedded JavaScript can run any statement");
        }
        if tokens.get(i + 1) == Some(&Token::Symbol("::"))
            && REFUSED_FUNCTIONS.iter().any(|f| f.eq_ignore_ascii_case(word))
        {
            return Verdict::new(
                Kind::Unknown,
                format!("{word}:: functions may write or reach the network"),
            );
        }
        let upper = word.to_ascii_uppercase();
        if let Some((w, kind)) = REFUSED.iter().find(|(w, _)| *w == upper) {
            return Verdict::new(*kind, format!("{w} is not a read"));
        }
    }
    let word = |i: usize| match tokens.get(i) {
        Some(Token::Word(w)) => Some(w.to_ascii_uppercase()),
        _ => None,
    };
    match (word(0).as_deref(), word(1).as_deref()) {
        (Some("SELECT"), _) => Verdict::new(Kind::Read, "read"),
        (Some("INFO"), Some("FOR")) => Verdict::new(Kind::Read, "read"),
        (Some("SHOW"), Some("CHANGES")) => Verdict::new(Kind::Read, "read"),
        _ => Verdict::new(
            Kind::Unknown,
            "a SurrealQL read starts with SELECT, INFO FOR or SHOW CHANGES",
        ),
    }
}

/// Whether a result of `text` may name fields after stored values, so privacy
/// mode must name columns by position. (D-024)
///
/// Names are safe only for INFO and SHOW, and for a SELECT whose fields are
/// written in the query or are `*` of tables or records named directly (the
/// fields the catalog shows anyway). `SELECT VALUE` and `x.*` can return a
/// nested object whose keys are data; so can `object::` functions
/// (`from_entries`, `extend` ...), `value::` functions (`patch`),
/// `encoding::` decoders and an `object` type (`<object> x`).
pub(crate) fn names_fields_from_data(text: &str) -> bool {
    let Ok(tokens) = lex(text) else { return true };
    builds_names(&tokens) || !names_written_or_table_fields(&tokens)
}

/// Clauses that may follow the tables of a SELECT.
const SELECT_CLAUSES: &[&str] = &[
    "WHERE",
    "SPLIT",
    "GROUP",
    "ORDER",
    "LIMIT",
    "START",
    "FETCH",
    "TIMEOUT",
    "PARALLEL",
    "TEMPFILES",
    "EXPLAIN",
    "WITH",
];

fn names_written_or_table_fields(tokens: &[Token]) -> bool {
    let word = |i: usize, w: &str| matches!(tokens.get(i), Some(Token::Word(x)) if x.eq_ignore_ascii_case(w));
    if word(0, "INFO") || word(0, "SHOW") {
        return true;
    }
    if !word(0, "SELECT") || word(1, "VALUE") {
        return false;
    }
    let mut depth = 0usize;
    let mut star = false;
    let mut from = None;
    for (i, token) in tokens.iter().enumerate().skip(1) {
        match token {
            Token::Symbol("(" | "[" | "{") => depth += 1,
            Token::Symbol(")" | "]" | "}") => depth = depth.saturating_sub(1),
            // `x.*` expands a nested object; a lone `*` is every field.
            Token::Symbol("*") if depth == 0 => {
                if tokens[i - 1] == Token::Symbol(".") {
                    return false;
                }
                star = true;
            }
            Token::Word(w) if depth == 0 && w.eq_ignore_ascii_case("FROM") => {
                from = Some(i);
                break;
            }
            _ => {}
        }
    }
    let Some(from) = from else { return false };
    !star || names_tables(&tokens[from + 1..])
}

/// True when `t` (what follows FROM) names tables or records directly:
/// `person`, `person:tobie`, `person:⟨x⟩`, separated by commas, then a clause.
fn names_tables(t: &[Token]) -> bool {
    let mut i = usize::from(matches!(t.first(), Some(Token::Word(w)) if w.eq_ignore_ascii_case("ONLY")));
    loop {
        if !matches!(t.get(i), Some(Token::Word(_))) {
            return false;
        }
        i += 1;
        if t.get(i) == Some(&Token::Symbol(":")) {
            if !matches!(t.get(i + 1), Some(Token::Word(_) | Token::Literal)) {
                return false;
            }
            i += 2;
        }
        match t.get(i) {
            Some(Token::Symbol(",")) => i += 1,
            None => return true,
            Some(Token::Word(w)) => return SELECT_CLAUSES.iter().any(|c| c.eq_ignore_ascii_case(w)),
            _ => return false,
        }
    }
}

/// `object::`, `value::` and `encoding::` functions, and the `object` type.
fn builds_names(tokens: &[Token]) -> bool {
    let symbol = |i: usize, s: &str| tokens.get(i) == Some(&Token::Symbol(s));
    tokens.iter().enumerate().any(|(i, token)| {
        let Token::Word(word) = token else { return false };
        let word = word.to_ascii_lowercase();
        let after_dot = i > 0 && symbol(i - 1, ".");
        let namespace = symbol(i + 1, "::") && ["object", "value", "encoding"].contains(&word.as_str());
        let object_type =
            word == "object" && i > 0 && (symbol(i - 1, "<") || symbol(i - 1, "|") || symbol(i - 1, "::"));
        !after_dot && (namespace || object_type)
    })
}

/// Where a `TIMEOUT` clause can go in `text`: at the end of a SELECT, or
/// before the PARALLEL, TEMPFILES and EXPLAIN words that must follow it.
/// `None` for other statements, and when the word TIMEOUT is already there
/// (the query's own clause, or a field of that name). Backends add one so the
/// server stops a query that gridpnt gave up on.
pub(crate) fn timeout_position(text: &str) -> Option<usize> {
    let tokens = spans(text).ok()?;
    let is = |token: &Token, word: &str| matches!(token, Token::Word(w) if w.eq_ignore_ascii_case(word));
    if !tokens.first().is_some_and(|(_, t)| is(t, "SELECT")) || tokens.iter().any(|(_, t)| is(t, "TIMEOUT")) {
        return None;
    }
    let mut at = text.trim_end().len();
    for (start, token) in tokens.iter().rev() {
        if !["PARALLEL", "TEMPFILES", "EXPLAIN", "FULL"]
            .iter()
            .any(|w| is(token, w))
        {
            break;
        }
        at = *start;
    }
    Some(at)
}

fn lex(text: &str) -> Result<Vec<Token<'_>>, &'static str> {
    Ok(spans(text)?.into_iter().map(|(_, token)| token).collect())
}

/// Each token with the byte offset it starts at.
fn spans(text: &str) -> Result<Vec<(usize, Token<'_>)>, &'static str> {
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
            '\'' | '"' => {
                closing(&mut chars, c, true).ok_or("unterminated SurrealQL string")?;
                Token::Literal
            }
            '`' => {
                closing(&mut chars, '`', true).ok_or("unterminated SurrealQL quoted name")?;
                Token::Literal
            }
            '⟨' => {
                closing(&mut chars, '⟩', true).ok_or("unterminated SurrealQL record id")?;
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
                let word = &text[start..end];
                // A prefixed literal such as d"2024-01-01" or r'person:x'; a
                // file pointer (f"bucket:/key") can be written through.
                if word == "f" && chars.peek().is_some_and(|(_, n)| *n == '\'' || *n == '"') {
                    return Err("file pointers are not accepted in SurrealQL");
                }
                if let Some(&(_, quote @ ('\'' | '"'))) = chars.peek()
                    && word.len() == 1
                    && "durbs".contains(word)
                {
                    chars.next();
                    closing(&mut chars, quote, true).ok_or("unterminated SurrealQL string")?;
                    Token::Literal
                } else {
                    Token::Word(word)
                }
            }
            '0'..='9' => {
                while chars
                    .peek()
                    .is_some_and(|(_, n)| n.is_ascii_alphanumeric() || *n == '.' || *n == '_')
                {
                    // `1..3` is a range, not a number with two points.
                    if chars.peek().is_some_and(|(_, n)| *n == '.') && text[start..].contains("..") {
                        let mut ahead = chars.clone();
                        ahead.next();
                        if ahead.peek().is_some_and(|(_, n)| *n == '.') {
                            break;
                        }
                    }
                    chars.next();
                }
                Token::Literal
            }
            '$' => {
                let mut named = false;
                while chars
                    .peek()
                    .is_some_and(|(_, n)| n.is_ascii_alphanumeric() || *n == '_')
                {
                    chars.next();
                    named = true;
                }
                if !named {
                    return Err("a SurrealQL parameter needs a name after `$`");
                }
                Token::Literal
            }
            '-' if chars.peek().is_some_and(|(_, n)| *n == '-') => {
                return Err("comments are not accepted in SurrealQL");
            }
            '/' if chars.peek().is_some_and(|(_, n)| *n == '/' || *n == '*') => {
                return Err("comments are not accepted in SurrealQL");
            }
            '#' => return Err("comments are not accepted in SurrealQL"),
            ';' => return Err("only one SurrealQL statement may be run at a time"),
            '/' if !follows_value(tokens.last()) && !regex_reading_agrees(&text[start + 1..]) => {
                return Err(
                    "this `/` could start a regex, and the text up to the next `/` would then be read differently; keep quotes, `;`, `#` and line breaks out of regexes, and out of the text after a division up to the next `/`",
                );
            }
            ':' if chars.peek().is_some_and(|(_, n)| *n == ':') => {
                chars.next();
                Token::Symbol("::")
            }
            '.' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ':' | '=' | '<' | '>' | '+' | '-' | '*' | '/' | '%'
            | '!' | '?' | '&' | '|' | '@' | '~' | '^' => Token::Symbol(&text[start..start + 1]),
            _ => return Err("unsupported SurrealQL character; quote names that are not plain ASCII"),
        };
        tokens.push((start, token));
    }
    Ok(tokens)
}

/// Whether the last token ends a value, after which `/` can only divide.
fn follows_value(last: Option<&(usize, Token)>) -> bool {
    matches!(last, Some((_, Token::Literal | Token::Symbol(")" | "]"))))
}

/// Whether reading `after` (the text following a `/`) as the rest of a regex
/// leaves everything after the regex lexed as it is when the `/` divides:
/// true when the text up to the next unescaped `/` holds no quote, `;`,
/// comment mark or line break, or when no `/` follows at all.
fn regex_reading_agrees(after: &str) -> bool {
    let mut escaped = false;
    for (i, c) in after.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '/' {
            let body = &after[..i];
            return !(body.contains(['\'', '"', '`', '⟨', '⟩', ';', '#', '\n', '\r']) || body.contains("--"));
        }
    }
    true
}

/// Consume up to and including `close`; a backslash escapes the next
/// character when `escapes` is set. `None` if it never comes.
fn closing(chars: &mut std::iter::Peekable<std::str::CharIndices>, close: char, escapes: bool) -> Option<()> {
    while let Some((_, c)) = chars.next() {
        if escapes && c == '\\' {
            chars.next();
        } else if c == close {
            return Some(());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{names_fields_from_data as from_data, timeout_position};

    #[test]
    fn written_names_and_table_fields_are_safe_and_nothing_else_is() {
        for safe in [
            "SELECT * FROM person",
            "SELECT * FROM person:tobie",
            "SELECT * FROM ONLY person:⟨tobie smith⟩",
            "SELECT * FROM person, article WHERE age > 1",
            "SELECT name, address FROM person",
            "SELECT *, ->knows->person AS friends FROM person LIMIT 5",
            "SELECT count() AS n FROM person GROUP ALL",
            "INFO FOR DB",
        ] {
            assert!(!from_data(safe), "{safe}");
        }
        for unsafe_ in [
            "SELECT VALUE address FROM person",
            "SELECT address.* FROM person",
            "SELECT * FROM (SELECT VALUE address FROM person)",
            "SELECT * FROM $rows",
            "SELECT * FROM type::table('person')",
            "SELECT VALUE object::from_entries([[name, 1]]) FROM person",
        ] {
            assert!(from_data(unsafe_), "{unsafe_}");
        }
    }

    #[test]
    fn a_timeout_goes_at_the_end_of_a_select_or_before_its_last_clauses() {
        fn at(text: &str) -> Option<(&str, &str)> {
            timeout_position(text).map(|i| (&text[..i], &text[i..]))
        }
        assert_eq!(at("SELECT * FROM person"), Some(("SELECT * FROM person", "")));
        assert_eq!(at("select * from person  \n"), Some(("select * from person", "  \n")));
        assert_eq!(
            at("SELECT * FROM person EXPLAIN FULL"),
            Some(("SELECT * FROM person ", "EXPLAIN FULL"))
        );
        assert_eq!(
            at("SELECT * FROM person PARALLEL"),
            Some(("SELECT * FROM person ", "PARALLEL"))
        );
        // A field named like a clause is not one.
        assert_eq!(
            at("SELECT * FROM person WHERE explain = 1"),
            Some(("SELECT * FROM person WHERE explain = 1", ""))
        );
        assert_eq!(at("SELECT * FROM person TIMEOUT 5s"), None);
        assert_eq!(at("SELECT timeout FROM person"), None);
        assert_eq!(at("INFO FOR DB"), None);
        assert_eq!(at("SHOW CHANGES FOR TABLE person SINCE 1"), None);
    }
}
