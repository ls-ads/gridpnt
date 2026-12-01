//! The lines gridpnt reads at the top of a PromQL or log query, before the
//! query itself (see `guard::logs`): `# range <duration> [step <duration>]`
//! asks for a range query over that long back from now, and in CloudWatch
//! Logs Insights `-- log groups: <name>, ...` names the log groups to read.
//! gridpnt removes them before sending the query, so they are comments to
//! the parsers; this module completes and explains them.

use std::ops::Range;

use crate::lsp::analysis::Statement;
use crate::lsp::complete::match_rank;
use crate::lsp::service::{Completion, CompletionKind, Query};
use crate::lsp::syntax::SyntaxKind;

use super::promql::lexer::describe_duration;

/// Durations offered after `# range`, `step` and in `[...]`.
pub const DURATIONS: &[&str] = &[
    "1m", "5m", "10m", "15m", "30m", "1h", "3h", "6h", "12h", "1d", "2d", "7d",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Range,
    LogGroups,
}

/// One header line, in document offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub kind: Kind,
    pub range: Range<usize>,
}

/// The header lines at the top of `statement`: its leading comments that
/// are `# range` lines (and, when `log_groups`, `-- log groups:` lines),
/// up to the first that is not one. With `first_only`, as PromQL reads
/// it, only the first line can be one.
pub fn headers(statement: &Statement, log_groups: bool, first_only: bool) -> Vec<Header> {
    let mut out = Vec::new();
    for token in statement.tree.tokens(statement.range.start) {
        match token.item.kind {
            SyntaxKind::WHITESPACE => continue,
            SyntaxKind::LINE_COMMENT => {
                let text = token.item.text.trim();
                let kind = if is_range_line(text) {
                    Kind::Range
                } else if log_groups && is_log_groups_line(text) {
                    Kind::LogGroups
                } else {
                    break;
                };
                out.push(Header {
                    kind,
                    range: token.start..token.start + token.item.len(),
                });
                if first_only {
                    break;
                }
            }
            _ => break,
        }
    }
    out
}

/// Whether `text` (a line, trimmed) is a `# range` line.
pub fn is_range_line(text: &str) -> bool {
    text.strip_prefix('#')
        .and_then(|rest| rest.split_whitespace().next())
        .is_some_and(|word| word.eq_ignore_ascii_case("range"))
}

fn is_log_groups_line(text: &str) -> bool {
    text.strip_prefix("--")
        .map(str::trim_start)
        .and_then(|rest| rest.get(..11))
        .is_some_and(|head| head.eq_ignore_ascii_case("log groups:"))
}

/// The header holding `at`, if the cursor is on one.
pub fn header_at(q: &Query<'_>, at: usize, log_groups: bool, first_only: bool) -> Option<Header> {
    let statement = q
        .analysis
        .statements
        .iter()
        .find(|s| s.range.start <= at && at <= s.range.end)?;
    headers(statement, log_groups, first_only)
        .into_iter()
        .find(|h| h.range.start < at && at <= h.range.end)
}

/// Completion on a `# range` line: durations, and `step` after the range
/// when `steps` (a metric query may have one).
pub fn complete_range(line_before_cursor: &str, steps: bool) -> Vec<Completion> {
    let words: Vec<&str> = line_before_cursor.split_whitespace().collect();
    let typing = !line_before_cursor.ends_with(char::is_whitespace);
    let (done, prefix) = if typing {
        (
            &words[..words.len().saturating_sub(1)],
            words.last().copied().unwrap_or(""),
        )
    } else {
        (&words[..], "")
    };
    // `#`, `range` (or `#range`), then a duration, `step`, a duration.
    let after_range = done
        .iter()
        .position(|w| w.trim_start_matches('#').eq_ignore_ascii_case("range"))
        .map(|i| done.len() - i - 1);
    let durations = || durations(prefix);
    match after_range {
        Some(0) => durations(),
        Some(1) if steps => keyword("step", prefix),
        Some(2) if steps && done.last().is_some_and(|w| w.eq_ignore_ascii_case("step")) => durations(),
        _ => Vec::new(),
    }
}

/// Durations matching `prefix`, as completion items.
pub fn durations(prefix: &str) -> Vec<Completion> {
    DURATIONS
        .iter()
        .enumerate()
        .filter_map(|(i, d)| {
            match_rank(d, prefix).map(|_| Completion {
                label: (*d).to_string(),
                kind: CompletionKind::Keyword,
                detail: describe_duration(d).unwrap_or_default(),
                // Shortest first, as they are listed.
                filter_text: None,
                rank: (i as u8).min(30),
                snippet: None,
            })
        })
        .collect()
}

fn keyword(word: &str, prefix: &str) -> Vec<Completion> {
    match_rank(word, prefix)
        .map(|rank| Completion {
            label: word.to_string(),
            kind: CompletionKind::Keyword,
            detail: "how often to sample".into(),
            filter_text: None,
            rank,
            snippet: None,
        })
        .into_iter()
        .collect()
}

/// What a `# range` line asks for, for hover.
pub fn describe_range(line: &str) -> String {
    let words: Vec<&str> = line.trim_start_matches('#').split_whitespace().collect();
    let range = words.get(1).and_then(|d| describe_duration(d));
    let step = words
        .iter()
        .position(|w| w.eq_ignore_ascii_case("step"))
        .and_then(|i| words.get(i + 1))
        .and_then(|d| describe_duration(d));
    let mut out = String::from("**gridpnt** reads this line: ");
    match range {
        Some(range) => out.push_str(&format!("a range query over the last {range}")),
        None => out.push_str("a range query, once the line names how far back (`# range 1h`)"),
    }
    match step {
        Some(step) => out.push_str(&format!(", a point every {step}.")),
        None => out.push('.'),
    }
    out.push_str(" The server never sees it.");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(items: Vec<Completion>) -> Vec<String> {
        items.into_iter().map(|c| c.label).collect()
    }

    #[test]
    fn a_range_line_completes_word_by_word() {
        assert_eq!(labels(complete_range("# range ", true))[..3], ["1m", "5m", "10m"]);
        assert_eq!(labels(complete_range("# range 1", true))[..2], ["1m", "10m"]);
        assert_eq!(labels(complete_range("# range 6h ", true)), ["step"]);
        assert!(complete_range("# range 6h ", false).is_empty());
        assert_eq!(labels(complete_range("# range 6h step ", true)).len(), DURATIONS.len());
        assert!(describe_range("# range 6h step 5m").contains("over the last 6 hours, a point every 5 minutes"));
    }

    #[test]
    fn header_lines_are_told_from_comments() {
        assert!(is_range_line("# RANGE 1h") && is_range_line("#range 1h"));
        assert!(!is_range_line("# rangefinder"));
        assert!(is_log_groups_line("-- LOG GROUPS: a"));
        assert!(!is_log_groups_line("-- a note"));
    }
}
