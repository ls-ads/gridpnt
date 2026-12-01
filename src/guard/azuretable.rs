//! An Azure Table Storage query, as one strict JSON object. (DB-052, D-042)
//!
//! A query reads one table's entities, as in
//! `{"table": "people", "filter": "PartitionKey eq 'a' and Age gt 30",
//! "select": ["Name", "Age"], "top": 10}`. `table` may be left out for the
//! connection's own; `filter`, `select` and `top` become the OData options
//! `$filter`, `$select` and `$top`.
//!
//! The Table service only reads on a GET, but the filter is still held to
//! the grammar the service documents, so what is sent is a filter and
//! nothing more: comparisons (`eq ne gt ge lt le`) between property names
//! and literals (`'text'` with `''` for a quote, numbers, `123L`, `true`,
//! `false`, `datetime'...'`, `guid'...'`, `X'...'` or `binary'...'`), joined
//! by `and`, `or`, `not` and parentheses. Keywords are lower case, as OData
//! writes them. Functions, arithmetic, paths, lists, parameter aliases and
//! anything else are refused, as are control characters, unknown or
//! repeated keys, a table name the service would not accept, and selected
//! names that are not property names.

use super::json::{self as strict, Json};
use super::{Kind, Verdict};

/// A checked query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// The table it names, if any.
    pub table: Option<String>,
    pub filter: Option<String>,
    /// Properties to return; empty for all of them.
    pub select: Vec<String>,
    /// The user's own row count, if any.
    pub top: Option<u64>,
}

/// Parentheses and `not`s deeper than this are refused.
const MAX_DEPTH: usize = 32;

/// The keys a query may hold. The language server offers exactly these.
pub const KEYS: &[&str] = &["table", "filter", "select", "top"];

/// The value types a typed literal may name, as in `datetime'...'`.
pub const TYPED_LITERALS: &[&str] = &["datetime", "guid", "X", "binary"];

pub(super) fn classify(text: &str) -> Verdict {
    match parse(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

/// Check `text` and return the query it asks for.
pub fn parse(text: &str) -> Result<Query, String> {
    let Json::Object(pairs) = strict::parse(text)? else {
        return Err("an Azure Table query is one JSON object, such as {\"table\": \"people\"}".into());
    };
    let mut query = Query {
        table: None,
        filter: None,
        select: Vec::new(),
        top: None,
    };
    for (key, value) in &pairs {
        if !KEYS.contains(&key.as_str()) {
            return Err(format!(
                "`{key}` is not part of an Azure Table query (use table, filter, select or top)"
            ));
        }
        match (key.as_str(), value) {
            ("table", Json::String(name)) => {
                check_table(name)?;
                query.table = Some(name.clone());
            }
            ("table", _) => return Err("`table` is a table name".into()),
            ("filter", Json::String(filter)) => {
                check_filter(filter)?;
                query.filter = Some(filter.clone());
            }
            ("filter", _) => return Err("`filter` is an OData filter, such as \"Age gt 30\"".into()),
            ("select", Json::Array(items)) if !items.is_empty() => {
                for item in items {
                    match item {
                        Json::String(name) if is_property(name) => query.select.push(name.clone()),
                        _ => return Err("`select` lists property names, such as [\"Name\", \"Age\"]".into()),
                    }
                }
            }
            ("select", _) => return Err("`select` lists one or more property names".into()),
            ("top", Json::Integer(n)) if *n > 0 => query.top = Some(*n as u64),
            ("top", _) => return Err("`top` is a whole number, 1 or more".into()),
            _ => {
                return Err(format!(
                    "`{key}` is not part of an Azure Table query (use table, filter, select or top)"
                ));
            }
        }
    }
    Ok(query)
}

/// The service's rule for table names: a letter, then letters and digits,
/// 3 to 63 in all; `tables` is reserved. The name becomes part of a URL
/// path, so nothing else may pass.
pub fn check_table(name: &str) -> Result<(), String> {
    let valid = (3..=63).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphabetic()
        && name.bytes().all(|b| b.is_ascii_alphanumeric())
        && !name.eq_ignore_ascii_case("tables");
    if valid {
        Ok(())
    } else {
        Err(format!(
            "`{name}` is not an Azure table name (a letter, then letters and digits, 3 to 63 in all)"
        ))
    }
}

/// A property name: a letter or `_`, then letters, digits and `_`, at most
/// 255 in all (the service asks for C# identifiers).
pub fn is_property(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 255
        && bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Check a `$filter` against the grammar in the module comment.
pub fn check_filter(filter: &str) -> Result<(), String> {
    if filter
        .chars()
        .any(|c| (c.is_control() && !matches!(c, '\t' | '\n' | '\r')) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("control characters and line separators are not allowed in a table filter".into());
    }
    let tokens = lex(filter)?;
    if tokens.is_empty() {
        return Err("the filter is empty; leave `filter` out to read every entity".into());
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
    };
    parser.or(0)?;
    match tokens.get(parser.pos) {
        None => Ok(()),
        Some(token) => Err(format!("unexpected {} in the filter", token.describe())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Open,
    Close,
    /// A property name or a keyword.
    Word(String),
    /// Any literal: text, number, boolean, datetime, guid or binary.
    Literal,
}

impl Token {
    fn describe(&self) -> String {
        match self {
            Token::Open => "`(`".into(),
            Token::Close => "`)`".into(),
            Token::Word(word) => format!("`{word}`"),
            Token::Literal => "a value".into(),
        }
    }
}

/// The comparison operators a filter may use.
pub const OPERATORS: &[&str] = &["eq", "ne", "gt", "ge", "lt", "le"];
/// The words a property may not be called, since the filter reads them
/// as its own.
pub const KEYWORDS: &[&str] = &["and", "or", "not", "eq", "ne", "gt", "ge", "lt", "le"];

fn lex(filter: &str) -> Result<Vec<Token>, String> {
    let bytes = filter.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
        } else if b == b'(' {
            tokens.push(Token::Open);
            i += 1;
        } else if b == b')' {
            tokens.push(Token::Close);
            i += 1;
        } else if b == b'\'' {
            i = text(bytes, i)?.0;
            tokens.push(Token::Literal);
        } else if b.is_ascii_digit() || (b == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            i = number(bytes, i)?;
            tokens.push(Token::Literal);
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
                i += 1;
            }
            let word = &filter[start..i];
            if bytes.get(i) == Some(&b'\'') {
                // A typed literal: the word names its type.
                let (end, content) = text(bytes, i)?;
                typed(word, &content)?;
                i = end;
                tokens.push(Token::Literal);
            } else if word == "true" || word == "false" {
                tokens.push(Token::Literal);
            } else {
                tokens.push(Token::Word(word.to_string()));
            }
        } else {
            let c = filter[i..].chars().next().unwrap_or('?');
            return Err(format!(
                "`{c}` is not part of a table filter (comparisons joined by and, or, not)"
            ));
        }
    }
    Ok(tokens)
}

/// A quoted literal from its opening quote: `''` inside is one quote.
/// Returns the index after it and its content.
fn text(bytes: &[u8], start: usize) -> Result<(usize, String), String> {
    let mut content = Vec::new();
    let mut i = start + 1;
    loop {
        match bytes.get(i) {
            None => return Err("a quoted value in the filter is never closed".into()),
            Some(b'\'') if bytes.get(i + 1) == Some(&b'\'') => {
                content.push(b'\'');
                i += 2;
            }
            Some(b'\'') => return Ok((i + 1, String::from_utf8_lossy(&content).into_owned())),
            Some(&b) => {
                content.push(b);
                i += 1;
            }
        }
    }
}

/// A number as OData writes it: `-`, digits without a leading zero, an
/// optional fraction and exponent, and `L` after a whole number (Int64).
fn number(bytes: &[u8], start: usize) -> Result<usize, String> {
    const INVALID: &str = "a number in the filter is not well formed";
    let digits = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let mut i = start;
    if bytes[i] == b'-' {
        i += 1;
    }
    let whole_end = digits(i);
    if whole_end - i > 1 && bytes[i] == b'0' {
        return Err(INVALID.into());
    }
    i = whole_end;
    let mut whole = true;
    if bytes.get(i) == Some(&b'.') {
        let end = digits(i + 1);
        if end == i + 1 {
            return Err(INVALID.into());
        }
        whole = false;
        i = end;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(bytes.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let end = digits(j);
        if end == j {
            return Err(INVALID.into());
        }
        whole = false;
        i = end;
    }
    if whole && bytes.get(i) == Some(&b'L') {
        i += 1;
    }
    if bytes
        .get(i)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'.')
    {
        return Err(INVALID.into());
    }
    Ok(i)
}

/// A typed literal's content: a datetime, a guid, or binary as hex digits.
fn typed(kind: &str, content: &str) -> Result<(), String> {
    if !TYPED_LITERALS.contains(&kind) {
        return Err(format!("`{kind}'...'` is not a value type the Table service knows"));
    }
    let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
    let valid = match kind {
        "datetime" => {
            let b = content.as_bytes();
            (10..=40).contains(&b.len())
                && b[..4].iter().all(u8::is_ascii_digit)
                && b[4] == b'-'
                && b[5..7].iter().all(u8::is_ascii_digit)
                && b[7] == b'-'
                && b[8..10].iter().all(u8::is_ascii_digit)
                && b.iter().all(|c| c.is_ascii_digit() || b"-:T.Z+".contains(c))
        }
        "guid" => {
            let parts: Vec<&str> = content.split('-').collect();
            parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12]) && parts.iter().all(|p| hex(p))
        }
        "X" | "binary" => !content.is_empty() && content.len().is_multiple_of(2) && hex(content),
        _ => return Err(format!("`{kind}'...'` is not a value type the Table service knows")),
    };
    if valid {
        Ok(())
    } else {
        Err(format!("the {kind} value in the filter is not well formed"))
    }
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl Parser<'_> {
    fn next_is(&self, word: &str) -> bool {
        matches!(self.tokens.get(self.pos), Some(Token::Word(w)) if w == word)
    }

    /// `and` terms joined by `or`.
    fn or(&mut self, depth: usize) -> Result<(), String> {
        self.and(depth)?;
        while self.next_is("or") {
            self.pos += 1;
            self.and(depth)?;
        }
        Ok(())
    }

    /// Terms joined by `and`.
    fn and(&mut self, depth: usize) -> Result<(), String> {
        self.term(depth)?;
        while self.next_is("and") {
            self.pos += 1;
            self.term(depth)?;
        }
        Ok(())
    }

    /// `not` a term, a parenthesised filter, or a comparison.
    fn term(&mut self, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err("the filter is nested too deeply".into());
        }
        if self.next_is("not") {
            self.pos += 1;
            return self.term(depth + 1);
        }
        if self.tokens.get(self.pos) == Some(&Token::Open) {
            self.pos += 1;
            self.or(depth + 1)?;
            if self.tokens.get(self.pos) != Some(&Token::Close) {
                return Err("a `(` in the filter is never closed".into());
            }
            self.pos += 1;
            return Ok(());
        }
        self.operand()?;
        match self.tokens.get(self.pos) {
            Some(Token::Word(op)) if OPERATORS.contains(&op.as_str()) => self.pos += 1,
            Some(token) => {
                return Err(format!("expected eq, ne, gt, ge, lt or le, found {}", token.describe()));
            }
            None => return Err("the filter ends before its comparison does".into()),
        }
        self.operand()
    }

    /// A property name or a literal.
    fn operand(&mut self) -> Result<(), String> {
        match self.tokens.get(self.pos) {
            Some(Token::Literal) => {}
            Some(Token::Word(name)) if !KEYWORDS.contains(&name.as_str()) && is_property(name) => {}
            Some(token) => {
                return Err(format!(
                    "expected a property name or a value, found {}",
                    token.describe()
                ));
            }
            None => return Err("the filter ends before its comparison does".into()),
        }
        self.pos += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_keeps_what_it_names() {
        let query =
            parse(r#"{"table": "people", "filter": "Age gt 30", "select": ["Name", "Age"], "top": 5}"#).unwrap();
        assert_eq!(query.table.as_deref(), Some("people"));
        assert_eq!(query.filter.as_deref(), Some("Age gt 30"));
        assert_eq!(query.select, ["Name", "Age"]);
        assert_eq!(query.top, Some(5));
        assert_eq!(
            parse("{}").unwrap(),
            Query {
                table: None,
                filter: None,
                select: Vec::new(),
                top: None
            }
        );
    }

    #[test]
    fn filters_follow_the_documented_grammar() {
        for ok in [
            "a eq 1",
            "not (a eq 1) and (b ne 'x' or c lt -2.5e-3)",
            "a eq 9223372036854775807L",
            "X'00ff' eq a",
            "t ge datetime'2026-01-01T00:00:00Z'",
        ] {
            assert!(check_filter(ok).is_ok(), "{ok}");
        }
        for bad in [
            "a",
            "a eq",
            "eq 1",
            "a eq 1 and",
            "(a eq 1",
            "a eq 1)",
            "a eq 1L5",
            "a eq 1.",
            "a eq 'x",
        ] {
            assert!(check_filter(bad).is_err(), "{bad}");
        }
    }
}
