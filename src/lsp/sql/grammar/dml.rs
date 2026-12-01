//! `INSERT`, `UPDATE`, `DELETE` and `MERGE`, each possibly after a `WITH`
//! that the caller has read into the marker it hands over.

use super::expr::expr;
use super::query::{self, alias, from_item, order_by, table_ref, values};
use super::{column_list, object_path, starts_query};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::Marker;

/// The table a statement writes: a name and an optional alias. An
/// `INSERT` takes an alias only after `AS`, since `VALUES`, `SET` and `BY`
/// may follow the table and are not reserved everywhere.
fn target(p: &mut P<'_>, alias_needs_as: bool) {
    let m = p.start();
    if !object_path(p, Role::Table) {
        p.error(format!("expected a table, found {}", p.describe()));
    }
    if !alias_needs_as || p.nth_kw(0, "AS") {
        alias(p, false);
    }
    p.done(m, TABLE_REF);
}

/// `INSERT [OR action] [INTO] t [(columns)] {VALUES ... | query | DEFAULT
/// VALUES | SET ...} [ON CONFLICT ... | ON DUPLICATE KEY UPDATE ...]
/// [RETURNING ...]`, and `REPLACE INTO`.
pub fn insert(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if p.at_kw("OR") {
        p.bump_kw();
        // Spanner's `INSERT OR UPDATE` beside SQLite's.
        if p.at_any_kw(&["REPLACE", "IGNORE", "ABORT", "FAIL", "ROLLBACK", "UPDATE"]) {
            p.bump_kw();
        } else {
            p.error("expected `REPLACE`, `IGNORE`, `ABORT`, `FAIL` or `ROLLBACK`");
        }
    }
    while p.at_any_kw(&["IGNORE", "LOW_PRIORITY", "DELAYED", "HIGH_PRIORITY", "OVERWRITE"]) {
        p.bump_kw();
    }
    p.eat_kw("INTO");
    // `INSERT TABLE t`, and Hive's `INSERT INTO TABLE t`.
    if p.nth_kw(0, "TABLE") && matches!(p.nth(1), IDENT | crate::lsp::syntax::SyntaxKind::QUOTED_NAME) {
        p.bump_kw();
    }
    target(p, true);
    // What a dialect allows after the table (`PARTITION (p = 1)`).
    p.profile.grammar.table_suffix(p);
    // Delta's selective overwrite: `INSERT INTO t REPLACE WHERE d = 1
    // SELECT ...`, and `REPLACE USING (d)`.
    if p.at_kw("REPLACE") && (p.nth_kw(1, "WHERE") || (p.nth_kw(1, "USING") && p.nth(2) == L_PAREN)) {
        let c = p.start();
        p.bump_kw();
        if p.eat_kw("USING") {
            column_list(p, Role::TargetColumn);
        } else {
            p.bump_kw();
            expr(p);
        }
        p.done(c, OPTIONS);
    }
    if p.at(L_PAREN) && !starts_query(p, 1) {
        column_list(p, Role::TargetColumn);
    }
    if p.at_kw("OVERRIDING") {
        p.bump_kw();
        if p.at_any_kw(&["SYSTEM", "USER"]) {
            p.bump_kw();
        }
        p.expect_kw("VALUE");
    }
    if p.at_kws(&["BY", "NAME"]) || p.at_kws(&["BY", "POSITION"]) {
        p.bump_kw();
        p.bump_kw();
    }
    if p.at_kws(&["DEFAULT", "VALUES"]) {
        p.bump_kw();
        p.bump_kw();
    } else if p.at_kw("VALUES") || p.at_kw("VALUE") {
        values(p);
    } else if p.at_kw("SET") {
        set_clause(p);
    } else if starts_query(p, 0) {
        query::query(p);
    } else {
        p.error(format!("expected `VALUES` or a query, found {}", p.describe()));
    }
    // MySQL 8's row alias: `VALUES (...) AS new`.
    if p.at_kw("AS") {
        alias(p, true);
    }
    while p.at_kw("ON") {
        if p.at_kws(&["ON", "CONFLICT"]) {
            on_conflict(p);
        } else if p.at_kws(&["ON", "DUPLICATE", "KEY", "UPDATE"]) {
            let c = p.start();
            for _ in 0..4 {
                p.bump_kw();
            }
            assignments(p);
            p.done(c, ON_CONFLICT);
        } else {
            break;
        }
    }
    returning(p);
    p.done(m, INSERT_STMT);
}

/// `ON CONFLICT [(columns) [WHERE ...] | ON CONSTRAINT name] DO NOTHING |
/// DO UPDATE SET ... [WHERE ...]`
fn on_conflict(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    if p.at(L_PAREN) {
        let target = p.start();
        p.bump();
        while !p.at_end() && !p.at(R_PAREN) {
            expr(p);
            if p.at_kw("COLLATE") {
                p.bump_kw();
                object_path(p, Role::NewName);
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_PAREN, "`)`");
        p.done(target, COLUMN_LIST);
        if p.eat_kw("WHERE") {
            expr(p);
        }
    } else if p.eat_kws(&["ON", "CONSTRAINT"]) {
        p.expect_name(Role::NewName, "a constraint name");
    }
    if p.expect_kw("DO") {
        if p.eat_kw("NOTHING") {
        } else if p.at_kw("UPDATE") {
            p.bump_kw();
            set_clause(p);
            if p.at_kw("WHERE") {
                let w = p.start();
                p.bump_kw();
                expr(p);
                p.done(w, WHERE_CLAUSE);
            }
        } else {
            p.error("expected `NOTHING` or `UPDATE`");
        }
    }
    p.done(m, ON_CONFLICT);
}

/// `SET a = 1, (b, c) = (2, 3)`
fn set_clause(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    assignments(p);
    p.done(m, SET_CLAUSE);
}

fn assignments(p: &mut P<'_>) {
    loop {
        let m = p.start();
        if p.at(L_PAREN) {
            column_list(p, Role::TargetColumn);
        } else if p.at_any_name(Role::TargetColumn) {
            let column = p.start();
            p.any_name(Role::TargetColumn);
            while p.at(DOT) {
                p.bump();
                if !p.member(Role::TargetColumn) {
                    break;
                }
            }
            // `SET a[1] = ...`
            if p.at(L_BRACK) {
                p.bump_balanced();
            }
            p.done(column, COLUMN_REF);
        } else if p.at(PARAMETER) {
            p.bump();
        } else {
            p.error(format!("expected a column, found {}", p.describe()));
        }
        if !p.eat_op("=") && !p.eat_op(":=") {
            p.error(format!("expected `=`, found {}", p.describe()));
        }
        expr(p);
        p.done(m, ASSIGNMENT);
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// `RETURNING expr [AS name], ...`
fn returning(p: &mut P<'_>) {
    // Spanner's `THEN RETURN`.
    let then_return = p.nth_kw(0, "THEN") && p.nth_kw(1, "RETURN");
    if !then_return && !p.at_kw("RETURNING") {
        return;
    }
    let m = p.start();
    p.bump_kw();
    if then_return {
        p.bump_kw();
    }
    loop {
        let item = p.start();
        if p.at_op("*") {
            let star = p.start();
            p.bump();
            p.done(star, STAR);
        } else {
            expr(p);
            alias(p, false);
        }
        p.done(item, SELECT_ITEM);
        if !p.eat(COMMA) {
            break;
        }
    }
    // Oracle's `RETURNING ... INTO :v`.
    if p.at_kw("INTO") {
        while !p.at_end() {
            p.bump_token();
        }
    }
    p.done(m, RETURNING_CLAUSE);
}

fn where_clause(p: &mut P<'_>) {
    if p.at_kw("WHERE") {
        let m = p.start();
        p.bump_kw();
        if p.at_kws(&["CURRENT", "OF"]) {
            p.bump_kw();
            p.bump_kw();
            p.name(Role::NewName);
        } else {
            expr(p);
        }
        p.done(m, WHERE_CLAUSE);
    }
}

/// `ORDER BY` and `LIMIT` on `UPDATE` and `DELETE` (MySQL, SQLite).
fn order_and_limit(p: &mut P<'_>) {
    if p.at_kws(&["ORDER", "BY"]) {
        order_by(p);
    }
    if p.at_kw("LIMIT") {
        let m = p.start();
        p.bump_kw();
        expr(p);
        if p.eat_kw("OFFSET") || p.eat(COMMA) {
            expr(p);
        }
        p.done(m, LIMIT_CLAUSE);
    }
}

/// `UPDATE [OR action] [ONLY] t [alias] SET ... [FROM ...] [WHERE ...]
/// [RETURNING ...]`, and MySQL's `UPDATE a JOIN b ... SET`.
pub fn update(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if p.at_kw("OR") {
        p.bump_kw();
        if p.at_any_kw(&["REPLACE", "IGNORE", "ABORT", "FAIL", "ROLLBACK"]) {
            p.bump_kw();
        }
    }
    while p.at_any_kw(&["LOW_PRIORITY", "IGNORE"]) {
        p.bump_kw();
    }
    p.eat_kw("ONLY");
    loop {
        from_item(p);
        if !p.eat(COMMA) {
            break;
        }
    }
    if p.at_kw("SET") {
        set_clause(p);
    } else {
        p.error(format!("expected `SET`, found {}", p.describe()));
    }
    if p.at_kw("FROM") {
        query::from_clause(p);
    }
    where_clause(p);
    order_and_limit(p);
    returning(p);
    p.done(m, UPDATE_STMT);
}

/// `DELETE FROM [ONLY] t [alias] [USING ...] [WHERE ...] [RETURNING ...]`,
/// and MySQL's `DELETE a, b FROM ...` and `DELETE FROM a USING ...`.
pub fn delete(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    while p.at_any_kw(&["LOW_PRIORITY", "QUICK", "IGNORE"]) {
        p.bump_kw();
    }
    if !p.at_kw("FROM") && !p.at_end() {
        // The tables to delete from, named before `FROM`.
        let targets = p.start();
        loop {
            if !object_path(p, Role::Table) {
                break;
            }
            if p.at(DOT) && p.nth_op(1, "*") {
                p.bump();
                p.bump();
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        p.done(targets, OPTIONS);
    }
    if p.expect_kw("FROM") {
        p.eat_kw("ONLY");
        loop {
            from_item(p);
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    if p.at_kw("USING") {
        let u = p.start();
        p.bump_kw();
        loop {
            from_item(p);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.done(u, USING_CLAUSE);
    }
    where_clause(p);
    order_and_limit(p);
    returning(p);
    p.done(m, DELETE_STMT);
}

/// `MERGE INTO t [alias] USING source [alias] ON cond WHEN [NOT] MATCHED
/// [AND cond] THEN {UPDATE SET ... | DELETE | INSERT ... | DO NOTHING}
/// ...`
pub fn merge(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    p.eat_kw("INTO");
    target(p, false);
    // `USING` with its source, as in `DELETE`, so the clause keeps its word
    // on its line.
    if p.at_kw("USING") {
        let u = p.start();
        p.bump_kw();
        table_ref(p);
        p.done(u, USING_CLAUSE);
    } else {
        p.expect_kw("USING");
    }
    if p.at_kw("ON") {
        query::join_condition(p);
    } else {
        p.error(format!("expected `ON`, found {}", p.describe()));
    }
    while p.at_kw("WHEN") {
        let w = p.start();
        p.bump_kw();
        p.eat_kw("NOT");
        p.expect_kw("MATCHED");
        if p.at_kws(&["BY", "SOURCE"]) || p.at_kws(&["BY", "TARGET"]) {
            p.bump_kw();
            p.bump_kw();
        }
        if p.eat_kw("AND") {
            expr(p);
        }
        if p.expect_kw("THEN") {
            if p.at_kw("UPDATE") {
                p.bump_kw();
                if p.at_kw("SET") {
                    if p.nth_op(1, "*") {
                        p.bump_kw();
                        p.bump();
                    } else {
                        set_clause(p);
                    }
                }
                // Oracle's `WHERE cond` and `DELETE WHERE cond` after it.
                merge_where(p);
                if p.nth_kw(0, "DELETE") && p.nth_kw(1, "WHERE") {
                    p.bump_kw();
                    merge_where(p);
                }
            } else if p.eat_kw("DELETE") {
            } else if p.at_kw("INSERT") {
                p.bump_kw();
                if p.at(L_PAREN) {
                    column_list(p, Role::TargetColumn);
                }
                if p.at_kws(&["DEFAULT", "VALUES"]) {
                    p.bump_kw();
                    p.bump_kw();
                } else if p.at_kw("VALUES") {
                    values(p);
                } else if p.at_op("*") || p.at_kw("ROW") {
                    p.bump();
                }
                // Oracle's `WHERE cond` after the values.
                merge_where(p);
            } else if p.eat_kws(&["DO", "NOTHING"]) {
            } else {
                p.error("expected `UPDATE`, `DELETE`, `INSERT` or `DO NOTHING`");
            }
        }
        p.done(w, MERGE_WHEN);
    }
    // Db2's `ELSE IGNORE` for rows no `WHEN` takes.
    if p.nth_kw(0, "ELSE") && p.nth_kw(1, "IGNORE") {
        p.bump_kw();
        p.bump_kw();
    }
    returning(p);
    p.done(m, MERGE_STMT);
}

/// The `WHERE` Oracle allows in a `WHEN` of `MERGE`: read where it stands,
/// but not offered as other dialects' text is typed.
fn merge_where(p: &mut P<'_>) {
    if p.nth_kw(0, "WHERE") {
        where_clause(p);
    }
}
