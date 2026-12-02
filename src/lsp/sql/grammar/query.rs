//! Queries: `WITH`, `SELECT` and its clauses, `FROM` with every kind of
//! join, set operations, `VALUES`, `ORDER BY`, `LIMIT`, `OFFSET` and
//! `FETCH`.

use super::expr::{self, expr};
use super::{column_list, object_path, starts_query, subquery};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::Site;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Marker};

/// A whole query: `[WITH ...] body [ORDER BY ...] [LIMIT ...]`.
pub fn query(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    if p.at_kw("WITH") {
        with_clause(p);
    }
    query_rest(p, m)
}

/// The rest of a query whose `WITH` (if any) is read, as `QUERY`.
pub fn query_rest(p: &mut P<'_>, m: Marker) -> CompletedMarker {
    set_expression(p, 0);
    tail(p);
    p.done(m, QUERY)
}

/// `WITH [RECURSIVE] name [(columns)] AS [[NOT] MATERIALIZED] (query), ...`
pub fn with_clause(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    p.eat_kw("RECURSIVE");
    loop {
        if p.profile.grammar.with_item(p) {
            if !p.eat(COMMA) {
                break;
            }
            continue;
        }
        let cte = p.start();
        if !p.name(Role::NewName) {
            p.error(format!(
                "expected a name for the common table expression, found {}",
                p.describe()
            ));
        }
        if p.at(L_PAREN) {
            column_list(p, Role::NewName);
        }
        if p.expect_kw("AS") {
            p.eat_kw("NOT");
            p.eat_kw("MATERIALIZED");
            if p.at(L_PAREN) {
                subquery(p);
            } else {
                p.error(format!("expected `(`, found {}", p.describe()));
            }
        }
        // PostgreSQL's `SEARCH ... SET col` and `CYCLE ... SET col USING path`.
        while p.at_kw("SEARCH") || p.at_kw("CYCLE") {
            let options = p.start();
            while !p.at_end() && !p.at(COMMA) && !starts_query(p, 0) && !super::starts_dml(p) {
                p.bump_token();
            }
            p.done(options, OPTIONS);
        }
        p.done(cte, CTE);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(m, WITH_CLAUSE);
}

/// Bodies joined by `UNION`, `INTERSECT` and `EXCEPT`; `INTERSECT` binds
/// tighter. A run of one operator is one flat `SET_OP`.
fn set_expression(p: &mut P<'_>, min: u8) {
    let Some(first) = body(p) else { return };
    let mut lhs = Some(first);
    let mut open: Option<(Marker, u8)> = None;
    loop {
        let power = if p.at_kw("UNION") || p.at_kw("EXCEPT") || p.at_kw("MINUS") {
            1
        } else if p.at_kw("INTERSECT") {
            2
        } else {
            break;
        };
        if power < min {
            break;
        }
        open = Some(match open.take() {
            Some((m, at)) if at == power => (m, at),
            Some((m, _)) => {
                let done = p.done(m, SET_OP);
                (p.precede(done), power)
            }
            None => {
                let Some(left) = lhs.take() else { break };
                (p.precede(left), power)
            }
        });
        p.bump_kw();
        if p.at_any_kw(&["ALL", "DISTINCT"]) {
            p.bump_kw();
        }
        p.eat_kws(&["BY", "NAME"]);
        if power == 1 {
            set_expression(p, 2);
        } else if body(p).is_none() {
            break;
        }
    }
    if let Some((m, _)) = open {
        p.done(m, SET_OP);
    }
}

/// One query body: `SELECT ...`, `VALUES ...`, `TABLE name`, a
/// parenthesised query, or DuckDB's `FROM t [SELECT ...]`.
fn body(p: &mut P<'_>) -> Option<CompletedMarker> {
    if p.at_kw("SELECT") {
        return Some(select_core(p));
    }
    if p.at_kw("VALUES") {
        return Some(values(p));
    }
    if p.profile.syntax.from_first && p.at_kw("FROM") {
        return Some(select_core(p));
    }
    if p.at_kw("TABLE") {
        let m = p.start();
        p.bump_kw();
        let table = p.start();
        if !object_path(p, Role::Table) {
            p.error("expected a table");
        }
        p.done(table, TABLE_REF);
        return Some(p.done(m, SELECT_CORE));
    }
    if p.at(L_PAREN) && starts_query(p, 1) {
        return Some(subquery(p));
    }
    p.error(format!("expected `SELECT`, found {}", p.describe()));
    None
}

/// `SELECT ... [FROM ...] [WHERE ...] [GROUP BY ...] [HAVING ...]
/// [WINDOW ...] [QUALIFY ...]`, each clause where it belongs.
fn select_core(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    if p.at_kw("FROM") {
        from_clause(p);
        if p.at_kw("SELECT") {
            select_clause(p);
        }
    } else {
        select_clause(p);
    }
    // Clauses must come in this order; each is looked for only after the
    // ones before it, which is also what completion offers.
    let mut last = 0;
    if p.profile.grammar.clause(p, Site::Into) {
        last = 1;
    }
    loop {
        let next = if last < 1 && p.at_kw("INTO") {
            1
        } else if last < 2 && p.at_kw("FROM") {
            2
        } else if last < 3 && p.profile.grammar.clause(p, Site::AfterFrom) {
            last = 2;
            continue;
        } else if last < 3 && p.at_kw("WHERE") {
            3
        } else if last < 4 && p.profile.grammar.clause(p, Site::AfterWhere) {
            last = 3;
            continue;
        } else if last < 4 && p.at_kws(&["GROUP", "BY"]) {
            4
        } else if last < 5 && p.at_kw("HAVING") {
            5
        } else if last < 6 && p.at_kw("WINDOW") {
            6
        } else if last < 7 && p.profile.syntax.qualify && p.at_kw("QUALIFY") {
            7
        } else if last >= 2 && p.profile.grammar.clause(p, Site::InSelect) {
            continue;
        } else {
            break;
        };
        last = next;
        match next {
            1 => into_clause(p),
            2 => from_clause(p),
            3 => {
                let c = p.start();
                p.bump_kw();
                expr(p);
                p.done(c, WHERE_CLAUSE);
            }
            4 => group_by(p),
            5 => {
                let c = p.start();
                p.bump_kw();
                expr(p);
                p.done(c, HAVING_CLAUSE);
            }
            6 => window_clause(p),
            _ => {
                let c = p.start();
                p.bump_kw();
                expr(p);
                p.done(c, QUALIFY_CLAUSE);
            }
        }
    }
    p.done(m, SELECT_CORE)
}

/// `SELECT [ALL | DISTINCT [ON (...)]] item, ...`
fn select_clause(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    loop {
        if p.at_kw("DISTINCT") {
            p.bump_kw();
            if p.at_kw("ON") && p.nth(1) == L_PAREN {
                p.bump_kw();
                super::expr::paren(p);
            }
        } else if p.at_kw("ALL") && p.nth(1) != L_PAREN {
            p.bump_kw();
        } else if p.profile.grammar.select_modifier(p) {
        } else {
            break;
        }
    }
    let mut first = true;
    loop {
        if p.at_end() || ends_select_list(p) {
            let may_be_empty = first && p.profile.syntax.empty_select_list;
            if !p.at_cursor() && !may_be_empty {
                p.error(format!("expected a column or expression, found {}", p.describe()));
            }
            select_item(p);
            break;
        }
        first = false;
        select_item(p);
        if !p.eat(COMMA) {
            break;
        }
        if p.profile.syntax.trailing_comma && ends_select_list(p) {
            break;
        }
    }
    p.done(m, SELECT_CLAUSE);
}

/// Whether a clause that follows the select list starts here.
fn ends_select_list(p: &P<'_>) -> bool {
    [
        "FROM",
        "WHERE",
        "GROUP",
        "HAVING",
        "ORDER",
        "LIMIT",
        "UNION",
        "INTERSECT",
        "EXCEPT",
        "INTO",
        "WINDOW",
    ]
    .iter()
    // Spark's `window(ts, '5 minutes')` is a function.
    .any(|kw| p.nth_kw(0, kw) && !(*kw == "WINDOW" && p.nth(1) == L_PAREN))
        || p.at(R_PAREN)
}

/// `expr [[AS] alias]`, `*` or `t.*` with their modifiers.
fn select_item(p: &mut P<'_>) {
    let m = p.start();
    if p.at_op("*") {
        let star = p.start();
        p.bump();
        star_modifiers(p);
        p.done(star, STAR);
    } else if p.at_end() && !p.at_cursor() {
        p.abandon(m);
        return;
    } else if ends_select_list(p) {
        // Nothing here; offer what may stand here, then move on.
        if p.at_cursor() {
            expr::primary(p);
        }
        p.abandon(m);
        return;
    } else if expr(p).is_some() {
        alias(p, false);
    }
    p.done(m, SELECT_ITEM);
}

/// DuckDB's `* EXCLUDE (a)`, `* REPLACE (x AS a)`, `* RENAME (a AS b)`,
/// and the `* EXCEPT (a)` of others.
pub fn star_modifiers(p: &mut P<'_>) {
    loop {
        if p.profile.grammar.star_modifier(p) {
            continue;
        }
        if !p.at_any_kw(&["EXCLUDE", "EXCEPT", "REPLACE", "RENAME"]) || p.nth_kw(1, "SELECT") {
            break;
        }
        let m = p.start();
        p.bump_kw();
        if p.at(L_PAREN) {
            p.bump();
            while !p.at_end() && !p.at(R_PAREN) {
                expr(p);
                alias(p, true);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.expect(R_PAREN, "`)`");
        } else {
            expr(p);
        }
        p.done(m, OPTIONS);
    }
}

/// `[AS] name [(columns)]`. With `table`, a column list may follow, and a
/// name without `AS` must not be a word a clause starts with.
pub fn alias(p: &mut P<'_>, table: bool) -> bool {
    let m = p.start();
    let with_as = p.eat_kw("AS");
    let named = if with_as {
        p.any_name(Role::NewName)
    } else {
        let free = p.nth_is_name(0) && !p.profile.ends_alias(p.text());
        if free {
            p.name(Role::NewName)
        } else {
            p.at_name(Role::NewName);
            false
        }
    };
    if !named && with_as {
        // `AS` then nothing usable: a string alias (`AS 'x'`) or a mistake.
        if p.at(SyntaxKind::STRING) {
            p.bump();
        } else {
            p.error(format!("expected an alias after `AS`, found {}", p.describe()));
        }
    }
    if !named && !with_as {
        p.abandon(m);
        return false;
    }
    if table && p.at(L_PAREN) {
        column_list(p, Role::NewName);
    }
    p.done(m, ALIAS);
    true
}

/// `INTO name` (PostgreSQL's create-table form) or MySQL's `INTO @v`,
/// `INTO OUTFILE 'f'`.
fn into_clause(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    while !p.at_end() && !ends_select_list(p) && !p.at_kw("ORDER") {
        if p.at_any_kw(&["TEMP", "TEMPORARY", "UNLOGGED", "TABLE", "OUTFILE", "DUMPFILE"]) {
            p.bump_kw();
        } else if p.at(PARAMETER) || p.at(SyntaxKind::STRING) || p.at(COMMA) {
            p.bump();
        } else if !object_path(p, Role::NewName) {
            break;
        }
    }
    p.done(m, INTO_CLAUSE);
}

/// `FROM item, item ...`
pub fn from_clause(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    loop {
        from_item(p);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(m, FROM_CLAUSE);
}

/// A table and the joins after it.
pub fn from_item(p: &mut P<'_>) {
    let m = p.start();
    table_ref(p);
    let mut joined = false;
    while join(p) {
        joined = true;
    }
    if joined {
        p.done(m, JOIN_EXPR);
    } else {
        p.abandon(m);
    }
}

/// What can stand in `FROM`: a table, a subquery, a table function, a
/// bracketed join, with an alias and what a dialect allows after it.
pub fn table_ref(p: &mut P<'_>) {
    let m = p.start();
    p.eat_kw("LATERAL");
    if p.profile.grammar.table(p) {
    } else if p.at(L_PAREN) {
        if starts_query(p, 1) {
            subquery(p);
        } else if p.enter() {
            let group = p.start();
            p.bump();
            from_item(p);
            p.expect(R_PAREN, "`)`");
            p.done(group, JOIN_EXPR);
            p.leave();
        }
    } else if p.at_kw("ONLY") && p.nth(1) != DOT {
        p.bump_kw();
        let bracketed = p.eat(L_PAREN);
        object_path(p, Role::Table);
        if bracketed {
            p.expect(R_PAREN, "`)`");
        }
    } else if p.at_kws(&["ROWS", "FROM"]) && p.nth(2) == L_PAREN {
        p.bump_kw();
        p.bump_kw();
        super::expr::paren(p);
    } else if p.profile.syntax.file_tables && (p.at(SyntaxKind::STRING) || p.at(PARAMETER)) {
        let literal = p.start();
        p.bump();
        p.done(literal, LITERAL);
    } else if super::expr::callee_ahead(p) {
        let call = p.start();
        let name = p.text().to_ascii_uppercase();
        super::expr::callee(p);
        super::expr::args(p, &name);
        p.done(call, CALL_EXPR);
        p.eat_kws(&["WITH", "ORDINALITY"]);
    } else if p.at(PARAMETER) {
        // A variable standing for a table, or for its schema in psql's
        // `:"schema".t`.
        p.bump();
        while p.at(DOT) {
            p.bump();
            if !p.member(Role::Table) {
                break;
            }
        }
    } else if p.nth_kw(0, "DUAL") && p.profile.is_reserved("DUAL") {
        // MySQL's one-row table, a reserved word there.
        p.bump_kw();
    } else if object_path(p, Role::Table) {
        // PostgreSQL's `t *`: the table and those inheriting from it.
        if p.at_op("*") {
            p.bump();
        }
    } else {
        p.error(format!("expected a table, found {}", p.describe()));
        p.done(m, TABLE_REF);
        return;
    }
    p.profile.grammar.table_suffix(p);
    alias(p, true);
    loop {
        // The dialect's own suffixes first: it may read `TABLESAMPLE` its
        // own way.
        if p.profile.grammar.table_suffix(p) {
            continue;
        }
        if p.at_kw("TABLESAMPLE") {
            // `TABLESAMPLE SYSTEM (10) REPEATABLE (1)`, DuckDB's
            // `TABLESAMPLE 10%` and `TABLESAMPLE 100 ROWS (reservoir)`.
            let sample = p.start();
            p.bump_kw();
            if p.at(IDENT) && p.nth(1) == L_PAREN {
                p.bump_kw();
            }
            if p.at(L_PAREN) && (p.nth_kw(2, "PERCENT") || p.nth_kw(2, "ROWS")) {
                // SQL Server's `TABLESAMPLE (10 PERCENT)`.
                p.bump();
                sample_size(p);
                p.expect(R_PAREN, "`)`");
            } else if p.at(L_PAREN) {
                super::expr::paren(p);
            } else {
                sample_size(p);
                if p.at(L_PAREN) {
                    p.bump_balanced();
                }
            }
            if p.eat_kw("REPEATABLE") && p.at(L_PAREN) {
                super::expr::paren(p);
            }
            p.done(sample, OPTIONS);
        } else {
            break;
        }
    }
    p.done(m, TABLE_REF);
}

/// The joins every dialect knows, offered as phrases at the cursor.
const JOINS: &[&[&str]] = &[
    &["JOIN"],
    &["INNER", "JOIN"],
    &["LEFT", "JOIN"],
    &["RIGHT", "JOIN"],
    &["FULL", "JOIN"],
    &["CROSS", "JOIN"],
    &["NATURAL", "JOIN"],
    &["LEFT", "OUTER", "JOIN"],
];

/// One join and its condition; false when no join starts here.
fn join(p: &mut P<'_>) -> bool {
    if p.at_cursor() {
        for phrase in JOINS {
            p.at_kws(phrase);
        }
    }
    if p.profile.grammar.join(p) {
        return true;
    }
    let starts = ["JOIN", "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "NATURAL"]
        .iter()
        .any(|kw| p.nth_kw(0, kw));
    if !starts {
        return false;
    }
    let m = p.start();
    p.eat_kw("NATURAL");
    let cross = p.at_kw("CROSS");
    if p.at_any_kw(&["INNER", "CROSS"]) {
        p.bump_kw();
    } else if p.at_any_kw(&["LEFT", "RIGHT", "FULL"]) {
        p.bump_kw();
        p.eat_kw("OUTER");
    }
    if !p.expect_kw("JOIN") {
        p.done(m, JOIN_CLAUSE);
        return true;
    }
    table_ref(p);
    if !cross {
        join_condition(p);
    }
    p.done(m, JOIN_CLAUSE);
    true
}

/// `ON condition` or `USING (columns)`; neither is required, as MySQL
/// joins need none.
pub fn join_condition(p: &mut P<'_>) {
    if p.at_kw("ON") {
        let m = p.start();
        p.bump_kw();
        expr(p);
        p.done(m, JOIN_CONDITION);
    } else if p.at_kw("USING") && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_kw();
        column_list(p, Role::Column);
        if p.at_kw("AS") {
            alias(p, false);
        }
        p.done(m, JOIN_CONDITION);
    }
}

/// `GROUP BY [ALL | DISTINCT] item, ...`, items being expressions,
/// `ROLLUP (...)`, `CUBE (...)`, `GROUPING SETS (...)` or `()`.
fn group_by(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    // `GROUP BY ALL` (DuckDB: every column not aggregated) or PostgreSQL's
    // `GROUP BY ALL a, b` and `GROUP BY DISTINCT a, b`.
    let quantified = p.at_any_kw(&["ALL", "DISTINCT"]) && p.nth(1) != L_PAREN;
    if quantified {
        p.bump_kw();
    }
    if !(quantified && ends_group_list(p)) {
        loop {
            grouping_item(p);
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    p.profile.grammar.clause(p, Site::AfterGroupBy);
    p.done(m, GROUP_BY_CLAUSE);
}

/// Whether what follows `GROUP BY ALL` ends it.
fn ends_group_list(p: &P<'_>) -> bool {
    p.at_end()
        || p.at(R_PAREN)
        || [
            "HAVING",
            "WINDOW",
            "QUALIFY",
            "ORDER",
            "LIMIT",
            "OFFSET",
            "FETCH",
            "UNION",
            "INTERSECT",
            "EXCEPT",
            "WITH",
            "FOR",
        ]
        .iter()
        .any(|kw| p.nth_kw(0, kw))
}

fn grouping_item(p: &mut P<'_>) {
    if (p.at_kw("ROLLUP") || p.at_kw("CUBE")) && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_kw();
        super::expr::paren(p);
        p.done(m, GROUPING_ELEMENT);
    } else if p.at_kws(&["GROUPING", "SETS"]) {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        if p.expect(L_PAREN, "`(`") && p.enter() {
            while !p.at_end() && !p.at(R_PAREN) {
                grouping_item(p);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.leave();
            p.expect(R_PAREN, "`)`");
        }
        p.done(m, GROUPING_ELEMENT);
    } else if p.at(L_PAREN) && p.nth(1) == R_PAREN {
        let m = p.start();
        p.bump();
        p.bump();
        p.done(m, GROUPING_ELEMENT);
    } else {
        expr(p);
    }
}

/// `WINDOW name AS (spec), ...`
fn window_clause(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    loop {
        let def = p.start();
        if !p.name(Role::NewName) {
            p.error("expected a window name");
        }
        if p.expect_kw("AS") && p.at(L_PAREN) {
            super::expr::window_spec(p);
        }
        p.done(def, WINDOW_DEF);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(m, WINDOW_CLAUSE);
}

/// `VALUES (row), (row), ...` (and MySQL's `VALUES ROW(...)`).
pub fn values(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump_kw();
    loop {
        if p.at_kw("ROW") && p.nth(1) == L_PAREN {
            p.bump_kw();
        }
        if p.at(L_PAREN) {
            super::expr::paren(p);
        } else if expr(p).is_none() {
            break;
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(m, VALUES_CLAUSE)
}

/// What may follow a query's bodies: `ORDER BY`, `LIMIT`, `OFFSET`,
/// `FETCH`, locking, and the dialect's own.
pub fn tail(p: &mut P<'_>) {
    if p.at_kws(&["ORDER", "BY"]) {
        order_by(p);
    }
    loop {
        // The dialect's own first, so its `FOR ...` (SOQL's `FOR VIEW`)
        // is not read as a lock, nor ClickHouse's `LIMIT n BY` as a limit.
        if p.profile.grammar.clause(p, Site::QueryEnd) {
            continue;
        }
        if p.at_kw("LIMIT") {
            limit(p);
        } else if p.at_kw("OFFSET") {
            let m = p.start();
            p.bump_kw();
            expr(p);
            if p.at_any_kw(&["ROW", "ROWS"]) {
                p.bump_kw();
            }
            p.done(m, OFFSET_CLAUSE);
        } else if p.profile.syntax.fetch_first && p.at_kw("FETCH") {
            fetch(p);
        } else if p.at_kw("FOR") && !p.nth_kw(1, "SYSTEM_TIME") {
            lock(p);
        } else {
            break;
        }
    }
}

/// `ORDER BY expr [ASC | DESC] [NULLS FIRST | LAST], ...`
pub fn order_by(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    if p.at_kw("ALL") && p.nth(1) != L_PAREN {
        // DuckDB's `ORDER BY ALL`.
        p.bump_kw();
        if p.at_any_kw(&["ASC", "DESC"]) {
            p.bump_kw();
        }
    } else {
        loop {
            let item = p.start();
            expr(p);
            if p.at_any_kw(&["ASC", "DESC"]) {
                p.bump_kw();
            } else if p.at_kw("USING") {
                p.bump_kw();
                if p.at(OPERATOR) {
                    p.bump();
                }
            }
            if p.at_kws(&["NULLS", "FIRST"]) || p.at_kws(&["NULLS", "LAST"]) {
                p.bump_kw();
                p.bump_kw();
            }
            p.done(item, ORDER_ITEM);
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    p.done(m, ORDER_BY_CLAUSE);
}

/// A sample's size: `10%`, `10 PERCENT`, `100 ROWS`, or an expression.
fn sample_size(p: &mut P<'_>) {
    if p.at(SyntaxKind::NUMBER) {
        p.bump();
    } else {
        expr::expr_bp(p, expr::power::ADD);
    }
    if !p.eat_op("%") && p.at_any_kw(&["PERCENT", "ROWS"]) {
        p.bump_kw();
    }
}

/// `LIMIT n [OFFSET m]`, `LIMIT ALL`, MySQL's `LIMIT m, n`, DuckDB's
/// `LIMIT 10%`.
fn limit(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at(SyntaxKind::NUMBER) && p.nth_op(1, "%") {
        p.bump();
        p.bump();
    } else if !p.eat_kw("ALL") {
        expr(p);
        if p.profile.syntax.limit_comma && p.eat(COMMA) {
            expr(p);
        }
        if p.at_kw("PERCENT") {
            p.bump_kw();
        }
    }
    p.done(m, LIMIT_CLAUSE);
}

/// `FETCH {FIRST | NEXT} [n [PERCENT]] {ROW | ROWS} {ONLY | WITH TIES}`
fn fetch(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_any_kw(&["FIRST", "NEXT"]) {
        p.bump_kw();
    } else {
        p.error("expected `FIRST` or `NEXT`");
    }
    if !p.at_kw("ROW") && !p.at_kw("ROWS") {
        expr(p);
        p.eat_kw("PERCENT");
    }
    if p.at_any_kw(&["ROW", "ROWS"]) {
        p.bump_kw();
    } else {
        p.error("expected `ROWS`");
    }
    if !p.eat_kw("ONLY") && !p.eat_kws(&["WITH", "TIES"]) {
        p.error("expected `ONLY` or `WITH TIES`");
    }
    p.done(m, FETCH_CLAUSE);
}

/// `FOR UPDATE | NO KEY UPDATE | SHARE | KEY SHARE [OF t, ...] [NOWAIT |
/// SKIP LOCKED]`
fn lock(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    while !p.at_end() && !p.at(R_PAREN) {
        if p.at_any_kw(&["UPDATE", "SHARE", "NO", "KEY", "NOWAIT", "SKIP", "LOCKED", "OF", "WAIT"]) {
            p.bump_kw();
        } else if p.at(COMMA) || p.at(SyntaxKind::NUMBER) {
            p.bump();
        } else if !object_path(p, Role::Table) {
            break;
        }
    }
    p.done(m, LOCK_CLAUSE);
}
