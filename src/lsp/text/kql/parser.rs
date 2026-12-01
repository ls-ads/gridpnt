//! KQL's grammar: `let` statements and one query, separated by `;`; a
//! query is a source and the operators after each `|`.
//!
//! The operators gridpnt runs most (`where`, `extend`, `project`,
//! `summarize`, `join`, `order by`, `top`, `parse`, `mv-expand`, ...) are
//! read in detail, so their columns can be followed down the pipeline.
//! Operators with grammars of their own (`make-series`, `mv-apply`,
//! `scan`, `partition`, `graph-match`, ...) are read as balanced tokens:
//! a valid query never shows an error for them, and pipelines in their
//! brackets are still read. Operators gridpnt refuses are read the same
//! way; the guard, not the parser, says no.
//!
//! The tree: a statement is a `LET` node or a `PIPELINE`; each stage of a
//! pipeline is a `CLAUSE` starting with its `|`; a source command (`print`,
//! `range`, `union`, ...) is a `CLAUSE` too. A name a `let` binds sits in
//! a `BINDER` node; a column an operator makes is the `FIELD` on the left
//! of an `ASSIGNMENT`.

use std::sync::Arc;

use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{Node, SyntaxKind};
use crate::lsp::text::kinds::{
    ARGS, ASSIGNMENT, BINARY, CALL, CLAUSE, COLON, COMMA, CONSTANT, DOT, DURATION, FIELD, FUNCTION, KEYWORD, L_BRACE,
    L_BRACKET, L_PAREN, LIST, MAP, NAME, OPERATOR, PAREN, PIPE, PIPELINE, R_BRACE, R_BRACKET, R_PAREN, TABLE, TOKENS,
    TYPE, UNARY, VARIABLE, language_node,
};
use crate::lsp::text::parse::{self, P};

use super::lexer;

/// `let name = value`.
pub const LET: SyntaxKind = language_node(0);
/// Where a `let` (or a function's parameter list) binds a name.
pub const BINDER: SyntaxKind = language_node(1);
/// `(a:long, b:string = 'x') { body }`, after `let f =`.
pub const FUNCTION_DECL: SyntaxKind = language_node(2);
/// A function's parameters, or a schema: `(a:long, b:string)`.
pub const PARAMS: SyntaxKind = language_node(3);
/// A function's body: `{ statements }`.
pub const BODY: SyntaxKind = language_node(4);
/// An operator's parameter: `kind=inner`, `hint.strategy=shuffle`.
pub const PARAM: SyntaxKind = language_node(5);
/// One `order by` item: `Timestamp desc nulls last`.
pub const SORT_ITEM: SyntaxKind = language_node(6);
/// A column name with a wildcard, in `project-away` and its kin: `raw*`.
pub const NAME_PATTERN: SyntaxKind = language_node(7);
/// A name in brackets: `['My Table']`.
pub const BRACKETED: SyntaxKind = language_node(8);
/// A control command or a statement gridpnt reads without detail.
pub const COMMAND: SyntaxKind = language_node(9);
/// What `parse ... with` matches: strings, `*` and the columns it makes.
pub const PARSE_PATTERN: SyntaxKind = language_node(10);
/// The `by` part of `summarize`, `top` and their kin.
pub const BY: SyntaxKind = language_node(11);
/// Member access and indexing: `$left.Key`, `d['k']`, `d[0]`.
pub const ACCESS: SyntaxKind = language_node(12);

pub fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lexer::lex(text);
    parse::statement(text, &lexemes, |p| statements(p, None))
}

/// Source commands: what a query may start with besides a name.
pub const SOURCE_COMMANDS: &[&str] = &[
    "print",
    "range",
    "datatable",
    "union",
    "search",
    "find",
    "evaluate",
    "externaldata",
];

/// Operator parameters, written `name=value` before an operator's
/// arguments; `hint.` names are too.
const OPERATOR_PARAMETERS: &[&str] = &[
    "kind",
    "withsource",
    "isfuzzy",
    "bagexpansion",
    "with_itemindex",
    "flags",
    "decodeblocks",
    "with_source",
];

/// Words that end an expression (other than as an operator inside it).
const STOPS: &[&str] = &[
    "by", "on", "with", "of", "to", "from", "step", "asc", "desc", "nulls", "first", "last", "limit", "as", "default",
];

/// The operators gridpnt runs whose arguments are read in detail.
const DETAILED: &[&str] = &[
    "where",
    "filter",
    "extend",
    "project",
    "serialize",
    "project-away",
    "project-keep",
    "project-reorder",
    "project-rename",
    "summarize",
    "count",
    "take",
    "limit",
    "top",
    "order",
    "sort",
    "distinct",
    "join",
    "lookup",
    "union",
    "mv-expand",
    "mvexpand",
    "parse",
    "parse-where",
    "evaluate",
    "render",
    "as",
    "getschema",
    "sample",
    "sample-distinct",
    "invoke",
    "consume",
];

/// Operator words: a bracket that starts with one holds operators without
/// a source, as in `partition by k (top 1 by t)`.
pub fn is_operator_word(word: &str) -> bool {
    DETAILED.iter().any(|w| w.eq_ignore_ascii_case(word))
        || matches!(
            word.to_ascii_lowercase().as_str(),
            "top-nested"
                | "top-hitters"
                | "make-series"
                | "mv-apply"
                | "mvapply"
                | "partition"
                | "scan"
                | "reduce"
                | "parse-kv"
                | "graph-match"
                | "graph-to-table"
                | "graph-shortest-paths"
                | "graph-mark-components"
                | "graph-where-nodes"
                | "graph-where-edges"
                | "make-graph"
                | "assert-schema"
                | "fork"
                | "facet"
        )
}

fn is_name(p: &P<'_>, n: usize) -> bool {
    p.nth(n) == NAME
}

/// Statements separated by `;`, until the text ends or `stop` closes the
/// body they stand in.
fn statements(p: &mut P<'_>, stop: Option<SyntaxKind>) {
    loop {
        while p.eat(SyntaxKind::SEPARATOR) {}
        if p.at_end() || stop.is_some_and(|kind| p.at(kind)) {
            return;
        }
        statement(p);
        if p.at(SyntaxKind::SEPARATOR) {
            continue;
        }
        if p.at_end() || stop.is_some_and(|kind| p.at(kind)) {
            return;
        }
        p.recover("expected `;` between statements", |p| {
            p.at(SyntaxKind::SEPARATOR) || stop.is_some_and(|kind| p.at(kind))
        });
    }
}

fn statement(p: &mut P<'_>) {
    if p.at(DOT) {
        // A control command, such as `.show tables`: read to the end.
        let m = p.start();
        p.bump();
        while !p.at_end() {
            if p.at(NAME) {
                p.keyword();
            } else {
                p.bump();
            }
        }
        p.complete(m, COMMAND);
        return;
    }
    if p.at_word("let") {
        let_statement(p);
        return;
    }
    if p.at_any_word(&["set", "alias", "declare", "restrict", "pattern"]) {
        let m = p.start();
        p.keyword();
        let mut depth = 0usize;
        while !p.at_end() && !(depth == 0 && p.at(SyntaxKind::SEPARATOR)) {
            if matches!(p.current(), L_PAREN | L_BRACKET | L_BRACE) {
                depth += 1;
            } else if matches!(p.current(), R_PAREN | R_BRACKET | R_BRACE) {
                depth = depth.saturating_sub(1);
            }
            p.bump();
        }
        p.complete(m, COMMAND);
        return;
    }
    if p.at(SyntaxKind::UNTERMINATED) {
        p.err_and_bump("this string is never closed");
        return;
    }
    if !pipeline(p) {
        p.recover(
            "expected a query: a table name, a let statement, or print, range, union ...",
            |p| p.at(SyntaxKind::SEPARATOR),
        );
    }
}

fn let_statement(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    let binder = p.start();
    if p.at(NAME) {
        p.bump_as(VARIABLE);
    } else if p.at(L_BRACKET) && p.nth(1) == SyntaxKind::STRING {
        bracketed(p, VARIABLE);
    } else {
        p.error("expected a name after let");
    }
    p.complete(binder, BINDER);
    if p.at_text("=") {
        p.bump_as(OPERATOR);
        if p.at_word("view") && p.nth(1) == L_PAREN {
            p.keyword();
            function_decl(p);
        } else if p.at(L_PAREN) && p.closing(0, 10_000).is_some_and(|close| p.nth(close + 1) == L_BRACE) {
            function_decl(p);
        } else if !pipeline(p) {
            p.error("expected a value after `=`");
        }
    } else {
        p.error("expected `=`");
    }
    p.complete(m, LET);
}

/// `(a:long, b:string = 'x') { body }`.
fn function_decl(p: &mut P<'_>) {
    let m = p.start();
    params(p, true);
    if p.at(L_BRACE) {
        let body = p.start();
        p.bump();
        if p.enter() {
            statements(p, Some(R_BRACE));
            p.leave();
        }
        p.expect(R_BRACE, "`}`");
        p.complete(body, BODY);
    } else {
        p.error("expected `{` and the function's body");
    }
    p.complete(m, FUNCTION_DECL);
}

/// `(name:type [= default], ...)`: parameters bind names when `binds`; a
/// schema such as `datatable(a:long)`'s does not.
fn params(p: &mut P<'_>, binds: bool) {
    let m = p.start();
    p.bump();
    while !p.at(R_PAREN) && !p.at_end() {
        if p.at_text("*") {
            p.bump_as(OPERATOR);
        } else if p.at(NAME) || p.at(L_BRACKET) {
            let item = p.start();
            if binds {
                let binder = p.start();
                name(p, VARIABLE);
                p.complete(binder, BINDER);
            } else {
                name(p, FIELD);
            }
            if p.eat(COLON) {
                type_name(p);
            }
            if p.at_text("=") {
                p.bump_as(OPERATOR);
                expression(p);
            }
            p.complete(item, ASSIGNMENT);
        } else {
            p.recover("expected a name and its type", |p| p.at(COMMA) || p.at(R_PAREN));
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN, "`)`");
    p.complete(m, PARAMS);
}

/// `long`, `string`, or a tabular type `(x:long, *)`.
fn type_name(p: &mut P<'_>) {
    if p.at(NAME) {
        p.bump_as(TYPE);
    } else if p.at(L_PAREN) {
        p.flat_group();
    } else if p.at_text("*") {
        p.bump_as(OPERATOR);
    } else {
        p.error("expected a type");
    }
}

/// A name, plain or in brackets, taken as `kind`.
fn name(p: &mut P<'_>, kind: SyntaxKind) {
    if p.at(L_BRACKET) && matches!(p.nth(1), SyntaxKind::STRING | SyntaxKind::UNTERMINATED) {
        bracketed(p, kind);
    } else if p.at(NAME) {
        p.bump_as(kind);
    } else {
        p.error("expected a name");
    }
}

/// `['name']`: the string is the name.
fn bracketed(p: &mut P<'_>, kind: SyntaxKind) {
    let m = p.start();
    p.bump();
    p.bump_as(kind);
    p.expect(R_BRACKET, "`]`");
    p.complete(m, BRACKETED);
}

/// A source and the stages after it; false when nothing could start one.
fn pipeline(p: &mut P<'_>) -> bool {
    let m = p.start();
    if !source(p) {
        p.abandon(m);
        return false;
    }
    while p.at(PIPE) {
        stage(p);
    }
    p.complete(m, PIPELINE);
    true
}

/// What a query starts with: a source command, or an expression whose
/// names are tables (or `let` names).
fn source(p: &mut P<'_>) -> bool {
    if p.at(NAME) && p.nth(1) != L_PAREN || p.at_word("evaluate") || p.at_word("datatable") {
        let word = p.text().to_ascii_lowercase();
        if SOURCE_COMMANDS.contains(&word.as_str()) {
            source_command(p, &word);
            return true;
        }
    }
    if p.at(NAME)
        && matches!(
            p.nth(1),
            PIPE | SyntaxKind::SEPARATOR | SyntaxKind::EOF | R_PAREN | COMMA | R_BRACE
        )
    {
        p.bump_as(TABLE);
        return true;
    }
    if p.at(L_BRACKET)
        && p.nth(1) == SyntaxKind::STRING
        && p.nth(2) == R_BRACKET
        && !matches!(p.nth(3), DOT | L_BRACKET)
    {
        bracketed(p, TABLE);
        return true;
    }
    expression(p)
}

fn source_command(p: &mut P<'_>, word: &str) {
    let m = p.start();
    p.keyword();
    match word {
        "print" => items(p),
        "range" => {
            name(p, FIELD);
            p.expect_word("from");
            expression(p);
            p.expect_word("to");
            expression(p);
            p.expect_word("step");
            expression(p);
        }
        "datatable" => {
            if p.at(L_PAREN) {
                params(p, false);
            } else {
                p.error("expected the columns in `(...)`");
            }
            if p.at(L_BRACKET) {
                list(p);
            } else {
                p.error("expected the values in `[...]`");
            }
        }
        "union" => {
            operator_parameters(p);
            tables(p);
        }
        "evaluate" => {
            operator_parameters(p);
            plugin(p);
        }
        _ => soup(p),
    }
    p.complete(m, CLAUSE);
}

/// `| operator ...`.
fn stage(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    if !p.at(NAME) {
        p.error("expected a query operator after `|`");
        p.complete(m, CLAUSE);
        return;
    }
    let word = p.text().to_ascii_lowercase();
    p.keyword();
    operator(p, &word);
    p.complete(m, CLAUSE);
}

/// An operator's arguments, after its name.
fn operator(p: &mut P<'_>, word: &str) {
    match word {
        "where" | "filter" => {
            if !expression(p) {
                p.error("expected a condition");
            }
        }
        "extend" | "project" | "serialize" | "project-rename" => {
            operator_parameters(p);
            if !at_stage_end(p) {
                items(p);
            }
        }
        "project-away" | "project-keep" | "project-reorder" => name_patterns(p),
        "summarize" => {
            operator_parameters(p);
            if !p.at_word("by") && !at_stage_end(p) {
                items(p);
            }
            by(p);
        }
        "count" | "getschema" | "consume" => {
            operator_parameters(p);
            if p.eat_word("as") {
                name(p, FIELD);
            }
        }
        "take" | "limit" | "sample" => {
            operator_parameters(p);
            if !expression(p) {
                p.error("expected how many rows");
            }
        }
        "sample-distinct" => {
            expression(p);
            if p.expect_word("of") {
                expression(p);
            }
        }
        "top" => {
            operator_parameters(p);
            expression(p);
            if p.at_word("by") {
                let m = p.start();
                p.keyword();
                sort_items(p);
                p.complete(m, BY);
            } else {
                p.error("expected by");
            }
        }
        "order" | "sort" => {
            operator_parameters(p);
            let m = p.start();
            p.expect_word("by");
            sort_items(p);
            p.complete(m, BY);
        }
        "distinct" => {
            operator_parameters(p);
            if p.at_text("*") {
                p.bump_as(OPERATOR);
            } else {
                items(p);
            }
        }
        "join" | "lookup" => {
            operator_parameters(p);
            if p.at(L_PAREN) {
                paren(p);
            } else if p.at(NAME) || p.at(L_BRACKET) {
                name(p, TABLE);
            } else {
                p.error("expected the table to join, or a query in `(...)`");
            }
            if p.at_word("on") {
                let m = p.start();
                p.keyword();
                items(p);
                p.complete(m, BY);
            }
        }
        "union" => {
            operator_parameters(p);
            tables(p);
        }
        "mv-expand" | "mvexpand" => {
            operator_parameters(p);
            loop {
                item(p);
                if p.eat_word("to") {
                    expression(p);
                }
                if !p.eat(COMMA) {
                    break;
                }
            }
            if p.eat_word("limit") {
                expression(p);
            }
        }
        "parse" | "parse-where" => {
            operator_parameters(p);
            expression(p);
            if p.expect_word("with") {
                parse_pattern(p);
            }
        }
        "evaluate" => {
            operator_parameters(p);
            plugin(p);
        }
        "render" => {
            if p.at(NAME) {
                p.keyword();
            } else {
                p.error("expected a chart type such as timechart");
            }
            if p.eat_word("with") {
                if p.at(L_PAREN) {
                    let m = p.start();
                    p.bump();
                    if !p.at(R_PAREN) {
                        items(p);
                    }
                    p.expect(R_PAREN, "`)`");
                    p.complete(m, PAREN);
                } else {
                    p.error("expected `(`");
                }
            }
        }
        "as" => {
            operator_parameters(p);
            name(p, TABLE);
        }
        "invoke" => {
            if !expression(p) {
                p.error("expected a function call");
            }
        }
        _ => soup(p),
    }
    if !at_stage_end(p) {
        p.recover("unexpected text in this operator", at_stage_end);
    }
}

/// Whether the current operator's arguments end here.
fn at_stage_end(p: &P<'_>) -> bool {
    matches!(
        p.current(),
        PIPE | SyntaxKind::SEPARATOR | SyntaxKind::EOF | R_PAREN | R_BRACE
    )
}

/// `kind=inner`, `hint.strategy=shuffle`, `withsource=Source` ...
fn operator_parameters(p: &mut P<'_>) {
    loop {
        let hint = p.at_word("hint") && p.nth(1) == DOT;
        let known =
            p.at(NAME) && OPERATOR_PARAMETERS.iter().any(|w| p.text().eq_ignore_ascii_case(w)) && p.nth_text(1) == "=";
        if !(hint || known) {
            return;
        }
        let m = p.start();
        p.keyword();
        while p.at(DOT) && is_name(p, 1) {
            p.bump();
            p.keyword();
        }
        if p.at_text("=") {
            p.bump_as(OPERATOR);
            match p.current() {
                NAME if p.at_any_word(&["true", "false"]) => p.bump_as(CONSTANT),
                NAME => p.bump_as(KEYWORD),
                SyntaxKind::NUMBER | SyntaxKind::STRING | DURATION => p.bump(),
                _ => p.error("expected a value"),
            }
        } else {
            p.error("expected `=`");
        }
        p.complete(m, PARAM);
    }
}

/// `by` and its items, if `by` is next.
fn by(p: &mut P<'_>) {
    if p.at_word("by") {
        let m = p.start();
        p.keyword();
        items(p);
        p.complete(m, BY);
    }
}

/// Items separated by commas: `name = value`, or a value.
fn items(p: &mut P<'_>) {
    loop {
        item(p);
        if !p.eat(COMMA) {
            break;
        }
    }
}

fn item(p: &mut P<'_>) {
    let m = p.start();
    let assigned = (p.at(NAME) && p.nth_text(1) == "=")
        || (p.at(L_BRACKET) && p.nth(1) == SyntaxKind::STRING && p.nth(2) == R_BRACKET && p.nth_text(3) == "=")
        || (p.at(L_PAREN) && tuple_assignment(p));
    if assigned {
        if p.at(L_PAREN) {
            // `(a, b) = f(x)`
            let names = p.start();
            p.bump();
            loop {
                name(p, FIELD);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.expect(R_PAREN, "`)`");
            p.complete(names, PAREN);
        } else {
            name(p, FIELD);
        }
        p.bump_as(OPERATOR);
        if !expression(p) {
            p.error("expected a value after `=`");
        }
        p.complete(m, ASSIGNMENT);
    } else {
        p.abandon(m);
        if !expression(p) {
            p.recover("expected a column or an expression", |p| {
                p.at(COMMA) || at_stage_end(p) || stop_word(p)
            });
        }
    }
}

/// Whether `(a, b) = ...` starts here.
fn tuple_assignment(p: &P<'_>) -> bool {
    p.closing(0, 100).is_some_and(|close| p.nth_text(close + 1) == "=")
}

/// `col asc nulls last, ...`.
fn sort_items(p: &mut P<'_>) {
    loop {
        let m = p.start();
        if !expression(p) {
            p.error("expected a column to sort by");
        }
        let _ = p.eat_word("asc") || p.eat_word("desc");
        if p.eat_word("nulls") && !(p.eat_word("first") || p.eat_word("last")) {
            p.error("expected first or last");
        }
        p.complete(m, SORT_ITEM);
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// `project-away` and its kin: names, with `*` wildcards (`raw*`,
/// `*_id`), and for `project-reorder` an order (`asc`, `granny-desc`).
fn name_patterns(p: &mut P<'_>) {
    const ORDERS: &[&str] = &["asc", "desc", "granny-asc", "granny-desc"];
    loop {
        let m = p.start();
        let mut any = false;
        while !at_stage_end(p) && !p.at(COMMA) && !p.at_any_word(ORDERS) {
            if p.at_text("*") {
                p.bump_as(OPERATOR);
            } else if p.at(NAME) || p.at(L_BRACKET) {
                name(p, FIELD);
            } else {
                break;
            }
            any = true;
        }
        if !any {
            p.error("expected a column name");
        }
        if p.at_any_word(ORDERS) {
            p.keyword();
        }
        p.complete(m, NAME_PATTERN);
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// `union`'s tables: names (with wildcards), and queries in brackets.
fn tables(p: &mut P<'_>) {
    loop {
        if p.at(L_PAREN) {
            paren(p);
        } else if p.at(NAME) && p.nth(1) == L_PAREN {
            expression(p);
        } else if p.at(NAME) || p.at(L_BRACKET) {
            let m = p.start();
            name(p, TABLE);
            if p.at_text("*") {
                p.bump_as(OPERATOR);
            }
            if p.at(DOT) {
                postfix_rest(p);
            }
            p.complete(m, NAME_PATTERN);
        } else if p.at_text("*") {
            p.bump_as(OPERATOR);
        } else {
            p.error("expected a table");
            return;
        }
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// `plugin(arguments)` after `evaluate`.
fn plugin(p: &mut P<'_>) {
    if p.at(NAME) && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_as(FUNCTION);
        arguments(p);
        p.complete(m, CALL);
    } else {
        p.error("expected a plugin call such as bag_unpack(...)");
    }
}

/// What `parse ... with` matches: strings, `*`, and `name[:type]` for the
/// columns it makes.
fn parse_pattern(p: &mut P<'_>) {
    let m = p.start();
    while !at_stage_end(p) {
        match p.current() {
            SyntaxKind::STRING => p.bump(),
            NAME => {
                p.bump_as(FIELD);
                if p.eat(COLON) {
                    type_name(p);
                }
            }
            OPERATOR if p.at_text("*") => p.bump_as(OPERATOR),
            _ => {
                p.err_and_bump("expected a string, `*` or a column name");
            }
        }
    }
    p.complete(m, PARSE_PATTERN);
}

/// Text read as balanced tokens, up to the end of the stage. Brackets that
/// hold a pipeline are read as one.
fn soup(p: &mut P<'_>) {
    let m = p.start();
    while !at_stage_end(p) {
        match p.current() {
            L_PAREN if paren_holds_pipeline(p) => paren(p),
            L_PAREN | L_BRACKET | L_BRACE => p.flat_group(),
            NAME => p.bump(),
            _ => p.bump(),
        }
    }
    p.complete(m, TOKENS);
}

/// Whether the `(` here holds a pipeline: an operator first, or a `|` at
/// its own depth.
fn paren_holds_pipeline(p: &P<'_>) -> bool {
    if p.nth(1) == NAME && is_operator_word(p.nth_text(1)) && p.nth(2) != L_PAREN {
        return true;
    }
    let Some(close) = p.closing(0, 10_000) else {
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

fn stop_word(p: &P<'_>) -> bool {
    p.at_any_word(STOPS)
}

// --- Expressions ----------------------------------------------------------

pub fn expression(p: &mut P<'_>) -> bool {
    if !p.enter() {
        if matches!(p.current(), L_PAREN | L_BRACKET | L_BRACE) {
            p.flat_group();
            return true;
        }
        return or_level(p);
    }
    let found = or_level(p);
    p.leave();
    found
}

fn chain(p: &mut P<'_>, operand: fn(&mut P<'_>) -> bool, at_operator: fn(&P<'_>) -> bool, kind: SyntaxKind) -> bool {
    let m = p.start();
    if !operand(p) {
        p.abandon(m);
        return false;
    }
    let mut joined = false;
    while at_operator(p) {
        p.bump_as(kind);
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
    chain(p, and_level, |p| p.at_word("or"), KEYWORD)
}

fn and_level(p: &mut P<'_>) -> bool {
    chain(p, comparison, |p| p.at_word("and"), KEYWORD)
}

/// Word operators that compare a value with another.
const WORD_OPERATORS: &[&str] = &[
    "has",
    "has_cs",
    "hasprefix",
    "hasprefix_cs",
    "hassuffix",
    "hassuffix_cs",
    "contains",
    "contains_cs",
    "startswith",
    "startswith_cs",
    "endswith",
    "endswith_cs",
    "like",
    "notlike",
    "matches",
];

/// Operators whose right side is a list in brackets.
const LIST_OPERATORS: &[&str] = &["in", "in~", "has_any", "has_all", "!in", "!in~", "!has_any", "!has_all"];

fn comparison(p: &mut P<'_>) -> bool {
    let m = p.start();
    if !additive(p) {
        p.abandon(m);
        return false;
    }
    let mut joined = false;
    loop {
        let text = p.text();
        if p.at(OPERATOR) && ["==", "!=", "<>", "<", ">", "<=", ">=", "=~", "!~"].contains(&text) {
            p.bump_as(OPERATOR);
            right(p);
        } else if LIST_OPERATORS.iter().any(|w| w.eq_ignore_ascii_case(text)) && matches!(p.current(), NAME | OPERATOR)
        {
            p.bump_as(KEYWORD);
            if p.at(L_PAREN) {
                paren(p);
            } else {
                right(p);
            }
        } else if (text.eq_ignore_ascii_case("between") || text.eq_ignore_ascii_case("!between"))
            && matches!(p.current(), NAME | OPERATOR)
        {
            p.bump_as(KEYWORD);
            if p.at(L_PAREN) {
                let range = p.start();
                p.bump();
                expression(p);
                if p.at_text("..") {
                    p.bump_as(OPERATOR);
                    expression(p);
                } else {
                    p.error("expected `..`");
                }
                p.expect(R_PAREN, "`)`");
                p.complete(range, PAREN);
            } else {
                p.error("expected `(` and a range such as (1 .. 10)");
            }
        } else if (p.at(NAME) && WORD_OPERATORS.iter().any(|w| w.eq_ignore_ascii_case(text)))
            || (p.at(OPERATOR) && text.starts_with('!') && text.len() > 1)
        {
            let regex = text.eq_ignore_ascii_case("matches");
            p.bump_as(KEYWORD);
            if regex {
                p.expect_word("regex");
            }
            right(p);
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

fn right(p: &mut P<'_>) {
    if !additive(p) {
        p.error("expected an expression after the operator");
    }
}

fn additive(p: &mut P<'_>) -> bool {
    chain(
        p,
        multiplicative,
        |p| p.at(OPERATOR) && (p.at_text("+") || p.at_text("-")),
        OPERATOR,
    )
}

fn multiplicative(p: &mut P<'_>) -> bool {
    chain(
        p,
        unary,
        |p| p.at(OPERATOR) && ["*", "/", "%"].contains(&p.text()) && !matches!(p.nth(1), R_PAREN | COMMA),
        OPERATOR,
    )
}

fn unary(p: &mut P<'_>) -> bool {
    if !(p.at(OPERATOR) && (p.at_text("-") || p.at_text("+"))) {
        return postfix(p);
    }
    let m = p.start();
    while p.at(OPERATOR) && (p.at_text("-") || p.at_text("+")) {
        p.bump_as(OPERATOR);
    }
    if !postfix(p) {
        p.error("expected a value after the sign");
    }
    p.complete(m, UNARY);
    true
}

/// A value and the member access, indexing and calls after it.
fn postfix(p: &mut P<'_>) -> bool {
    let m = p.start();
    if !atom(p) {
        p.abandon(m);
        return false;
    }
    if postfix_rest(p) {
        p.complete(m, ACCESS);
    } else {
        p.abandon(m);
    }
    true
}

/// `.name`, `.name(args)`, `['key']`, `[0]`; true when any was read.
fn postfix_rest(p: &mut P<'_>) -> bool {
    let mut any = false;
    loop {
        if p.at(DOT) {
            p.bump();
            if p.at(NAME) && p.nth(1) == L_PAREN {
                p.bump_as(FUNCTION);
                arguments(p);
            } else if p.at(NAME) || p.at(L_BRACKET) {
                name(p, FIELD);
            } else {
                p.error("expected a name after `.`");
                return true;
            }
        } else if p.at(L_BRACKET) {
            let m = p.start();
            p.bump();
            expression(p);
            p.expect(R_BRACKET, "`]`");
            p.complete(m, LIST);
        } else {
            return any;
        }
        any = true;
    }
}

fn atom(p: &mut P<'_>) -> bool {
    match p.current() {
        SyntaxKind::NUMBER | DURATION => p.bump(),
        SyntaxKind::STRING => {
            // `'a' 'b'`: strings side by side are one.
            while p.at(SyntaxKind::STRING) {
                p.bump();
            }
        }
        SyntaxKind::UNTERMINATED => {
            p.error("this string is never closed");
            p.bump();
        }
        NAME => {
            let word = p.text();
            if p.nth(1) == L_PAREN {
                call(p);
            } else if word == "true" || word == "false" {
                p.bump_as(CONSTANT);
            } else if p.at_any_word(STOPS) || is_reserved_operator(word) {
                return false;
            } else {
                p.bump_as(FIELD);
            }
        }
        L_PAREN => paren(p),
        L_BRACKET if p.nth(1) == SyntaxKind::STRING && p.nth(2) == R_BRACKET => bracketed(p, FIELD),
        L_BRACKET => list(p),
        L_BRACE => bag(p),
        OPERATOR if p.at_text("*") => p.bump_as(OPERATOR),
        _ => return false,
    }
    true
}

/// Words that join values and never stand for one.
fn is_reserved_operator(word: &str) -> bool {
    ["and", "or"].iter().any(|w| w.eq_ignore_ascii_case(word))
        || WORD_OPERATORS.iter().any(|w| w.eq_ignore_ascii_case(word))
        || LIST_OPERATORS.iter().any(|w| w.eq_ignore_ascii_case(word))
        || word.eq_ignore_ascii_case("between")
}

/// A function call: `name(args)`.
fn call(p: &mut P<'_>) {
    let m = p.start();
    p.bump_as(FUNCTION);
    arguments(p);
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
            if paren_starts_pipeline(p) {
                pipeline(p);
            } else if !argument(p) {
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

/// Whether an argument here is a query: `toscalar(T | count)`.
fn paren_starts_pipeline(p: &P<'_>) -> bool {
    let mut depth = 0usize;
    for n in 0..10_000 {
        match p.nth(n) {
            L_PAREN | L_BRACKET | L_BRACE => depth += 1,
            R_PAREN | R_BRACKET | R_BRACE if depth == 0 => return false,
            R_PAREN | R_BRACKET | R_BRACE => depth -= 1,
            COMMA if depth == 0 => return false,
            PIPE if depth == 0 => return true,
            SyntaxKind::EOF => return false,
            _ => {}
        }
    }
    false
}

/// One argument: a value, `name = value`, or `name:type` in `typeof(...)`.
fn argument(p: &mut P<'_>) -> bool {
    if p.at(NAME) && p.nth(1) == COLON {
        let m = p.start();
        p.bump_as(FIELD);
        p.bump();
        type_name(p);
        p.complete(m, ASSIGNMENT);
        return true;
    }
    if p.at(NAME) && p.nth_text(1) == "=" {
        let m = p.start();
        p.bump_as(FIELD);
        p.bump_as(OPERATOR);
        expression(p);
        p.complete(m, ASSIGNMENT);
        return true;
    }
    expression(p)
}

/// `( ... )`: a pipeline (with or without its source), or values.
fn paren(p: &mut P<'_>) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    if p.at(NAME) && is_operator_word(p.text()) && p.nth(1) != L_PAREN && !matches!(p.nth(1), PIPE | R_PAREN | COMMA) {
        // Operators without a source: `(top 1 by t)`, `(summarize sum(v))`.
        let stages = p.start();
        let word = p.text().to_ascii_lowercase();
        let first = p.start();
        p.keyword();
        operator(p, &word);
        p.complete(first, CLAUSE);
        while p.at(PIPE) {
            stage(p);
        }
        p.complete(stages, PIPELINE);
    } else if !p.at(R_PAREN) {
        loop {
            if !pipeline(p) {
                p.recover("expected a value or a query", |p| p.at(COMMA) || p.at(R_PAREN));
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    p.expect(R_PAREN, "`)`");
    p.complete(m, PAREN);
    p.leave();
}

/// `[1, 'a', 2, 'b']`, as in `datatable(...) [...]` and `dynamic([...])`.
fn list(p: &mut P<'_>) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    while !p.at(R_BRACKET) && !p.at_end() {
        if !expression(p) {
            p.recover("expected a value", |p| p.at(COMMA) || p.at(R_BRACKET));
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_BRACKET, "`]`");
    p.complete(m, LIST);
    p.leave();
}

/// `{"key": value, ...}`, as in `dynamic({...})`.
fn bag(p: &mut P<'_>) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    while !p.at(R_BRACE) && !p.at_end() {
        let entry = p.start();
        if p.at(SyntaxKind::STRING) || p.at(NAME) {
            p.bump_as(FIELD);
            if p.expect(COLON, "`:`") {
                expression(p);
            }
            p.complete(entry, ASSIGNMENT);
        } else {
            p.abandon(entry);
            p.recover("expected \"key\": value", |p| p.at(COMMA) || p.at(R_BRACE));
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_BRACE, "`}`");
    p.complete(m, MAP);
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
    fn the_guard_corpus_reads_cleanly() {
        for text in [
            "StormEvents",
            "StormEvents | where State == 'TEXAS' and DamageProperty > 0 | summarize count() by EventType | order by count_ desc | take 5",
            "['My Table'] | project ['a b'], c | take 1",
            "let threshold = 100;\nT | where x > threshold",
            "let f = (n:long) { T | take n };\nf(5)",
            "let v = view () { T | where a == 1 };\nv | take 1",
            "let t = toscalar(T | count);\nprint t",
            "let a = 1; let b = 2; print a + b;",
            r#"print x = 1, y = 'a;b', z = "c|d""#,
            r"print s = @'C:\temp\x', t = h'secret', u = H@'x' 'y'",
            "range x from 1 to 10 step 1",
            "datatable(a:long, b:string) [1, 'x', 2, 'y'] | where a > 1",
            "union T1, (T2 | take 1) | count",
            "union withsource=Source T* | take 1",
            "T | join kind=inner (T2 | where c > 1) on $left.a == $right.b",
            "T | lookup (Dim) on key",
            "T | mv-expand tags | project-away raw | project-rename n = name | project-keep a, b | project-reorder b",
            "T | extend d = datetime(2020-01-01 10:00), s = timespan(1.02:03:04), g = guid(74be27de-1e4e-49d9-b579-fe0b331d3642)",
            "T | where Name has_any ('a', 'b') and Name !contains 'x' and Name =~ 'y' and Name in~ ('z') and Name !in~ ('w')",
            r"T | where Text matches regex @'\d+' and Text != 'x'",
            "T | parse Message with 'a' x:long 'b' * | parse-where kind=regex Text with 'x' y",
            "T | parse-kv Data as (a:string) with (pair_delimiter=';', kv_delimiter='=')",
            "T | summarize arg_max(Timestamp, *) by Key | top 10 by Timestamp desc nulls last",
            "T | make-series n = count() on Timestamp from datetime(2020-01-01) to datetime(2020-02-01) step 1d by Key",
            "T | top-nested 3 of a by count(), top-nested 2 of b by count()",
            "T | sample 10 | sample-distinct 5 of a | serialize rn = row_number() | getschema",
            "T | evaluate bag_unpack(Properties)",
            "T | evaluate hint.distribution = per_node pivot(Key, count())",
            "T | render timechart with (title='a | b')",
            "T | as hint.materialized=true X | where x > 1",
            "T | invoke MyFunction(1)",
            "T | partition hint.strategy=native by Key ( top 1 by Timestamp )",
            "T | mv-apply v = Values to typeof(long) on (summarize sum(v))",
            "T | scan with (step s1: Event == 'a';)",
            "T | make-graph src --> dst with Nodes on id | graph-match (a)-[e]->(b) project a.id, b.id",
            r#"search "error" | take 5"#,
            "search in (T1, T2) Level == 'Error'",
            "find in (T*) where Level == 'Error' project Message",
            "database('Other').T | take 1",
            "materialized_view('MV') | take 1",
            "T | where Timestamp > ago(1h) // a comment hides | evaluate python()",
            "T | take 1;",
            "T | where a - -1 > 0",
            "T | where ['evaluate'] == 1 and ['cluster'] == 2 | project ['set']",
            ".show table ['My Table'] cslschema",
            "T | where x between (1 .. 10) and y !between (2 .. 3)",
            "T | extend b = dynamic({\"a\": [1, 2]}), c = d.e[0], f = d['g'] | distinct *",
            "T | summarize (a, b) = arg_max(x, y) by bin(Timestamp, 1h)",
        ] {
            assert_eq!(errors(text), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn mistakes_are_found_and_the_rest_still_reads() {
        assert!(!errors("T | ").is_empty());
        assert!(!errors("T | where").is_empty());
        assert!(!errors("let x = 1\nT").is_empty());
        assert!(!errors("T | where (a > 1").is_empty());
        let deep = format!("print {}1{}", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(parse(&deep).0.text(), deep);
        let long = format!("T{}", " | where a > 1".repeat(20_000));
        let (tree, errors) = parse(&long);
        assert!(errors.is_empty());
        assert_eq!(tree.text(), long);
    }
}
