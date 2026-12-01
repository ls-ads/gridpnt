//! `EXPLAIN`, `DESCRIBE`, `SHOW`, `SET`, `USE`, transactions, `CALL`, and
//! statements read only as words and brackets.

use super::expr::{callee, callee_ahead, expr};
use super::{object_path, starts_query, subquery};
use crate::lsp::sql::parser::{Expected, P, Role};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Marker;

/// Words, operators and bracketed groups up to `stop`, the end, or where
/// the dialect starts a new statement without a `;`. A bracketed query is
/// read as one, so completion works inside `COPY (SELECT ...) TO ...`.
pub fn words_until(p: &mut P<'_>, stop: impl Fn(&P<'_>) -> bool) {
    while !p.at_end() && !stop(p) && !p.profile.grammar.ends_statement(p) {
        word_or_group(p);
    }
}

fn word_or_group(p: &mut P<'_>) {
    if p.at(L_PAREN) && starts_query(p, 1) {
        subquery(p);
    } else if matches!(p.current(), L_PAREN | L_BRACK | L_BRACE) {
        if !p.enter() {
            return;
        }
        let m = p.start();
        p.bump();
        while !p.at_end() && !crate::lsp::sql::parser::is_close(p.current()) {
            word_or_group(p);
        }
        if crate::lsp::sql::parser::is_close(p.current()) {
            p.bump();
        }
        p.done(m, GROUP);
        p.leave();
    } else {
        p.bump_token();
    }
}

/// A statement read as words, as `kind`. Its first word is its own, even
/// where the dialect would start a statement with it.
pub fn words(p: &mut P<'_>, m: Marker, kind: SyntaxKind) {
    if !p.at_end() {
        word_or_group(p);
    }
    words_until(p, |_| false);
    p.done(m, kind);
}

/// `EXPLAIN [ANALYZE] [VERBOSE] [(options)] [QUERY PLAN] statement`
pub fn explain(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    loop {
        // The dialect's own options first: it may read `(...)` its own way.
        if p.profile.grammar.explain_option(p) {
        } else if p.at_any_kw(&["ANALYZE", "ANALYSE", "VERBOSE", "EXTENDED", "PARTITIONS"]) {
            p.bump_kw();
        } else if p.at_kws(&["QUERY", "PLAN"]) {
            p.bump_kw();
            p.bump_kw();
        } else if p.at(L_PAREN) && !starts_query(p, 1) {
            p.bump_balanced();
        } else if p.at_kw("FORMAT") {
            // MySQL's `FORMAT = JSON`.
            p.bump_kw();
            p.eat_op("=");
            p.bump_token();
        } else {
            break;
        }
    }
    if p.enter() {
        super::body(p);
        p.leave();
    }
    p.done(m, EXPLAIN_STMT);
}

/// `DESCRIBE table [column]` or DuckDB's `DESCRIBE query`.
pub fn describe(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if starts_query(p, 0) {
        super::query(p);
    } else {
        p.eat_kw("TABLE");
        let table = p.start();
        if object_path(p, Role::Table) {
            p.done(table, TABLE_REF);
        } else {
            p.abandon(table);
        }
        words_until(p, |_| false);
    }
    p.done(m, DESCRIBE_STMT);
}

/// `SHOW ...`: a setting, or what the engine lists (`SHOW TABLES`, `SHOW
/// COLUMNS FROM t`).
pub fn show(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if p.at_cursor() {
        p.expecting(Expected::Name(Role::Setting));
        for kw in ["TABLES", "DATABASES", "COLUMNS", "ALL"] {
            p.at_kw(kw);
        }
    }
    while !p.at_end() {
        if p.at_any_kw(&["FROM", "IN", "TABLE"]) && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
            p.bump_kw();
            object_path(p, Role::Table);
        } else {
            word_or_group(p);
        }
    }
    p.done(m, SHOW_STMT);
}

/// `SET [SESSION | LOCAL | GLOBAL] name {= | TO} value, ...`, MySQL's `SET
/// @v = expr`, and `RESET name`; other forms as words.
pub fn set(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if p.at_cursor() {
        p.expecting(Expected::Name(Role::Setting));
    }
    loop {
        while p.at_any_kw(&["SESSION", "LOCAL", "GLOBAL", "PERSIST", "PERSIST_ONLY"]) && p.nth(1) != COMMA {
            p.bump_kw();
        }
        let named = if p.at(PARAMETER) {
            p.bump();
            true
        } else if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME)
            && (p.nth_op(1, "=") || p.nth_kw(1, "TO") || p.nth_op(1, ":=") || p.nth(1) == DOT)
        {
            let name = p.start();
            p.bump_as(IDENT);
            while p.at(DOT) {
                p.bump();
                p.member(Role::Setting);
            }
            p.done(name, OBJECT_NAME);
            true
        } else {
            false
        };
        if !named {
            words_until(p, |_| false);
            break;
        }
        if p.eat_op("=") || p.eat_kw("TO") || p.eat_op(":=") {
            loop {
                expr(p);
                if !p.eat(COMMA) {
                    break;
                }
                // `SET a = 1, b = 2` (MySQL) against `SET x TO a, b` (lists).
                if (p.at(PARAMETER) || p.at(IDENT)) && (p.nth_op(1, "=") || p.nth_op(1, ":=")) {
                    break;
                }
            }
        }
        if p.at_end() || !(p.at(PARAMETER) || p.at(IDENT)) {
            break;
        }
    }
    words_until(p, |_| false);
    p.done(m, SET_STMT);
}

/// `USE name`
pub fn use_(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if !object_path(p, Role::Schema) {
        p.error(format!("expected a database or schema, found {}", p.describe()));
    }
    words_until(p, |_| false);
    p.done(m, USE_STMT);
}

/// `BEGIN`, `START TRANSACTION`, `COMMIT`, `ROLLBACK`, `SAVEPOINT`, ...
pub fn transaction(p: &mut P<'_>, m: Marker) {
    words(p, m, TRANSACTION_STMT);
}

/// `CALL procedure(arguments)`
pub fn call(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if callee_ahead(p) {
        let call = p.start();
        callee(p);
        super::expr::args(p, "");
        p.done(call, CALL_EXPR);
    } else if !object_path(p, Role::Function) {
        p.error(format!("expected a procedure, found {}", p.describe()));
    }
    words_until(p, |_| false);
    p.done(m, CALL_STMT);
}
