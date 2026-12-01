//! Type names: `int`, `varchar(20)`, `double precision`, `timestamp with
//! time zone`, `numeric(10, 2)[]`, `STRUCT(a INT, b VARCHAR)`,
//! `pg_catalog.int4`, `INT UNSIGNED`.

use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;

/// Words that continue a type name after its first word.
const CONTINUATIONS: &[&str] = &["PRECISION", "VARYING", "UNSIGNED", "SIGNED", "ZEROFILL"];

/// A type name, as a `TYPE` node. False (with nothing taken) when no word
/// starts one.
pub fn type_name(p: &mut P<'_>) -> bool {
    if !p.at_any_name(Role::Type) {
        return false;
    }
    let m = p.start();
    let first = p.text().to_ascii_uppercase();
    p.bump_as(TYPE_WORD);
    while p.at(DOT) && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
        p.bump();
        p.bump_as(TYPE_WORD);
    }
    // MySQL's `SIGNED INTEGER` and `UNSIGNED INT`.
    if matches!(first.as_str(), "SIGNED" | "UNSIGNED") && (p.nth_kw(0, "INTEGER") || p.nth_kw(0, "INT")) {
        p.bump_as(TYPE_WORD);
    }
    // The dialect's own: `ARRAY<INT64>`, `STRUCT<a STRING>`.
    p.profile.grammar.type_suffix(p, &first);
    if first == "INTERVAL" {
        // `INTERVAL DAY TO SECOND`
        if p.at(IDENT) && super::expr::is_unit(p.text()) {
            p.bump_as(TYPE_WORD);
            if p.at_kw("TO") {
                p.bump_as(TYPE_WORD);
                if p.at(IDENT) {
                    p.bump_as(TYPE_WORD);
                }
            }
        }
    }
    continuations(p);
    if p.at(L_PAREN) {
        arguments(p);
        continuations(p);
    }
    // Arrays: `int[]`, `int[3]`, `int ARRAY`, `int ARRAY[3]`.
    loop {
        if p.at(L_BRACK) {
            p.bump();
            p.eat(SyntaxKind::NUMBER);
            p.expect(R_BRACK, "`]`");
        } else if p.nth_kw(0, "ARRAY") {
            p.bump_as(TYPE_WORD);
        } else {
            break;
        }
    }
    p.done(m, TYPE);
    true
}

pub fn expect_type(p: &mut P<'_>) {
    if !type_name(p) {
        p.error(format!("expected a type, found {}", p.describe()));
    }
}

fn continuations(p: &mut P<'_>) {
    loop {
        if CONTINUATIONS.iter().any(|w| p.nth_kw(0, w)) {
            p.bump_as(TYPE_WORD);
        } else if (p.nth_kw(0, "CHARACTER") && p.nth_kw(1, "SET")) || p.nth_kw(0, "CHARSET") {
            // MySQL's `CHAR(10) CHARACTER SET utf8mb4`.
            if p.nth_kw(0, "CHARACTER") {
                p.bump_as(TYPE_WORD);
            }
            p.bump_as(TYPE_WORD);
            if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) {
                p.bump_as(TYPE_WORD);
            }
        } else if p.nth_kw(0, "WITH") || p.nth_kw(0, "WITHOUT") {
            if p.nth_kw(1, "TIME") && p.nth_kw(2, "ZONE") {
                p.bump_as(TYPE_WORD);
                p.bump_as(TYPE_WORD);
                p.bump_as(TYPE_WORD);
            } else if p.nth_kw(1, "LOCAL") && p.nth_kw(2, "TIME") && p.nth_kw(3, "ZONE") {
                for _ in 0..4 {
                    p.bump_as(TYPE_WORD);
                }
            } else {
                break;
            }
        } else {
            break;
        }
    }
}

/// `(10, 2)`, `(a INT, b VARCHAR)`, `('x', 'y')`, `(VARCHAR, INT)`.
fn arguments(p: &mut P<'_>) {
    p.bump();
    if !p.enter() {
        p.eat(R_PAREN);
        return;
    }
    while !p.at_end() && !p.at(R_PAREN) {
        match p.current() {
            SyntaxKind::NUMBER | SyntaxKind::STRING | COMMA => p.bump(),
            IDENT | SyntaxKind::QUOTED_NAME => {
                // `a INT` in a struct: a field name and its type.
                if matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) && p.nth(2) != DOT {
                    p.bump_as(IDENT);
                }
                if !type_name(p) {
                    p.bump_token();
                }
            }
            _ => p.bump_balanced(),
        }
    }
    p.leave();
    p.expect(R_PAREN, "`)`");
}
