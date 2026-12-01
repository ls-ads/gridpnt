//! What Loki would refuse in a LogQL query that parses, in words: a range
//! function given no range or no log query, `| unwrap` where the function
//! does not take it (or missing where it must be), log lines where numbers
//! belong (aggregated, or in arithmetic), a range outside a range function,
//! a selector whose every matcher also matches an empty value, calls with
//! the wrong number of arguments, and stream labels the catalog cache does
//! not have.

use std::sync::Arc;

use crate::backend::CatalogNode;
use crate::lsp::service::Severity;
use crate::lsp::syntax::{Element, Node, SyntaxKind};
use crate::lsp::text::kinds::{ARGS, BINARY, CALL, CLAUSE, FIELD, FUNCTION, KEYWORD, OPERATOR, PAREN};
use crate::lsp::text::support::{self, Problem, Unknown, code};

use super::docs;
use super::parser::{LOG, MATCHER, RANGE, SELECTOR};

/// What holds a value, which decides what the value may be.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Owner {
    /// The query itself.
    Top,
    /// An argument of a range function such as `rate`.
    RangeFunction(String),
    /// An argument of a vector aggregation such as `sum`, or of another
    /// function that takes numbers.
    Numbers(String),
    /// An operand of an operator.
    Operator,
}

pub struct Checker<'a> {
    /// Where the statement starts in the document.
    pub start: usize,
    pub connection: &'a str,
    /// The stream labels the catalog cache holds, if it holds them.
    pub labels: Option<Arc<Vec<CatalogNode>>>,
    pub out: Vec<Problem>,
}

impl Checker<'_> {
    fn push(&mut self, range: std::ops::Range<usize>, message: String, severity: Severity) -> &mut Problem {
        self.out.push(Problem::new(Unknown {
            range: self.start + range.start..self.start + range.end,
            message,
            severity,
            suggestion: None,
        }));
        self.out.last_mut().expect("just pushed")
    }

    pub fn statement(&mut self, tree: &Node) {
        self.children(tree, 0, &Owner::Top);
    }

    fn children(&mut self, node: &Node, start: usize, owner: &Owner) {
        let mut at = start;
        for child in node.children() {
            if let Element::Node(inner) = child {
                self.node(inner, at, owner);
            }
            at += child.len();
        }
    }

    fn node(&mut self, node: &Node, start: usize, owner: &Owner) {
        match node.kind {
            CALL => self.call(node, start),
            BINARY => self.children(node, start, &Owner::Operator),
            PAREN => self.children(node, start, owner),
            LOG => self.log(node, start, owner),
            SELECTOR => self.selector(node, start),
            _ => self.children(node, start, owner),
        }
    }

    fn call(&mut self, node: &Node, start: usize) {
        let Some(name) = node
            .tokens(0)
            .into_iter()
            .find(|t| t.item.kind == FUNCTION)
            .map(|t| t.item.text.to_string())
        else {
            return self.children(node, start, &Owner::Top);
        };
        let owner = if docs::is_range_function(&name) {
            Owner::RangeFunction(name.clone())
        } else if name == "ip" {
            // A line or label filter's `ip("...")` takes a string.
            Owner::Top
        } else {
            Owner::Numbers(name.clone())
        };
        let mut at = start;
        let mut arguments: Option<(&Node, usize)> = None;
        for child in node.children() {
            if let Element::Node(inner) = child {
                if inner.kind == ARGS {
                    arguments = Some((inner, at));
                }
                self.node(inner, at, &owner);
            }
            at += child.len();
        }
        let Some((args, args_start)) = arguments else { return };
        // A range function needs a log query among its arguments.
        if let Owner::RangeFunction(function) = &owner {
            let has_log = args
                .children()
                .iter()
                .any(|c| matches!(c, Element::Node(n) if n.kind == LOG));
            if !has_log {
                self.push(
                    start..start + node.len(),
                    format!(
                        "{} takes a log query and a range, such as {{app=\"api\"}}[5m]",
                        code(function)
                    ),
                    Severity::Error,
                );
            }
        }
        // The number of arguments.
        let Some(doc) = docs::function(&name) else { return };
        let given = support::arguments(args, 0, &args.text()).len();
        let (min, max) = (doc.min_args(), doc.max_args());
        if given < min || max.is_some_and(|max| given > max) {
            let wanted = match max {
                Some(max) if max == min => format!("{min}"),
                Some(max) => format!("{min} to {max}"),
                None => format!("at least {min}"),
            };
            self.push(
                args_start..args_start + args.len(),
                format!("{} takes {wanted} arguments, not {given}", code(&name)),
                Severity::Error,
            );
        }
    }

    /// A log query: what may follow it depends on what holds it.
    fn log(&mut self, node: &Node, start: usize, owner: &Owner) {
        let range = child_range(node, start, |n| n.kind == RANGE);
        let unwrap = node.children().iter().any(
            |c| matches!(c, Element::Node(n) if n.kind == CLAUSE && first_keyword(n).as_deref() == Some("unwrap")),
        );
        let end = start + node.len();
        match owner {
            Owner::RangeFunction(function) => {
                if range.is_none() {
                    // The range goes after the last stage.
                    let last = self.start + last_significant_end(node, start);
                    self.push(
                        start..end,
                        format!("{} needs a range after the log query, such as [5m]", code(function)),
                        Severity::Error,
                    )
                    .insert = Some((last, " [5m]".into(), "Add a range: [5m]".into()));
                }
                if docs::NEED_UNWRAP.contains(&function.as_str()) && !unwrap {
                    self.push(
                        start..end,
                        format!(
                            "{} works on numbers: add `| unwrap <label>` before the range to say which",
                            code(function)
                        ),
                        Severity::Error,
                    );
                }
                if docs::REFUSE_UNWRAP.contains(&function.as_str()) && unwrap {
                    self.push(
                        start..end,
                        format!("{} counts log lines and does not take `| unwrap`", code(function)),
                        Severity::Error,
                    );
                }
            }
            Owner::Numbers(function) => {
                self.push(
                    start..end,
                    format!(
                        "{} works on numbers, not log lines: count them first, as in count_over_time({{...}}[5m])",
                        code(function)
                    ),
                    Severity::Error,
                );
            }
            Owner::Operator => {
                self.push(
                    start..end,
                    "an operator works on numbers, not log lines: count them first, as in count_over_time({...}[5m])"
                        .into(),
                    Severity::Error,
                );
            }
            Owner::Top => {
                if let Some(range) = range {
                    self.push(
                        range,
                        "a range belongs inside a function such as rate(...) or count_over_time(...)".into(),
                        Severity::Error,
                    );
                }
                if unwrap {
                    self.push(
                        start..end,
                        "`| unwrap` belongs in a metric query, inside a function such as sum_over_time(...)".into(),
                        Severity::Error,
                    );
                }
            }
        }
        self.children(node, start, &Owner::Top);
    }

    fn selector(&mut self, node: &Node, start: usize) {
        let mut matchers = Vec::new();
        let mut at = start;
        for child in node.children() {
            if let Element::Node(matcher) = child
                && matcher.kind == MATCHER
            {
                matchers.push((matcher, at));
            }
            at += child.len();
        }
        if matchers.is_empty() {
            return;
        }
        let empty_compatible = matchers.iter().all(|(matcher, _)| matches_empty(matcher));
        if empty_compatible {
            self.push(
                start..start + node.len(),
                "Loki needs at least one matcher that cannot match an empty value, such as app=\"api\"".into(),
                Severity::Error,
            );
        }
        let Some(labels) = self.labels.clone() else { return };
        let connection = self.connection.to_string();
        for (matcher, at) in matchers {
            let Some(label) = matcher.tokens(at).into_iter().find(|t| t.item.kind == FIELD) else {
                continue;
            };
            let name: &str = &label.item.text;
            if name.starts_with("__") || labels.iter().any(|l| l.name == name) {
                continue;
            }
            let suggestion = support::closest(name, labels.iter().map(|l| l.name.as_str())).map(str::to_string);
            self.out.push(Problem::new(Unknown {
                range: self.start + label.start..self.start + label.start + label.item.len(),
                message: format!("no stream label {} in the catalog cache of `{connection}`", code(name)),
                severity: Severity::Warning,
                suggestion,
            }));
        }
    }
}

/// Whether a matcher also matches a stream without the label, which Loki
/// will not let a selector be made only of: `!=` and `!~`, `=""`, and a
/// regex that plainly matches the empty string. A regex this cannot judge
/// counts as not matching it, so the check never cries wolf.
fn matches_empty(matcher: &Node) -> bool {
    let tokens = matcher.tokens(0);
    let operator = tokens.iter().find(|t| t.item.kind == OPERATOR).map(|t| &*t.item.text);
    let value = tokens
        .iter()
        .find(|t| t.item.kind == SyntaxKind::STRING)
        .map(|t| unquote(&t.item.text));
    match (operator, value) {
        (Some("!=" | "!~"), _) => true,
        (Some("="), Some(value)) => value.is_empty(),
        (Some("=~"), Some(value)) => {
            matches!(value.as_str(), "" | ".*" | ".*?" | "^.*$" | "^$")
                || value.starts_with('|')
                || value.ends_with('|') && !value.ends_with("\\|")
                || value.contains("||")
        }
        _ => false,
    }
}

/// A LogQL string's text: without its quotes, and with `\"` and `\\`
/// read as Go reads them.
pub fn unquote(text: &str) -> String {
    let inner = text.get(1..text.len().saturating_sub(1)).unwrap_or("");
    if text.starts_with('`') {
        inner.to_string()
    } else {
        inner.replace("\\\"", "\"").replace("\\\\", "\\")
    }
}

fn first_keyword(node: &Node) -> Option<String> {
    node.tokens(0)
        .into_iter()
        .find(|t| t.item.kind == KEYWORD)
        .map(|t| t.item.text.to_ascii_lowercase())
}

/// Where the first child node that `pick` accepts lies.
fn child_range(node: &Node, start: usize, pick: impl Fn(&Node) -> bool) -> Option<std::ops::Range<usize>> {
    let mut at = start;
    for child in node.children() {
        if let Element::Node(inner) = child
            && pick(inner)
        {
            return Some(at..at + inner.len());
        }
        at += child.len();
    }
    None
}

/// Where the last token that is not trivia ends.
fn last_significant_end(node: &Node, start: usize) -> usize {
    node.tokens(start)
        .into_iter()
        .rev()
        .find(|t| !t.item.kind.is_trivia())
        .map_or(start + node.len(), |t| t.start + t.item.len())
}

#[cfg(test)]
mod tests {
    use super::super::parser::parse;
    use super::*;

    fn problems(text: &str) -> Vec<String> {
        let (tree, errors) = parse(text);
        assert!(errors.is_empty(), "{text}: {errors:?}");
        let mut checker = Checker {
            start: 0,
            connection: "test",
            labels: None,
            out: Vec::new(),
        };
        checker.statement(&tree);
        checker.out.into_iter().map(|p| p.unknown.message).collect()
    }

    #[test]
    fn ranges_unwraps_and_numbers_are_checked() {
        assert!(problems("sum by (level) (count_over_time({app=\"api\"} | json [1m]))").is_empty());
        assert!(
            problems("quantile_over_time(0.99, {app=\"a\"} | json | unwrap duration(latency) [5m]) by (path)")
                .is_empty()
        );
        assert!(problems("{app=\"api\"} |= \"error\" | json | level=\"error\"").is_empty());
        assert_eq!(
            problems("rate({app=\"api\"})"),
            ["`rate` needs a range after the log query, such as [5m]"]
        );
        assert_eq!(
            problems("sum_over_time({app=\"api\"}[5m])"),
            ["`sum_over_time` works on numbers: add `| unwrap <label>` before the range to say which"]
        );
        assert_eq!(
            problems("count_over_time({app=\"api\"} | logfmt | unwrap bytes [5m])"),
            ["`count_over_time` counts log lines and does not take `| unwrap`"]
        );
        assert_eq!(problems("sum({app=\"api\"})").len(), 1);
        assert_eq!(problems("{app=\"api\"}[5m]").len(), 1);
        assert_eq!(problems("{app=\"api\"} | unwrap x").len(), 1);
        assert_eq!(
            problems("rate(vector(1))"),
            ["`rate` takes a log query and a range, such as {app=\"api\"}[5m]"]
        );
        assert_eq!(problems("topk({app=\"a\"}[1m])").len(), 2);
        assert_eq!(
            problems("quantile_over_time({app=\"a\"} | unwrap x [1m])"),
            ["`quantile_over_time` takes 2 arguments, not 1"]
        );
    }

    #[test]
    fn empty_compatible_selectors_are_refused() {
        let message = "Loki needs at least one matcher that cannot match an empty value, such as app=\"api\"";
        assert_eq!(problems("{app=~\".*\"}"), [message]);
        assert_eq!(problems("{app!=\"x\", env=\"\"}"), [message]);
        assert!(problems("{app=~\".+\"}").is_empty());
        assert!(problems("{app!=\"x\", env=\"prod\"}").is_empty());
    }
}
