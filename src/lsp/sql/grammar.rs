//! The SQL grammar shared by every dialect: recursive descent over `P`,
//! recovering at statement and clause boundaries. (D-052)
//!
//! - `query`: `WITH`, `SELECT`, `FROM` and joins, set operations, `VALUES`,
//!   `ORDER BY`, `LIMIT`, `OFFSET`, `FETCH`.
//! - `expr`: expressions by precedence, and SQL's special forms.
//! - `types`: type names.
//! - `dml`: `INSERT`, `UPDATE`, `DELETE`, `MERGE`.
//! - `ddl`: `CREATE`, `ALTER`, `DROP`, `TRUNCATE`.
//! - `other`: `EXPLAIN`, `DESCRIBE`, `SHOW`, `SET`, `USE`, transactions,
//!   `CALL`, and statements read only as words and brackets.
//!
//! A statement whose first word the grammar does not know is read as words
//! and brackets without an error: the guard already says it does not know
//! it (EDIT-007), and a dialect's own statement should not be marked wrong.

pub mod ddl;
pub mod dml;
pub mod expr;
pub mod other;
pub mod query;
pub mod types;

use std::sync::Arc;

pub use query::query;

use super::parser::{self, Expected, P, Role};
use super::profile::Profile;
use super::syntax::*;
use crate::lsp::syntax::parser::{CompletedMarker, SyntaxError};
use crate::lsp::syntax::{Node, SyntaxKind};

/// The tree of one statement and the syntax errors found in it.
pub fn parse(text: &str, profile: &'static Profile) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = parser::lex(text, profile);
    let mut p = P::new(text, &lexemes, profile);
    statement(&mut p);
    let (tree, errors, _) = p.finish();
    (tree, errors)
}

/// What the grammar would accept at the end of `text`: the keywords and
/// kinds of name completion may offer there.
pub fn expected_at_end(text: &str, profile: &'static Profile) -> Vec<Expected> {
    let lexemes = parser::lex(text, profile);
    let mut p = P::new(text, &lexemes, profile);
    p.collect_expected();
    statement(&mut p);
    p.finish().2
}

/// One statement, as a `STATEMENT` node. Where the dialect lets a
/// statement follow another with no `;` between (a T-SQL batch), the
/// node holds each of them.
pub fn statement(p: &mut P<'_>) {
    let m = p.start();
    if !p.at_end() || p.at_cursor() {
        body(p);
        loop {
            let at = p.offset();
            // Asked at the end of the text too, so completion offers the
            // statements that may start there.
            if !p.profile.grammar.ends_statement(p) || p.at_end() {
                break;
            }
            body(p);
            if p.offset() == at {
                break;
            }
        }
    }
    if !p.at_end() {
        p.error(format!("unexpected {}", p.describe()));
        let rest = p.start();
        while !p.at_end() {
            p.bump_token();
        }
        p.done(rest, SyntaxKind::ERROR);
    }
    p.done(m, SyntaxKind::STATEMENT);
}

/// The statements other dialects have that are read as words, offered at
/// the start of a statement.
const WORD_STATEMENTS: &[&str] = &["GRANT", "REVOKE", "ANALYZE", "VACUUM", "COMMENT", "COPY"];

/// The statement itself, by its first word: the dialect's own first, then
/// the shared grammar's. Dialects call it for the statements inside their
/// blocks, for what their own `EXPLAIN` explains, and for what follows a
/// statement hint.
pub fn body(p: &mut P<'_>) {
    if p.profile.grammar.statement(p) {
        return;
    }
    if p.at_kw("WITH") {
        let m = p.start();
        query::with_clause(p);
        if p.at_kw("INSERT") || p.at_kw("REPLACE") {
            dml::insert(p, m);
        } else if p.at_kw("UPDATE") {
            dml::update(p, m);
        } else if p.at_kw("DELETE") {
            dml::delete(p, m);
        } else if p.at_kw("MERGE") {
            dml::merge(p, m);
        } else {
            query::query_rest(p, m);
        }
        return;
    }
    if p.at_kw("SELECT") || p.at_kw("VALUES") || (p.profile.syntax.from_first && p.at_kw("FROM")) || p.at(L_PAREN) {
        query(p);
        return;
    }
    if p.at_kw("TABLE") && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
        query(p);
        return;
    }
    let m = p.start();
    if p.at_kw("INSERT") || (p.at_kw("REPLACE") && p.nth_kw(1, "INTO")) {
        dml::insert(p, m);
    } else if p.at_kw("UPDATE") {
        dml::update(p, m);
    } else if p.at_kw("DELETE") {
        dml::delete(p, m);
    } else if p.at_kw("MERGE") {
        dml::merge(p, m);
    } else if p.at_kw("CREATE") {
        ddl::create(p, m);
    } else if p.at_kw("ALTER") {
        ddl::alter(p, m);
    } else if p.at_kw("DROP") {
        ddl::drop(p, m);
    } else if p.at_kw("TRUNCATE") {
        ddl::truncate(p, m);
    } else if p.at_kw("EXPLAIN") {
        other::explain(p, m);
    } else if p.at_kw("DESCRIBE") || p.at_kw("DESC") {
        other::describe(p, m);
    } else if p.at_kw("SHOW") {
        other::show(p, m);
    } else if p.at_kw("SET") || p.at_kw("RESET") {
        other::set(p, m);
    } else if p.at_kw("USE") {
        other::use_(p, m);
    } else if p.at_any_kw(&[
        "BEGIN",
        "START",
        "COMMIT",
        "ROLLBACK",
        "SAVEPOINT",
        "RELEASE",
        "END",
        "ABORT",
    ]) {
        other::transaction(p, m);
    } else if p.at_kw("CALL") {
        other::call(p, m);
    } else {
        p.at_any_kw(WORD_STATEMENTS);
        other::words(p, m, OTHER_STMT);
    }
}

/// Whether the token `n` ahead starts a query: `SELECT`, `WITH`,
/// `VALUES`, DuckDB's `FROM`, or brackets around one.
pub fn starts_query(p: &P<'_>, n: usize) -> bool {
    let mut n = n;
    // Look through a few opening brackets: `((SELECT 1))`.
    for _ in 0..8 {
        if p.nth(n) != L_PAREN {
            break;
        }
        n += 1;
    }
    p.nth_kw(n, "SELECT")
        || starts_with_clause(p, n)
        || p.nth_kw(n, "VALUES")
        || (p.profile.syntax.from_first && p.nth_kw(n, "FROM"))
        || (p.nth_kw(n, "TABLE") && matches!(p.nth(n + 1), IDENT | SyntaxKind::QUOTED_NAME))
}

/// Whether `WITH` at `n` starts CTEs (`WITH [RECURSIVE] name AS (` or
/// `name (`), rather than options such as `WITH NO DATA` or `WITH (...)`.
fn starts_with_clause(p: &P<'_>, n: usize) -> bool {
    p.nth_kw(n, "WITH")
        && (p.nth_kw(n + 1, "RECURSIVE")
            || (matches!(p.nth(n + 1), IDENT | SyntaxKind::QUOTED_NAME)
                && (p.nth_kw(n + 2, "AS") || p.nth(n + 2) == L_PAREN)))
}

/// Whether a statement that changes data starts here (in a CTE or an
/// `EXPLAIN`).
pub fn starts_dml(p: &P<'_>) -> bool {
    ["INSERT", "UPDATE", "DELETE", "MERGE"].iter().any(|kw| p.nth_kw(0, kw))
}

/// `( query )`, as `SUBQUERY`. PostgreSQL's data-changing CTEs put an
/// `INSERT`, `UPDATE` or `DELETE` where the query goes.
pub fn subquery(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_PAREN);
        return p.done(m, SUBQUERY);
    }
    if starts_dml(p) {
        let inner = p.start();
        if p.at_kw("INSERT") {
            dml::insert(p, inner);
        } else if p.at_kw("UPDATE") {
            dml::update(p, inner);
        } else if p.at_kw("DELETE") {
            dml::delete(p, inner);
        } else {
            dml::merge(p, inner);
        }
    } else {
        query(p);
    }
    p.leave();
    if !p.at(R_PAREN) && !p.at_end() {
        p.recover(format!("expected `)`, found {}", p.describe()), |p| p.at(R_PAREN));
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, SUBQUERY)
}

/// A possibly qualified name (`t`, `s.t`, `c.s.t`) as `OBJECT_NAME`.
/// False, with nothing taken, when no name starts here. A name cut short
/// after a dot is left for completion and not reported.
pub fn object_path(p: &mut P<'_>, role: Role) -> bool {
    if !p.at_name(role) {
        return false;
    }
    let m = p.start();
    p.name(role);
    while p.at(DOT) {
        p.bump();
        // T-SQL's `db..t`, the schema left to the default.
        if p.at(DOT) {
            continue;
        }
        if !p.member(role) {
            break;
        }
    }
    p.done(m, OBJECT_NAME);
    true
}

/// `(name, name, ...)` as `COLUMN_LIST`.
pub fn column_list(p: &mut P<'_>, role: Role) {
    let m = p.start();
    p.bump();
    // At the end of the text a name is asked for first, so completion
    // offers the columns after `(` and after each `,`.
    while !p.at(R_PAREN) {
        if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && p.nth(1) == DOT {
            // Oracle's `INSERT (t.a, t.b)` in a `MERGE`: one column, named
            // with its table.
            let column = p.start();
            p.any_name(role);
            while p.at(DOT) {
                p.bump();
                if !p.member(role) {
                    break;
                }
            }
            p.done(column, COLUMN_REF);
        } else if !p.any_name(role) {
            if p.at_end() {
                break;
            }
            p.recover(format!("expected a column name, found {}", p.describe()), |p| {
                p.at(COMMA) || p.at(R_PAREN)
            });
        }
        // MySQL's index prefix lengths and sort orders: `(name(10) DESC)`.
        if p.at(L_PAREN) {
            p.bump_balanced();
        }
        if p.at_any_kw(&["ASC", "DESC"]) {
            p.bump_kw();
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, COLUMN_LIST);
}
