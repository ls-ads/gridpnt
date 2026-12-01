//! Cypher's grammar, as Neo4j 5 and Cypher 25 read it, openCypher (Neptune)
//! and FalkorDB included. Every clause is read, the writing and admin ones
//! too: the guard decides what may run, and a parser that stumbled on
//! `CREATE` would only repeat it.
//!
//! The tree: each clause is a `CLAUSE` node, and so are the parts of a
//! clause that start a line of their own (`WHERE`, `ORDER BY`, `SKIP`,
//! `LIMIT`, `YIELD`, `ON CREATE SET`). A name the query binds (a pattern's
//! variable, an `AS` alias, an `UNWIND` or comprehension variable) sits in
//! a `BINDER` node; a name it uses is a `VARIABLE` token. Expression chains
//! of one precedence are flat (`a + b + c` is one `BINARY` node), so the
//! tree stays shallow whatever the text.

use std::sync::Arc;

use crate::lsp::syntax::parser::{CompletedMarker, SyntaxError};
use crate::lsp::syntax::{Node, SyntaxKind};
use crate::lsp::text::kinds::{
    ARGS, ASSIGNMENT, BINARY, CALL, CLAUSE, COLON, COMMA, CONSTANT, DOT, FIELD, FUNCTION, KEYWORD, L_BRACE, L_BRACKET,
    L_PAREN, LABEL, LIST, MAP, NAME, OPERATOR, PARAMETER, PAREN, PIPE, R_BRACE, R_BRACKET, R_PAREN, SUBQUERY, TOKENS,
    TYPE, UNARY, VARIABLE, language_node,
};
use crate::lsp::text::parse::{self, P};

use super::lexer;

/// A path pattern: `p = (a)-[r]->(b)`.
pub const PATTERN: SyntaxKind = language_node(0);
/// A node pattern: `(n:Person {name: 'x'})`.
pub const NODE: SyntaxKind = language_node(1);
/// A relationship pattern with its arrows: `-[r:KNOWS*1..3]->`.
pub const REL: SyntaxKind = language_node(2);
/// A label expression with its `:` or `IS`: `:Person|Movie`.
pub const LABELS: SyntaxKind = language_node(3);
/// Property access, indexing and label checks after a value: `n.name`.
pub const ACCESS: SyntaxKind = language_node(4);
pub const CASE: SyntaxKind = language_node(5);
/// `[x IN list WHERE x > 1 | x * 2]`.
pub const COMPREHENSION: SyntaxKind = language_node(6);
/// `[(a)-->(b) WHERE b.x | b.name]`.
pub const PATTERN_COMPREHENSION: SyntaxKind = language_node(7);
/// `n {.name, .age}`.
pub const MAP_PROJECTION: SyntaxKind = language_node(8);
/// `all(x IN list WHERE x > 0)`, and `any`, `none`, `single`.
pub const QUANTIFIED: SyntaxKind = language_node(9);
/// `reduce(total = 0, x IN list | total + x)`.
pub const REDUCE: SyntaxKind = language_node(10);
/// Where the query binds a name.
pub const BINDER: SyntaxKind = language_node(11);
/// One item of `WITH`, `RETURN` or `YIELD`: `expr AS name`.
pub const PROJECTION: SyntaxKind = language_node(12);
/// One item of `ORDER BY`.
pub const SORT_ITEM: SyntaxKind = language_node(13);
/// A path quantifier: `{1,3}`, `+`, `*`.
pub const QUANTIFIER: SyntaxKind = language_node(14);
/// A variable length: `*1..3`.
pub const LENGTH: SyntaxKind = language_node(15);
/// The words of a `SHOW` or admin command, read without detail.
pub const COMMAND: SyntaxKind = language_node(16);
/// A procedure and its arguments, after `CALL`.
pub const PROCEDURE: SyntaxKind = language_node(17);
/// One item of `SET` or `REMOVE`.
pub const SET_ITEM: SyntaxKind = language_node(18);
/// A path pattern in brackets: `((a)-->(b))`.
pub const PATH_GROUP: SyntaxKind = language_node(19);
/// A type after `::` or `IS TYPED`.
pub const TYPE_NAME: SyntaxKind = language_node(20);
/// Clauses in braces: `CALL { ... }`, `EXISTS { MATCH ... }`.
pub const BLOCK: SyntaxKind = language_node(21);

/// Words `SHOW` takes, read as keywords in any case.
const SHOW_WORDS: &[&str] = &[
    "DATABASES",
    "DATABASE",
    "INDEXES",
    "INDEX",
    "CONSTRAINTS",
    "CONSTRAINT",
    "PROCEDURES",
    "PROCEDURE",
    "FUNCTIONS",
    "FUNCTION",
    "ALL",
    "BUILTIN",
    "USER",
    "DEFINED",
    "RANGE",
    "TEXT",
    "POINT",
    "LOOKUP",
    "FULLTEXT",
    "VECTOR",
    "BTREE",
    "UNIQUE",
    "UNIQUENESS",
    "EXIST",
    "EXISTENCE",
    "NODE",
    "RELATIONSHIP",
    "REL",
    "KEY",
    "PROPERTY",
    "TYPE",
    "DEFAULT",
    "HOME",
    "CURRENT",
    "EXECUTABLE",
    "BY",
    "SETTINGS",
    "TRANSACTIONS",
    "USERS",
    "ROLES",
    "PRIVILEGES",
    "SERVERS",
    "ALIASES",
];

pub fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lexer::lex(text);
    parse::statement(text, &lexemes, statement)
}

const UNTERMINATED: &str = "this string, name or comment is never closed";

/// Words that start a clause. `WHERE` is part of the clause before it, but
/// stops an expression all the same.
const CLAUSE_WORDS: &[&str] = &[
    "MATCH",
    "OPTIONAL",
    "WITH",
    "RETURN",
    "UNWIND",
    "CALL",
    "UNION",
    "ORDER",
    "SKIP",
    "OFFSET",
    "LIMIT",
    "SHOW",
    "USE",
    "FINISH",
    "CREATE",
    "MERGE",
    "SET",
    "DELETE",
    "DETACH",
    "NODETACH",
    "REMOVE",
    "FOREACH",
    "LOAD",
    "INSERT",
    "LET",
    "FILTER",
    "TERMINATE",
    "DROP",
    "ALTER",
    "RENAME",
    "GRANT",
    "DENY",
    "REVOKE",
    "START",
    "STOP",
    "ENABLE",
    "DEALLOCATE",
    "REALLOCATE",
    "DRYRUN",
];

/// Words that never stand where a value may: an expression stops at them.
const RESERVED: &[&str] = &[
    "MATCH",
    "OPTIONAL",
    "WHERE",
    "WITH",
    "RETURN",
    "UNWIND",
    "CALL",
    "UNION",
    "ORDER",
    "SKIP",
    "LIMIT",
    "OFFSET",
    "CREATE",
    "MERGE",
    "SET",
    "DELETE",
    "DETACH",
    "REMOVE",
    "FOREACH",
    "LOAD",
    "YIELD",
    "AS",
    "AND",
    "OR",
    "XOR",
    "IN",
    "STARTS",
    "ENDS",
    "CONTAINS",
    "IS",
    "THEN",
    "ELSE",
    "END",
    "WHEN",
    "ASC",
    "DESC",
    "ASCENDING",
    "DESCENDING",
    "ON",
    "DISTINCT",
    "BY",
    "USE",
    "SHOW",
    "FINISH",
    "INSERT",
    "NODETACH",
];

fn upper(p: &P<'_>) -> String {
    if p.at(NAME) {
        p.text().to_ascii_uppercase()
    } else {
        String::new()
    }
}

fn is_name(kind: SyntaxKind) -> bool {
    kind == NAME || kind == SyntaxKind::QUOTED_NAME
}

pub fn is_clause_word(word: &str) -> bool {
    CLAUSE_WORDS.iter().any(|w| w.eq_ignore_ascii_case(word))
}

pub fn is_reserved(word: &str) -> bool {
    RESERVED.iter().any(|w| w.eq_ignore_ascii_case(word))
}

fn at_clause_start(p: &P<'_>) -> bool {
    p.at(NAME) && is_clause_word(p.text()) || p.at_word("WHERE")
}

fn statement(p: &mut P<'_>) {
    loop {
        if p.at_word("EXPLAIN") || p.at_word("PROFILE") {
            p.keyword();
        } else if p.at_word("CYPHER") {
            // `CYPHER 25 runtime=slotted`: a version and options.
            let m = p.start();
            p.keyword();
            while !p.at_end() && !at_clause_start(p) && !p.at_word("EXPLAIN") && !p.at_word("PROFILE") {
                p.bump();
            }
            p.complete(m, COMMAND);
        } else {
            break;
        }
    }
    clauses(p, None);
}

/// Clauses until the text ends, or until `stop` closes the block they
/// stand in.
fn clauses(p: &mut P<'_>, stop: Option<SyntaxKind>) {
    while !p.at_end() {
        if stop.is_some_and(|kind| p.at(kind)) {
            return;
        }
        if p.at(SyntaxKind::UNTERMINATED) {
            p.err_and_bump(UNTERMINATED);
            continue;
        }
        if clause(p) {
            continue;
        }
        let message = "expected a clause such as MATCH, WITH or RETURN";
        if at_clause_start(p) || p.at(SyntaxKind::SEPARATOR) {
            p.err_and_bump(message);
        } else {
            p.recover(message, |p| {
                at_clause_start(p) || stop.is_some_and(|kind| p.at(kind)) || kinds_close(p)
            });
            if kinds_close(p) && stop.is_none_or(|kind| !p.at(kind)) {
                p.err_and_bump("a closing bracket without its opening one");
            }
        }
    }
}

fn kinds_close(p: &P<'_>) -> bool {
    matches!(p.current(), R_PAREN | R_BRACKET | R_BRACE)
}

/// One clause, if one starts here.
fn clause(p: &mut P<'_>) -> bool {
    match upper(p).as_str() {
        "MATCH" => match_clause(p),
        "OPTIONAL" if p.nth_word(1, "CALL") => call_clause(p),
        "OPTIONAL" => match_clause(p),
        "WITH" | "RETURN" => projection_clause(p),
        "UNWIND" => {
            let m = p.start();
            p.keyword();
            expression(p);
            if p.expect_word("AS") {
                binder(p);
            }
            p.complete(m, CLAUSE);
        }
        "CALL" => call_clause(p),
        "UNION" => {
            let m = p.start();
            p.keyword();
            let _ = p.eat_word("ALL") || p.eat_word("DISTINCT");
            p.complete(m, CLAUSE);
        }
        "ORDER" => order_by(p),
        "SKIP" | "OFFSET" | "LIMIT" => {
            let m = p.start();
            p.keyword();
            expression(p);
            p.complete(m, CLAUSE);
        }
        "WHERE" => {
            // Only after MATCH, WITH or YIELD; read it all the same.
            p.error("WHERE belongs after MATCH, OPTIONAL MATCH, WITH or YIELD");
            where_part(p);
        }
        "CREATE" | "INSERT" if pattern_follows(p) => pattern_clause(p),
        "MERGE" => merge_clause(p),
        "SET" => {
            let m = p.start();
            p.keyword();
            set_items(p);
            p.complete(m, CLAUSE);
        }
        "DELETE" | "DETACH" | "NODETACH" => {
            let m = p.start();
            if !p.at_word("DELETE") {
                p.keyword();
            }
            p.expect_word("DELETE");
            expression_list(p);
            p.complete(m, CLAUSE);
        }
        "REMOVE" => {
            let m = p.start();
            p.keyword();
            set_items(p);
            p.complete(m, CLAUSE);
        }
        "FOREACH" => foreach(p),
        "LOAD" => load_csv(p),
        "USE" => {
            let m = p.start();
            p.keyword();
            p.eat_word("GRAPH");
            expression(p);
            p.complete(m, CLAUSE);
        }
        "FINISH" => {
            let m = p.start();
            p.keyword();
            p.complete(m, CLAUSE);
        }
        "SHOW" => show_clause(p),
        "LET" => {
            let m = p.start();
            p.keyword();
            loop {
                let item = p.start();
                binder(p);
                if p.at_text("=") {
                    p.bump_as(OPERATOR);
                    expression(p);
                } else {
                    p.error("expected `=`");
                }
                p.complete(item, ASSIGNMENT);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.complete(m, CLAUSE);
        }
        "FILTER" => {
            let m = p.start();
            p.keyword();
            p.eat_word("WHERE");
            expression(p);
            p.complete(m, CLAUSE);
        }
        "CREATE" | "TERMINATE" | "DROP" | "ALTER" | "RENAME" | "GRANT" | "DENY" | "REVOKE" | "START" | "STOP"
        | "ENABLE" | "DEALLOCATE" | "REALLOCATE" | "DRYRUN" => admin_command(p),
        _ => return false,
    }
    true
}

/// Whether a pattern follows the clause word here: `CREATE (n)` rather
/// than `CREATE INDEX ...`.
fn pattern_follows(p: &P<'_>) -> bool {
    p.nth(1) == L_PAREN || (is_name(p.nth(1)) && p.nth_text(2) == "=")
}

fn match_clause(p: &mut P<'_>) {
    let m = p.start();
    p.eat_word("OPTIONAL");
    p.expect_word("MATCH");
    // Match modes (Cypher 25): REPEATABLE ELEMENTS, DIFFERENT RELATIONSHIPS.
    while p.at_any_word(&[
        "REPEATABLE",
        "DIFFERENT",
        "ELEMENT",
        "ELEMENTS",
        "RELATIONSHIP",
        "RELATIONSHIPS",
        "BINDINGS",
    ]) {
        p.keyword();
    }
    pattern_list(p);
    if p.at_word("WHERE") {
        where_part(p);
    }
    p.complete(m, CLAUSE);
}

fn where_part(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    expression(p);
    p.complete(m, CLAUSE);
}

/// `CREATE` or `INSERT` and their patterns.
fn pattern_clause(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    pattern_list(p);
    p.complete(m, CLAUSE);
}

fn merge_clause(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    pattern(p);
    while p.at_word("ON") {
        let on = p.start();
        p.keyword();
        if !(p.eat_word("CREATE") || p.eat_word("MATCH")) {
            p.error("expected CREATE or MATCH");
        }
        p.expect_word("SET");
        set_items(p);
        p.complete(on, CLAUSE);
    }
    p.complete(m, CLAUSE);
}

/// `WITH` or `RETURN`, with its items and the parts that may follow.
fn projection_clause(p: &mut P<'_>) {
    let m = p.start();
    let with = p.at_word("WITH");
    p.keyword();
    p.eat_word("DISTINCT");
    if p.at_text("*") {
        p.bump_as(OPERATOR);
        if p.eat(COMMA) {
            projection_items(p);
        }
    } else {
        projection_items(p);
    }
    loop {
        if p.at_word("ORDER") {
            order_by(p);
        } else if p.at_any_word(&["SKIP", "OFFSET", "LIMIT"]) {
            let part = p.start();
            p.keyword();
            expression(p);
            p.complete(part, CLAUSE);
        } else if with && p.at_word("WHERE") {
            where_part(p);
        } else {
            break;
        }
    }
    p.complete(m, CLAUSE);
}

fn projection_items(p: &mut P<'_>) {
    loop {
        let item = p.start();
        if !expression(p) {
            p.error("expected an expression");
        }
        if p.eat_word("AS") {
            binder(p);
        }
        p.complete(item, PROJECTION);
        if !p.eat(COMMA) {
            break;
        }
    }
}

fn order_by(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    p.expect_word("BY");
    loop {
        let item = p.start();
        if !expression(p) {
            p.error("expected an expression to sort by");
        }
        let _ = p.eat_word("ASC") || p.eat_word("ASCENDING") || p.eat_word("DESC") || p.eat_word("DESCENDING");
        p.complete(item, SORT_ITEM);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.complete(m, CLAUSE);
}

fn call_clause(p: &mut P<'_>) {
    let m = p.start();
    p.eat_word("OPTIONAL");
    p.expect_word("CALL");
    let scoped = p.at(L_PAREN) && p.closing(0, 10_000).is_some_and(|close| p.nth(close + 1) == L_BRACE);
    if scoped {
        // `CALL (x, y) { ... }`: the variables it may use.
        let scope = p.start();
        p.bump();
        while !p.at(R_PAREN) && !p.at_end() {
            if p.at_text("*") {
                p.bump_as(OPERATOR);
            } else if is_name(p.current()) {
                p.bump_as(VARIABLE);
            } else {
                p.err_and_bump("expected a variable");
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_PAREN, "`)`");
        p.complete(scope, TOKENS);
    }
    if p.at(L_BRACE) {
        let subquery = p.start();
        block(p);
        p.complete(subquery, SUBQUERY);
        if p.at_word("IN") {
            // `IN [n] [CONCURRENT] TRANSACTIONS [OF n ROWS] [ON ERROR ...]`.
            let tail = p.start();
            while !p.at_end() && !(at_clause_start(p) && !p.at_any_word(&["CONCURRENT"])) {
                if p.at(NAME) {
                    p.keyword();
                } else {
                    p.bump();
                }
            }
            p.complete(tail, COMMAND);
        }
    } else if is_name(p.current()) {
        let proc = p.start();
        dotted_name(p, FUNCTION);
        if p.at(L_PAREN) {
            arguments(p);
        }
        p.complete(proc, PROCEDURE);
        if p.at_word("YIELD") {
            yield_part(p);
        }
    } else {
        p.error("expected a procedure name or `{`");
    }
    p.complete(m, CLAUSE);
}

/// `{ clauses }`, a subquery's body.
fn block(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    if p.enter() {
        clauses(p, Some(R_BRACE));
        p.leave();
    } else {
        while !p.at(R_BRACE) && !p.at_end() {
            if kinds_open(p) {
                p.flat_group();
            } else {
                p.bump();
            }
        }
    }
    p.expect(R_BRACE, "`}`");
    p.complete(m, BLOCK);
}

fn kinds_open(p: &P<'_>) -> bool {
    matches!(p.current(), L_PAREN | L_BRACKET | L_BRACE)
}

fn yield_part(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    if p.at_text("*") {
        p.bump_as(OPERATOR);
    } else {
        loop {
            let item = p.start();
            if is_name(p.current()) && p.nth_word(1, "AS") {
                p.bump_as(FIELD);
                p.keyword();
                binder(p);
            } else {
                binder(p);
            }
            p.complete(item, PROJECTION);
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    p.complete(m, CLAUSE);
    loop {
        if p.at_word("ORDER") {
            order_by(p);
        } else if p.at_any_word(&["SKIP", "OFFSET", "LIMIT"]) {
            let part = p.start();
            p.keyword();
            expression(p);
            p.complete(part, CLAUSE);
        } else if p.at_word("WHERE") {
            where_part(p);
        } else {
            break;
        }
    }
}

fn foreach(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    if p.expect(L_PAREN, "`(`") {
        binder(p);
        p.expect_word("IN");
        expression(p);
        if p.at(PIPE) {
            p.bump_as(OPERATOR);
        } else {
            p.error("expected `|`");
        }
        if p.enter() {
            clauses(p, Some(R_PAREN));
            p.leave();
        }
        p.expect(R_PAREN, "`)`");
    }
    p.complete(m, CLAUSE);
}

fn load_csv(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    p.expect_word("CSV");
    if p.eat_word("WITH") {
        p.expect_word("HEADERS");
    }
    p.expect_word("FROM");
    expression(p);
    if p.expect_word("AS") {
        binder(p);
    }
    if p.eat_word("FIELDTERMINATOR") && !p.eat(SyntaxKind::STRING) {
        p.error("expected a string");
    }
    p.complete(m, CLAUSE);
}

/// `SHOW ...`: the command's words, then `YIELD`, `WHERE` and the rest.
fn show_clause(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    let words = p.start();
    while !p.at_end() && !p.at_any_word(&["YIELD", "WHERE", "RETURN"]) && !(p.at(NAME) && is_clause_word(p.text())) {
        if p.at_any_word(SHOW_WORDS) {
            p.keyword();
        } else {
            p.bump();
        }
    }
    p.complete(words, COMMAND);
    p.complete(m, CLAUSE);
    if p.at_word("YIELD") {
        yield_part(p);
    } else if p.at_word("WHERE") {
        where_part(p);
    }
}

/// A command gridpnt never runs (`CREATE DATABASE`, `GRANT`, ...): read to
/// the end of the statement without detail.
fn admin_command(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    let words = p.start();
    while !p.at_end() {
        p.bump();
    }
    p.complete(words, COMMAND);
    p.complete(m, CLAUSE);
}

fn set_items(p: &mut P<'_>) {
    loop {
        let item = p.start();
        if !access(p) {
            p.error("expected a property, a variable or a label");
        }
        if p.at_word("IS") {
            labels(p);
        } else if p.at_text("=") || p.at_text("+=") {
            p.bump_as(OPERATOR);
            if !expression(p) {
                p.error("expected a value");
            }
        }
        p.complete(item, SET_ITEM);
        if !p.eat(COMMA) {
            break;
        }
    }
}

fn binder(p: &mut P<'_>) {
    let m = p.start();
    if is_name(p.current()) && !(p.at(NAME) && is_reserved(p.text())) {
        p.bump_as(VARIABLE);
    } else {
        p.error("expected a name");
    }
    p.complete(m, BINDER);
}

/// `a.b.c`, each part taken as `kind`.
fn dotted_name(p: &mut P<'_>, kind: SyntaxKind) {
    p.bump_as(kind);
    while p.at(DOT) && is_name(p.nth(1)) {
        p.bump();
        p.bump_as(kind);
    }
    if p.at(DOT) {
        p.bump();
        p.error("expected a name after `.`");
    }
}

// --- Patterns -------------------------------------------------------------

fn pattern_list(p: &mut P<'_>) {
    loop {
        pattern(p);
        if !p.eat(COMMA) {
            break;
        }
    }
}

fn pattern(p: &mut P<'_>) {
    let m = p.start();
    if is_name(p.current()) && p.nth_text(1) == "=" && !(p.at(NAME) && is_reserved(p.text())) {
        binder(p);
        p.bump_as(OPERATOR);
    }
    // Path selectors: SHORTEST 2, ALL SHORTEST, ANY, ...
    loop {
        let selector = p.at_any_word(&["SHORTEST", "ALL", "ANY", "PATH", "PATHS", "GROUP", "GROUPS"])
            && !(p.nth(1) == L_PAREN && p.at_any_word(&["ALL", "ANY"]) && is_name(p.nth(2)) && p.nth_word(3, "IN"));
        if selector {
            p.keyword();
            if p.at(SyntaxKind::NUMBER) {
                p.bump();
            }
        } else {
            break;
        }
    }
    if p.at_any_word(&["shortestPath", "allShortestPaths"]) && p.nth(1) == L_PAREN {
        let call = p.start();
        p.bump_as(FUNCTION);
        let args = p.start();
        p.bump();
        path(p);
        p.expect(R_PAREN, "`)`");
        p.complete(args, ARGS);
        p.complete(call, CALL);
    } else {
        path(p);
    }
    p.complete(m, PATTERN);
}

/// Nodes joined by relationships.
fn path(p: &mut P<'_>) {
    node_or_group(p);
    while at_relationship(p) {
        relationship(p);
        quantifier(p);
        node_or_group(p);
    }
}

fn at_relationship(p: &P<'_>) -> bool {
    (p.at_text("-") && p.nth(0) == OPERATOR) || (p.at_text("<") && p.nth_text(1) == "-")
}

fn node_or_group(p: &mut P<'_>) {
    if !p.at(L_PAREN) {
        p.error("expected a node pattern such as (n)");
        return;
    }
    if p.nth(1) == L_PAREN {
        // `((a)-->(b) WHERE ...){1,3}`
        if !p.enter() {
            p.flat_group();
            return;
        }
        let m = p.start();
        p.bump();
        path(p);
        if p.at_word("WHERE") {
            p.keyword();
            expression(p);
        }
        p.expect(R_PAREN, "`)`");
        p.complete(m, PATH_GROUP);
        p.leave();
        quantifier(p);
    } else {
        node(p);
    }
}

fn node(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    if is_name(p.current()) && !p.at_word("WHERE") && !p.at_word("IS") {
        binder(p);
    }
    if p.at(COLON) || p.at_word("IS") {
        labels(p);
    }
    properties(p);
    if p.at_word("WHERE") {
        p.keyword();
        expression(p);
    }
    if !p.eat(R_PAREN) {
        p.recover("expected `)` to close the node", |p| {
            p.at(R_PAREN) || at_relationship(p) || at_clause_start(p)
        });
        p.eat(R_PAREN);
    }
    p.complete(m, NODE);
}

/// A map or parameter of properties in a pattern.
fn properties(p: &mut P<'_>) {
    if p.at(L_BRACE) {
        map(p);
    } else if p.at(PARAMETER) {
        p.bump();
    }
}

fn relationship(p: &mut P<'_>) {
    let m = p.start();
    if p.at_text("<") {
        p.bump_as(OPERATOR);
    }
    p.bump_as(OPERATOR);
    if p.at(L_BRACKET) {
        p.bump();
        if is_name(p.current()) && !p.at_word("WHERE") && !p.at_word("IS") {
            binder(p);
        }
        if p.at(COLON) || p.at_word("IS") {
            labels(p);
        }
        if p.at_text("*") {
            length(p);
        }
        properties(p);
        if p.at_word("WHERE") {
            p.keyword();
            expression(p);
        }
        if !p.eat(R_BRACKET) {
            p.recover("expected `]` to close the relationship", |p| {
                p.at(R_BRACKET) || p.at_text("-") || at_clause_start(p)
            });
            p.eat(R_BRACKET);
        }
        if p.at_text("-") {
            p.bump_as(OPERATOR);
        } else {
            p.error("expected `-` after the relationship");
        }
    } else if p.at_text("-") {
        p.bump_as(OPERATOR);
    } else {
        p.error("expected `-` or `[`");
    }
    if p.at_text(">") {
        p.bump_as(OPERATOR);
    }
    p.complete(m, REL);
}

/// `*`, `*2`, `*1..3`, `*..5`.
fn length(p: &mut P<'_>) {
    let m = p.start();
    p.bump_as(OPERATOR);
    p.eat(SyntaxKind::NUMBER);
    if p.at_text("..") {
        p.bump_as(OPERATOR);
        p.eat(SyntaxKind::NUMBER);
    }
    p.complete(m, LENGTH);
}

/// `{1,3}`, `{2}`, `+` or `*` after a path in brackets or a relationship.
fn quantifier(p: &mut P<'_>) {
    let braces = p.at(L_BRACE) && matches!(p.nth(1), SyntaxKind::NUMBER | COMMA);
    if braces {
        let m = p.start();
        p.bump();
        while !p.at(R_BRACE) && !p.at_end() && (p.at(SyntaxKind::NUMBER) || p.at(COMMA)) {
            p.bump();
        }
        p.expect(R_BRACE, "`}`");
        p.complete(m, QUANTIFIER);
    } else if (p.at_text("+") || p.at_text("*")) && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_as(OPERATOR);
        p.complete(m, QUANTIFIER);
    }
}

/// `:A`, `:A:B`, `:A|B`, `:A&!B`, `:%`, `IS A`.
fn labels(p: &mut P<'_>) {
    let m = p.start();
    if p.at_word("IS") {
        p.keyword();
    } else {
        p.bump();
    }
    label_expression(p);
    p.complete(m, LABELS);
}

fn label_expression(p: &mut P<'_>) {
    loop {
        while p.at_text("!") {
            p.bump_as(OPERATOR);
        }
        if is_name(p.current()) {
            p.bump_as(LABEL);
        } else if p.at_text("%") {
            p.bump_as(OPERATOR);
        } else if p.at(L_PAREN) && p.enter() {
            p.bump();
            label_expression(p);
            p.expect(R_PAREN, "`)`");
            p.leave();
        } else {
            p.error("expected a label name");
            return;
        }
        let joined = p.at(COLON) || p.at_text("&") || (p.at(PIPE) && p.text() == "|");
        if !joined {
            return;
        }
        p.bump_as(OPERATOR);
        // `:A|:B`, the older way of writing alternatives.
        if p.at(COLON) {
            p.bump_as(OPERATOR);
        }
    }
}

// --- Expressions ----------------------------------------------------------

/// An expression; false when none starts here (nothing is taken).
pub fn expression(p: &mut P<'_>) -> bool {
    if !p.enter() {
        // Too deep: read the rest of the bracket flat.
        if kinds_open(p) {
            p.flat_group();
            return true;
        }
        return or_level(p);
    }
    let found = or_level(p);
    p.leave();
    found
}

fn expression_list(p: &mut P<'_>) {
    loop {
        if !expression(p) {
            p.error("expected an expression");
        }
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// Operands joined by operators of one level, as one flat `BINARY` node.
fn chain(
    p: &mut P<'_>,
    operand: fn(&mut P<'_>) -> bool,
    at_operator: fn(&P<'_>) -> bool,
    operator_kind: SyntaxKind,
) -> bool {
    let m = p.start();
    if !operand(p) {
        p.abandon(m);
        return false;
    }
    let mut joined = false;
    while at_operator(p) {
        p.bump_as(operator_kind);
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
    chain(p, xor_level, |p| p.at_word("OR"), KEYWORD)
}

fn xor_level(p: &mut P<'_>) -> bool {
    chain(p, and_level, |p| p.at_word("XOR"), KEYWORD)
}

fn and_level(p: &mut P<'_>) -> bool {
    chain(p, not_level, |p| p.at_word("AND"), KEYWORD)
}

fn not_level(p: &mut P<'_>) -> bool {
    if !p.at_word("NOT") {
        return comparison(p);
    }
    let m = p.start();
    while p.eat_word("NOT") {}
    if !comparison(p) {
        p.error("expected an expression after NOT");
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
        if p.at(OPERATOR) && ["=", "<>", "!=", "<", ">", "<=", ">=", "=~"].contains(&p.text()) {
            p.bump_as(OPERATOR);
            right_operand(p);
        } else if p.at_word("IN") || p.at_word("CONTAINS") {
            p.keyword();
            right_operand(p);
        } else if p.at_word("STARTS") || p.at_word("ENDS") {
            p.keyword();
            p.expect_word("WITH");
            right_operand(p);
        } else if p.at_word("IS") {
            p.keyword();
            p.eat_word("NOT");
            if p.eat_word("NULL") {
            } else if p.at_any_word(&["NFC", "NFD", "NFKC", "NFKD", "NORMALIZED"]) {
                let _ = p.eat_word("NFC") || p.eat_word("NFD") || p.eat_word("NFKC") || p.eat_word("NFKD");
                p.expect_word("NORMALIZED");
            } else if p.eat_word("TYPED") || p.at_text("::") {
                if p.at_text("::") {
                    p.bump_as(OPERATOR);
                }
                type_name(p);
            } else {
                p.error("expected NULL, NORMALIZED or a type after IS");
            }
        } else if p.at_text("::") {
            p.bump_as(OPERATOR);
            type_name(p);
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

fn right_operand(p: &mut P<'_>) {
    if !additive(p) {
        p.error("expected an expression after the operator");
    }
}

/// `INTEGER`, `STRING NOT NULL`, `LIST<INTEGER>`, `INTEGER | FLOAT`.
fn type_name(p: &mut P<'_>) {
    let m = p.start();
    let mut angle = 0usize;
    loop {
        if p.at(NAME) && (angle > 0 || !is_reserved(p.text()) || p.at_word("NULL")) {
            p.bump_as(TYPE);
        } else if p.at_text("<") {
            angle += 1;
            p.bump_as(OPERATOR);
        } else if p.at_text(">") && angle > 0 {
            angle -= 1;
            p.bump_as(OPERATOR);
        } else if (p.at(PIPE) || p.at(COMMA)) && angle > 0 || p.at(PIPE) && p.text() == "|" {
            p.bump_as(OPERATOR);
        } else {
            break;
        }
    }
    p.complete(m, TYPE_NAME);
}

fn additive(p: &mut P<'_>) -> bool {
    chain(
        p,
        multiplicative,
        |p| (p.at(OPERATOR) && (p.at_text("+") || p.at_text("-"))) || (p.at(PIPE) && p.text() == "||"),
        OPERATOR,
    )
}

fn multiplicative(p: &mut P<'_>) -> bool {
    chain(
        p,
        power,
        |p| p.at(OPERATOR) && ["*", "/", "%"].contains(&p.text()),
        OPERATOR,
    )
}

fn power(p: &mut P<'_>) -> bool {
    chain(p, unary, |p| p.at_text("^"), OPERATOR)
}

fn unary(p: &mut P<'_>) -> bool {
    if !(p.at(OPERATOR) && (p.at_text("-") || p.at_text("+"))) {
        return access(p);
    }
    let m = p.start();
    while p.at(OPERATOR) && (p.at_text("-") || p.at_text("+")) {
        p.bump_as(OPERATOR);
    }
    if !access(p) {
        p.error("expected a value after the sign");
    }
    p.complete(m, UNARY);
    true
}

/// A value and what follows it: `.key`, `[index]`, `[from..to]`, `:Label`.
fn access(p: &mut P<'_>) -> bool {
    let m = p.start();
    if !atom(p) {
        p.abandon(m);
        return false;
    }
    let mut accessed = false;
    loop {
        if p.at(DOT) {
            p.bump();
            if is_name(p.current()) {
                p.bump_as(FIELD);
            } else {
                p.error("expected a property name");
                accessed = true;
                break;
            }
        } else if p.at(L_BRACKET) {
            p.bump();
            if !p.at_text("..") {
                expression(p);
            }
            if p.at_text("..") {
                p.bump_as(OPERATOR);
                if !p.at(R_BRACKET) {
                    expression(p);
                }
            }
            p.expect(R_BRACKET, "`]`");
        } else if p.at(COLON) {
            labels(p);
        } else {
            break;
        }
        accessed = true;
    }
    if accessed {
        p.complete(m, ACCESS);
    } else {
        p.abandon(m);
    }
    true
}

fn atom(p: &mut P<'_>) -> bool {
    match p.current() {
        SyntaxKind::NUMBER | SyntaxKind::STRING | PARAMETER => p.bump(),
        SyntaxKind::UNTERMINATED => {
            p.error(UNTERMINATED);
            p.bump();
        }
        L_PAREN => paren_or_pattern(p),
        L_BRACKET => list_like(p),
        L_BRACE => map(p),
        NAME => return name_atom(p),
        SyntaxKind::QUOTED_NAME => {
            if p.nth(1) == L_PAREN {
                call(p);
            } else {
                variable(p);
            }
        }
        _ => return false,
    }
    true
}

fn name_atom(p: &mut P<'_>) -> bool {
    let word = p.text().to_ascii_uppercase();
    let next = p.nth(1);
    match word.as_str() {
        "TRUE" | "FALSE" | "NULL" if next != L_PAREN => p.bump_as(CONSTANT),
        "CASE" => case(p),
        "EXISTS" | "COUNT" | "COLLECT" if next == L_BRACE => {
            let m = p.start();
            p.keyword();
            subquery_braces(p);
            p.complete(m, SUBQUERY);
        }
        "ALL" | "ANY" | "NONE" | "SINGLE" if next == L_PAREN && is_name(p.nth(2)) && p.nth_word(3, "IN") => {
            quantified(p)
        }
        "REDUCE" if next == L_PAREN => reduce(p),
        "SHORTESTPATH" | "ALLSHORTESTPATHS" if next == L_PAREN => pattern(p),
        _ if is_reserved(&word) => return false,
        _ => {
            // `a.b.c(` is a namespaced function; `n.name` a property.
            let mut n = 0;
            while is_name(p.nth(n)) && p.nth(n + 1) == DOT && is_name(p.nth(n + 2)) {
                n += 2;
            }
            if p.nth(n + 1) == L_PAREN {
                call(p);
            } else {
                variable(p);
            }
        }
    }
    true
}

/// A variable, and a map projection if one follows: `n {.name}`.
fn variable(p: &mut P<'_>) {
    let m = p.start();
    p.bump_as(VARIABLE);
    let done = p.complete(m, TOKENS);
    if p.at(L_BRACE) {
        map_projection(p, done);
    }
}

fn map_projection(p: &mut P<'_>, variable: CompletedMarker) {
    let m = p.precede(variable);
    p.bump();
    while !p.at(R_BRACE) && !p.at_end() {
        if p.at(DOT) {
            p.bump();
            if p.at_text("*") {
                p.bump_as(OPERATOR);
            } else if is_name(p.current()) {
                p.bump_as(FIELD);
            } else {
                p.error("expected a property name or `*`");
            }
        } else if is_name(p.current()) && p.nth(1) == COLON {
            let entry = p.start();
            p.bump_as(FIELD);
            p.bump();
            if !expression(p) {
                p.error("expected a value");
            }
            p.complete(entry, ASSIGNMENT);
        } else if is_name(p.current()) {
            p.bump_as(VARIABLE);
        } else {
            p.recover("expected `.property`, `key: value` or a variable", |p| {
                p.at(COMMA) || p.at(R_BRACE)
            });
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_BRACE, "`}`");
    p.complete(m, MAP_PROJECTION);
}

/// A function call: `count(*)`, `date.truncate('day', d)`.
fn call(p: &mut P<'_>) {
    let m = p.start();
    dotted_name(p, FUNCTION);
    arguments(p);
    p.complete(m, CALL);
}

fn arguments(p: &mut P<'_>) {
    if !p.at(L_PAREN) {
        p.error("expected `(`");
        return;
    }
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    p.eat_word("DISTINCT");
    if p.at_text("*") && p.nth(1) == R_PAREN {
        p.bump_as(OPERATOR);
    } else if !p.at(R_PAREN) {
        loop {
            if !expression(p) {
                p.recover("expected an argument", |p| {
                    p.at(COMMA) || p.at(R_PAREN) || at_clause_start(p)
                });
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

/// `(` starts a pattern when a relationship follows its `)`, as in
/// `WHERE (a)-->(b)`; otherwise an expression in brackets.
fn paren_or_pattern(p: &mut P<'_>) {
    let close = p.closing(0, 10_000);
    let pattern_follows = close.is_some_and(|close| {
        let (a, b) = (p.nth_text(close + 1), p.nth_text(close + 2));
        (a == "-" && matches!(b, "-" | "[" | ">")) || (a == "<" && b == "-")
    });
    if pattern_follows {
        let m = p.start();
        path(p);
        p.complete(m, PATTERN);
        return;
    }
    if !p.enter() {
        p.flat_group();
        return;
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

/// A list, a list comprehension or a pattern comprehension.
fn list_like(p: &mut P<'_>) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    if is_name(p.nth(0)) && p.nth_word(1, "IN") {
        binder(p);
        p.keyword();
        expression(p);
        if p.eat_word("WHERE") {
            expression(p);
        }
        if p.at(PIPE) {
            p.bump_as(OPERATOR);
            expression(p);
        }
        p.expect(R_BRACKET, "`]`");
        p.complete(m, COMPREHENSION);
    } else if starts_pattern_comprehension(p) {
        pattern(p);
        if p.eat_word("WHERE") {
            expression(p);
        }
        if p.at(PIPE) {
            p.bump_as(OPERATOR);
            expression(p);
        } else {
            p.error("expected `|` and what to collect");
        }
        p.expect(R_BRACKET, "`]`");
        p.complete(m, PATTERN_COMPREHENSION);
    } else {
        if !p.at(R_BRACKET) {
            loop {
                if !expression(p) {
                    p.recover("expected a list item", |p| p.at(COMMA) || p.at(R_BRACKET));
                }
                if !p.eat(COMMA) {
                    break;
                }
            }
        }
        p.expect(R_BRACKET, "`]`");
        p.complete(m, LIST);
    }
    p.leave();
}

fn starts_pattern_comprehension(p: &P<'_>) -> bool {
    let start = if is_name(p.nth(0)) && p.nth_text(1) == "=" {
        2
    } else {
        0
    };
    if p.nth(start) != L_PAREN {
        return false;
    }
    p.closing(start, 10_000).is_some_and(|close| {
        let (a, b) = (p.nth_text(close + 1), p.nth_text(close + 2));
        (a == "-" && matches!(b, "-" | "[" | ">")) || (a == "<" && b == "-")
    })
}

fn map(p: &mut P<'_>) {
    if !p.enter() {
        p.flat_group();
        return;
    }
    let m = p.start();
    p.bump();
    while !p.at(R_BRACE) && !p.at_end() {
        let entry = p.start();
        if is_name(p.current()) || p.at(SyntaxKind::STRING) {
            p.bump_as(FIELD);
            if p.expect(COLON, "`:`") && !expression(p) {
                p.error("expected a value");
            }
            p.complete(entry, ASSIGNMENT);
        } else {
            p.abandon(entry);
            p.recover("expected `key: value`", |p| p.at(COMMA) || p.at(R_BRACE));
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_BRACE, "`}`");
    p.complete(m, MAP);
    p.leave();
}

fn case(p: &mut P<'_>) {
    let m = p.start();
    p.keyword();
    if !p.at_word("WHEN") {
        expression(p);
    }
    if !p.at_word("WHEN") {
        p.error("expected WHEN");
    }
    while p.eat_word("WHEN") {
        expression_list(p);
        p.expect_word("THEN");
        if !expression(p) {
            p.error("expected a value after THEN");
        }
    }
    if p.eat_word("ELSE") && !expression(p) {
        p.error("expected a value after ELSE");
    }
    p.expect_word("END");
    p.complete(m, CASE);
}

/// `{ MATCH ... RETURN ... }`, or the short form `{ (a)-->(b) WHERE ... }`.
fn subquery_braces(p: &mut P<'_>) {
    if p.nth(1) == NAME && is_clause_word(p.nth_text(1)) {
        block(p);
        return;
    }
    if !p.enter() {
        p.flat_group();
        return;
    }
    p.bump();
    pattern_list(p);
    if p.at_word("WHERE") {
        p.keyword();
        expression(p);
    }
    p.expect(R_BRACE, "`}`");
    p.leave();
}

fn quantified(p: &mut P<'_>) {
    let m = p.start();
    p.bump_as(FUNCTION);
    p.bump();
    binder(p);
    p.keyword();
    expression(p);
    if p.eat_word("WHERE") {
        expression(p);
    }
    p.expect(R_PAREN, "`)`");
    p.complete(m, QUANTIFIED);
}

fn reduce(p: &mut P<'_>) {
    let m = p.start();
    p.bump_as(FUNCTION);
    p.bump();
    binder(p);
    if p.at_text("=") {
        p.bump_as(OPERATOR);
        expression(p);
    } else {
        p.error("expected `=` and a starting value");
    }
    p.expect(COMMA, "`,`");
    binder(p);
    p.expect_word("IN");
    expression(p);
    if p.at(PIPE) {
        p.bump_as(OPERATOR);
        expression(p);
    } else {
        p.error("expected `|`");
    }
    p.expect(R_PAREN, "`)`");
    p.complete(m, REDUCE);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(text: &str) -> Vec<String> {
        let (tree, errors) = parse(text);
        assert_eq!(tree.text(), text);
        errors.into_iter().map(|e| e.message).collect()
    }

    fn kinds(text: &str) -> Vec<SyntaxKind> {
        let (tree, _) = parse(text);
        tree.nodes(0).iter().map(|at| at.item.kind).collect()
    }

    #[test]
    fn clauses_patterns_and_expressions_read_cleanly() {
        for text in [
            "MATCH (p:Person)-[:KNOWS]->(f:Person) WHERE p.name = 'Alice' RETURN f.name AS friend ORDER BY friend DESC LIMIT 20",
            "MATCH p=(a)-[r:KNOWS*1..3]->(b) WHERE a.age >= 18 AND b.name IS NOT NULL RETURN p",
            "OPTIONAL MATCH (n) WITH n WHERE n.id IN [1, 2] RETURN DISTINCT n.id ORDER BY n.id DESC SKIP 1 LIMIT 2",
            "UNWIND range(1, 5) AS x RETURN x UNION ALL RETURN 0 AS x",
            "WITH 1 AS x CALL { WITH x RETURN x + 1 AS y } RETURN y",
            "MATCH (n) WHERE EXISTS { MATCH (n)-->(m) WHERE m.id = 1 } RETURN n",
            "MATCH (n) RETURN COUNT { (n)-->() }, COLLECT { MATCH (n)-->(m) RETURN m.name }",
            "RETURN [x IN [1, 2, 3] WHERE x > 1 | x * 2]",
            "MATCH (n) RETURN n {.name, friends: size([(n)--() | 1])}",
            "MATCH (n:Person WHERE n.age > 1) RETURN n.name AS `call`",
            "CALL db.labels() YIELD label RETURN label",
            "SHOW DATABASES YIELD name WHERE name = 'neo4j' RETURN name",
            "RETURN CASE WHEN 1 > 2 THEN 'a' ELSE 'b' END, reduce(t = 0, x IN [1] | t + x)",
            "MATCH (a), (b) WHERE all(x IN [1] WHERE x > 0) RETURN shortestPath((a)-[*]-(b))",
            "MATCH (n) WHERE n:Person|Robot AND n.x STARTS WITH 'a' RETURN n.list[0..2], -n.x ^ 2",
            "CREATE (n:Person {name: 'x'}) MERGE (n)-[:R]->(m) ON CREATE SET m.a = 1 SET n += {b: 2}, n:L",
            "MATCH (n) DETACH DELETE n",
            "FOREACH (i IN [1] | CREATE ())",
            "LOAD CSV WITH HEADERS FROM 'file:///a' AS r RETURN r",
            "CREATE INDEX i FOR (n:L) ON (n.x)",
            "MATCH p = SHORTEST 1 (a)-->+(b) RETURN p",
            "MATCH ((a)-[:R]->(b)){1,3} RETURN a",
            "RETURN 1 AS n ORDER BY n OFFSET 0 LIMIT 1",
            "WITH 1 AS x CALL (x) { RETURN x + 1 AS y } RETURN y",
            "RETURN point.distance(point({x: 0, y: 0}), point({x: 1, y: 2}))",
            "EXPLAIN MATCH (a)<-[:LIKES]-(b) RETURN count(*)",
            "CYPHER runtime=slotted MATCH (n) RETURN n",
            "MATCH (n) WHERE n.x IS :: INTEGER NOT NULL RETURN n",
            "MATCH (n)-[r]-(m) RETURN type(r), n.`weird name`, $limit",
        ] {
            assert_eq!(errors(text), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn half_typed_text_still_has_a_tree() {
        assert!(!errors("MATCH (n:").is_empty());
        assert!(!errors("MATCH (n) WHERE n.").is_empty());
        assert!(!errors("RETURN ").is_empty());
        assert!(!errors("MATCH (n) RETURN n x").is_empty());
        assert!(kinds("MATCH (n:").contains(&LABELS));
        assert!(kinds("MATCH (n) WHERE n.").contains(&ACCESS));
    }

    #[test]
    fn deep_and_long_text_stays_shallow() {
        let deep = format!("RETURN {}1{}", "(".repeat(5000), ")".repeat(5000));
        let (tree, _) = parse(&deep);
        assert_eq!(tree.text(), deep);
        let long = format!("RETURN 1{}", " + 1".repeat(50_000));
        let (tree, errors) = parse(&long);
        assert!(errors.is_empty());
        assert!(tree.nodes(0).len() < 10);
        let unary = format!("RETURN {}1", "-".repeat(50_000));
        assert_eq!(parse(&unary).0.text(), unary);
    }
}
