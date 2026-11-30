//! The validator for PromQL, spoken by Prometheus and VictoriaMetrics.
//! (DB-033, D-035)
//!
//! Nothing in PromQL writes, and gridpnt sends it only to the query APIs.
//! The validator still fails closed, so text meant for another language, or
//! text a server could read differently, never runs:
//!
//! - the text lexes as PromQL: names, numbers, durations, three kinds of
//!   strings, operators and brackets, with `#` comments to the end of a line;
//! - brackets balance;
//! - two operands never stand side by side (`up up`, `SELECT * FROM t`), a
//!   `(` follows only a function name or an aggregation's label list, a `{`
//!   only a metric name, a duration only `[` or `offset`, and the text never
//!   ends on an operator;
//! - a first line `# range <duration> [step <duration>]` asks for a range
//!   query ending now; any other `#` line is a comment.

use std::time::Duration;

use super::{Kind, Verdict};

/// Words that modify an expression or join two: never operands.
const MODIFIERS: &[&str] = &[
    "by",
    "without",
    "on",
    "ignoring",
    "group_left",
    "group_right",
    "bool",
    "offset",
];
const WORD_OPERATORS: &[&str] = &["and", "or", "unless", "atan2"];
/// Modifiers whose `(...)` holds label names, after which an operand follows.
const LABEL_LISTS: &[&str] = &["by", "without", "on", "ignoring", "group_left", "group_right"];

/// A range query: `range` back from now, every `step` (Prometheus picks a
/// step when it is not given).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Directive {
    pub range: Duration,
    pub step: Option<Duration>,
}

/// The `# range <duration> [step <duration>]` line that may open `text`.
pub fn directive(text: &str) -> Result<Option<Directive>, String> {
    let first = text.trim_start().lines().next().unwrap_or("");
    let Some(comment) = first.trim().strip_prefix('#') else {
        return Ok(None);
    };
    let words: Vec<&str> = comment.split_whitespace().collect();
    if !words.first().is_some_and(|w| w.eq_ignore_ascii_case("range")) {
        return Ok(None);
    }
    let usage = "a range query starts `# range <duration>` or `# range <duration> step <duration>`";
    let range = words.get(1).and_then(|d| duration(d)).ok_or(usage)?;
    let step = match &words[2..] {
        [] => None,
        [word, step] if word.eq_ignore_ascii_case("step") => Some(duration(step).ok_or(usage)?),
        _ => return Err(usage.into()),
    };
    Ok(Some(Directive { range, step }))
}

/// A PromQL duration such as `5m` or `1h30m`; never zero.
pub fn duration(text: &str) -> Option<Duration> {
    let mut total: u64 = 0;
    let mut rest = text.to_ascii_lowercase();
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        if digits == 0 {
            return None;
        }
        let number: u64 = rest[..digits].parse().ok()?;
        let after = &rest[digits..];
        let (unit, millis) = ["ms", "s", "m", "h", "d", "w", "y"]
            .iter()
            .zip([1, 1000, 60_000, 3_600_000, 86_400_000, 604_800_000, 31_536_000_000u64])
            .find(|(u, _)| after.starts_with(**u) && !(**u == "m" && after.starts_with("ms")))?;
        total = total.checked_add(number.checked_mul(millis)?)?;
        rest = after[unit.len()..].to_string();
    }
    (total > 0).then(|| Duration::from_millis(total))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Ident(&'a str),
    Number,
    Duration,
    Str,
    Symbol(&'a str),
}

pub(super) fn classify(text: &str) -> Verdict {
    if let Err(reason) = directive(text) {
        return Verdict::new(Kind::Unknown, reason);
    }
    let tokens = match lex(text) {
        Ok(tokens) => tokens,
        Err(reason) => return Verdict::new(Kind::Unknown, reason),
    };
    if tokens.is_empty() {
        return Verdict::new(Kind::Empty, "nothing to run");
    }
    match check(&tokens) {
        Ok(()) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

fn is_word(token: &Token, list: &[&str]) -> bool {
    matches!(token, Token::Ident(w) if list.iter().any(|k| k.eq_ignore_ascii_case(w)))
}

fn is_operator(token: &Token) -> bool {
    match token {
        Token::Symbol(s) => matches!(
            *s,
            "+" | "-" | "*" | "/" | "%" | "^" | "==" | "!=" | ">" | "<" | ">=" | "<=" | "=~" | "!~" | "="
        ),
        other => is_word(other, WORD_OPERATORS),
    }
}

/// A name, number, duration or string: something an expression is made of.
fn is_operand(token: &Token) -> bool {
    match token {
        Token::Ident(_) => !is_word(token, MODIFIERS) && !is_word(token, WORD_OPERATORS),
        Token::Number | Token::Duration | Token::Str => true,
        Token::Symbol(_) => false,
    }
}

/// What `{...}` may hold: label matchers (`name op "value"`, comma
/// separated) or a quoted metric name (Prometheus 3).
fn matchers(inner: &[Token]) -> Result<(), &'static str> {
    for part in inner.split(|t| *t == Token::Symbol(",")) {
        let ok = match part {
            [] | [Token::Str] => true,
            [Token::Ident(_) | Token::Str, Token::Symbol(op), Token::Str] => matches!(*op, "=" | "!=" | "=~" | "!~"),
            _ => false,
        };
        if !ok {
            return Err("`{...}` holds only label matchers such as job=\"api\"");
        }
    }
    Ok(())
}

/// What `[...]` may hold: a range (`5m`) or a subquery (`30m:` or `30m:1m`).
fn range(inner: &[Token]) -> Result<(), &'static str> {
    match inner {
        [Token::Duration] | [Token::Duration, Token::Symbol(":")] => Ok(()),
        [Token::Duration, Token::Symbol(":"), Token::Duration] => Ok(()),
        _ => Err("`[...]` holds only a duration, or a subquery such as 30m:1m"),
    }
}

/// A check for what one kind of bracket holds.
type Inside = fn(&[Token]) -> Result<(), &'static str>;

/// Check the flat contents of every `{...}` and `[...]`.
fn insides(tokens: &[Token]) -> Result<(), &'static str> {
    for (i, token) in tokens.iter().enumerate() {
        let (close, check): (&str, Inside) = match token {
            Token::Symbol("{") => ("}", matchers),
            Token::Symbol("[") => ("]", range),
            _ => continue,
        };
        let end = tokens[i + 1..]
            .iter()
            .position(|t| matches!(t, Token::Symbol("(" | ")" | "[" | "]" | "{" | "}")))
            .map(|p| i + 1 + p)
            .ok_or("a bracket is never closed")?;
        if tokens[end] != Token::Symbol(close) {
            return Err("brackets do not match");
        }
        check(&tokens[i + 1..end])?;
    }
    Ok(())
}

fn check(tokens: &[Token]) -> Result<(), &'static str> {
    insides(tokens)?;
    // Each open bracket, and whether it is a modifier's label list.
    let mut open: Vec<(&str, bool)> = Vec::new();
    // Whether the previous token ended an operand.
    let mut after_operand = false;
    let mut previous: Option<&Token> = None;
    for token in tokens {
        let inside_range = open.last().is_some_and(|(b, _)| *b == "[");
        match token {
            Token::Duration if !(inside_range || previous.is_some_and(|p| is_word(p, &["offset"]))) => {
                return Err("a duration belongs inside [...] or after offset");
            }
            t if is_operand(t) && after_operand => return Err("two operands side by side"),
            Token::Symbol("(") if after_operand && !matches!(previous, Some(Token::Ident(_))) => {
                return Err("`(` follows only a function name or a label list");
            }
            Token::Symbol("{") if after_operand && !matches!(previous, Some(Token::Ident(_))) => {
                return Err("`{` follows only a metric name");
            }
            Token::Symbol("[") if !after_operand || matches!(previous, Some(Token::Symbol("]"))) => {
                return Err("`[` follows only a selector or an expression in brackets");
            }
            t if is_operator(t) && !after_operand && !matches!(t, Token::Symbol("+" | "-")) => {
                return Err("an operator needs an operand before it");
            }
            _ => {}
        }
        let label_list = previous.is_some_and(|p| is_word(p, LABEL_LISTS));
        after_operand = match token {
            Token::Symbol(b @ ("(" | "[" | "{")) => {
                open.push((b, *b == "(" && label_list));
                false
            }
            Token::Symbol(close @ (")" | "]" | "}")) => {
                let (opened, list) = open.pop().ok_or("a closing bracket has no opening one")?;
                if !matches!((opened, *close), ("(", ")") | ("[", "]") | ("{", "}")) {
                    return Err("brackets do not match");
                }
                // `by (job)` is followed by an operand; `rate(x)` ends one.
                !list
            }
            t => is_operand(t),
        };
        previous = Some(token);
    }
    if !open.is_empty() {
        return Err("a bracket is never closed");
    }
    match previous {
        Some(t) if is_operator(t) || is_word(t, MODIFIERS) => Err("the expression ends on an operator"),
        Some(Token::Symbol("," | "@" | ":")) => Err("the expression is not finished"),
        _ => Ok(()),
    }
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
            b'#' => {
                while b.get(i).is_some_and(|c| *c != b'\n') {
                    i += 1;
                }
                continue;
            }
            b'"' | b'\'' => {
                i = string_end(b, i, c, true).ok_or("unterminated PromQL string")?;
                Token::Str
            }
            b'`' => {
                i = string_end(b, i, c, false).ok_or("unterminated PromQL string")?;
                Token::Str
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b':' if c != b':' || is_name_start(b.get(i)) => {
                while b
                    .get(i)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b':')
                {
                    i += 1;
                }
                Token::Ident(&text[start..i])
            }
            b'0'..=b'9' | b'.' if c != b'.' || b.get(i).is_some_and(u8::is_ascii_digit) => {
                if c == b'0' && matches!(b.get(i), Some(b'x' | b'X')) {
                    i += 1;
                    while b.get(i).is_some_and(u8::is_ascii_hexdigit) {
                        i += 1;
                    }
                    Token::Number
                } else {
                    while b.get(i).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                        i += 1;
                    }
                    if b.get(i).is_some_and(u8::is_ascii_alphabetic) {
                        // An exponent, or a duration such as 5m or 1h30m.
                        if matches!(b.get(i), Some(b'e' | b'E'))
                            && b.get(i + 1)
                                .is_some_and(|c| c.is_ascii_digit() || *c == b'+' || *c == b'-')
                        {
                            i += 2;
                            while b.get(i).is_some_and(u8::is_ascii_digit) {
                                i += 1;
                            }
                            Token::Number
                        } else {
                            while b.get(i).is_some_and(u8::is_ascii_alphanumeric) {
                                i += 1;
                            }
                            duration(&text[start..i]).ok_or("not a PromQL number or duration")?;
                            Token::Duration
                        }
                    } else {
                        Token::Number
                    }
                }
            }
            b'=' | b'!' | b'<' | b'>' => {
                if matches!(b.get(i), Some(b'=' | b'~')) {
                    i += 1;
                } else if c == b'!' {
                    return Err("`!` stands only in != or !~");
                }
                Token::Symbol(&text[start..i])
            }
            b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b':' | b'@' | b'+' | b'-' | b'*' | b'/' | b'%' | b'^' => {
                Token::Symbol(&text[start..i])
            }
            _ => return Err("unsupported PromQL character; quote names that are not plain ASCII"),
        };
        tokens.push(token);
    }
    Ok(tokens)
}

fn is_name_start(next: Option<&u8>) -> bool {
    next.is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_' || *c == b':')
}

/// The index just past a string that started before `i`. Double- and
/// single-quoted strings take backslash escapes; backquoted ones do not.
fn string_end(b: &[u8], mut i: usize, quote: u8, escapes: bool) -> Option<usize> {
    while let Some(&c) = b.get(i) {
        i += 1;
        if escapes && c == b'\\' {
            i += 1;
        } else if c == quote {
            return Some(i);
        } else if c == b'\n' && quote != b'`' {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_directives_parse_strictly() {
        assert_eq!(duration("1h30m"), Some(Duration::from_secs(5400)));
        assert_eq!(duration("250ms"), Some(Duration::from_millis(250)));
        assert_eq!(duration("0s"), None);
        assert_eq!(duration("5"), None);
        assert_eq!(duration("m5"), None);
        let parsed = directive("# range 1h step 1m\nup").unwrap().unwrap();
        assert_eq!(parsed.range, Duration::from_secs(3600));
        assert_eq!(parsed.step, Some(Duration::from_secs(60)));
        assert_eq!(directive("# a note\nup").unwrap(), None);
        assert_eq!(directive("up").unwrap(), None);
        assert!(directive("# range\nup").is_err());
    }
}
