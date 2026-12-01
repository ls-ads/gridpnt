//! The validator for the CloudWatch Logs Insights query language. (DB-045)
//!
//! The language cannot write, and gridpnt sends it only through StartQuery,
//! with the log groups gridpnt names. The validator still fails closed:
//!
//! - header lines as in `logs`: a `# range` line without a step, and
//!   `-- log groups: <name>, ...`;
//! - the text lexes as Logs Insights: names (`@timestamp`, `a.b`), numbers,
//!   strings in single or double quotes and backquoted names (never with a
//!   backslash before the closing quote, which readers could take
//!   differently), a `/regex/` where a value may stand, operators, brackets,
//!   pipes and `#` comments to the end of a line. `;`, `{`, `}`, `:`,
//!   control characters, Unicode line separators and non-ASCII text outside
//!   quotes are refused;
//! - brackets balance, and no `|` stands inside them (a subquery);
//! - every command is one gridpnt allows (`COMMANDS`). `SOURCE`, `join`,
//!   `lookup`, subqueries and the rest read other log groups or tables, so
//!   they are refused.
//!
//! A `/` opens a regex where a value may stand (at the start, after an
//! operator, `(`, `,` or a word such as `like`) and right after
//! `parse <field>`; after a value it divides.

use super::logs::{self, string_end};
use super::{Kind, Verdict};

/// The commands gridpnt runs, compared without regard to case.
const COMMANDS: &[&str] = &[
    "display",
    "fields",
    "filter",
    "filterindex",
    "where",
    "stats",
    "sort",
    "limit",
    "parse",
    "dedup",
    "pattern",
    "diff",
    "unmask",
    "unnest",
];

/// Words after which a value (so a regex) may stand.
const VALUE_WORDS: &[&str] = &["like", "and", "or", "not", "in", "by", "as"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Name(&'a str),
    Number,
    Str,
    Regex,
    Symbol(&'a str),
}

pub(super) fn classify(text: &str) -> Verdict {
    match check_text(text) {
        Ok(Kind::Read) => Verdict::new(Kind::Read, "read"),
        Ok(kind) => Verdict::new(kind, "nothing to run"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

fn check_text(text: &str) -> Result<Kind, String> {
    let (header, query) = logs::split(text)?;
    if header.range.is_some_and(|r| r.step.is_some()) {
        return Err("a Logs Insights query takes `# range <duration>` without a step".into());
    }
    let tokens = lex(query)?;
    if tokens.is_empty() {
        return Ok(Kind::Empty);
    }
    check(&tokens)?;
    Ok(Kind::Read)
}

fn check(tokens: &[Token]) -> Result<(), &'static str> {
    let mut open: Vec<&str> = Vec::new();
    for token in tokens {
        match *token {
            Token::Symbol(bracket @ ("(" | "[")) => open.push(bracket),
            Token::Symbol(close @ (")" | "]")) => {
                let opened = open.pop().ok_or("a closing bracket has no opening one")?;
                if !matches!((opened, close), ("(", ")") | ("[", "]")) {
                    return Err("brackets do not match");
                }
            }
            Token::Symbol("|") if !open.is_empty() => {
                return Err("a `|` inside brackets would start a subquery, which gridpnt does not run");
            }
            _ => {}
        }
    }
    if !open.is_empty() {
        return Err("a bracket is never closed");
    }
    for command in tokens.split(|t| *t == Token::Symbol("|")) {
        match command.first() {
            Some(Token::Name(name)) if COMMANDS.iter().any(|c| c.eq_ignore_ascii_case(name)) => {}
            Some(_) => {
                return Err(
                    "each command is one of display, fields, filter, filterIndex, where, stats, sort, limit, parse, dedup, pattern, diff, unmask or unnest (gridpnt runs no SOURCE, join, lookup or subquery)",
                );
            }
            None => return Err("a `|` stands where a command belongs"),
        }
    }
    Ok(())
}

/// Whether a `/` after `tokens` opens a regex rather than divides.
fn regex_may_start(tokens: &[Token]) -> bool {
    let command = tokens
        .iter()
        .rposition(|t| *t == Token::Symbol("|"))
        .map_or(tokens, |p| &tokens[p + 1..]);
    if let [Token::Name(word), _field] = command
        && word.eq_ignore_ascii_case("parse")
    {
        return true;
    }
    match tokens.last() {
        None => true,
        Some(Token::Name(word)) => VALUE_WORDS.iter().chain(COMMANDS).any(|w| w.eq_ignore_ascii_case(word)),
        Some(Token::Number | Token::Str | Token::Regex) => false,
        Some(Token::Symbol(symbol)) => !matches!(*symbol, ")" | "]"),
    }
}

/// Just past a regex that opened before `i`. A backslash escapes the next
/// character, `\/` included.
fn regex_end(b: &[u8], mut i: usize) -> Result<usize, &'static str> {
    while let Some(&c) = b.get(i) {
        i += 1;
        match c {
            b'\\' => match b.get(i) {
                Some(b'\n' | b'\r') | None => return Err("unterminated regex"),
                Some(_) => i += 1,
            },
            b'/' => return Ok(i),
            b'\n' | b'\r' => return Err("a regex cannot span lines"),
            _ => {}
        }
    }
    Err("unterminated regex")
}

fn lex(text: &str) -> Result<Vec<Token<'_>>, &'static str> {
    logs::refuse_control_characters(text)?;
    let b = text.as_bytes();
    let mut tokens: Vec<Token> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let c = b[i];
        i += 1;
        let token = match c {
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'#' => {
                i = logs::comment_end(b, i);
                continue;
            }
            b'"' | b'\'' | b'`' => {
                i = string_end(b, i, c, false)?;
                Token::Str
            }
            b'/' if regex_may_start(&tokens) => {
                i = regex_end(b, i)?;
                Token::Regex
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'@' => {
                while b
                    .get(i)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || b"_.@".contains(c))
                {
                    i += 1;
                }
                Token::Name(&text[start..i])
            }
            b'0'..=b'9' => {
                while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'.') {
                    i += 1;
                }
                Token::Number
            }
            b'=' | b'!' | b'<' | b'>' => {
                if matches!(b.get(i), Some(b'=' | b'~')) {
                    i += 1;
                } else if c == b'!' {
                    return Err("`!` stands only in != or !~");
                }
                Token::Symbol(&text[start..i])
            }
            b'|' | b'(' | b')' | b'[' | b']' | b',' | b'+' | b'-' | b'*' | b'/' | b'%' | b'^' => {
                Token::Symbol(&text[start..i])
            }
            b';' => return Err("`;` would end the query; Logs Insights runs one query at a time"),
            _ => return Err("unsupported Logs Insights character; quote text that is not plain ASCII"),
        };
        tokens.push(token);
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slash_divides_after_a_value_and_opens_a_regex_elsewhere() {
        let kinds = |text| lex(text).unwrap();
        assert_eq!(kinds("fields a / b")[2], Token::Symbol("/"));
        assert_eq!(kinds("stats sum(x) / 2")[5], Token::Symbol("/"));
        assert_eq!(kinds("filter m like /a|b/")[3], Token::Regex);
        assert_eq!(kinds("parse @message /(?<x>\\d+)/")[2], Token::Regex);
        assert_eq!(kinds("filter m =~ /a\\/b/ and n")[3], Token::Regex);
    }
}
