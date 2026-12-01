//! How LogsQL is laid out.
//!
//! Whitespace means something in LogsQL: `err*` is a prefix but `err *` is
//! two filters, and `in(...)` is a filter call but `in (...)` a word and a
//! group (the guard reads them apart too). So the layout never joins what
//! the author kept apart, nor parts what they wrote together, except where
//! LogsQL cannot tell the difference:
//!
//! - nothing inside brackets next to them, nothing before a comma, one
//!   space after it, and one space on each side of `|`;
//! - any run of spaces and line breaks elsewhere becomes one space;
//! - a query longer than 100 characters puts each pipe on a line of its
//!   own, starting with `|`, as VictoriaLogs' examples write them; pipes
//!   inside a subquery stay on its line.
//!
//! Comments stay where they were, header lines (`# range`) first.

use std::cell::Cell;

use crate::lsp::text::kinds::{
    CLAUSE, COMMA, L_BRACE, L_BRACKET, L_PAREN, PIPE, PIPELINE, R_BRACE, R_BRACKET, R_PAREN,
};
use crate::lsp::text::printer::{Flat, Gap, Style};

/// How long a query may be on one line.
const WIDTH: usize = 100;

pub struct LogsQlStyle {
    /// Whether the query's own pipes each start a line.
    broken: Cell<bool>,
}

impl LogsQlStyle {
    pub fn new() -> Self {
        LogsQlStyle {
            broken: Cell::new(false),
        }
    }

    fn inline(&self, flat: &Flat<'_>, i: usize) -> Gap {
        let (before, here) = (flat.kind(i - 1), flat.kind(i));
        if here == PIPE || before == PIPE {
            return Gap::Space;
        }
        if matches!(here, COMMA | R_PAREN | R_BRACKET | R_BRACE) || matches!(before, L_PAREN | L_BRACKET | L_BRACE) {
            return Gap::Glue;
        }
        if before == COMMA {
            return Gap::Space;
        }
        if flat.tokens[i].spaced { Gap::Space } else { Gap::Glue }
    }

    /// Whether token `i` is the `|` of one of the query's own pipes (not a
    /// subquery's).
    fn starts_pipe(&self, flat: &Flat<'_>, i: usize) -> bool {
        if flat.kind(i) != PIPE {
            return false;
        }
        let clause = flat.tokens[i].node;
        let info = &flat.nodes[clause];
        info.kind == CLAUSE
            && info.first() == Some(i)
            && info.parent.is_some_and(|p| {
                flat.nodes[p].kind == PIPELINE && flat.nodes[p].parent.is_some_and(|q| flat.nodes[q].parent.is_none())
            })
    }
}

impl Default for LogsQlStyle {
    fn default() -> Self {
        LogsQlStyle::new()
    }
}

impl Style for LogsQlStyle {
    fn prepare(&self, flat: &Flat<'_>) {
        let mut width = 0;
        let mut comment = false;
        for (i, token) in flat.tokens.iter().enumerate() {
            if i > 0 {
                comment |= !token.comments.is_empty();
                if self.inline(flat, i) == Gap::Space {
                    width += 1;
                }
            }
            width += token.text.chars().count();
        }
        let pipes = (0..flat.tokens.len()).filter(|&i| self.starts_pipe(flat, i)).count();
        self.broken.set(pipes > 0 && (width > WIDTH || comment));
    }

    fn gap(&self, flat: &Flat<'_>, i: usize) -> Gap {
        if self.broken.get() && self.starts_pipe(flat, i) {
            return Gap::Line(0);
        }
        self.inline(flat, i)
    }
}

#[cfg(test)]
mod tests {
    use crate::lsp::text::testing::{format, significant_tokens};

    fn formatted(text: &str) -> String {
        let once = format("logsql", text);
        assert_eq!(format("logsql", &once), once, "formatting twice changed:\n{once}");
        assert_eq!(significant_tokens("logsql", &once), significant_tokens("logsql", text));
        once
    }

    #[test]
    fn spacing_is_kept_where_it_means_something() {
        assert_eq!(
            formatted("_time:5m   err*  error (timeout OR refused)|stats  by ( host ) count( ) logs"),
            "_time:5m err* error (timeout OR refused) | stats by (host) count() logs"
        );
        assert_eq!(formatted("user:in( \"a\" ,\"b\" )"), "user:in(\"a\", \"b\")");
        assert_eq!(formatted("error\n| fields _time,host"), "error | fields _time, host");
    }

    #[test]
    fn long_queries_put_each_pipe_on_a_line() {
        let long = "_time:1h kubernetes.namespace:kube-system error | stats by (kubernetes.pod_name) count() errors | sort by (errors desc) | limit 5";
        assert_eq!(
            formatted(long),
            "_time:1h kubernetes.namespace:kube-system error\n| stats by (kubernetes.pod_name) count() errors\n| sort by (errors desc)\n| limit 5"
        );
        // A subquery's pipes stay on its line.
        let join = "_time:1h error | join by (user) (_time:1h login | fields user, ip, country, city, browser, os) | fields user, ip, country";
        assert_eq!(
            formatted(join),
            "_time:1h error\n| join by (user) (_time:1h login | fields user, ip, country, city, browser, os)\n| fields user, ip, country"
        );
    }

    #[test]
    fn comments_stay() {
        assert_eq!(
            formatted("# range 1h\n_time:5m error # errors only\n| stats count()"),
            "# range 1h\n_time:5m error # errors only\n| stats count()"
        );
    }
}
