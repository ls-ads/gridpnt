//! How KQL is laid out, as Kusto's own editors write it:
//!
//! - Each statement (`let ...;`, the query) starts a line, and each `|`
//!   stage of a query starts a line of its own.
//! - Pipelines inside brackets (`join (T2 | where x > 1)`) stay on their
//!   line; a function's body (`{ ... }`) is indented by four spaces.
//! - Operators and `=` have a space each side, commas a space after;
//!   brackets, `.`, `:` in schemas, and `name=value` operator parameters
//!   (`kind=inner`) are tight.
//! - Text read without detail (the arguments of `make-series`, `scan`,
//!   `graph-match` ...) keeps the author's spacing, one space for any run.
//! - Nothing changes case: KQL's names and keywords are case-sensitive.

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::text::kinds::{
    ARGS, CLAUSE, COLON, COMMA, DOT, FUNCTION, L_BRACKET, L_PAREN, OPERATOR, PAREN, PIPE, PIPELINE, R_BRACE, R_BRACKET,
    R_PAREN, TOKENS, UNARY,
};
use crate::lsp::text::printer::{Flat, Gap, Style};

use super::parser::{BODY, BRACKETED, PARAM, PARAMS};

pub struct KqlStyle;

impl KqlStyle {
    fn indent(&self, flat: &Flat<'_>, i: usize) -> usize {
        4 * flat.depth(i, BODY)
    }

    /// Whether the pipeline holding token `i` stands inside brackets,
    /// where it stays on one line.
    fn nested(&self, flat: &Flat<'_>, i: usize) -> bool {
        for node in flat.ancestors(i) {
            match node.kind {
                PAREN | ARGS => return true,
                BODY => return false,
                _ => {}
            }
        }
        false
    }

    /// Whether token `i` starts a statement: it follows a `;` at the
    /// level of the statements.
    fn starts_statement(&self, flat: &Flat<'_>, i: usize) -> bool {
        flat.kind(i - 1) == SyntaxKind::SEPARATOR && !self.nested(flat, i - 1)
    }
}

impl Style for KqlStyle {
    fn gap(&self, flat: &Flat<'_>, i: usize) -> Gap {
        let (before, here) = (flat.kind(i - 1), flat.kind(i));
        if here == SyntaxKind::SEPARATOR {
            return Gap::Glue;
        }
        if self.starts_statement(flat, i) {
            return Gap::Line(self.indent(flat, i));
        }
        if here == PIPE && flat.starts(i, CLAUSE) && flat.enclosing(i, PIPELINE).is_some() && !self.nested(flat, i) {
            return Gap::Line(self.indent(flat, i));
        }
        // A function's body.
        if before == crate::lsp::text::kinds::L_BRACE
            && flat.enclosing(i - 1, BODY).is_some_and(|b| b.first() == Some(i - 1))
        {
            return Gap::Line(self.indent(flat, i));
        }
        if here == R_BRACE && flat.ends(i, BODY) {
            return Gap::Line(self.indent(flat, i).saturating_sub(4));
        }
        // Text read as balanced tokens keeps its spacing.
        if flat.ancestors(i).next().is_some_and(|n| n.kind == TOKENS)
            && flat.ancestors(i - 1).next().is_some_and(|n| n.kind == TOKENS)
        {
            return if flat.tokens[i].spaced { Gap::Space } else { Gap::Glue };
        }
        if matches!(here, COMMA | R_PAREN | R_BRACKET) || matches!(before, L_PAREN | L_BRACKET) {
            return Gap::Glue;
        }
        if before == COMMA {
            return Gap::Space;
        }
        if here == DOT || before == DOT {
            return Gap::Glue;
        }
        if here == L_PAREN
            && (before == FUNCTION || flat.starts(i, ARGS) || flat.starts(i, PARAMS) && before != OPERATOR)
        {
            return Gap::Glue;
        }
        // Inside `['name']`.
        if flat.enclosing(i, BRACKETED).is_some_and(|n| n.first() != Some(i)) {
            return Gap::Glue;
        }
        if here == COLON || before == COLON {
            return Gap::Glue;
        }
        // `kind=inner`, `hint.strategy=shuffle`.
        let in_param = |j: usize| flat.ancestors(j).next().is_some_and(|n| n.kind == PARAM);
        if in_param(i) && in_param(i - 1) {
            return Gap::Glue;
        }
        // Signs stick to their value: `-1`.
        if before == OPERATOR && flat.ancestors(i - 1).next().is_some_and(|n| n.kind == UNARY) {
            return Gap::Glue;
        }
        // `raw*` in project-away and union.
        if here == OPERATOR && flat.text(i) == "*" && !flat.tokens[i].spaced && before != OPERATOR {
            return Gap::Glue;
        }
        if before == OPERATOR && flat.text(i - 1) == "*" && !flat.tokens[i].spaced && here != OPERATOR {
            return Gap::Glue;
        }
        Gap::Space
    }
}

#[cfg(test)]
mod tests {
    use crate::lsp::text::testing::{format, significant_tokens};

    fn formatted(text: &str) -> String {
        let once = format("kql", text);
        assert_eq!(format("kql", &once), once, "formatting twice changed:\n{once}");
        assert_eq!(significant_tokens("kql", &once), significant_tokens("kql", text));
        once
    }

    #[test]
    fn one_stage_per_line() {
        assert_eq!(
            formatted(
                "StormEvents | where StartTime>=datetime(2007-06-01) | summarize events=count() by State | top 10 by events"
            ),
            "StormEvents\n| where StartTime >= datetime(2007-06-01)\n| summarize events = count() by State\n| top 10 by events"
        );
    }

    #[test]
    fn statements_parameters_and_nested_pipelines() {
        assert_eq!(
            formatted("let n=5;let t=T|take n;t|join kind = inner (T2|where x>1) on Key|project-away raw*"),
            "let n = 5;\nlet t = T\n| take n;\nt\n| join kind=inner (T2 | where x > 1) on Key\n| project-away raw*"
        );
        assert_eq!(
            formatted("let f = (n:long) { T | take n };\nf(5)"),
            "let f = (n:long) {\n    T\n    | take n\n};\nf(5)"
        );
    }

    #[test]
    fn comments_and_hand_spaced_operators_stay() {
        assert_eq!(
            formatted("T // all\n| where a !has 'x' and b in~ ('y')\n| make-series n=count() on t step 1d"),
            "T // all\n| where a !has 'x' and b in~ ('y')\n| make-series n=count() on t step 1d"
        );
        assert_eq!(
            formatted("['My Table'] | project ['a b'], $left.x"),
            "['My Table']\n| project ['a b'], $left.x"
        );
    }
}
