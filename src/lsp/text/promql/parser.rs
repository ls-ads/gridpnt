//! PromQL's grammar, and MetricsQL's additions. One expression per query:
//! selectors (`up{job="api"}`), ranges and subqueries (`[5m]`, `[1h:5m]`),
//! `offset` and `@`, function calls, aggregations with `by`/`without`
//! before or after their arguments, and binary operators by precedence
//! with `bool`, `on`/`ignoring` and `group_left`/`group_right`.
//!
//! MetricsQL's additions (`limit` after an aggregation,
//! `keep_metric_names`, the `default`, `if` and `ifnot` operators, `or`
//! between label matchers, `WITH` templates) are read in both dialects;
//! in a Prometheus document each is reported, as Prometheus would refuse
//! it.

use std::sync::Arc;

use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{Node, SyntaxKind};
use crate::lsp::text::kinds::{
    ARGS, BINARY, CALL, COLON, COMMA, CONSTANT, DURATION, FIELD, FUNCTION, L_BRACE, L_BRACKET, L_PAREN, NAME, OPERATOR,
    PAREN, R_BRACE, R_BRACKET, R_PAREN, TABLE, UNARY, language_node,
};
use crate::lsp::text::parse::{self, P};

use super::{docs, lexer};

/// A series selector: a metric name and its label matchers, or matchers
/// alone.
pub const SELECTOR: SyntaxKind = language_node(0);
/// `{...}`: label matchers.
pub const MATCHERS: SyntaxKind = language_node(1);
/// `job="api"`.
pub const MATCHER: SyntaxKind = language_node(2);
/// `[5m]`, or a subquery's `[1h:5m]`.
pub const RANGE: SyntaxKind = language_node(3);
pub const OFFSET: SyntaxKind = language_node(4);
/// `@ 1609746000`, `@ start()`.
pub const AT: SyntaxKind = language_node(5);
/// `by (job)`, `without (instance)`.
pub const GROUPING: SyntaxKind = language_node(6);
/// `on (job) group_left (team)`, and `bool`.
pub const MATCHING: SyntaxKind = language_node(7);
/// `(job, instance)`.
pub const LABEL_LIST: SyntaxKind = language_node(8);
/// A value with a range, `offset` or `@` after it.
pub const MODIFIED: SyntaxKind = language_node(9);
/// MetricsQL's `WITH (...) expr`.
pub const TEMPLATE: SyntaxKind = language_node(10);

pub fn parse(text: &str, metricsql: bool) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lexer::lex(text);
    parse::statement(text, &lexemes, |p| {
        if !expression(p, metricsql) && !p.at_end() {
            p.error("expected an expression: a metric, a function or a number");
        }
    })
}

/// Words that never start a value.
const RESERVED: &[&str] = &[
    "by",
    "without",
    "on",
    "ignoring",
    "group_left",
    "group_right",
    "bool",
    "offset",
    "and",
    "or",
    "unless",
    "atan2",
];
/// MetricsQL's words that never start a value.
const METRICSQL_RESERVED: &[&str] = &["default", "if", "ifnot", "limit", "keep_metric_names"];

fn is_reserved(word: &str, metricsql: bool) -> bool {
    RESERVED.iter().any(|w| w.eq_ignore_ascii_case(word))
        || (metricsql && METRICSQL_RESERVED.iter().any(|w| w.eq_ignore_ascii_case(word)))
}

/// MetricsQL syntax met in a Prometheus document.
fn metricsql_only(p: &mut P<'_>, metricsql: bool, what: &str) {
    if !metricsql {
        p.error(format!(
            "{what} is MetricsQL (VictoriaMetrics); Prometheus does not take it"
        ));
    }
}

pub fn expression(p: &mut P<'_>, metricsql: bool) -> bool {
    if !p.enter() {
        if matches!(p.current(), L_PAREN | L_BRACKET | L_BRACE) {
            p.flat_group();
            return true;
        }
        return level(p, 0, metricsql);
    }
    let found = level(p, 0, metricsql);
    p.leave();
    found
}

/// The binary operator levels, lowest precedence first.
const LEVELS: usize = 6;

fn at_operator(p: &P<'_>, level: usize, metricsql: bool) -> bool {
    let text = p.text();
    match level {
        0 => p.at_word("or") || (p.at_any_word(&["default", "if", "ifnot"])),
        1 => p.at_word("and") || p.at_word("unless"),
        2 => p.at(OPERATOR) && ["==", "!=", "<=", "<", ">=", ">"].contains(&text),
        3 => p.at(OPERATOR) && (text == "+" || text == "-"),
        4 => (p.at(OPERATOR) && ["*", "/", "%"].contains(&text)) || p.at_word("atan2"),
        5 => p.at(OPERATOR) && text == "^",
        _ => {
            let _ = metricsql;
            false
        }
    }
}

fn level(p: &mut P<'_>, n: usize, metricsql: bool) -> bool {
    if n == LEVELS {
        return unary(p, metricsql);
    }
    let m = p.start();
    if !level(p, n + 1, metricsql) {
        p.abandon(m);
        return false;
    }
    let mut joined = false;
    while at_operator(p, n, metricsql) {
        if p.at(NAME) {
            if p.at_any_word(&["default", "if", "ifnot"]) {
                let word = p.text().to_string();
                metricsql_only(p, metricsql, &format!("`{word}`"));
            }
            p.keyword();
        } else {
            p.bump_as(OPERATOR);
        }
        modifiers(p);
        if !level(p, n + 1, metricsql) {
            p.error("expected an expression after the operator");
        }
        joined = true;
    }
    if joined {
        p.complete(m, BINARY);
    } else {
        p.abandon(m);
    }
    true
}

/// `bool`, `on (...)`/`ignoring (...)`, `group_left [(...)]`.
fn modifiers(p: &mut P<'_>) {
    if !p.at_any_word(&["bool", "on", "ignoring", "group_left", "group_right"]) {
        return;
    }
    let m = p.start();
    p.eat_word("bool");
    if p.at_word("on") || p.at_word("ignoring") {
        p.keyword();
        label_list(p, true);
    }
    if p.at_word("group_left") || p.at_word("group_right") {
        p.keyword();
        if p.at(L_PAREN) {
            label_list(p, false);
        }
    }
    p.complete(m, MATCHING);
}

fn unary(p: &mut P<'_>, metricsql: bool) -> bool {
    if !(p.at(OPERATOR) && (p.at_text("-") || p.at_text("+"))) {
        return modified(p, metricsql);
    }
    let m = p.start();
    while p.at(OPERATOR) && (p.at_text("-") || p.at_text("+")) {
        p.bump_as(OPERATOR);
    }
    if !modified(p, metricsql) {
        p.error("expected a value after the sign");
    }
    p.complete(m, UNARY);
    true
}

/// A value, then `[range]`, `[range:step]`, `offset` and `@` after it.
fn modified(p: &mut P<'_>, metricsql: bool) -> bool {
    let m = p.start();
    if !atom(p, metricsql) {
        p.abandon(m);
        return false;
    }
    let mut any = false;
    loop {
        if p.at(L_BRACKET) {
            range(p, metricsql);
        } else if p.at_word("offset") {
            let o = p.start();
            p.keyword();
            if p.at_text("-") {
                p.bump_as(OPERATOR);
            }
            if !(p.eat(DURATION) || (metricsql && p.eat(SyntaxKind::NUMBER))) {
                p.error("expected a duration such as 5m");
            }
            p.complete(o, OFFSET);
        } else if p.at_text("@") {
            let a = p.start();
            p.bump_as(OPERATOR);
            if p.at_text("-") {
                p.bump_as(OPERATOR);
            }
            if p.at_any_word(&["start", "end"]) && p.nth(1) == L_PAREN {
                p.bump_as(FUNCTION);
                p.bump();
                p.expect(R_PAREN, "`)`");
            } else if !p.eat(SyntaxKind::NUMBER) {
                p.error("expected a Unix time, start() or end()");
            }
            p.complete(a, AT);
        } else {
            break;
        }
        any = true;
    }
    if any {
        p.complete(m, MODIFIED);
    } else {
        p.abandon(m);
    }
    true
}

/// `[5m]` or `[1h:5m]` (`[1h:]` for the default step).
fn range(p: &mut P<'_>, metricsql: bool) {
    let m = p.start();
    p.bump();
    let length = p.eat(DURATION) || (metricsql && (p.eat(SyntaxKind::NUMBER) || expression(p, metricsql)));
    if !length && !(metricsql && p.at(COLON)) {
        p.error("expected a duration such as 5m");
    }
    if p.eat(COLON) {
        let _ = p.eat(DURATION) || (metricsql && p.eat(SyntaxKind::NUMBER));
    }
    if !p.eat(R_BRACKET) {
        p.recover("expected `]` to close the range", |p| p.at(R_BRACKET) || p.at(R_PAREN));
        p.eat(R_BRACKET);
    }
    p.complete(m, RANGE);
}

fn atom(p: &mut P<'_>, metricsql: bool) -> bool {
    match p.current() {
        SyntaxKind::NUMBER | SyntaxKind::STRING | DURATION => p.bump(),
        SyntaxKind::UNTERMINATED => {
            p.error("this string is never closed");
            p.bump();
        }
        L_PAREN => paren(p, metricsql),
        L_BRACE => {
            let m = p.start();
            matchers(p, metricsql);
            p.complete(m, SELECTOR);
        }
        NAME => return name(p, metricsql),
        _ => return false,
    }
    true
}

fn name(p: &mut P<'_>, metricsql: bool) -> bool {
    let word = p.text();
    let lower = word.to_ascii_lowercase();
    if lower == "inf" || lower == "nan" {
        p.bump_as(CONSTANT);
        return true;
    }
    if lower == "with" && p.nth(1) == L_PAREN {
        let m = p.start();
        metricsql_only(p, metricsql, "`WITH`");
        p.keyword();
        p.flat_group();
        if !expression(p, metricsql) {
            p.error("expected the expression the template is for");
        }
        p.complete(m, TEMPLATE);
        return true;
    }
    if is_reserved(word, metricsql) {
        return false;
    }
    // Aggregation operators are keywords: `sum` is never a metric.
    let aggregation = docs::all(metricsql).any(|f| f.aggregation && f.doc.name == lower);
    if aggregation {
        aggregate(p, metricsql);
        return true;
    }
    if p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_as(FUNCTION);
        arguments(p, metricsql);
        if p.at_word("keep_metric_names") {
            metricsql_only(p, metricsql, "`keep_metric_names`");
            p.keyword();
        }
        p.complete(m, CALL);
        return true;
    }
    // A metric name, maybe with matchers.
    let m = p.start();
    p.bump_as(TABLE);
    if p.at(L_BRACE) {
        matchers(p, metricsql);
    }
    p.complete(m, SELECTOR);
    true
}

/// `sum by (job) (rate(x[5m]))`, `topk(5, x) without (pod)`.
fn aggregate(p: &mut P<'_>, metricsql: bool) {
    let m = p.start();
    p.bump_as(FUNCTION);
    if p.at_word("by") || p.at_word("without") {
        grouping(p);
    }
    if p.at(L_PAREN) {
        arguments(p, metricsql);
    } else {
        p.error("expected `(` and what to aggregate");
    }
    if p.at_word("by") || p.at_word("without") {
        grouping(p);
    }
    if p.at_word("limit") {
        metricsql_only(p, metricsql, "`limit` after an aggregation");
        p.keyword();
        if !p.eat(SyntaxKind::NUMBER) {
            p.error("expected how many groups to keep");
        }
    }
    p.complete(m, CALL);
}

fn grouping(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    if p.at(L_PAREN) {
        label_list(p, true);
    } else {
        p.error("expected `(` and the labels");
    }
    p.complete(m, GROUPING);
}

/// `(job, instance)`; `required` when the list must be there.
fn label_list(p: &mut P<'_>, required: bool) {
    if !p.at(L_PAREN) {
        if required {
            p.error("expected `(` and the labels");
        }
        return;
    }
    let m = p.start();
    p.bump();
    while !p.at(R_PAREN) && !p.at_end() {
        if p.at(NAME) || p.at(SyntaxKind::STRING) {
            p.bump_as(FIELD);
        } else {
            p.recover("expected a label name", |p| p.at(COMMA) || p.at(R_PAREN));
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN, "`)` to close the labels");
    p.complete(m, LABEL_LIST);
}

fn arguments(p: &mut P<'_>, metricsql: bool) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    if !p.at(R_PAREN) {
        loop {
            if !expression(p, metricsql) {
                p.recover("expected an argument", |p| p.at(COMMA) || p.at(R_PAREN));
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    p.expect(R_PAREN, "`)` to close the arguments");
    p.complete(m, ARGS);
    p.leave();
}

fn paren(p: &mut P<'_>, metricsql: bool) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    if !expression(p, metricsql) {
        p.error("expected an expression");
    }
    p.expect(R_PAREN, "`)`");
    p.complete(m, PAREN);
    p.leave();
}

/// `{job="api", status=~"5.."}`.
fn matchers(p: &mut P<'_>, metricsql: bool) {
    let m = p.start();
    p.bump();
    while !p.at(R_BRACE) && !p.at_end() {
        matcher(p);
        if p.eat(COMMA) {
            continue;
        }
        if p.at_word("or") {
            metricsql_only(p, metricsql, "`or` between label matchers");
            p.keyword();
            continue;
        }
        break;
    }
    if !p.eat(R_BRACE) {
        p.recover("expected `}` to close the label matchers", |p| p.at(R_BRACE));
        p.eat(R_BRACE);
    }
    p.complete(m, MATCHERS);
}

fn matcher(p: &mut P<'_>) {
    let m = p.start();
    let quoted = p.at(SyntaxKind::STRING);
    if p.at(NAME) || quoted {
        p.bump_as(FIELD);
    } else {
        p.recover("expected a label name", |p| p.at(COMMA) || p.at(R_BRACE));
        p.complete(m, MATCHER);
        return;
    }
    if p.at(OPERATOR) && ["=", "!=", "=~", "!~"].contains(&p.text()) {
        p.bump_as(OPERATOR);
        if !(p.eat(SyntaxKind::STRING)) {
            if p.at(SyntaxKind::UNTERMINATED) {
                p.error("this string is never closed");
                p.bump();
            } else {
                p.error("expected a quoted value such as \"api\"");
            }
        }
    } else if !quoted {
        p.error("expected =, !=, =~ or !~ and a value");
    }
    p.complete(m, MATCHER);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(text: &str, metricsql: bool) -> Vec<String> {
        let (tree, errors) = parse(text, metricsql);
        assert_eq!(tree.text(), text);
        errors.into_iter().map(|e| e.message).collect()
    }

    #[test]
    fn the_guard_corpus_reads_cleanly() {
        for text in [
            "up",
            "up{job=\"prometheus\"}",
            "rate(http_requests_total{job=\"api\", status=~\"5..\"}[5m])",
            "sum by (job) (rate(http_requests_total[5m])) / on(job) group_left sum by (job) (up)",
            "sum(rate(x[1m])) without (instance)",
            "histogram_quantile(0.9, sum(rate(request_duration_seconds_bucket[10m])) by (le))",
            "http_requests_total offset 1h",
            "http_requests_total @ 1609746000",
            "http_requests_total @ start()",
            "{__name__=~\"job:.*\", job!=\"x\"}",
            "max_over_time(deriv(rate(distance_covered_total[5s])[30s:5s])[10m:])",
            "label_replace(up, \"foo\", \"$1\", \"job\", \"(.*)\")",
            "-1 * up",
            "up > bool 0",
            "up and on() vector(1) or absent(up) unless up == 0",
            "count_values(\"version\", build_version)",
            "1e3 + 0x1f - .5 * Inf / NaN",
            "rate(x[1h30m]) * 2 ^ 3 % 4",
            "{job=`api`, path='/x'}",
            "up\n  # a note between lines\n  * 2",
            "# just a note\nup",
            "up # trailing note",
            "# range 1h step 1m\nrate(x[5m])",
            "{\"my.metric\", job=\"x\"}",
        ] {
            assert_eq!(errors(text, false), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn metricsql_reads_in_its_dialect_and_is_reported_in_prometheus() {
        for text in [
            "sum(rate(x[5m])) by (job) limit 10",
            "rate(x[5m]) keep_metric_names",
            "x default 0",
            "{a=\"b\" or c=\"d\"}",
            "WITH (f(a) = a * 2) f(up)",
            "rate(x)",
        ] {
            assert_eq!(errors(text, true), Vec::<String>::new(), "{text}");
        }
        assert!(errors("x default 0", false)[0].contains("MetricsQL"));
        assert!(errors("sum(x) limit 3", false)[0].contains("MetricsQL"));
    }

    #[test]
    fn half_typed_text_still_has_a_tree() {
        assert!(!errors("rate(", false).is_empty());
        assert!(!errors("up{job=", false).is_empty());
        assert!(!errors("sum by (", false).is_empty());
        assert!(!errors("up[5m", false).is_empty());
        let deep = format!("{}1{}", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(parse(&deep, false).0.text(), deep);
    }
}
