//! How PromQL (and MetricsQL) is laid out:
//!
//! - One line, spaced as Prometheus prints queries: `sum by (job)
//!   (rate(http_requests_total{job="api", code=~"5.."}[5m]))`, operators
//!   with a space each side, matchers, ranges and calls tight.
//! - A query longer than 100 characters is broken at its outermost level:
//!   a binary expression puts each operator (with its `on`, `group_left`
//!   and `bool`) on a line of its own between its operands; a call puts
//!   each argument on a line of its own, indented by two spaces.
//! - Comments stay where they were, header lines (`# range`) first.

use std::cell::Cell;

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::text::kinds::{
    ARGS, BINARY, CALL, COLON, COMMA, FUNCTION, KEYWORD, L_BRACE, L_BRACKET, L_PAREN, OPERATOR, R_BRACE, R_BRACKET,
    R_PAREN, UNARY,
};
use crate::lsp::text::printer::{Flat, Gap, Style};

use super::parser::{AT, LABEL_LIST, MATCHER, MATCHING, OFFSET, RANGE};

/// How long a query may be on one line.
const WIDTH: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    OneLine,
    /// Break around the operators of this `BINARY` node.
    Operators(usize),
    /// One argument per line, in this `ARGS` node.
    Arguments(usize),
}

pub struct PromStyle {
    layout: Cell<Layout>,
}

impl PromStyle {
    pub fn new() -> Self {
        PromStyle {
            layout: Cell::new(Layout::OneLine),
        }
    }

    /// The gap on one line.
    fn inline(&self, flat: &Flat<'_>, i: usize) -> Gap {
        let (before, here) = (flat.kind(i - 1), flat.kind(i));
        let parent = |j: usize| flat.ancestors(j).next().map(|n| n.kind);
        if matches!(here, COMMA | R_PAREN | R_BRACKET | R_BRACE) || matches!(before, L_PAREN | L_BRACKET | L_BRACE) {
            return Gap::Glue;
        }
        if before == COMMA {
            return Gap::Space;
        }
        if parent(i) == Some(MATCHER) && parent(i - 1) == Some(MATCHER) {
            return Gap::Glue;
        }
        if here == L_BRACE || here == L_BRACKET {
            return Gap::Glue;
        }
        if (here == COLON || before == COLON) && parent(i) == Some(RANGE) {
            return Gap::Glue;
        }
        if here == L_PAREN {
            if before == FUNCTION {
                return Gap::Glue;
            }
            return Gap::Space;
        }
        if before == OPERATOR && matches!(parent(i - 1), Some(UNARY | OFFSET | AT)) && flat.text(i - 1) != "@" {
            return Gap::Glue;
        }
        Gap::Space
    }

    /// Whether token `i` is one of `binary`'s own operators.
    fn is_operator(&self, flat: &Flat<'_>, i: usize, binary: usize) -> bool {
        flat.tokens[i].node == binary && matches!(flat.kind(i), OPERATOR | KEYWORD)
    }

    /// Whether token `i` is in a `MATCHING` node of `binary`.
    fn in_matching(&self, flat: &Flat<'_>, i: usize, binary: usize) -> bool {
        let mut next = Some(flat.tokens[i].node);
        while let Some(at) = next {
            let node = &flat.nodes[at];
            if node.kind == MATCHING && node.parent == Some(binary) {
                return true;
            }
            if at == binary {
                return false;
            }
            next = node.parent;
        }
        false
    }
}

impl Default for PromStyle {
    fn default() -> Self {
        PromStyle::new()
    }
}

impl Style for PromStyle {
    fn prepare(&self, flat: &Flat<'_>) {
        self.layout.set(Layout::OneLine);
        if flat.tokens.is_empty() || flat.tokens.iter().skip(1).any(|t| !t.comments.is_empty()) {
            return;
        }
        let width = flat.tokens.iter().map(|t| t.text.chars().count()).sum::<usize>()
            + (1..flat.tokens.len())
                .filter(|&i| self.inline(flat, i) == Gap::Space)
                .count();
        if width <= WIDTH {
            return;
        }
        // The query's own expression: the outermost node that holds every
        // token.
        let Some(root) = flat
            .nodes
            .iter()
            .position(|n| n.tokens == (0..flat.tokens.len()) && n.kind != SyntaxKind::STATEMENT)
        else {
            return;
        };
        match flat.nodes[root].kind {
            BINARY => self.layout.set(Layout::Operators(root)),
            CALL => {
                if let Some(args) = flat.nodes.iter().position(|n| n.kind == ARGS && n.parent == Some(root)) {
                    self.layout.set(Layout::Arguments(args));
                }
            }
            _ => {}
        }
    }

    fn gap(&self, flat: &Flat<'_>, i: usize) -> Gap {
        match self.layout.get() {
            Layout::Operators(binary) => {
                if self.is_operator(flat, i, binary) {
                    return Gap::Line(0);
                }
                let after_operator = self.is_operator(flat, i - 1, binary)
                    || (self.in_matching(flat, i - 1, binary) && !self.in_matching(flat, i, binary));
                if after_operator && !self.in_matching(flat, i, binary) {
                    return Gap::Line(0);
                }
            }
            Layout::Arguments(args) => {
                let node = &flat.nodes[args];
                let direct = |j: usize| flat.tokens[j].node == args;
                if node.first() == Some(i - 1) && !(direct(i) && flat.kind(i) == R_PAREN) {
                    return Gap::Line(2);
                }
                if direct(i - 1) && flat.kind(i - 1) == COMMA {
                    return Gap::Line(2);
                }
                if node.last() == Some(i) && flat.kind(i) == R_PAREN {
                    return Gap::Line(0);
                }
            }
            Layout::OneLine => {}
        }
        let gap = self.inline(flat, i);
        // `by (job)` and `on (job)`: a space before a label list.
        if flat.kind(i) == L_PAREN && flat.starts(i, LABEL_LIST) {
            return Gap::Space;
        }
        gap
    }
}

#[cfg(test)]
mod tests {
    use crate::lsp::text::testing::{format, significant_tokens};

    fn formatted(text: &str) -> String {
        let once = format("promql", text);
        assert_eq!(format("promql", &once), once, "formatting twice changed:\n{once}");
        assert_eq!(significant_tokens("promql", &once), significant_tokens("promql", text));
        once
    }

    #[test]
    fn spacing_is_prometheus_own() {
        assert_eq!(
            formatted("sum  by(job)(rate( http_requests_total{ job = \"api\" ,code=~\"5..\" } [ 5m ] ))"),
            "sum by (job) (rate(http_requests_total{job=\"api\", code=~\"5..\"}[5m]))"
        );
        assert_eq!(
            formatted("a/on(job)group_left b>bool 0"),
            "a / on (job) group_left b > bool 0"
        );
        assert_eq!(formatted("-up offset -5m @ start()"), "-up offset -5m @ start()");
        assert_eq!(formatted("max_over_time(x[1h : 5m])"), "max_over_time(x[1h:5m])");
    }

    #[test]
    fn long_queries_break_at_the_top() {
        let long = "sum by (job) (rate(http_requests_total{job=\"api\", code=~\"5..\"}[5m])) / on (job) group_left sum by (job) (rate(http_requests_total[5m]))";
        assert_eq!(
            formatted(long),
            "sum by (job) (rate(http_requests_total{job=\"api\", code=~\"5..\"}[5m]))\n/ on (job) group_left\nsum by (job) (rate(http_requests_total[5m]))"
        );
        let call = "histogram_quantile(0.99, sum by (le, job) (rate(request_duration_seconds_bucket{job=\"api\", handler=\"/v1/query\"}[5m])))";
        assert_eq!(
            formatted(call),
            "histogram_quantile(\n  0.99,\n  sum by (le, job) (rate(request_duration_seconds_bucket{job=\"api\", handler=\"/v1/query\"}[5m]))\n)"
        );
    }

    #[test]
    fn header_lines_and_comments_stay() {
        assert_eq!(
            formatted("# range 1h step 1m\nrate( x[5m] ) # per second"),
            "# range 1h step 1m\nrate(x[5m]) # per second"
        );
    }
}
