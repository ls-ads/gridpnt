//! The validator for LogQL, Grafana Loki's query language. (DB-044)
//!
//! LogQL cannot write, and gridpnt sends it only to Loki's query APIs. The
//! validator still fails closed, so text meant for another language, or text
//! Loki could read differently, never runs:
//!
//! - header lines as in `logs`: a `# range` line (with a step only for a
//!   metric query), never log groups;
//! - the text lexes as LogQL: label names, numbers, durations and byte sizes,
//!   strings in double quotes (with Go's escapes) or backquotes, operators,
//!   brackets, pipes and line filters, and `#` comments to the end of a line.
//!   `;`, `@`, `$`, a backslash outside a string, control characters, Unicode
//!   line separators and other non-ASCII text outside strings are refused;
//! - brackets balance;
//! - the query starts with a stream selector (a log query) or with a
//!   function, an aggregation or `(` (a metric query), and a selector stands
//!   only there or as a function's argument;
//! - a selector holds only label matchers (`name op "value"`);
//! - every `|` is followed by a stage gridpnt knows or by a label filter, and
//!   every line filter by a string.

use super::logs::{self, string_end};
use super::{Kind, Verdict};

/// Functions and aggregations a metric query may start with.
const FUNCTIONS: &[&str] = &[
    "rate",
    "rate_counter",
    "count_over_time",
    "bytes_rate",
    "bytes_over_time",
    "absent_over_time",
    "sum_over_time",
    "avg_over_time",
    "max_over_time",
    "min_over_time",
    "first_over_time",
    "last_over_time",
    "stdvar_over_time",
    "stddev_over_time",
    "quantile_over_time",
    "sum",
    "avg",
    "min",
    "max",
    "stddev",
    "stdvar",
    "count",
    "topk",
    "bottomk",
    "sort",
    "sort_desc",
    "approx_topk",
    "vector",
    "label_replace",
];

/// Pipeline stages that may follow `|` (a label filter may too).
const STAGES: &[&str] = &[
    "json",
    "logfmt",
    "regexp",
    "pattern",
    "unpack",
    "line_format",
    "label_format",
    "drop",
    "keep",
    "decolorize",
    "unwrap",
];

/// The only flags LogQL has, both for `logfmt`.
const FLAGS: &[&str] = &["--strict", "--keep-empty"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Name(&'a str),
    Number,
    Str,
    Flag,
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
    if header.log_groups.is_some() {
        return Err("only CloudWatch Logs Insights queries name log groups".into());
    }
    let tokens = lex(query)?;
    let Some(first) = tokens.first() else {
        return Ok(Kind::Empty);
    };
    check(&tokens)?;
    if *first == Token::Symbol("{") && header.range.is_some_and(|r| r.step.is_some()) {
        return Err("a step applies only to metric queries; a log query takes `# range <duration>`".into());
    }
    Ok(Kind::Read)
}

/// Whether `text` (which the guard allowed) is a log query, one that starts
/// with a stream selector, rather than a metric query.
pub fn is_log_query(text: &str) -> bool {
    let Ok((_, query)) = logs::split(text) else {
        return false;
    };
    lex(query).is_ok_and(|tokens| tokens.first() == Some(&Token::Symbol("{")))
}

/// Whether `text` asks Loki to name labels after what the log lines hold:
/// `json` or `logfmt` with no list of what to extract, or `unpack`. Those
/// names are data, so privacy mode shows positional names instead. (D-024)
/// Text that cannot be read counts as doing so.
pub fn names_labels_from_lines(text: &str) -> bool {
    let Ok((_, query)) = logs::split(text) else {
        return true;
    };
    let Ok(tokens) = lex(query) else {
        return true;
    };
    (0..tokens.len()).any(|i| {
        if tokens[i] != Token::Symbol("|") {
            return false;
        }
        match tokens.get(i + 1) {
            Some(Token::Name(stage)) if stage.eq_ignore_ascii_case("unpack") => true,
            Some(Token::Name(stage)) if stage.eq_ignore_ascii_case("json") || stage.eq_ignore_ascii_case("logfmt") => {
                // With a list, the names are the ones the query writes.
                let after = tokens[i + 2..].iter().find(|t| **t != Token::Flag);
                !matches!(after, Some(Token::Name(_)))
            }
            _ => false,
        }
    })
}

/// Whether `name` is a plain LogQL label name, the only kind gridpnt puts
/// in a selector or in a request path.
pub fn is_label_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_comparison(token: Option<&Token>) -> bool {
    matches!(
        token,
        Some(Token::Symbol("=" | "==" | "!=" | "=~" | "!~" | ">" | ">=" | "<" | "<="))
    )
}

/// What a stream selector holds: `name op "value"`, comma separated.
fn matchers(inner: &[Token]) -> Result<(), &'static str> {
    let usage = "a stream selector holds only label matchers such as app=\"api\"";
    if inner.is_empty() {
        return Err(usage);
    }
    for part in inner.split(|t| *t == Token::Symbol(",")) {
        if !matches!(
            part,
            [Token::Name(_), Token::Symbol("=" | "!=" | "=~" | "!~"), Token::Str]
        ) {
            return Err(usage);
        }
    }
    Ok(())
}

fn check(tokens: &[Token]) -> Result<(), &'static str> {
    let starts = match tokens[0] {
        Token::Symbol("{" | "(") => true,
        Token::Name(name) => FUNCTIONS.iter().any(|f| f.eq_ignore_ascii_case(name)),
        _ => false,
    };
    if !starts {
        return Err(
            "a LogQL query starts with a stream selector such as {app=\"api\"}, or a function such as rate(...)",
        );
    }
    let mut open: Vec<&str> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let next = tokens.get(i + 1);
        match *token {
            Token::Symbol("{") => {
                if i > 0 && !matches!(tokens[i - 1], Token::Symbol("(" | ",")) {
                    return Err("a stream selector starts the query or a function's argument");
                }
                let end = tokens[i + 1..]
                    .iter()
                    .position(|t| matches!(t, Token::Symbol("{" | "}" | "(" | ")" | "[" | "]")))
                    .map(|p| i + 1 + p)
                    .ok_or("a bracket is never closed")?;
                if tokens[end] != Token::Symbol("}") {
                    return Err("a stream selector holds only label matchers such as app=\"api\"");
                }
                matchers(&tokens[i + 1..end])?;
                open.push("{");
            }
            Token::Symbol(bracket @ ("(" | "[")) => open.push(bracket),
            Token::Symbol(close @ (")" | "]" | "}")) => {
                let opened = open.pop().ok_or("a closing bracket has no opening one")?;
                if !matches!((opened, close), ("(", ")") | ("[", "]") | ("{", "}")) {
                    return Err("brackets do not match");
                }
            }
            Token::Symbol("|") => {
                let stage = match next {
                    Some(Token::Name(name)) => {
                        STAGES.iter().any(|s| s.eq_ignore_ascii_case(name)) || is_comparison(tokens.get(i + 2))
                    }
                    Some(Token::Symbol("(")) => true,
                    _ => false,
                };
                if !stage {
                    return Err(
                        "after `|` comes a stage such as json, logfmt, line_format or keep, or a label filter such as status >= 500",
                    );
                }
            }
            Token::Symbol("|=" | "|~" | "|>" | "!~" | "!>") => {
                let ip = next == Some(&Token::Name("ip")) && tokens.get(i + 2) == Some(&Token::Symbol("("));
                if !(next == Some(&Token::Str) || ip) {
                    return Err("a line filter takes a string, such as |= \"error\"");
                }
            }
            _ => {}
        }
    }
    if !open.is_empty() {
        return Err("a bracket is never closed");
    }
    match tokens.last() {
        Some(Token::Symbol(s)) if !matches!(*s, ")" | "]" | "}") => Err("the query is not finished"),
        _ => Ok(()),
    }
}

fn lex(text: &str) -> Result<Vec<Token<'_>>, &'static str> {
    logs::refuse_control_characters(text)?;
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
                i = logs::comment_end(b, i);
                continue;
            }
            b'"' => {
                i = string_end(b, i, c, true)?;
                Token::Str
            }
            b'`' => {
                i = string_end(b, i, c, false)?;
                Token::Str
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
                    i += 1;
                }
                Token::Name(&text[start..i])
            }
            b'0'..=b'9' | b'.' if c != b'.' || b.get(i).is_some_and(u8::is_ascii_digit) => {
                while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'.') {
                    i += 1;
                }
                // An exponent with a sign, such as 1e+3.
                if matches!(b.get(i), Some(b'+' | b'-'))
                    && matches!(b[i - 1], b'e' | b'E')
                    && b.get(i + 1).is_some_and(u8::is_ascii_digit)
                {
                    i += 1;
                    while b.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                }
                if !is_number(&text[start..i]) {
                    return Err("not a LogQL number, duration or byte size");
                }
                Token::Number
            }
            b'-' if b.get(i) == Some(&b'-') && b.get(i + 1).is_some_and(u8::is_ascii_alphabetic) => {
                i += 1;
                while b.get(i).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'-') {
                    i += 1;
                }
                if !FLAGS.contains(&&text[start..i]) {
                    return Err("LogQL's only flags are logfmt's --strict and --keep-empty");
                }
                Token::Flag
            }
            b'|' | b'!' => {
                if matches!(b.get(i), Some(b'=' | b'~' | b'>')) {
                    i += 1;
                } else if c == b'!' {
                    return Err("`!` stands only in !=, !~ or !>");
                }
                Token::Symbol(&text[start..i])
            }
            b'=' | b'<' | b'>' => {
                if b.get(i) == Some(&b'=') || (c == b'=' && b.get(i) == Some(&b'~')) {
                    i += 1;
                }
                Token::Symbol(&text[start..i])
            }
            b'{' | b'}' | b'(' | b')' | b'[' | b']' | b',' | b'+' | b'-' | b'*' | b'/' | b'%' | b'^' => {
                Token::Symbol(&text[start..i])
            }
            b';' => return Err("`;` would end the query; LogQL runs one query at a time"),
            _ => return Err("unsupported LogQL character; quote text that is not plain ASCII"),
        };
        tokens.push(token);
    }
    Ok(tokens)
}

/// A number (`0.99`, `1e3`), a duration (`5m`, `1h30m`, `1.5s`) or a byte
/// size (`10KB`, `1.5MiB`).
fn is_number(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let plain = |s: &str| {
        let (mantissa, exponent) = s.split_once('e').unwrap_or((s, "0"));
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        decimal(mantissa) && !exponent.is_empty() && exponent.bytes().all(|b| b.is_ascii_digit())
    };
    let size = [
        "kib", "mib", "gib", "tib", "pib", "eib", "kb", "mb", "gb", "tb", "pb", "eb", "b",
    ]
    .iter()
    .any(|unit| text.strip_suffix(unit).is_some_and(decimal));
    plain(&text) || size || duration(&text)
}

/// Digits with at most one decimal point.
fn decimal(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().filter(|b| *b == b'.').count() <= 1
        && text.bytes().any(|b| b.is_ascii_digit())
        && text.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// One or more `<number><unit>` parts, as Go and Prometheus write durations.
fn duration(mut text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    while !text.is_empty() {
        let digits = text
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(text.len());
        if !decimal(&text[..digits]) {
            return false;
        }
        let rest = &text[digits..];
        // `ms` comes before `m` and `s`, so it is matched whole.
        let Some(unit) = ["ns", "us", "ms", "s", "m", "h", "d", "w", "y"]
            .iter()
            .find(|u| rest.starts_with(**u))
        else {
            return false;
        };
        text = &rest[unit.len()..];
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_durations_and_sizes_lex_strictly() {
        for good in [
            "1", "0.99", "1e3", "1e+3", "5m", "1h30m", "1.5s", "250ms", "10KB", "1.5MiB", "20b",
        ] {
            assert!(lex(good).is_ok(), "{good}");
        }
        for bad in ["5x", "1..2", "10KBs", "1h3", "0x1f"] {
            assert!(lex(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn log_queries_and_names_from_lines_are_told_apart() {
        assert!(is_log_query("# range 1h\n{app=\"api\"} |= \"x\""));
        assert!(!is_log_query("rate({app=\"api\"}[5m])"));
        for text in [
            "{app=\"api\"} | json",
            "{app=\"api\"} | logfmt --strict | level=\"error\"",
            "sum(count_over_time({app=\"api\"} | json [1m]))",
            "{app=\"api\"} | unpack",
            "{app=\"unterminated}",
        ] {
            assert!(names_labels_from_lines(text), "{text}");
        }
        for text in [
            "{app=\"api\"}",
            "{app=\"api\"} | json level=\"lvl\"",
            "{app=\"api\"} | logfmt --strict level, msg",
            "{app=\"api\"} | regexp `(?P<ip>\\S+)`",
            "{app=\"api\"} |= \"| json\"",
        ] {
            assert!(!names_labels_from_lines(text), "{text}");
        }
        assert!(is_label_name("service_name") && is_label_name("_x1"));
        assert!(!is_label_name("1x") && !is_label_name("a.b") && !is_label_name("../x") && !is_label_name(""));
    }
}
