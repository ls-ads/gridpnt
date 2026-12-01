//! How LogQL is laid out, as Loki's own query prettifier lays it out:
//!
//! - A query that fits in 100 characters stays on one line, spaced as
//!   Loki prints it: `{app="api"} |= "error" | json | level="error"`,
//!   matchers, label filters and `name=value` lists tight, a space after
//!   a comma, `[5m]` tight after a selector and spaced after a stage.
//! - A part that does not fit is broken open, outermost first, and each
//!   part inside it is tried again on its own line:
//!   - a log query puts each line filter and stage on a line of its own,
//!     indented under its selector (the range stays after the last one);
//!   - a call puts each argument on a line of its own, indented by two
//!     spaces, and its `)` on a line of its own (`by (...)` after it);
//!   - an operator stands on a line of its own between its operands, its
//!     `on`, `ignoring` and `group_left` with it;
//!   - brackets put what they hold on its own lines.
//! - Comments stay where they were, header lines (`# range`) first; a part
//!   with a comment inside is always broken open.

use std::cell::RefCell;

use crate::lsp::text::kinds::{
    ARGS, ASSIGNMENT, BINARY, CALL, CLAUSE, COMMA, FUNCTION, KEYWORD, L_BRACE, L_BRACKET, L_PAREN, OPERATOR, PAREN,
    R_BRACE, R_BRACKET, R_PAREN, UNARY,
};
use crate::lsp::text::printer::{Flat, Gap, Style};

use super::parser::{LABEL_FILTER, LABEL_LIST, LINE_FILTER, LOG, MATCHER, MATCHING, RANGE};

/// How long a part may be on one line.
const WIDTH: usize = 100;

pub struct LogQlStyle {
    /// Which nodes (by their index in `Flat::nodes`) are broken open.
    broken: RefCell<Vec<bool>>,
}

impl LogQlStyle {
    pub fn new() -> Self {
        LogQlStyle {
            broken: RefCell::new(Vec::new()),
        }
    }

    fn is_broken(&self, node: usize) -> bool {
        self.broken.borrow().get(node).copied().unwrap_or(false)
    }

    /// The gap on one line.
    fn inline(&self, flat: &Flat<'_>, i: usize) -> Gap {
        let (before, here) = (flat.kind(i - 1), flat.kind(i));
        let parent = |j: usize| flat.nodes[flat.tokens[j].node].kind;
        if matches!(here, COMMA | R_PAREN | R_BRACKET | R_BRACE) || matches!(before, L_PAREN | L_BRACKET | L_BRACE) {
            return Gap::Glue;
        }
        if before == COMMA {
            return Gap::Space;
        }
        // `app="api"`, `status>=500`, `lvl=level`: tight.
        let tight = |j: usize| matches!(parent(j), MATCHER | LABEL_FILTER | ASSIGNMENT);
        if tight(i) && tight(i - 1) && flat.tokens[i].node == flat.tokens[i - 1].node {
            return Gap::Glue;
        }
        // `[5m]`: tight after a selector, spaced after a stage.
        if here == L_BRACKET && flat.starts(i, RANGE) {
            return if before == R_BRACE { Gap::Glue } else { Gap::Space };
        }
        if here == L_PAREN {
            return if before == FUNCTION { Gap::Glue } else { Gap::Space };
        }
        if before == OPERATOR && parent(i - 1) == UNARY {
            return Gap::Glue;
        }
        Gap::Space
    }

    /// The width of tokens `from..=to` on one line, or more than `WIDTH`
    /// when a comment stands inside them.
    fn width(&self, flat: &Flat<'_>, from: usize, to: usize) -> usize {
        let mut width = 0;
        for i in from..=to {
            if i > from {
                if !flat.tokens[i].comments.is_empty() {
                    return WIDTH + 1;
                }
                if self.inline(flat, i) == Gap::Space {
                    width += 1;
                }
            }
            width += flat.tokens[i].text.chars().count();
        }
        width
    }

    /// How many steps in from the statement's own indent the line of a
    /// part of `node` starts: one for each broken part around it that
    /// indents what it holds.
    fn level(&self, flat: &Flat<'_>, node: usize) -> usize {
        let mut level = 0;
        let mut next = flat.nodes[node].parent;
        while let Some(at) = next {
            let info = &flat.nodes[at];
            let indents = match info.kind {
                ARGS => info.parent.is_some_and(|call| self.is_broken(call)),
                PAREN => self.is_broken(at),
                _ => false,
            };
            if indents {
                level += 1;
            }
            next = info.parent;
        }
        level
    }

    /// The nodes holding token `i`, innermost first, with their indexes.
    fn ancestors(&self, flat: &Flat<'_>, i: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut next = Some(flat.tokens[i].node);
        while let Some(at) = next {
            out.push(at);
            next = flat.nodes[at].parent;
        }
        out
    }
}

impl Default for LogQlStyle {
    fn default() -> Self {
        LogQlStyle::new()
    }
}

/// Two spaces for each level.
const STEP: usize = 2;

impl Style for LogQlStyle {
    fn prepare(&self, flat: &Flat<'_>) {
        // Widths first, on one line throughout; then which parts break.
        self.broken.replace(vec![false; flat.nodes.len()]);
        let broken: Vec<bool> = flat
            .nodes
            .iter()
            .map(|node| {
                matches!(node.kind, CALL | LOG | BINARY | PAREN)
                    && match (node.first(), node.last()) {
                        (Some(first), Some(last)) => self.width(flat, first, last) > WIDTH,
                        _ => false,
                    }
            })
            .collect();
        self.broken.replace(broken);
    }

    fn gap(&self, flat: &Flat<'_>, i: usize) -> Gap {
        let ancestors = self.ancestors(flat, i);
        let previous = self.ancestors(flat, i - 1);
        for &node in &ancestors {
            let info = &flat.nodes[node];
            match info.kind {
                // A stage or line filter of a broken log query.
                CLAUSE | LINE_FILTER if info.first() == Some(i) => {
                    if let Some(log) = info.parent.filter(|p| flat.nodes[*p].kind == LOG && self.is_broken(*p)) {
                        return Gap::Line(STEP * (self.level(flat, log) + 1));
                    }
                }
                // The `)` of a broken call's arguments.
                ARGS if info.last() == Some(i) && flat.kind(i) == R_PAREN => {
                    if let Some(call) = info.parent.filter(|p| self.is_broken(*p)) {
                        return Gap::Line(STEP * self.level(flat, call));
                    }
                }
                PAREN if self.is_broken(node) && info.last() == Some(i) && flat.kind(i) == R_PAREN => {
                    return Gap::Line(STEP * self.level(flat, node));
                }
                _ => {}
            }
        }
        // After the `(` or a `,` of a broken call's arguments.
        let owner = flat.tokens[i - 1].node;
        let owner_info = &flat.nodes[owner];
        if owner_info.kind == ARGS
            && matches!(flat.kind(i - 1), L_PAREN | COMMA)
            && owner_info.parent.is_some_and(|call| self.is_broken(call))
            && !(flat.kind(i) == R_PAREN && owner_info.last() == Some(i))
        {
            return Gap::Line(STEP * (self.level(flat, owner) + 1));
        }
        if owner_info.kind == PAREN
            && self.is_broken(owner)
            && flat.kind(i - 1) == L_PAREN
            && owner_info.first() == Some(i - 1)
        {
            return Gap::Line(STEP * (self.level(flat, owner) + 1));
        }
        // Around the operators of a broken binary expression.
        for &node in &ancestors {
            if flat.nodes[node].kind != BINARY || !self.is_broken(node) {
                continue;
            }
            let operator = |j: usize| flat.tokens[j].node == node && matches!(flat.kind(j), OPERATOR | KEYWORD);
            let in_matching = |chain: &[usize]| {
                chain
                    .iter()
                    .any(|n| flat.nodes[*n].kind == MATCHING && flat.nodes[*n].parent == Some(node))
            };
            if operator(i) {
                return Gap::Line(STEP * self.level(flat, node));
            }
            let after_operator = operator(i - 1) || in_matching(&previous);
            if after_operator && !in_matching(&ancestors) && !operator(i) {
                return Gap::Line(STEP * self.level(flat, node));
            }
            break;
        }
        let gap = self.inline(flat, i);
        // `by (level)`: a space before a label list.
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
        let once = format("logql", text);
        assert_eq!(format("logql", &once), once, "formatting twice changed:\n{once}");
        assert_eq!(significant_tokens("logql", &once), significant_tokens("logql", text));
        once
    }

    #[test]
    fn short_queries_stay_on_one_line() {
        assert_eq!(
            formatted("{ app = \"api\" ,env=~\"prod\" }|=\"error\"  | json|level = \"error\" and status>= 500"),
            "{app=\"api\", env=~\"prod\"} |= \"error\" | json | level=\"error\" and status>=500"
        );
        assert_eq!(
            formatted("sum by(level)(count_over_time({app=\"api\"}|json[1m]))"),
            "sum by (level) (count_over_time({app=\"api\"} | json [1m]))"
        );
        assert_eq!(
            formatted("rate( {app=\"api\"} [5m]  offset 1h )"),
            "rate({app=\"api\"}[5m] offset 1h)"
        );
        assert_eq!(
            formatted("{app=\"a\"} | logfmt --strict lvl=\"level\" | line_format \"{{.lvl}}\""),
            "{app=\"a\"} | logfmt --strict lvl=\"level\" | line_format \"{{.lvl}}\""
        );
    }

    #[test]
    fn long_queries_break_part_by_part() {
        let long = "{app=\"api\", env=\"production\"} |= \"error\" != \"timeout\" | json | level=\"error\" | line_format \"{{.level}} {{.message}}\"";
        assert_eq!(
            formatted(long),
            "{app=\"api\", env=\"production\"}\n  |= \"error\"\n  != \"timeout\"\n  | json\n  | level=\"error\"\n  | line_format \"{{.level}} {{.message}}\""
        );
        let metric = "sum by (level) (count_over_time({app=\"api\", env=\"production\"} |= \"error\" | json | level=\"error\" [5m]))";
        assert_eq!(
            formatted(metric),
            "sum by (level) (\n  count_over_time({app=\"api\", env=\"production\"} |= \"error\" | json | level=\"error\" [5m])\n)"
        );
        let ratio = "sum(rate({app=\"api\", env=\"production\"} |= \"error\" [5m])) / sum(rate({app=\"api\", env=\"production\"} [5m]))";
        assert_eq!(
            formatted(ratio),
            "sum(rate({app=\"api\", env=\"production\"} |= \"error\" [5m]))\n/\nsum(rate({app=\"api\", env=\"production\"}[5m]))"
        );
    }

    #[test]
    fn comments_and_header_lines_stay() {
        assert_eq!(
            formatted("# range 1h\n{app=\"api\"} # all\n  |= \"x\""),
            "# range 1h\n{app=\"api\"} # all\n  |= \"x\""
        );
    }
}
