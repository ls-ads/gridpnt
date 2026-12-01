//! What the three log query languages share: the lines gridpnt reads at the
//! top of a query before the query itself. (DB-044, DB-045)
//!
//! ```text
//! # range 6h
//! -- log groups: /aws/lambda/api, /aws/lambda/jobs
//! fields @timestamp, @message | sort @timestamp desc
//! ```
//!
//! - `# range <duration> [step <duration>]`, as in PromQL: the query covers
//!   that long a time back from now. Without it Loki and CloudWatch Logs
//!   Insights cover the last hour (Loki's own default), and VictoriaLogs
//!   whatever the query's own `_time` filter says. A step sets how often a
//!   Loki metric query is sampled; the other languages refuse one.
//! - `-- log groups: <name>, ...`: the log groups a CloudWatch Logs Insights
//!   query reads; the other languages refuse it.
//!
//! These lines come first, in either order and each at most once. gridpnt
//! removes them and sends the rest, so the server never reads them. A `#`
//! line that is not a range is the query's own comment and starts the query.

use super::promql::{self, Directive};

/// The most log groups one Logs Insights query may read.
pub const MAX_LOG_GROUPS: usize = 50;

/// What the header lines of a log query asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Header {
    pub range: Option<Directive>,
    pub log_groups: Option<Vec<String>>,
}

/// Split the header lines from `text`: what they ask for, and the query
/// after them (which still holds its own comments).
pub fn split(text: &str) -> Result<(Header, &str), String> {
    let mut header = Header::default();
    let mut rest = text;
    loop {
        let start = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        let end = start.find(['\r', '\n']).unwrap_or(start.len());
        let line = start[..end].trim_end();
        if line.starts_with('#') {
            match promql::directive(line)? {
                Some(_) if header.range.is_some() => return Err("give `# range` only once".into()),
                Some(range) => header.range = Some(range),
                // The query's own comment: the query starts here.
                None => break,
            }
        } else if let Some(after) = line.strip_prefix("--") {
            if header.log_groups.is_some() {
                return Err("give `-- log groups:` only once".into());
            }
            header.log_groups = Some(log_groups(after)?);
        } else {
            break;
        }
        rest = &start[end..];
    }
    Ok((header, rest))
}

/// The names on a `-- log groups:` line, after its `--`.
fn log_groups(line: &str) -> Result<Vec<String>, String> {
    let usage = "gridpnt reads only `-- log groups: <name>, <name>` on a `--` line";
    let line = line.trim();
    let list = line
        .get(..11)
        .filter(|head| head.eq_ignore_ascii_case("log groups:"))
        .map(|_| &line[11..])
        .ok_or(usage)?;
    let mut names: Vec<String> = Vec::new();
    for name in list.split(',').map(str::trim) {
        if !is_log_group_name(name) {
            return Err(format!(
                "`{name}` is not a log group name: 1 to 512 letters, digits and `_ - / . #`"
            ));
        }
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    if names.len() > MAX_LOG_GROUPS {
        return Err(format!(
            "a Logs Insights query reads at most {MAX_LOG_GROUPS} log groups"
        ));
    }
    Ok(names)
}

/// Whether `name` is a CloudWatch log group name: 1 to 512 characters from
/// `A-Z a-z 0-9 _ - / . #`, the API's own rule.
pub fn is_log_group_name(name: &str) -> bool {
    (1..=512).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-/.#".contains(&b))
}

/// Refuse control characters (other than tabs and line breaks) and Unicode
/// line separators anywhere, strings included: readers disagree on them.
pub(super) fn refuse_control_characters(text: &str) -> Result<(), &'static str> {
    if text
        .chars()
        .any(|c| (c.is_control() && !matches!(c, '\t' | '\n' | '\r')) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("unsupported control character or line separator");
    }
    Ok(())
}

/// Just past a `#` comment that started before `i`. It ends at the first
/// line break of either kind, so the guard never reads less of the query
/// than the server does.
pub(super) fn comment_end(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(|c| !matches!(c, b'\n' | b'\r')) {
        i += 1;
    }
    i
}

/// Just past a string that opened with `quote` before `i`. A backslash
/// escapes the character after it. Unless `escapes_quote`, a backslash
/// before the quote itself is refused: one reader would end the string there
/// and another would not. Only a backquoted string spans lines.
pub(super) fn string_end(b: &[u8], mut i: usize, quote: u8, escapes_quote: bool) -> Result<usize, &'static str> {
    while let Some(&c) = b.get(i) {
        i += 1;
        if c == b'\\' {
            match b.get(i) {
                Some(&next) if next == quote && !escapes_quote => {
                    return Err(
                        "a backslash before a closing quote is read differently in different places; use the other quote",
                    );
                }
                Some(b'\n' | b'\r') | None => return Err("unterminated string"),
                Some(_) => i += 1,
            }
        } else if c == quote {
            return Ok(i);
        } else if matches!(c, b'\n' | b'\r') && quote != b'`' {
            return Err("a quoted string cannot span lines");
        }
    }
    Err("unterminated string")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn header_lines_come_first_in_either_order() {
        let (header, rest) = split("-- log groups: a, b/c, a\n# range 6h\nfields x").unwrap();
        assert_eq!(header.log_groups.unwrap(), ["a", "b/c"]);
        assert_eq!(header.range.unwrap().range, Duration::from_secs(6 * 3600));
        assert_eq!(rest.trim(), "fields x");
        // An ordinary comment starts the query, so a range after it is a comment too.
        let (header, rest) = split("# a note\n# range 1h\nup").unwrap();
        assert_eq!(header, Header::default());
        assert!(rest.starts_with("# a note"));
        assert_eq!(split("up").unwrap().1, "up");
        for bad in [
            "-- log group: a\nx",
            "-- note\nx",
            "-- log groups: a b\nx",
            "# range 1h\n# range 2h\nx",
        ] {
            assert!(split(bad).is_err(), "{bad}");
        }
        assert!(is_log_group_name("/aws/lambda/api#1.v2"));
        assert!(!is_log_group_name("a b") && !is_log_group_name("") && !is_log_group_name(&"a".repeat(513)));
    }
}
