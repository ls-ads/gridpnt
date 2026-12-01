//! What Prometheus would refuse in a query that parses: values of the
//! wrong type (an instant vector where a function needs a range vector,
//! a range in a binary expression, a comparison of scalars without
//! `bool`), unknown functions, calls with the wrong number of arguments,
//! and metrics and labels the catalog cache does not have. Messages say
//! what Prometheus says, in words. MetricsQL is lenient about types (a
//! function given no range uses a default window), so on VictoriaMetrics
//! only names and arguments are checked.

use std::collections::HashSet;
use std::ops::Range;

use crate::backend::NodeKind;
use crate::lsp::catalog::View;
use crate::lsp::service::Severity;
use crate::lsp::syntax::{Element, Node, SyntaxKind};
use crate::lsp::text::kinds::{
    ARGS, BINARY, CALL, CONSTANT, DURATION, FIELD, FUNCTION, KEYWORD, OPERATOR, PAREN, TABLE, UNARY,
};
use crate::lsp::text::support::{self, ARITY, TYPE, UNKNOWN_FUNCTION, UNKNOWN_NAME, Unknown, code};

use super::docs::{self, Type};
use super::parser::{MATCHER, MODIFIED, RANGE, SELECTOR, TEMPLATE};

/// Labels the Prometheus backend adds to each metric's catalog listing
/// that are columns of a result, not labels.
pub const NOT_LABELS: &[&str] = &["timestamp", "value"];

/// One problem, and where a range would fix it (for the quick fix).
pub struct Problem {
    pub unknown: Unknown,
    /// Where `[5m]` would turn an instant vector into the range vector a
    /// function wants.
    pub add_range_at: Option<usize>,
}

pub struct Checker<'a> {
    pub metricsql: bool,
    pub view: &'a View,
    /// The metric names the catalog cache holds, if it holds them: a set
    /// made once for the whole document, as a server may have many.
    pub metrics: Option<&'a HashSet<&'a str>>,
    pub connection: String,
    /// Where the statement starts in the document.
    pub start: usize,
    pub out: Vec<Problem>,
}

/// The metric names a catalog listing holds, for `Checker::metrics`.
pub fn metric_names(metrics: &[crate::backend::CatalogNode]) -> HashSet<&str> {
    metrics.iter().map(|m| m.name.as_str()).collect()
}

impl Checker<'_> {
    fn push(
        &mut self,
        range: Range<usize>,
        message: String,
        severity: Severity,
        suggestion: Option<String>,
        code: &'static str,
    ) {
        self.out.push(Problem {
            unknown: Unknown {
                range: self.start + range.start..self.start + range.end,
                message,
                severity,
                suggestion,
                code,
            },
            add_range_at: None,
        });
    }

    /// Check a statement's tree; `range_query` when a `# range` line asks
    /// for a range query.
    pub fn statement(&mut self, tree: &Node, range_query: bool) {
        let mut offset = 0;
        for child in tree.children() {
            if let Element::Node(node) = child {
                let ty = self.value(node, offset);
                if range_query && ty == Type::Range && !self.metricsql {
                    self.push(
                        offset..offset + node.len(),
                        "a range query (`# range`) needs a scalar or an instant vector, not a range vector".into(),
                        Severity::Error,
                        None,
                        TYPE,
                    );
                }
            }
            offset += child.len();
        }
        self.names(tree);
    }

    /// The type of a value, reporting what is wrong inside it.
    fn value(&mut self, node: &Node, start: usize) -> Type {
        match node.kind {
            SELECTOR => Type::Instant,
            PAREN => self.first_value(node, start),
            UNARY => {
                let ty = self.first_value(node, start);
                if matches!(ty, Type::Range | Type::Str) && !self.metricsql {
                    self.push(
                        start..start + node.len(),
                        format!(
                            "a sign applies only to a scalar or an instant vector, not {}",
                            ty.with_article()
                        ),
                        Severity::Error,
                        None,
                        TYPE,
                    );
                }
                ty
            }
            MODIFIED => self.modified(node, start),
            CALL => self.call(node, start),
            BINARY => self.binary(node, start),
            TEMPLATE => Type::Any,
            _ => {
                // An expression read flat, or an error node.
                Type::Any
            }
        }
    }

    /// The type of a node's first value child (a token or a node).
    fn first_value(&mut self, node: &Node, start: usize) -> Type {
        let mut offset = start;
        for child in node.children() {
            match child {
                Element::Node(inner) => return self.value(inner, offset),
                Element::Token(token) => {
                    if let Some(ty) = token_type(token.kind) {
                        return ty;
                    }
                }
            }
            offset += child.len();
        }
        Type::Any
    }

    /// A value with a range, `offset` or `@` after it: a range makes a
    /// range vector, and goes only after a selector (or, as a subquery's
    /// `[30m:1m]`, after an instant vector).
    fn modified(&mut self, node: &Node, start: usize) -> Type {
        let mut offset = start;
        let mut ty = Type::Any;
        let mut selector = false;
        let mut first = true;
        for child in node.children() {
            let len = child.len();
            if child.kind().is_trivia() {
                offset += len;
                continue;
            }
            if first {
                first = false;
                match child {
                    Element::Node(inner) => {
                        selector = inner.kind == SELECTOR;
                        ty = self.value(inner, offset);
                    }
                    Element::Token(token) => ty = token_type(token.kind).unwrap_or(Type::Any),
                }
            } else if let Element::Node(inner) = child
                && inner.kind == RANGE
            {
                let subquery = inner
                    .children()
                    .iter()
                    .any(|c| c.kind() == crate::lsp::text::kinds::COLON);
                if self.metricsql {
                    // MetricsQL reads a range after any expression.
                } else if subquery && ty != Type::Instant && ty != Type::Any {
                    self.push(
                        offset..offset + len,
                        format!("a subquery needs an instant vector, not {}", ty.with_article()),
                        Severity::Error,
                        None,
                        TYPE,
                    );
                } else if !subquery && !selector {
                    self.push(
                        offset..offset + len,
                        "a range goes only after a series selector; after an expression, write a subquery such as [5m:1m]"
                            .into(),
                        Severity::Error,
                        None,
                        TYPE,
                    );
                }
                ty = Type::Range;
            }
            offset += len;
        }
        ty
    }

    fn call(&mut self, node: &Node, start: usize) -> Type {
        let Some(name) = node.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION) else {
            return Type::Any;
        };
        let name_range = start + name.start..start + name.start + name.item.len();
        let function_name = name.item.text.to_string();
        let mut arguments: Vec<(Type, Range<usize>, bool)> = Vec::new();
        let mut offset = start;
        for child in node.children() {
            if let Element::Node(args) = child
                && args.kind == ARGS
            {
                let mut at = offset;
                for arg in args.children() {
                    match arg {
                        Element::Node(inner) => {
                            let selector = inner.kind == SELECTOR;
                            arguments.push((self.value(inner, at), at..at + inner.len(), selector));
                        }
                        Element::Token(token) => {
                            if let Some(ty) = token_type(token.kind) {
                                arguments.push((ty, at..at + token.len(), false));
                            }
                        }
                    }
                    at += arg.len();
                }
            }
            offset += child.len();
        }
        let Some(function) = docs::function(&function_name, self.metricsql) else {
            let known = docs::all(self.metricsql).map(|f| f.doc.name);
            let suggestion = support::closest(&function_name, known).map(str::to_string);
            if !self.metricsql && docs::is_metricsql_only(&function_name) {
                self.push(
                    name_range,
                    format!(
                        "{} is MetricsQL (VictoriaMetrics); Prometheus does not have it",
                        code(&function_name)
                    ),
                    Severity::Error,
                    None,
                    UNKNOWN_FUNCTION,
                );
            } else {
                let severity = if self.metricsql {
                    Severity::Warning
                } else {
                    Severity::Error
                };
                self.push(
                    name_range,
                    format!("unknown function {}", code(&function_name)),
                    severity,
                    suggestion,
                    UNKNOWN_FUNCTION,
                );
            }
            return Type::Any;
        };
        if function.args.is_empty() && !function.doc.params.is_empty() {
            // MetricsQL's own: neither types nor counts are checked.
            return function.returns;
        }
        let (min, max) = (function.doc.min_args(), function.doc.max_args());
        let given = arguments.len();
        if given < min || max.is_some_and(|max| given > max) {
            let what = if function.aggregation {
                "aggregation"
            } else {
                "function"
            };
            self.push(
                start..start + node.len(),
                support::arity_message(&format!("the {what} {}", code(&function_name)), min, max, given),
                Severity::Error,
                None,
                ARITY,
            );
        }
        if !self.metricsql {
            for (i, (ty, range, selector)) in arguments.iter().enumerate() {
                let Some(expected) = function.args.get(i).or_else(|| {
                    function
                        .doc
                        .params
                        .last()
                        .filter(|p| p.contains("..."))
                        .and(function.args.last())
                }) else {
                    continue;
                };
                if *ty == Type::Any || *expected == Type::Any || ty == expected {
                    continue;
                }
                let message = format!(
                    "{} needs {} here, not {}",
                    code(&function_name),
                    expected.with_article(),
                    ty.with_article()
                );
                let add_range_at = (*expected == Type::Range && *ty == Type::Instant && *selector).then_some(range.end);
                self.out.push(Problem {
                    unknown: Unknown {
                        range: self.start + range.start..self.start + range.end,
                        message,
                        severity: Severity::Error,
                        suggestion: None,
                        code: TYPE,
                    },
                    add_range_at: add_range_at.map(|at| self.start + at),
                });
            }
        }
        function.returns
    }

    /// A chain of operators of one precedence, left to right.
    fn binary(&mut self, node: &Node, start: usize) -> Type {
        let mut offset = start;
        let mut left: Option<Type> = None;
        let mut operator: Option<(String, bool)> = None;
        for child in node.children() {
            match child {
                Element::Node(inner) if inner.kind == super::parser::MATCHING => {
                    if inner.tokens(0).iter().any(|t| t.item.text.eq_ignore_ascii_case("bool"))
                        && let Some(op) = operator.as_mut()
                    {
                        op.1 = true;
                    }
                }
                Element::Token(token) if matches!(token.kind, OPERATOR | KEYWORD) => {
                    operator = Some((token.text.to_ascii_lowercase(), false));
                }
                Element::Node(_) | Element::Token(_) => {
                    let ty = match child {
                        Element::Node(inner) => self.value(inner, offset),
                        Element::Token(token) => match token_type(token.kind) {
                            Some(ty) => ty,
                            None => {
                                offset += child.len();
                                continue;
                            }
                        },
                    };
                    left = Some(match (left, operator.take()) {
                        (Some(l), Some((op, with_bool))) => {
                            self.combine(l, &op, with_bool, ty, offset..offset + child.len())
                        }
                        _ => ty,
                    });
                }
            }
            offset += child.len();
        }
        left.unwrap_or(Type::Any)
    }

    fn combine(&mut self, left: Type, op: &str, with_bool: bool, right: Type, at: Range<usize>) -> Type {
        if self.metricsql || left == Type::Any || right == Type::Any {
            return if left == Type::Scalar && right == Type::Scalar {
                Type::Scalar
            } else {
                Type::Any
            };
        }
        if matches!(left, Type::Range | Type::Str) || matches!(right, Type::Range | Type::Str) {
            let wrong = if matches!(left, Type::Range | Type::Str) {
                left
            } else {
                right
            };
            self.push(
                at,
                format!(
                    "operators take scalars and instant vectors, not {}",
                    wrong.with_article()
                ),
                Severity::Error,
                None,
                TYPE,
            );
            return Type::Any;
        }
        let set = matches!(op, "and" | "or" | "unless");
        if set && (left == Type::Scalar || right == Type::Scalar) {
            self.push(
                at.clone(),
                format!("{} works on instant vectors only, not scalars", code(op)),
                Severity::Error,
                None,
                TYPE,
            );
        }
        let comparison = matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=");
        if comparison && left == Type::Scalar && right == Type::Scalar && !with_bool {
            self.push(
                at,
                "comparing two scalars needs `bool`, as in `1 > bool 0`".into(),
                Severity::Error,
                None,
                TYPE,
            );
        }
        if left == Type::Instant || right == Type::Instant {
            Type::Instant
        } else {
            Type::Scalar
        }
    }

    /// Metrics and labels the catalog cache does not have.
    fn names(&mut self, tree: &Node) {
        for selector in tree.nodes(0).into_iter().filter(|n| n.item.kind == SELECTOR) {
            let metric = selector
                .item
                .children()
                .iter()
                .find_map(|c| match c {
                    Element::Token(t) if t.kind == TABLE => Some(t),
                    _ => None,
                })
                .map(|t| (t.text.to_string(), selector.start));
            if let (Some((name, at)), Some(metrics)) = (&metric, self.metrics)
                && !metrics.contains(name.as_str())
            {
                let suggestion = support::closest(name, metrics.iter().copied()).map(str::to_string);
                let connection = self.connection.clone();
                self.push(
                    *at..*at + name.len(),
                    format!("no metric {} in the catalog cache of `{connection}`", code(name)),
                    Severity::Warning,
                    suggestion,
                    UNKNOWN_NAME,
                );
            }
            let Some((name, _)) = &metric else { continue };
            let Some(labels) = support::complete(self.view, &[name.as_str()]) else {
                continue;
            };
            let known: Vec<&str> = labels
                .iter()
                .filter(|l| l.kind == NodeKind::Column && !NOT_LABELS.contains(&l.name.as_str()))
                .map(|l| l.name.as_str())
                .collect();
            for matcher in selector
                .item
                .nodes(selector.start)
                .into_iter()
                .filter(|n| n.item.kind == MATCHER)
            {
                let Some(label) = matcher
                    .item
                    .tokens(matcher.start)
                    .into_iter()
                    .find(|t| t.item.kind == FIELD)
                else {
                    continue;
                };
                let text: &str = &label.item.text;
                if text.starts_with(['"', '\'', '`']) || text.starts_with("__") || known.contains(&text) {
                    continue;
                }
                let suggestion = support::closest(text, known.iter().copied()).map(str::to_string);
                self.push(
                    label.start..label.start + label.item.len(),
                    format!("{} has no label {} in the catalog cache", code(name), code(text)),
                    Severity::Warning,
                    suggestion,
                    UNKNOWN_NAME,
                );
            }
        }
    }
}

/// The type of a literal token.
fn token_type(kind: SyntaxKind) -> Option<Type> {
    match kind {
        SyntaxKind::NUMBER | CONSTANT | DURATION => Some(Type::Scalar),
        SyntaxKind::STRING => Some(Type::Str),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::parser::parse;
    use super::*;

    fn problems(text: &str, metricsql: bool) -> Vec<String> {
        let tree = parse(text, metricsql).0;
        let view = View::empty();
        let mut checker = Checker {
            metricsql,
            view: &view,
            metrics: None,
            connection: "test".into(),
            start: 0,
            out: Vec::new(),
        };
        checker.statement(&tree, false);
        checker.out.into_iter().map(|p| p.unknown.message).collect()
    }

    #[test]
    fn prometheus_types_are_checked() {
        assert_eq!(
            problems("rate(http_requests_total)", false),
            ["`rate` needs a range vector here, not an instant vector"]
        );
        assert!(problems("rate(x[5m])", false).is_empty());
        assert!(problems("sum(rate(x[5m])) by (job)", false).is_empty());
        assert_eq!(
            problems("x[5m] + 1", false),
            ["operators take scalars and instant vectors, not a range vector"]
        );
        assert_eq!(
            problems("1 > 2", false),
            ["comparing two scalars needs `bool`, as in `1 > bool 0`"]
        );
        assert!(problems("1 > bool 2", false).is_empty());
        assert_eq!(problems("rate(x[5m])[5m]", false).len(), 1);
        assert!(problems("max_over_time(rate(x[5m])[30m:1m])", false).is_empty());
        assert_eq!(
            problems("histogram_quantile(0.9)", false),
            ["the function `histogram_quantile` takes 2 arguments, not 1"]
        );
        assert_eq!(problems("rat(x[5m])", false), ["unknown function `rat`"]);
        assert_eq!(
            problems("rollup(x[5m])", false),
            ["`rollup` is MetricsQL (VictoriaMetrics); Prometheus does not have it"]
        );
        assert_eq!(problems("1 and up", false).len(), 1);
        assert!(problems("label_replace(up, \"a\", \"$1\", \"b\", \"(.*)\")", false).is_empty());
        assert_eq!(
            problems("label_replace(up, 1, \"$1\", \"b\", \"(.*)\")", false).len(),
            1
        );
    }

    #[test]
    fn metricsql_is_lenient() {
        assert!(problems("rate(x)", true).is_empty());
        assert!(problems("rollup(x)", true).is_empty());
        assert_eq!(problems("ratee(x)", true), ["unknown function `ratee`"]);
    }
}
