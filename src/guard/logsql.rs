//! The validator for LogsQL, VictoriaLogs' query language. (DB-044)
//!
//! LogsQL cannot write (even its `delete` pipe only drops fields from the
//! results), and gridpnt sends it only to `/select/logsql/query`. The
//! validator still fails closed:
//!
//! - header lines as in `logs`: a `# range` line without a step, never log
//!   groups;
//! - the text lexes as LogsQL: words, phrases in double quotes (with Go's
//!   escapes), single quotes or backquotes (never with a backslash before
//!   the closing quote, which readers could take differently), brackets,
//!   pipes and `#` comments to the end of a line. `;`, a backslash outside
//!   quotes, control characters, Unicode line separators and other non-ASCII
//!   text outside quotes are refused;
//! - brackets balance, a `(` or `[` closing with either, as `_time:[a, b)`
//!   does;
//! - a stream filter `{...}` holds only label matchers;
//! - the query starts with a filter, and not with an SQL word, which LogsQL
//!   would quietly search the logs for (quote a word to search for it);
//! - a function among the filters is one of LogsQL's filters;
//! - every `|` is followed by one of LogsQL's documented pipes.

use super::logs::{self, string_end};
use super::{Kind, Verdict};

/// Words that start a statement in SQL (or Cypher). LogsQL (and Splunk's
/// search) would read them as words to search for, so a query starting
/// with one is refused.
pub(super) const OTHER_LANGUAGES: &[&str] = &[
    "select", "insert", "update", "delete", "drop", "create", "alter", "truncate", "grant", "revoke", "merge", "with",
    "show", "describe", "explain", "use", "set", "call", "exec", "execute", "upsert", "begin", "commit", "rollback",
    "match",
];

/// Filters written as calls, such as `in(...)` or `range(...)`.
const FILTERS: &[&str] = &[
    "i",
    "in",
    "seq",
    "re",
    "exact",
    "range",
    "ipv4_range",
    "ipv6_range",
    "string_range",
    "len_range",
    "value_type",
    "eq_field",
    "le_field",
    "lt_field",
    "contains_all",
    "contains_any",
    "contains_common_case",
    "equals_common_case",
    "json_array_contains_any",
    "pattern_match",
    "pattern_match_full",
    "pattern_match_prefix",
    "pattern_match_suffix",
    "options",
    "and",
    "or",
    "not",
];

/// LogsQL's pipes and their aliases.
const PIPES: &[&str] = &[
    "block_stats",
    "blocks_count",
    "coalesce",
    "collapse_nums",
    "copy",
    "cp",
    "decolorize",
    "delete",
    "del",
    "rm",
    "drop",
    "drop_empty_fields",
    "extract",
    "extract_regexp",
    "facets",
    "field_names",
    "field_values",
    "fields",
    "keep",
    "filter",
    "where",
    "first",
    "format",
    "generate_sequence",
    "hash",
    "join",
    "json_array_concat",
    "json_array_len",
    "last",
    "len",
    "limit",
    "head",
    "math",
    "eval",
    "offset",
    "skip",
    "pack_json",
    "pack_logfmt",
    "query_stats",
    "rename",
    "mv",
    "replace",
    "replace_regexp",
    "running_stats",
    "sample",
    "set_stream_fields",
    "sort",
    "split",
    "stats",
    "stream_context",
    "time_add",
    "top",
    "total_stats",
    "union",
    "uniq",
    "unpack_json",
    "unpack_logfmt",
    "unpack_syslog",
    "unpack_words",
    "unroll",
];

/// Pipes that name fields after what the logs hold, unless given `fields (...)`.
const UNPACKS: &[&str] = &["unpack_json", "unpack_logfmt", "unpack_syslog"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Word(&'a str),
    /// A word right before `(`, as in `in(...)`; the `(` follows on its own.
    Call(&'a str),
    Str,
    Symbol(u8),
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
    if header.range.is_some_and(|r| r.step.is_some()) {
        return Err("a LogsQL query takes `# range <duration>` without a step".into());
    }
    let tokens = lex(query)?;
    if tokens.is_empty() {
        return Ok(Kind::Empty);
    }
    check(&tokens)?;
    Ok(Kind::Read)
}

/// Whether `text` asks VictoriaLogs to name fields after what the logs
/// hold: `unpack_json`, `unpack_logfmt` or `unpack_syslog` with no
/// `fields (...)` list. Those names are data, so privacy mode shows
/// positional names instead. (D-024) Text that cannot be read counts as
/// doing so.
pub fn names_fields_from_data(text: &str) -> bool {
    let Ok((_, query)) = logs::split(text) else {
        return true;
    };
    let Ok(tokens) = lex(query) else {
        return true;
    };
    let mut stages = tokens.split(|t| *t == Token::Symbol(b'|'));
    stages.next();
    stages.any(|stage| {
        let unpacks =
            matches!(stage.first(), Some(Token::Word(p)) if UNPACKS.iter().any(|u| u.eq_ignore_ascii_case(p)));
        let listed = stage.windows(2).any(|pair| {
            matches!(pair, [Token::Word(w) | Token::Call(w), Token::Symbol(b'(')] if w.eq_ignore_ascii_case("fields"))
        });
        unpacks && !listed
    })
}

fn check(tokens: &[Token]) -> Result<(), &'static str> {
    match tokens[0] {
        Token::Word(word) | Token::Call(word) if OTHER_LANGUAGES.iter().any(|w| w.eq_ignore_ascii_case(word)) => {
            return Err(
                "this reads like SQL, and LogsQL would search the logs for the word; quote a word to search for it",
            );
        }
        Token::Symbol(b'|') => return Err("a LogsQL query starts with a filter; `*` matches every log"),
        _ => {}
    }
    // Each open bracket: `(` for both `(` and `[`, which close each other.
    let mut open: Vec<u8> = Vec::new();
    // Whether a pipe has been met outside brackets: the filters are before it.
    let mut piped = false;
    for (i, token) in tokens.iter().enumerate() {
        match *token {
            Token::Symbol(b'(' | b'[') => open.push(b'('),
            Token::Symbol(b'{') => {
                // A stream filter holds `label op "value"` (or `label in (...)`).
                let inside = tokens[i + 1..]
                    .iter()
                    .take_while(|t| **t != Token::Symbol(b'}'))
                    .any(|t| matches!(t, Token::Symbol(b':' | b'|' | b'{' | b'[' | b']')));
                if inside {
                    return Err("a stream filter holds only label matchers such as {app=\"nginx\"}");
                }
                open.push(b'{');
            }
            Token::Symbol(b')' | b']') => {
                if open.pop() != Some(b'(') {
                    return Err("brackets do not match");
                }
            }
            Token::Symbol(b'}') => {
                if open.pop() != Some(b'{') {
                    return Err("brackets do not match");
                }
            }
            Token::Symbol(b'|') => {
                piped |= open.is_empty();
                let known = matches!(tokens.get(i + 1),
                    Some(Token::Word(pipe) | Token::Call(pipe)) if PIPES.iter().any(|p| p.eq_ignore_ascii_case(pipe)));
                if !known {
                    return Err("after `|` comes one of LogsQL's pipes, such as fields, stats, sort or limit");
                }
            }
            Token::Call(name) if open.is_empty() && !piped && !FILTERS.iter().any(|f| f.eq_ignore_ascii_case(name)) => {
                return Err("not one of LogsQL's filters, such as in(...), range(...) or i(...)");
            }
            _ => {}
        }
    }
    if !open.is_empty() {
        return Err("a bracket is never closed");
    }
    Ok(())
}

/// Whether `c` belongs in an unquoted LogsQL word.
fn is_word_byte(c: u8) -> bool {
    c.is_ascii_graphic() && !b"\"'`#()[]{},|:=!~<>*;\\".contains(&c)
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
            b'\'' | b'`' => {
                i = string_end(b, i, c, false)?;
                Token::Str
            }
            b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b'|' | b':' | b'=' | b'!' | b'~' | b'<' | b'>' | b'*' => {
                Token::Symbol(c)
            }
            b';' => return Err("`;` would end the query; LogsQL runs one query at a time"),
            b'\\' => return Err("a backslash stands only inside quotes"),
            c if is_word_byte(c) => {
                while b.get(i).is_some_and(|c| is_word_byte(*c)) {
                    i += 1;
                }
                let word = &text[start..i];
                if b.get(i) == Some(&b'(') {
                    Token::Call(word)
                } else {
                    Token::Word(word)
                }
            }
            _ => return Err("unsupported LogsQL character; quote words that are not plain ASCII"),
        };
        tokens.push(token);
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacking_without_a_field_list_names_fields_from_data() {
        for text in [
            "error | unpack_json",
            "* | unpack_logfmt from _msg | stats count() by (level)",
            "error | unpack_syslog",
            "error | unpack_json fields",
            "\"unterminated",
        ] {
            assert!(names_fields_from_data(text), "{text}");
        }
        for text in [
            "error",
            "error | unpack_json fields (level, msg)",
            "error | unpack_logfmt from _msg fields(a)",
            "\"| unpack_json\"",
            "error | fields a | unpack_words from _msg",
        ] {
            assert!(!names_fields_from_data(text), "{text}");
        }
    }
}
