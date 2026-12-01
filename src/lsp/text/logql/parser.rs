//! LogQL's grammar. A log query is a stream selector and a pipeline:
//! line filters (`|= "error"`), parsers (`| json`, `| logfmt`), label
//! filters (`| status >= 500`), formatting (`| line_format ...`) and
//! `| unwrap`. A metric query wraps log ranges (`{...} | ... [5m]`) in
//! range aggregations (`rate`, `sum_over_time` ...), and those in vector
//! aggregations and binary operators, as PromQL does.

use std::sync::Arc;

use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{Node, SyntaxKind};
use crate::lsp::text::kinds::{
    ARGS, ASSIGNMENT, BINARY, CALL, CLAUSE, COMMA, DURATION, FIELD, FUNCTION, L_BRACE, L_BRACKET, L_PAREN, NAME,
    OPERATOR, PAREN, PIPE, R_BRACE, R_BRACKET, R_PAREN, UNARY, VARIABLE, language_node,
};
use crate::lsp::text::parse::{self, P};

use super::{docs, lexer};

/// `{app="api", env=~"prod|dev"}`.
pub const SELECTOR: SyntaxKind = language_node(0);
/// `app="api"`.
pub const MATCHER: SyntaxKind = language_node(1);
/// A selector and its pipeline, and its range when it has one.
pub const LOG: SyntaxKind = language_node(2);
/// `|= "error" or "fatal"`.
pub const LINE_FILTER: SyntaxKind = language_node(3);
/// `status >= 500`, in a label filter stage.
pub const LABEL_FILTER: SyntaxKind = language_node(4);
/// `[5m]`.
pub const RANGE: SyntaxKind = language_node(5);
pub const OFFSET: SyntaxKind = language_node(6);
/// `by (level)`, `without (pod)`.
pub const GROUPING: SyntaxKind = language_node(7);
/// `(level, pod)`.
pub const LABEL_LIST: SyntaxKind = language_node(8);
/// `on (app) group_left`, `bool`.
pub const MATCHING: SyntaxKind = language_node(9);

pub fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lexer::lex(text);
    parse::statement(text, &lexemes, |p| {
        if !expression(p) && !p.at_end() {
            p.error("expected a stream selector such as {app=\"api\"}, or a function such as rate(...)");
        }
    })
}

const STAGE_WORDS: &[&str] = &[
    "json",
    "logfmt",
    "regexp",
    "pattern",
    "unpack",
    "line_format",
    "label_format",
    "drop",
    "keep",
    "decolorize",
    "unwrap",
];

/// Operators that compare a label with a value.
const COMPARISONS: &[&str] = &["=", "!=", "=~", "!~", ">", ">=", "<", "<=", "=="];

pub fn is_stage_word(word: &str) -> bool {
    STAGE_WORDS.iter().any(|w| w.eq_ignore_ascii_case(word))
}

fn at_line_filter(p: &P<'_>) -> bool {
    p.at(OPERATOR)
        && ["|=", "|~", "|>", "!=", "!~", "!>"].contains(&p.text())
        && (matches!(p.nth(1), SyntaxKind::STRING | SyntaxKind::UNTERMINATED)
            || (p.nth_word(1, "ip") && p.nth(2) == L_PAREN))
}

pub fn expression(p: &mut P<'_>) -> bool {
    if !p.enter() {
        if matches!(p.current(), L_PAREN | L_BRACKET | L_BRACE) {
            p.flat_group();
            return true;
        }
        return level(p, 0);
    }
    let found = level(p, 0);
    p.leave();
    found
}

const LEVELS: usize = 6;

fn at_operator(p: &P<'_>, level: usize) -> bool {
    let text = p.text();
    match level {
        0 => p.at_word("or"),
        1 => p.at_word("and") || p.at_word("unless"),
        2 => p.at(OPERATOR) && ["==", "!=", "<=", "<", ">=", ">"].contains(&text) && !at_line_filter(p),
        3 => p.at(OPERATOR) && (text == "+" || text == "-"),
        4 => p.at(OPERATOR) && ["*", "/", "%"].contains(&text),
        5 => p.at(OPERATOR) && text == "^",
        _ => false,
    }
}

fn level(p: &mut P<'_>, n: usize) -> bool {
    if n == LEVELS {
        return unary(p);
    }
    let m = p.start();
    if !level(p, n + 1) {
        p.abandon(m);
        return false;
    }
    let mut joined = false;
    while at_operator(p, n) {
        if p.at(NAME) {
            p.keyword();
        } else {
            p.bump_as(OPERATOR);
        }
        if p.at_any_word(&["bool", "on", "ignoring", "group_left", "group_right"]) {
            let matching = p.start();
            p.eat_word("bool");
            if p.at_word("on") || p.at_word("ignoring") {
                p.keyword();
                label_list(p);
            }
            if p.at_word("group_left") || p.at_word("group_right") {
                p.keyword();
                if p.at(L_PAREN) {
                    label_list(p);
                }
            }
            p.complete(matching, MATCHING);
        }
        if !level(p, n + 1) {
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

fn unary(p: &mut P<'_>) -> bool {
    if !(p.at(OPERATOR) && (p.at_text("-") || p.at_text("+"))) {
        return operand(p);
    }
    let m = p.start();
    while p.at(OPERATOR) && (p.at_text("-") || p.at_text("+")) {
        p.bump_as(OPERATOR);
    }
    if !operand(p) {
        p.error("expected a value after the sign");
    }
    p.complete(m, UNARY);
    true
}

fn operand(p: &mut P<'_>) -> bool {
    match p.current() {
        SyntaxKind::NUMBER | DURATION | SyntaxKind::STRING => p.bump(),
        L_BRACE => log(p),
        L_PAREN => {
            if !p.enter() {
                p.flat_group();
                return true;
            }
            let m = p.start();
            p.bump();
            if !expression(p) {
                p.error("expected an expression");
            }
            p.expect(R_PAREN, "`)`");
            p.complete(m, PAREN);
            p.leave();
        }
        NAME if p.nth(1) == L_PAREN || p.nth_word(1, "by") || p.nth_word(1, "without") => call(p),
        NAME if docs::is_aggregation(p.text()) || docs::is_range_function(p.text()) => call(p),
        _ => return false,
    }
    true
}

/// A function or aggregation: `rate({...}[5m])`, `sum by (app) (...)`.
fn call(p: &mut P<'_>) {
    let m = p.start();
    p.bump_as(FUNCTION);
    if p.at_word("by") || p.at_word("without") {
        grouping(p);
    }
    if p.at(L_PAREN) {
        arguments(p);
    } else {
        p.error("expected `(`");
    }
    if p.at_word("by") || p.at_word("without") {
        grouping(p);
    }
    p.complete(m, CALL);
}

fn arguments(p: &mut P<'_>) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    if !p.at(R_PAREN) {
        loop {
            if !expression(p) {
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

fn grouping(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    label_list(p);
    p.complete(m, GROUPING);
}

fn label_list(p: &mut P<'_>) {
    if !p.at(L_PAREN) {
        p.error("expected `(` and the labels");
        return;
    }
    let m = p.start();
    p.bump();
    while !p.at(R_PAREN) && !p.at_end() {
        if p.at(NAME) {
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

/// A selector, its pipeline, and the range a range aggregation takes.
fn log(p: &mut P<'_>) {
    let m = p.start();
    selector(p);
    loop {
        if at_line_filter(p) {
            line_filter(p);
        } else if p.at(PIPE) {
            stage(p);
        } else {
            break;
        }
    }
    if p.at(L_BRACKET) {
        let r = p.start();
        p.bump();
        if !p.eat(DURATION) {
            p.error("expected a duration such as 5m");
        }
        if !p.eat(R_BRACKET) {
            p.recover("expected `]` to close the range", |p| p.at(R_BRACKET) || p.at(R_PAREN));
            p.eat(R_BRACKET);
        }
        p.complete(r, RANGE);
        if p.at_word("offset") {
            let o = p.start();
            p.keyword();
            if !p.eat(DURATION) {
                p.error("expected a duration such as 1h");
            }
            p.complete(o, OFFSET);
        }
    }
    p.complete(m, LOG);
}

fn selector(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    while !p.at(R_BRACE) && !p.at_end() {
        let matcher = p.start();
        if p.at(NAME) {
            p.bump_as(FIELD);
            if p.at(OPERATOR) && ["=", "!=", "=~", "!~"].contains(&p.text()) {
                p.bump_as(OPERATOR);
                value(p, "a quoted value such as \"api\"");
            } else {
                p.error("expected =, !=, =~ or !~ and a value");
            }
        } else {
            p.recover("expected a label name", |p| p.at(COMMA) || p.at(R_BRACE));
        }
        p.complete(matcher, MATCHER);
        if !p.eat(COMMA) {
            break;
        }
    }
    if !p.eat(R_BRACE) {
        p.recover("expected `}` to close the stream selector", |p| p.at(R_BRACE));
        p.eat(R_BRACE);
    }
    p.complete(m, SELECTOR);
}

/// A string, or reports `what` was expected.
fn value(p: &mut P<'_>, what: &str) {
    if p.eat(SyntaxKind::STRING) {
        return;
    }
    if p.at(SyntaxKind::UNTERMINATED) {
        p.error("this string is never closed");
        p.bump();
        return;
    }
    p.error(format!("expected {what}"));
}

/// `|= "a" or "b"`, `!= ip("10.0.0.0/8")`.
fn line_filter(p: &mut P<'_>) {
    let m = p.start();
    p.bump_as(OPERATOR);
    filter_value(p);
    while p.at_word("or") && (matches!(p.nth(1), SyntaxKind::STRING | SyntaxKind::UNTERMINATED) || p.nth_word(1, "ip"))
    {
        p.keyword();
        filter_value(p);
    }
    p.complete(m, LINE_FILTER);
}

fn filter_value(p: &mut P<'_>) {
    if p.at_word("ip") && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_as(FUNCTION);
        arguments(p);
        p.complete(m, CALL);
    } else {
        value(p, "a quoted string");
    }
}

/// `| stage ...` or `| label filter`.
fn stage(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    if p.at(NAME) && is_stage_word(p.text()) && !matches!(p.nth(1), OPERATOR) {
        let word = p.text().to_ascii_lowercase();
        p.keyword();
        stage_body(p, &word);
    } else if p.at(NAME) || p.at(L_PAREN) {
        label_filters(p);
    } else {
        p.error("expected a stage such as json, logfmt or line_format, or a label filter such as status >= 500");
    }
    p.complete(m, CLAUSE);
}

fn stage_body(p: &mut P<'_>, word: &str) {
    match word {
        "json" | "logfmt" => {
            while p.at(lexer::FLAG) {
                p.bump();
            }
            if p.at(NAME) {
                loop {
                    let item = p.start();
                    // `status="response.status"` names a label of its own;
                    // a bare `level` extracts the line's key by its name.
                    let kind = if p.nth_text(1) == "=" { VARIABLE } else { FIELD };
                    p.bump_as(kind);
                    if p.at_text("=") {
                        p.bump_as(OPERATOR);
                        if p.at(NAME) {
                            p.bump_as(FIELD);
                        } else if !p.eat(SyntaxKind::STRING) {
                            p.error("expected a quoted path or a key");
                        }
                    }
                    p.complete(item, ASSIGNMENT);
                    if !p.eat(COMMA) {
                        break;
                    }
                }
            }
        }
        "regexp" | "pattern" | "line_format" => value(p, "a quoted string"),
        "label_format" => loop {
            let item = p.start();
            if p.at(NAME) {
                p.bump_as(VARIABLE);
            } else {
                p.error("expected a label name");
            }
            if p.at_text("=") {
                p.bump_as(OPERATOR);
                if p.at(NAME) {
                    p.bump_as(FIELD);
                } else {
                    value(p, "a label or a quoted template");
                }
            } else {
                p.error("expected `=`");
            }
            p.complete(item, ASSIGNMENT);
            if !p.eat(COMMA) {
                break;
            }
        },
        "drop" | "keep" => loop {
            let item = p.start();
            if p.at(NAME) {
                p.bump_as(FIELD);
                if p.at(OPERATOR) && COMPARISONS.contains(&p.text()) {
                    p.bump_as(OPERATOR);
                    value(p, "a quoted value");
                }
            } else {
                p.error("expected a label name");
            }
            p.complete(item, LABEL_FILTER);
            if !p.eat(COMMA) {
                break;
            }
        },
        "unwrap" => {
            if p.at(NAME) && p.nth(1) == L_PAREN {
                let m = p.start();
                p.bump_as(FUNCTION);
                p.bump();
                if p.at(NAME) {
                    p.bump_as(FIELD);
                } else {
                    p.error("expected a label name");
                }
                p.expect(R_PAREN, "`)`");
                p.complete(m, CALL);
            } else if p.at(NAME) {
                p.bump_as(FIELD);
            } else {
                p.error("expected the label to unwrap");
            }
        }
        _ => {}
    }
}

/// Label filters joined by `and`, `or`, `,` or a space, with brackets.
fn label_filters(p: &mut P<'_>) {
    loop {
        if p.at(L_PAREN) {
            if !p.enter() {
                p.flat_group();
            } else {
                let m = p.start();
                p.bump();
                label_filters(p);
                p.expect(R_PAREN, "`)`");
                p.complete(m, PAREN);
                p.leave();
            }
        } else if p.at(NAME) {
            let m = p.start();
            p.bump_as(FIELD);
            if p.at(OPERATOR) && COMPARISONS.contains(&p.text()) {
                p.bump_as(OPERATOR);
                match p.current() {
                    SyntaxKind::STRING | SyntaxKind::NUMBER | DURATION => p.bump(),
                    NAME if p.at_word("ip") && p.nth(1) == L_PAREN => {
                        let call = p.start();
                        p.bump_as(FUNCTION);
                        arguments(p);
                        p.complete(call, CALL);
                    }
                    _ => p.error("expected a value: a quoted string, a number, a duration or a size"),
                }
            } else {
                p.error("expected a comparison such as = or >=");
            }
            p.complete(m, LABEL_FILTER);
        } else {
            p.error("expected a label filter such as status >= 500");
            return;
        }
        if p.at_word("and") || p.at_word("or") {
            p.keyword();
        } else if !p.eat(COMMA) && !(p.at(NAME) && p.nth(1) == OPERATOR) && !p.at(L_PAREN) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(text: &str) -> Vec<String> {
        let (tree, errors) = parse(text);
        assert_eq!(tree.text(), text);
        errors.into_iter().map(|e| e.message).collect()
    }

    #[test]
    fn the_guard_corpus_reads_cleanly() {
        for text in [
            "{app=\"api\"}",
            "{app=\"api\", env=~\"prod|staging\", pod!=\"x\", ns!~\"kube-.*\"}",
            "{app=\"api\"} |= \"error\" != \"timeout\" |~ \"5\\\\d\\\\d\" !~ `debug|trace`",
            "{app=\"api\"} |> \"<_> error <_>\" !> \"health\"",
            "{app=\"api\"} |= \"a\" or \"b\"",
            "{app=\"api\"} |= ip(\"10.0.0.0/8\")",
            "{app=\"api\"} | json status=\"response.status\", path=\"request.path\"",
            "{app=\"api\"} | logfmt --strict --keep-empty",
            "{app=\"api\"} | logfmt level, msg=\"message\"",
            "{app=\"api\"} | regexp `(?P<ip>\\S+) (?P<method>\\w+)`",
            "{app=\"api\"} | pattern `<ip> - - <_> \"<method> <uri> <_>\" <status> <size>`",
            "{app=\"api\"} | unpack",
            "{app=\"api\"} | json | status >= 500 and duration > 1.5s or size < 10KB",
            "{app=\"api\"} | json | (level=\"error\" or level=\"warn\"), path!~\"/health.*\"",
            "{app=\"api\"} | json | __error__=\"\"",
            "{app=\"api\"} | line_format \"{{.level}}: {{.msg}}\"",
            "{app=\"api\"} | label_format lvl=level, msg=\"{{.message | ToUpper}}\"",
            "{app=\"api\"} | drop instance, pod=\"p1\" | keep app, level",
            "{app=\"api\"} | decolorize",
            "{app=\"api\"} | addr = ip(\"192.168.0.0/16\")",
            "{app=\"api\"} # a trailing note",
            "rate({app=\"api\"}[5m])",
            "count_over_time({app=\"api\"} |= \"error\" [5m])",
            "sum by (level) (count_over_time({app=\"api\"} | json [1m]))",
            "sum(rate({app=\"api\"}[5m])) without (pod)",
            "topk(5, sum by (path) (rate({app=\"api\"} | json [5m])))",
            "quantile_over_time(0.99, {app=\"api\"} | json | unwrap duration(latency) [5m]) by (path)",
            "sum_over_time({app=\"api\"} | logfmt | unwrap bytes(size) | __error__=\"\" [1h])",
            "sum(rate({app=\"a\"}[1m])) / sum(rate({app=\"b\"}[1m])) > 0.5",
            "sum(count_over_time({app=\"a\"}[1m] offset 1h))",
            "absent_over_time({app=\"api\"}[10m])",
            "vector(1)",
            "label_replace(rate({app=\"api\"}[1m]), \"dst\", \"$1\", \"app\", \"(.*)\")",
            "(sum(rate({app=\"a\"}[1m])))",
            "# range 1h\n{app=\"api\"}",
        ] {
            assert_eq!(errors(text), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn half_typed_text_still_has_a_tree() {
        assert!(!errors("{app=").is_empty());
        assert!(!errors("{app=\"api\"} |").is_empty());
        assert!(!errors("rate({app=\"x\"}[").is_empty());
        let deep = format!("{}1{}", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(parse(&deep).0.text(), deep);
    }
}
