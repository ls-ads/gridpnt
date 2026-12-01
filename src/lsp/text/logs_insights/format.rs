//! How Logs Insights queries are laid out, as the CloudWatch console's
//! examples write them:
//!
//! - each command on a line of its own, the ones after the first starting
//!   with `| `;
//! - one space around operators and words, after commas; nothing inside
//!   brackets next to them, between a function and its `(`, or after a
//!   sign;
//! - a command gridpnt does not run keeps the author's spacing;
//! - comments stay where they were, header lines first. Case is kept:
//!   `FIELDS` and `fields` both stay as written.

use crate::lsp::text::kinds::{
    CLAUSE, COMMA, FUNCTION, L_BRACKET, L_PAREN, OPERATOR, PIPE, PIPELINE, R_BRACKET, R_PAREN, TOKENS, UNARY,
};
use crate::lsp::text::printer::{Flat, Gap, Style};

pub struct InsightsStyle;

impl Style for InsightsStyle {
    fn gap(&self, flat: &Flat<'_>, i: usize) -> Gap {
        let (before, here) = (flat.kind(i - 1), flat.kind(i));
        let parent = |j: usize| flat.nodes[flat.tokens[j].node].kind;
        if here == PIPE && flat.starts(i, CLAUSE) && flat.enclosing(i, PIPELINE).is_some() {
            return Gap::Line(0);
        }
        // A command read as balanced tokens keeps its spacing.
        if parent(i) == TOKENS && parent(i - 1) == TOKENS {
            return if flat.tokens[i].spaced { Gap::Space } else { Gap::Glue };
        }
        if matches!(here, COMMA | R_PAREN | R_BRACKET) || matches!(before, L_PAREN | L_BRACKET) {
            return Gap::Glue;
        }
        if before == COMMA {
            return Gap::Space;
        }
        if here == L_PAREN && before == FUNCTION {
            return Gap::Glue;
        }
        if before == OPERATOR && parent(i - 1) == UNARY {
            return Gap::Glue;
        }
        Gap::Space
    }
}

#[cfg(test)]
mod tests {
    use crate::lsp::text::testing::{format, significant_tokens};

    fn formatted(text: &str) -> String {
        let once = format("logs-insights", text);
        assert_eq!(
            format("logs-insights", &once),
            once,
            "formatting twice changed:\n{once}"
        );
        assert_eq!(
            significant_tokens("logs-insights", &once),
            significant_tokens("logs-insights", text)
        );
        once
    }

    #[test]
    fn one_command_per_line() {
        assert_eq!(
            formatted("fields @timestamp,@message|filter @message like /ERROR/|sort @timestamp desc|limit 20"),
            "fields @timestamp, @message\n| filter @message like /ERROR/\n| sort @timestamp desc\n| limit 20"
        );
        assert_eq!(
            formatted("stats count( * ) as n,avg(duration)by bin( 5m )"),
            "stats count(*) as n, avg(duration) by bin(5m)"
        );
        assert_eq!(
            formatted("filter status in[500,502] and x>-1"),
            "filter status in [500, 502] and x > -1"
        );
    }

    #[test]
    fn header_lines_comments_and_case_stay() {
        assert_eq!(
            formatted("-- log groups: /aws/lambda/api\n# range 1h\nFIELDS @message # all\n| SORT @timestamp DESC"),
            "-- log groups: /aws/lambda/api\n# range 1h\nFIELDS @message # all\n| SORT @timestamp DESC"
        );
    }
}
