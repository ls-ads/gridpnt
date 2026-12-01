//! The Logs Insights query language's grammar: commands joined by `|`,
//! each a `CLAUSE` starting with its name (any case, as Logs Insights
//! reads it). `fields`, `display`, `filter`, `stats`, `sort`, `parse`,
//! `dedup`, `unnest` and the rest are read in detail; an expression is a
//! condition (`and`, `or`, `not`, comparisons, `like`, `in`) over sums and
//! products of fields, literals, regexes, calls and lists.
//!
//! A name the query gives (after `as`, `into`, or `parse ... as`) is a
//! `VARIABLE`; a field it reads is a `FIELD`. A command gridpnt does not
//! run is read as balanced tokens: the guard, not the parser, refuses it.

use std::sync::Arc;

use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{Node, SyntaxKind};
use crate::lsp::text::kinds::{
    ARGS, BINARY, CALL, CLAUSE, COMMA, DURATION, FIELD, FUNCTION, L_BRACKET, L_PAREN, LIST, NAME, OPERATOR, PAREN,
    PIPE, PIPELINE, R_BRACKET, R_PAREN, REGEX, TOKENS, UNARY, VARIABLE, language_node,
};
use crate::lsp::text::parse::{self, P};

use super::lexer;

/// One item of `fields` or `stats`: `expression [as name]`.
pub const ITEM: SyntaxKind = language_node(0);
/// The `by` part of `stats`.
pub const BY: SyntaxKind = language_node(1);
/// One item of `sort`: `expression [asc | desc]`.
pub const SORT_ITEM: SyntaxKind = language_node(2);

pub fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lexer::lex(text);
    parse::statement(text, &lexemes, query)
}

/// The words that never stand for a field.
const RESERVED: &[&str] = &["and", "or", "not", "like", "in", "as", "by", "asc", "desc", "into"];

fn is_reserved(word: &str) -> bool {
    RESERVED.iter().any(|w| w.eq_ignore_ascii_case(word))
}

fn at_command_end(p: &P<'_>) -> bool {
    p.at_end() || p.at(PIPE)
}

fn query(p: &mut P<'_>) {
    let m = p.start();
    if !p.at_end() {
        command(p, false);
    }
    loop {
        if p.at(PIPE) {
            command(p, true);
        } else if p.at_end() {
            break;
        } else {
            p.recover("expected `|` between commands", |p| p.at(PIPE));
        }
    }
    p.complete(m, PIPELINE);
}

fn command(p: &mut P<'_>, piped: bool) {
    let m = p.start();
    if piped {
        p.bump();
    }
    if p.at(NAME) {
        let word = p.text().to_ascii_lowercase();
        p.keyword();
        body(p, &word);
    } else {
        p.error("expected a command such as fields, filter, stats or sort");
    }
    if !at_command_end(p) {
        p.recover("unexpected text in this command", at_command_end);
    }
    p.complete(m, CLAUSE);
}

fn body(p: &mut P<'_>, word: &str) {
    match word {
        "fields" | "display" => items(p, true),
        "filter" | "where" | "filterindex" => {
            if !expression(p) {
                p.error("expected a condition");
            }
        }
        "stats" => {
            if !p.at_word("by") {
                items(p, true);
            }
            if p.at_word("by") {
                let m = p.start();
                p.keyword();
                items(p, true);
                p.complete(m, BY);
            }
        }
        "sort" => loop {
            let m = p.start();
            if !expression(p) {
                p.error("expected what to sort by");
            }
            let _ = p.eat_word("asc") || p.eat_word("desc");
            p.complete(m, SORT_ITEM);
            if !p.eat(COMMA) {
                break;
            }
        },
        "limit" => {
            if !p.eat(SyntaxKind::NUMBER) {
                p.error("expected how many results to keep");
            }
        }
        "parse" => {
            if !expression(p) {
                p.error("expected the field to parse");
            }
            if p.at(SyntaxKind::STRING) || p.at(REGEX) {
                p.bump();
            } else if p.at(SyntaxKind::UNTERMINATED) {
                p.err_and_bump("this string or regex is never closed");
            } else {
                p.error("expected a glob in quotes or a /regex/");
            }
            if p.eat_word("as") {
                loop {
                    name(p);
                    if !p.eat(COMMA) {
                        break;
                    }
                }
            }
        }
        "dedup" => loop {
            if !expression(p) {
                p.error("expected a field");
            }
            if !p.eat(COMMA) {
                break;
            }
        },
        "pattern" | "unmask" => {
            if !at_command_end(p) && !expression(p) {
                p.error("expected a field");
            }
        }
        "unnest" => {
            if !expression(p) {
                p.error("expected the field holding a list");
            }
            if p.expect_word("into") {
                name(p);
            }
        }
        "diff" => {
            while p.at(NAME) {
                p.keyword();
            }
        }
        _ => {
            // A command gridpnt does not run: read to the next `|`.
            let m = p.start();
            while !at_command_end(p) {
                if matches!(p.current(), L_PAREN | L_BRACKET) {
                    p.flat_group();
                } else {
                    p.bump();
                }
            }
            p.complete(m, TOKENS);
        }
    }
}

/// The name after `as` or `into`.
fn name(p: &mut P<'_>) {
    if p.at(NAME) || p.at(SyntaxKind::QUOTED_NAME) {
        p.bump_as(VARIABLE);
    } else {
        p.error("expected a name");
    }
}

/// `expression [as name], ...`; `named` lets an item take `as`.
fn items(p: &mut P<'_>, named: bool) {
    loop {
        let m = p.start();
        if !expression(p) {
            p.error("expected an expression");
        }
        if named && p.eat_word("as") {
            name(p);
        }
        p.complete(m, ITEM);
        if !p.eat(COMMA) {
            break;
        }
    }
}

// --- Expressions ----------------------------------------------------------

pub fn expression(p: &mut P<'_>) -> bool {
    if !p.enter() {
        if matches!(p.current(), L_PAREN | L_BRACKET) {
            p.flat_group();
            return true;
        }
        return or_level(p);
    }
    let found = or_level(p);
    p.leave();
    found
}

fn chain(p: &mut P<'_>, operand: fn(&mut P<'_>) -> bool, at_operator: fn(&P<'_>) -> bool) -> bool {
    let m = p.start();
    if !operand(p) {
        p.abandon(m);
        return false;
    }
    let mut joined = false;
    while at_operator(p) {
        if p.at(NAME) {
            p.keyword();
        } else {
            p.bump_as(OPERATOR);
        }
        if !operand(p) {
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

fn or_level(p: &mut P<'_>) -> bool {
    chain(p, and_level, |p| p.at_word("or"))
}

fn and_level(p: &mut P<'_>) -> bool {
    chain(p, not_level, |p| p.at_word("and"))
}

fn not_level(p: &mut P<'_>) -> bool {
    if !(p.at_word("not") && !p.nth_word(1, "like") && !p.nth_word(1, "in")) {
        return comparison(p);
    }
    let m = p.start();
    p.keyword();
    if !not_level(p) {
        p.error("expected a condition after not");
    }
    p.complete(m, UNARY);
    true
}

fn comparison(p: &mut P<'_>) -> bool {
    let m = p.start();
    if !additive(p) {
        p.abandon(m);
        return false;
    }
    let mut joined = false;
    loop {
        if p.at(OPERATOR) && ["=", "!=", "<", "<=", ">", ">=", "=~", "!~", "=="].contains(&p.text()) {
            p.bump_as(OPERATOR);
        } else if p.at_word("like") || p.at_word("in") {
            p.keyword();
        } else if p.at_word("not") && (p.nth_word(1, "like") || p.nth_word(1, "in")) {
            p.keyword();
            p.keyword();
        } else {
            break;
        }
        if !additive(p) {
            p.error("expected a value after the comparison");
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

fn additive(p: &mut P<'_>) -> bool {
    chain(p, multiplicative, |p| {
        p.at(OPERATOR) && (p.at_text("+") || p.at_text("-"))
    })
}

fn multiplicative(p: &mut P<'_>) -> bool {
    chain(p, unary, |p| {
        p.at(OPERATOR) && ["*", "/", "%", "^"].contains(&p.text()) && !matches!(p.nth(1), R_PAREN | COMMA)
    })
}

fn unary(p: &mut P<'_>) -> bool {
    if !(p.at(OPERATOR) && (p.at_text("-") || p.at_text("+"))) {
        return atom(p);
    }
    let m = p.start();
    while p.at(OPERATOR) && (p.at_text("-") || p.at_text("+")) {
        p.bump_as(OPERATOR);
    }
    if !atom(p) {
        p.error("expected a value after the sign");
    }
    p.complete(m, UNARY);
    true
}

fn atom(p: &mut P<'_>) -> bool {
    match p.current() {
        SyntaxKind::NUMBER | DURATION | SyntaxKind::STRING | REGEX => p.bump(),
        SyntaxKind::UNTERMINATED => {
            p.error("this string or regex is never closed");
            p.bump();
        }
        SyntaxKind::QUOTED_NAME => p.bump_as(FIELD),
        NAME if p.nth(1) == L_PAREN => call(p),
        NAME if is_reserved(p.text()) => return false,
        NAME => p.bump_as(FIELD),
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
        L_BRACKET => list(p),
        // `count(*)`.
        OPERATOR if p.at_text("*") => p.bump(),
        _ => return false,
    }
    true
}

fn call(p: &mut P<'_>) {
    let m = p.start();
    p.bump_as(FUNCTION);
    if !p.enter() {
        p.flat_group();
        p.complete(m, CALL);
        return;
    }
    let args = p.start();
    p.bump();
    if !p.at(R_PAREN) {
        loop {
            if !expression(p) {
                p.recover("expected an argument", |p| p.at(COMMA) || p.at(R_PAREN) || p.at(PIPE));
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    p.expect(R_PAREN, "`)` to close the arguments");
    p.complete(args, ARGS);
    p.leave();
    p.complete(m, CALL);
}

/// `[500, 502, 503]`.
fn list(p: &mut P<'_>) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    while !p.at(R_BRACKET) && !p.at_end() && !p.at(PIPE) {
        if !expression(p) {
            p.recover("expected a value", |p| p.at(COMMA) || p.at(R_BRACKET) || p.at(PIPE));
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_BRACKET, "`]`");
    p.complete(m, LIST);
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
        for text in crate::lsp::text::corpus::LOGS_INSIGHTS {
            assert_eq!(errors(text), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn half_typed_text_still_has_a_tree() {
        assert!(!errors("fields @message |").is_empty());
        assert!(!errors("filter status =").is_empty());
        assert!(!errors("stats count(").is_empty());
        assert!(!errors("unnest items into").is_empty());
        let deep = format!("filter {}1{}", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(parse(&deep).0.text(), deep);
    }
}
