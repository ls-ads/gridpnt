//! `CREATE`, `ALTER`, `DROP` and `TRUNCATE`, read well enough for the
//! outline, navigation and formatting: names, columns, constraints and
//! the queries of views; options beyond that are kept as words.

use super::expr::{self, expr, expr_bp};
use super::other::words_until;
use super::query::query;
use super::{column_list, object_path, starts_query};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Marker;

/// The kinds of object a `CREATE`, `ALTER` or `DROP` names.
const OBJECTS: &[&str] = &[
    "TABLE",
    "VIEW",
    "INDEX",
    "SCHEMA",
    "DATABASE",
    "SEQUENCE",
    "FUNCTION",
    "PROCEDURE",
    "TRIGGER",
    "TYPE",
    "EXTENSION",
    "ROLE",
    "USER",
    "MACRO",
    "SECRET",
    "DOMAIN",
    "POLICY",
    "RULE",
    "SERVER",
    "PUBLICATION",
    "SUBSCRIPTION",
    "EVENT",
    "AGGREGATE",
    "OPERATOR",
    "CAST",
    "COLLATION",
    "LANGUAGE",
    "TABLESPACE",
    "STATISTICS",
];

/// What completion offers right after `CREATE`.
const AFTER_CREATE: &[&[&str]] = &[
    &["OR", "REPLACE"],
    &["TABLE"],
    &["TEMP", "TABLE"],
    &["VIEW"],
    &["MATERIALIZED", "VIEW"],
    &["INDEX"],
    &["UNIQUE", "INDEX"],
    &["SCHEMA"],
    &["DATABASE"],
    &["SEQUENCE"],
    &["FUNCTION"],
    &["PROCEDURE"],
    &["TRIGGER"],
    &["TYPE"],
];

fn at_object(p: &P<'_>) -> bool {
    OBJECTS.iter().any(|kw| p.nth_kw(0, kw))
}

pub fn create(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if p.at_cursor() {
        for phrase in AFTER_CREATE {
            p.at_kws(phrase);
        }
    }
    // `OR REPLACE`, `TEMP`, `UNIQUE`, MySQL's `ALGORITHM = MERGE`, ...
    while !p.at_end() && !at_object(p) && !p.at(L_PAREN) {
        p.bump_token();
    }
    if p.at_kw("TABLE") {
        create_table(p, m);
    } else if p.at_kw("VIEW") {
        create_view(p, m);
    } else if p.at_kw("INDEX") {
        create_index(p, m);
    } else {
        create_other(p, m);
    }
}

fn if_exists(p: &mut P<'_>) {
    if p.at_kws(&["IF", "NOT", "EXISTS"]) {
        p.bump_kw();
        p.bump_kw();
        p.bump_kw();
    } else if p.at_kws(&["IF", "EXISTS"]) {
        p.bump_kw();
        p.bump_kw();
    }
}

/// `CREATE TABLE [IF NOT EXISTS] name (columns and constraints) [options]
/// [AS query]`, `CREATE TABLE name AS query`, `CREATE TABLE a LIKE b`.
fn create_table(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if_exists(p);
    if !object_path(p, Role::NewName) {
        p.error(format!("expected a table name, found {}", p.describe()));
    }
    if p.at(L_PAREN) && !starts_query(p, 1) {
        elements(p);
    }
    options(p);
    // A query right after the table is its contents, unless the dialect
    // starts a statement there (T-SQL has no `CREATE TABLE t SELECT`).
    if p.at_kw("AS") || (starts_query(p, 0) && !p.profile.grammar.ends_statement(p)) {
        p.eat_kw("AS");
        if starts_query(p, 0) {
            query(p);
        } else if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && !p.profile.is_reserved(p.text()) {
            // Teradata's copy of a table: `CREATE TABLE t2 AS t1 WITH NO
            // DATA`.
            let table = p.start();
            object_path(p, Role::Table);
            p.done(table, TABLE_REF);
        } else {
            p.error(format!("expected a query, found {}", p.describe()));
        }
        // `WITH [NO] DATA`
        trailing_options(p);
    }
    p.done(m, CREATE_TABLE);
}

/// What may follow the query of a `CREATE ... AS`: `WITH NO DATA`, `WITH
/// CHECK OPTION`, as words.
fn trailing_options(p: &mut P<'_>) {
    if p.at_end() {
        return;
    }
    let m = p.start();
    words_until(p, |_| false);
    p.done(m, OPTIONS);
}

/// Table options: everything up to `AS` or the end, as words, with
/// bracketed parts grouped.
fn options(p: &mut P<'_>) {
    if p.at_end() || p.at_kw("AS") || starts_query(p, 0) {
        return;
    }
    let m = p.start();
    words_until(p, |p| query_as(p) || starts_query(p, 0));
    p.done(m, OPTIONS);
}

/// Whether the `AS` here introduces the query, rather than being part of
/// an option, as in Hive's `STORED AS PARQUET`.
fn query_as(p: &P<'_>) -> bool {
    p.nth_kw(0, "AS") && !(p.nth(1) == IDENT && !starts_query(p, 1))
}

/// `( column, ..., constraint, ... )`
pub fn elements(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_PAREN);
        p.done(m, TABLE_ELEMENTS);
        return;
    }
    while !p.at_end() && !p.at(R_PAREN) {
        if starts_constraint(p) {
            constraint(p);
        } else {
            column_def(p);
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.leave();
    if !p.at(R_PAREN) && !p.at_end() {
        p.recover(format!("expected `,` or `)`, found {}", p.describe()), |p| {
            p.at(R_PAREN)
        });
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, TABLE_ELEMENTS);
}

fn starts_constraint(p: &P<'_>) -> bool {
    let words = [
        "CONSTRAINT",
        "PRIMARY",
        "UNIQUE",
        "FOREIGN",
        "CHECK",
        "EXCLUDE",
        "FULLTEXT",
        "SPATIAL",
        "PERIOD",
        "LIKE",
    ];
    if words.iter().any(|kw| p.nth_kw(0, kw)) {
        // A column may be called `check` only when quoted, but `unique` and
        // `primary` never start a column definition.
        return true;
    }
    // MySQL's `KEY name (columns)` and `INDEX name (columns)`; a column
    // called `key` has a type after it instead.
    if p.nth_kw(0, "KEY") || p.nth_kw(0, "INDEX") {
        return p.nth(1) == L_PAREN
            || (p.nth(2) == L_PAREN && !p.profile.types.iter().any(|t| p.nth_text(1).eq_ignore_ascii_case(t)));
    }
    false
}

/// Words that end a column's type and start its constraints.
const COLUMN_CONSTRAINTS: &[&str] = &[
    "CONSTRAINT",
    "PRIMARY",
    "NOT",
    "NULL",
    "UNIQUE",
    "CHECK",
    "DEFAULT",
    "COLLATE",
    "REFERENCES",
    "GENERATED",
    "AS",
    "AUTO_INCREMENT",
    "AUTOINCREMENT",
    "COMMENT",
    "ON",
    "CHARACTER",
    "CHARSET",
    "IDENTITY",
    "STORED",
    "VIRTUAL",
    "INVISIBLE",
    "VISIBLE",
    "KEY",
];

fn at_column_constraint(p: &P<'_>) -> bool {
    // `CHARACTER(255)` is a type; `CHARACTER SET x` a constraint.
    if p.nth_kw(0, "CHARACTER") {
        return p.nth_kw(1, "SET");
    }
    COLUMN_CONSTRAINTS.iter().any(|kw| p.nth_kw(0, kw))
}

/// Words that are keywords wherever they stand in a constraint, so the
/// formatter writes them in the dialect's case even where the dialect does
/// not reserve them (`KEY` in SQLite). Sorted, upper case.
const CONSTRAINT_WORDS: &[&str] = &[
    "ABORT",
    "ACTION",
    "ALWAYS",
    "ASC",
    "AUTOINCREMENT",
    "AUTO_INCREMENT",
    "BTREE",
    "BY",
    "CASCADE",
    "CHECK",
    "COMMENT",
    "CONFLICT",
    "DEFERRABLE",
    "DEFERRED",
    "DELETE",
    "DESC",
    "FAIL",
    "FOREIGN",
    "FULL",
    "FULLTEXT",
    "GENERATED",
    "HASH",
    "IDENTITY",
    "IGNORE",
    "IMMEDIATE",
    "INDEX",
    "INITIALLY",
    "INVISIBLE",
    "KEY",
    "MATCH",
    "NO",
    "NOT",
    "NULL",
    "ON",
    "PARTIAL",
    "PRIMARY",
    "REPLACE",
    "RESTRICT",
    "ROLLBACK",
    "SET",
    "SIMPLE",
    "SPATIAL",
    "STORED",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VIRTUAL",
    "VISIBLE",
];

/// A word of a constraint: a keyword when it is one of `CONSTRAINT_WORDS`,
/// otherwise as `bump_token` reads it.
fn constraint_word(p: &mut P<'_>) {
    if p.at(IDENT) && crate::lsp::sql::profile::contains(CONSTRAINT_WORDS, p.text()) {
        p.bump_kw();
    } else {
        p.bump_token();
    }
}

/// `CONSTRAINT name`, `COLLATE name` and `CHARACTER SET name`: the
/// keywords, then the name as written. False when none starts here.
fn named_part(p: &mut P<'_>) -> bool {
    if p.at_kw("CONSTRAINT") || p.at_kw("COLLATE") {
        p.bump_kw();
    } else if p.at_kws(&["CHARACTER", "SET"]) {
        p.bump_kw();
        p.bump_kw();
    } else if p.at_kw("CHARSET") {
        p.bump_kw();
    } else {
        return false;
    }
    if !p.any_name(Role::NewName) && !p.eat(SyntaxKind::STRING) {
        p.error(format!("expected a name, found {}", p.describe()));
    }
    true
}

/// `name [type] [constraints]`; SQLite lets the type be left out or be
/// several words.
fn column_def(p: &mut P<'_>) {
    let m = p.start();
    if !p.any_name(Role::NewName) {
        p.recover(format!("expected a column name, found {}", p.describe()), |p| {
            p.at(COMMA) || p.at(R_PAREN)
        });
        p.done(m, COLUMN_DEF);
        return;
    }
    if !p.at(COMMA) && !p.at(R_PAREN) && !p.at_end() && !at_column_constraint(p) {
        super::types::type_name(p);
        while p.at(IDENT) && !at_column_constraint(p) {
            p.bump_as(TYPE_WORD);
            if p.at(L_PAREN) {
                p.bump_balanced();
            }
        }
    } else if p.at_cursor() {
        p.at_any_name(Role::Type);
    }
    column_constraints(p);
    p.done(m, COLUMN_DEF);
}

fn column_constraints(p: &mut P<'_>) {
    while !p.at_end() && !p.at(COMMA) && !p.at(R_PAREN) {
        if p.at_kw("DEFAULT") && !p.nth_kw(1, "AS") {
            // `DEFAULT value`, but `GENERATED BY DEFAULT AS IDENTITY`.
            p.bump_kw();
            expr_bp(p, expr::power::OTHER);
        } else if (p.at_kw("CHECK") || p.at_kw("AS")) && p.nth(1) == L_PAREN {
            p.bump_kw();
            expr::paren(p);
        } else if p.at_kw("REFERENCES") {
            references(p);
        } else if named_part(p) {
        } else if p.at(L_PAREN) {
            p.bump_balanced();
        } else if p.at_kw("DEFAULT") || p.at_kw("AS") {
            p.bump_kw();
        } else {
            constraint_word(p);
        }
    }
}

/// `REFERENCES table [(columns)]` and the actions after it.
fn references(p: &mut P<'_>) {
    p.bump_kw();
    let table = p.start();
    if !object_path(p, Role::Table) {
        p.error("expected a table");
    }
    p.done(table, TABLE_REF);
    if p.at(L_PAREN) {
        column_list(p, Role::Column);
    }
}

/// A table constraint: `[CONSTRAINT name] PRIMARY KEY (...)`, `UNIQUE
/// (...)`, `FOREIGN KEY (...) REFERENCES t (...)`, `CHECK (...)`, ...
fn constraint(p: &mut P<'_>) {
    let m = p.start();
    while !p.at_end() && !p.at(COMMA) && !p.at(R_PAREN) {
        if p.at_kw("CHECK") && p.nth(1) == L_PAREN {
            p.bump_kw();
            expr::paren(p);
        } else if p.at_kw("REFERENCES") {
            references(p);
        } else if named_part(p) {
        } else if p.at(L_PAREN) {
            column_list(p, Role::Column);
        } else if (p.at_kw("KEY") || p.at_kw("INDEX"))
            && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME)
            && p.nth(2) == L_PAREN
        {
            // MySQL's `KEY name (columns)`: the index's name as written.
            p.bump_kw();
            p.any_name(Role::NewName);
        } else {
            constraint_word(p);
        }
    }
    p.done(m, CONSTRAINT);
}

/// `CREATE [MATERIALIZED] VIEW [IF NOT EXISTS] name [(columns)] [options]
/// AS query [WITH ... CHECK OPTION]`
fn create_view(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if_exists(p);
    if !object_path(p, Role::NewName) {
        p.error(format!("expected a view name, found {}", p.describe()));
    }
    if p.at(L_PAREN) && !starts_query(p, 1) {
        column_list(p, Role::NewName);
    }
    options(p);
    if p.expect_kw("AS") {
        if starts_query(p, 0) {
            query(p);
        } else {
            p.error(format!("expected a query, found {}", p.describe()));
        }
    }
    trailing_options(p);
    p.done(m, CREATE_VIEW);
}

/// `CREATE [UNIQUE] INDEX [CONCURRENTLY] [IF NOT EXISTS] [name] ON [ONLY]
/// table [USING method] (elements) [INCLUDE (...)] [WHERE ...]`
fn create_index(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    p.eat_kw("CONCURRENTLY");
    if_exists(p);
    if !p.at_kw("ON") {
        object_path(p, Role::NewName);
    }
    // Teradata names the columns first: `CREATE INDEX i (a, b) ON t`.
    if p.at(L_PAREN) && p.nth(1) != R_PAREN {
        column_list(p, Role::Column);
    }
    if p.expect_kw("ON") {
        p.eat_kw("ONLY");
        let table = p.start();
        if !object_path(p, Role::Table) {
            p.error("expected a table");
        }
        p.done(table, TABLE_REF);
        if p.at_kw("USING") && p.nth(1) != L_PAREN {
            p.bump_kw();
            p.name(Role::NewName);
        }
        if p.at(L_PAREN) {
            let elements = p.start();
            p.bump();
            while !p.at_end() && !p.at(R_PAREN) {
                let item = p.start();
                expr(p);
                while !p.at_end() && !p.at(COMMA) && !p.at(R_PAREN) {
                    p.bump_token();
                }
                p.done(item, ORDER_ITEM);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.expect(R_PAREN, "`)`");
            p.done(elements, COLUMN_LIST);
        }
    }
    while !p.at_end() && !p.profile.grammar.ends_statement(p) {
        if p.at_kw("WHERE") {
            let w = p.start();
            p.bump_kw();
            expr(p);
            p.done(w, WHERE_CLAUSE);
        } else if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    p.done(m, CREATE_INDEX);
}

/// Any other `CREATE`: its kind, its name, and the rest as words.
fn create_other(p: &mut P<'_>, m: Marker) {
    if at_object(p) {
        p.bump_kw();
    }
    if_exists(p);
    object_path(p, Role::NewName);
    words_until(p, |_| false);
    p.done(m, CREATE_OTHER);
}

/// `ALTER TABLE [IF EXISTS] [ONLY] name action, ...`; other `ALTER`s as
/// words.
pub fn alter(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if !p.at_kw("TABLE") {
        words_until(p, |_| false);
        p.done(m, ALTER_STMT);
        return;
    }
    p.bump_kw();
    if_exists(p);
    p.eat_kw("ONLY");
    let table = p.start();
    if !object_path(p, Role::Table) {
        p.error(format!("expected a table, found {}", p.describe()));
    }
    p.done(table, TABLE_REF);
    while !p.at_end() && !p.profile.grammar.ends_statement(p) {
        if p.at_kw("ADD") {
            p.bump_kw();
            let column = p.eat_kw("COLUMN");
            if_exists(p);
            if !column && starts_constraint(p) {
                constraint(p);
            } else if p.at(L_PAREN) && !column {
                // Oracle's and HANA's `ADD (a INT, b VARCHAR(10))`.
                elements(p);
            } else if !p.at_end() {
                column_def(p);
            }
        } else if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    p.done(m, ALTER_STMT);
}

/// `DROP kind [IF EXISTS] name, ... [CASCADE | RESTRICT]`
pub fn drop(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    let relation = p.at_kw("TABLE") || p.at_kw("VIEW") || p.nth_kw(1, "VIEW");
    if p.at_cursor() {
        for kw in ["TABLE", "VIEW", "INDEX", "SCHEMA", "DATABASE", "SEQUENCE", "FUNCTION"] {
            p.at_kw(kw);
        }
    }
    while !p.at_end() && !p.at_kw("IF") && (at_object(p) || p.at_any_kw(&["MATERIALIZED", "TEMPORARY", "CONCURRENTLY"]))
    {
        p.bump_kw();
    }
    if_exists(p);
    let role = if relation { Role::Table } else { Role::NewName };
    loop {
        if !object_path(p, role) {
            break;
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    words_until(p, |_| false);
    p.done(m, DROP_STMT);
}

/// `TRUNCATE [TABLE] [ONLY] name, ... [RESTART IDENTITY] [CASCADE]`
pub fn truncate(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    p.eat_kw("TABLE");
    p.eat_kw("ONLY");
    loop {
        let table = p.start();
        if !object_path(p, Role::Table) {
            p.abandon(table);
            break;
        }
        if p.at_op("*") {
            p.bump();
        }
        p.done(table, TABLE_REF);
        if !p.eat(COMMA) {
            break;
        }
    }
    words_until(p, |_| false);
    p.done(m, TRUNCATE_STMT);
}

#[cfg(test)]
mod tests {
    #[test]
    fn constraint_words_are_sorted_upper_case_for_lookup() {
        let words = super::CONSTRAINT_WORDS;
        assert!(words.windows(2).all(|w| w[0] < w[1]), "sorted");
        assert!(words.iter().all(|w| w.to_ascii_uppercase() == *w));
    }
}
