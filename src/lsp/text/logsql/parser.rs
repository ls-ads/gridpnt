//! LogsQL's grammar: filters, then pipes.
//!
//! Filters are words and phrases (searched in `_msg`), `field:` filters,
//! stream filters (`{app="nginx"}`, `_stream:{...}`), filter calls
//! (`in(...)`, `range(...)` ...), `*`, and groups, joined by `AND` (or
//! nothing), `OR` and `NOT` (also `-` and `!`), with `AND` binding closer.
//!
//! Each pipe after `|` is read by one rule: its name, then names (fields),
//! values, calls, lists in brackets, and the words it takes as options.
//! What a pipe names itself is a `VARIABLE`: the name after `as`, a `stats`
//! result written without `as`, the target of `copy` and `rename`. `filter`
//! and `where` hold filters; `join` and `union` hold a query in brackets,
//! as `in(...)` and `contains_any(...)` may.
//!
//! The guard refuses what LogsQL would read differently, an unknown pipe
//! or filter among them; the parser reads those too, and reports only
//! text it cannot read at all.

use std::sync::Arc;

use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{Node, SyntaxKind};
use crate::lsp::text::kinds::{
    ARGS, BINARY, CALL, CLAUSE, COLON, COMMA, DURATION, FIELD, FUNCTION, L_BRACE, L_BRACKET, L_PAREN, NAME, NAMES,
    OPERATOR, PAREN, PIPE, PIPELINE, R_BRACE, R_BRACKET, R_PAREN, SUBQUERY, UNARY, VARIABLE, language_node,
};
use crate::lsp::text::parse::{self, P};

use super::{docs, lexer};

/// The filters of a query, before its first pipe (or in `filter`).
pub const FILTERS: SyntaxKind = language_node(0);
/// `field:value`, `field:>500`, `field:in(...)`.
pub const FIELD_FILTER: SyntaxKind = language_node(1);
/// `{app="nginx", env=~"prod|dev"}`.
pub const STREAM: SyntaxKind = language_node(2);
/// `app="nginx"` in a stream filter.
pub const MATCHER: SyntaxKind = language_node(3);

pub fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lexer::lex(text);
    parse::statement(text, &lexemes, |p| query(p, None))
}

/// Pipes that hold a query in brackets.
const QUERY_PIPES: &[&str] = &["join", "union"];
/// Pipes whose results may be named without `as`.
const STATS_PIPES: &[&str] = &["stats", "running_stats", "total_stats"];
/// Pipes that name a new field after each field they read.
const PAIR_PIPES: &[&str] = &["copy", "cp", "rename", "mv"];

fn at_query_end(p: &P<'_>, stop: Option<SyntaxKind>) -> bool {
    p.at_end() || stop.is_some_and(|kind| p.at(kind))
}

/// Filters, then pipes, up to the end or the bracket `stop` closes.
fn query(p: &mut P<'_>, stop: Option<SyntaxKind>) {
    let m = p.start();
    if !p.at(PIPE) && !at_query_end(p, stop) {
        filters(p, stop);
    }
    loop {
        if p.at(PIPE) {
            pipe(p, stop);
        } else if at_query_end(p, stop) {
            break;
        } else {
            p.recover("expected `|` and a pipe", |p| p.at(PIPE) || at_query_end(p, stop));
        }
    }
    p.complete(m, PIPELINE);
}

fn at_filters_end(p: &P<'_>, stop: Option<SyntaxKind>) -> bool {
    at_query_end(p, stop) || p.at(PIPE) || p.at(R_PAREN)
}

fn filters(p: &mut P<'_>, stop: Option<SyntaxKind>) {
    let m = p.start();
    if !or_level(p, stop) && !at_filters_end(p, stop) {
        p.err_and_bump("expected a filter: a word, a phrase, field:value or *");
    }
    while !at_filters_end(p, stop) {
        // What no filter starts with, such as a stray `]`.
        p.err_and_bump("expected a filter, `|` or the end of the query");
        or_level(p, stop);
    }
    p.complete(m, FILTERS);
}

fn or_level(p: &mut P<'_>, stop: Option<SyntaxKind>) -> bool {
    let m = p.start();
    if !and_level(p, stop) {
        p.abandon(m);
        return false;
    }
    let mut joined = false;
    while p.at_word("OR") {
        p.keyword();
        if !and_level(p, stop) {
            p.error("expected a filter after OR");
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

/// Filters side by side, or joined by `AND`.
fn and_level(p: &mut P<'_>, stop: Option<SyntaxKind>) -> bool {
    let m = p.start();
    if !unary(p, stop) {
        p.abandon(m);
        return false;
    }
    let mut joined = false;
    loop {
        if p.at_word("AND") {
            p.keyword();
            if !unary(p, stop) {
                p.error("expected a filter after AND");
            }
        } else if starts_filter(p) {
            unary(p, stop);
        } else {
            break;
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

/// Whether a filter starts here (as the next of filters side by side).
fn starts_filter(p: &P<'_>) -> bool {
    match p.current() {
        NAME => !p.at_word("OR") && !p.at_word("AND"),
        SyntaxKind::STRING | SyntaxKind::NUMBER | DURATION | L_PAREN | L_BRACE => true,
        OPERATOR => {
            matches!(
                p.text(),
                "-" | "!" | "*" | "~" | "=" | ">" | ">=" | "<" | "<=" | "!=" | "!~" | "=~"
            ) || is_arithmetic(p.text())
        }
        SyntaxKind::UNTERMINATED => true,
        _ => false,
    }
}

/// Whether `text` is made of `+ - / % ^` alone: an operator in `math`, a
/// word like any other among the filters.
fn is_arithmetic(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| "+-/%^".contains(c))
}

fn unary(p: &mut P<'_>, stop: Option<SyntaxKind>) -> bool {
    let negation = p.at_word("NOT") || (p.at(OPERATOR) && (p.at_text("-") || p.at_text("!")));
    if !negation {
        return atom(p, stop);
    }
    let m = p.start();
    if p.at(NAME) {
        p.keyword();
    } else {
        p.bump_as(OPERATOR);
    }
    if !p.enter() {
        p.abandon(m);
        return true;
    }
    if !unary(p, stop) {
        p.error("expected a filter to negate");
    }
    p.leave();
    p.complete(m, UNARY);
    true
}

fn atom(p: &mut P<'_>, stop: Option<SyntaxKind>) -> bool {
    match p.current() {
        L_PAREN => group(p),
        L_BRACE => stream(p),
        SyntaxKind::UNTERMINATED => {
            p.error("this phrase is never closed");
            p.bump();
        }
        OPERATOR if p.at_text("*") => p.bump(),
        // `/` searched for as a word.
        OPERATOR if is_arithmetic(p.text()) => {
            p.bump();
            wildcard(p);
        }
        // `~"regexp"`, `="exact"`, `>5`: on `_msg`.
        OPERATOR => value_filter(p, stop),
        NAME | SyntaxKind::STRING | SyntaxKind::NUMBER | DURATION => {
            if p.nth(1) == COLON {
                field_filter(p, stop);
            } else if p.at(NAME) && p.nth(1) == L_PAREN {
                filter_call(p);
            } else {
                p.bump();
                wildcard(p);
            }
        }
        _ => return false,
    }
    true
}

/// `*` after a word or phrase: a prefix.
fn wildcard(p: &mut P<'_>) {
    if p.at(OPERATOR) && p.at_text("*") {
        p.bump();
    }
}

/// `( filters )`.
fn group(p: &mut P<'_>) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    if !or_level(p, Some(R_PAREN)) && !p.at(R_PAREN) {
        p.error("expected a filter");
    }
    if !p.eat(R_PAREN) {
        p.recover("expected `)` to close the group", |p| p.at(R_PAREN) || p.at(PIPE));
        p.eat(R_PAREN);
    }
    p.complete(m, PAREN);
    p.leave();
}

/// `field:filter`.
fn field_filter(p: &mut P<'_>, stop: Option<SyntaxKind>) {
    let m = p.start();
    p.bump_as(FIELD);
    p.bump();
    value_filter(p, stop);
    p.complete(m, FIELD_FILTER);
}

/// What follows `field:` (or stands alone, for `_msg`).
fn value_filter(p: &mut P<'_>, stop: Option<SyntaxKind>) {
    match p.current() {
        L_BRACE => stream(p),
        L_PAREN => group(p),
        L_BRACKET => p.flat_group(),
        OPERATOR if p.at_text("*") => p.bump(),
        OPERATOR => {
            p.bump_as(OPERATOR);
            // `:!=`, `:>=` after a `:!` or `:>` typed apart.
            if p.at(OPERATOR) && p.at_text("=") {
                p.bump();
            }
            match p.current() {
                NAME if p.nth(1) == L_PAREN => filter_call(p),
                NAME | SyntaxKind::STRING | SyntaxKind::NUMBER | DURATION => {
                    p.bump();
                    wildcard(p);
                }
                OPERATOR if p.at_text("-") || p.at_text("*") => {
                    p.bump();
                    if matches!(p.current(), NAME | SyntaxKind::NUMBER | DURATION) {
                        p.bump();
                    }
                }
                SyntaxKind::UNTERMINATED => {
                    p.error("this phrase is never closed");
                    p.bump();
                }
                _ => p.error("expected a value"),
            }
        }
        NAME if matches!(p.nth(1), L_PAREN | L_BRACKET) => filter_call(p),
        NAME | SyntaxKind::STRING | SyntaxKind::NUMBER | DURATION => {
            p.bump();
            wildcard(p);
        }
        SyntaxKind::UNTERMINATED => {
            p.error("this phrase is never closed");
            p.bump();
        }
        _ if at_filters_end(p, stop) => p.error("expected a value after `:`"),
        _ => p.err_and_bump("expected a value after `:`"),
    }
    // `_time:5m offset 1h`.
    if p.at_word("offset") && matches!(p.nth(1), DURATION | SyntaxKind::NUMBER) {
        p.keyword();
        p.bump();
    }
}

/// `in(...)`, `range(500, 599)`, `range[1, 5)`, `day_range[08:00, 18:00)`.
fn filter_call(p: &mut P<'_>) {
    let m = p.start();
    p.bump_as(FUNCTION);
    if p.at(L_PAREN) {
        arguments(p);
    } else if p.at(L_BRACKET) {
        p.flat_group();
    }
    p.complete(m, CALL);
}

/// A call's arguments: values and fields, nested calls, or a query.
fn arguments(p: &mut P<'_>) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    if holds_query(p) {
        subquery(p);
    } else {
        p.bump();
        while !p.at(R_PAREN) && !p.at_end() && !p.at(PIPE) {
            match p.current() {
                NAME if p.nth(1) == L_PAREN => {
                    let call = p.start();
                    p.bump_as(FUNCTION);
                    arguments(p);
                    p.complete(call, CALL);
                }
                NAME => p.bump_as(FIELD),
                L_PAREN | L_BRACKET | L_BRACE => p.flat_group(),
                R_BRACKET | R_BRACE => p.err_and_bump("a closing bracket without its opening one"),
                _ => p.bump(),
            }
        }
        p.expect(R_PAREN, "`)` to close the arguments");
    }
    p.complete(m, ARGS);
    p.leave();
}

/// Whether the `(` here holds a query: a `|` inside it at its own depth.
fn holds_query(p: &P<'_>) -> bool {
    let Some(close) = p.closing(0, 100_000) else {
        return false;
    };
    let mut depth = 0usize;
    for n in 1..close {
        match p.nth(n) {
            L_PAREN | L_BRACKET | L_BRACE => depth += 1,
            R_PAREN | R_BRACKET | R_BRACE => depth = depth.saturating_sub(1),
            PIPE if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

/// `( query )`.
fn subquery(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    query(p, Some(R_PAREN));
    p.expect(R_PAREN, "`)` to close the query");
    p.complete(m, SUBQUERY);
}

/// `{app="nginx", env=~"prod|dev"}`, `{app in ("a", "b")}`.
fn stream(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    while !p.at(R_BRACE) && !p.at_end() && !p.at(PIPE) {
        let matcher = p.start();
        if p.at(NAME) || p.at(SyntaxKind::STRING) {
            p.bump_as(FIELD);
            if p.at(OPERATOR) && ["=", "!=", "=~", "!~"].contains(&p.text()) {
                p.bump_as(OPERATOR);
                if !p.eat(SyntaxKind::STRING) && !p.eat(NAME) {
                    p.error("expected a quoted value such as \"nginx\"");
                }
            } else if p.at_word("in") || p.at_word("not_in") {
                p.keyword();
                if p.at(L_PAREN) {
                    arguments(p);
                } else {
                    p.error("expected `(` and the values");
                }
            } else {
                p.error("expected =, !=, =~, !~ or in(...) and a value");
            }
        } else {
            p.recover("expected a stream field", |p| {
                p.at(COMMA) || p.at(R_BRACE) || p.at(PIPE)
            });
        }
        p.complete(matcher, MATCHER);
        if !(p.eat(COMMA) || p.eat_word("or")) {
            break;
        }
    }
    if !p.eat(R_BRACE) {
        p.recover("expected `}` to close the stream filter", |p| {
            p.at(R_BRACE) || p.at(PIPE)
        });
        p.eat(R_BRACE);
    }
    p.complete(m, STREAM);
}

/// `| name ...`.
fn pipe(p: &mut P<'_>, stop: Option<SyntaxKind>) {
    let m = p.start();
    p.bump();
    if p.at(NAME) {
        let word = p.text().to_ascii_lowercase();
        p.keyword();
        match word.as_str() {
            "filter" | "where" => {
                if !at_filters_end(p, stop) {
                    filters(p, stop);
                }
            }
            _ => pipe_body(p, &word, stop),
        }
    } else {
        p.error("expected a pipe such as fields, stats, sort or limit");
    }
    p.complete(m, CLAUSE);
}

/// What follows a pipe's name, read by one rule for every pipe.
fn pipe_body(p: &mut P<'_>, pipe: &str, stop: Option<SyntaxKind>) {
    let stats = STATS_PIPES.contains(&pipe);
    let pairs = PAIR_PIPES.contains(&pipe);
    // The last word read, for what a `(` after it holds.
    let mut last_word = String::new();
    // In `copy a as b, c d`: a field has been read and its new name not.
    let mut source_read = false;
    while !at_query_end(p, stop) && !p.at(PIPE) {
        let kind = p.current();
        let word = if kind == NAME {
            p.text().to_ascii_lowercase()
        } else {
            String::new()
        };
        match kind {
            L_PAREN => {
                if QUERY_PIPES.contains(&pipe) && last_word != "by" {
                    subquery(p);
                } else if last_word == "if" {
                    group(p);
                } else {
                    names(p);
                }
            }
            NAME if p.nth(1) == L_PAREN && word != "if" && word != "by" && word != "fields" => {
                let call = p.start();
                p.bump_as(FUNCTION);
                arguments(p);
                p.complete(call, CALL);
            }
            NAME if word == "as" => {
                p.keyword();
                if p.at(NAME) || p.at(SyntaxKind::STRING) {
                    p.bump_as(VARIABLE);
                }
                source_read = false;
            }
            NAME if docs::PIPE_WORDS.contains(&word.as_str()) => p.keyword(),
            // `stats count() logs`: a result named without `as`.
            NAME | SyntaxKind::STRING if stats && p.previous() == R_PAREN => p.bump_as(VARIABLE),
            NAME | SyntaxKind::STRING if pairs && source_read => {
                p.bump_as(VARIABLE);
                source_read = false;
            }
            NAME => {
                p.bump_as(FIELD);
                source_read = pairs;
            }
            COMMA => {
                p.bump();
                source_read = false;
            }
            L_BRACKET | L_BRACE => p.flat_group(),
            R_PAREN | R_BRACKET | R_BRACE => p.err_and_bump("a closing bracket without its opening one"),
            _ => p.bump(),
        }
        last_word = word;
    }
}

/// `(field, ...)`: a list of fields, as after `by` and `fields`.
fn names(p: &mut P<'_>) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    while !p.at(R_PAREN) && !p.at_end() && !p.at(PIPE) {
        match p.current() {
            NAME if p.at_any_word(&["desc", "asc"]) => p.keyword(),
            NAME if p.nth(1) == L_PAREN => {
                let call = p.start();
                p.bump_as(FUNCTION);
                arguments(p);
                p.complete(call, CALL);
            }
            NAME => p.bump_as(FIELD),
            L_PAREN | L_BRACKET | L_BRACE => p.flat_group(),
            R_BRACKET | R_BRACE => p.err_and_bump("a closing bracket without its opening one"),
            _ => p.bump(),
        }
    }
    p.expect(R_PAREN, "`)` to close the list");
    p.complete(m, NAMES);
    p.leave();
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
    fn the_corpus_reads_cleanly() {
        for text in crate::lsp::text::corpus::LOGSQL {
            assert_eq!(errors(text), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn half_typed_text_still_has_a_tree() {
        assert!(!errors("level:").is_empty());
        assert!(!errors("error |").is_empty());
        assert!(!errors("{app=").is_empty());
        assert!(!errors("(error").is_empty());
        let deep = format!("{}error{}", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(parse(&deep).0.text(), deep);
        let negated = format!("{}error", "-".repeat(5000));
        assert_eq!(parse(&negated).0.text(), negated);
    }
}
