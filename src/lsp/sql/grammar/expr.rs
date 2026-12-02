//! Expressions, by precedence climbing.
//!
//! A run of operators of one precedence makes one flat `BINARY_EXPR`
//! (`a + b - c` is one node of five children), so a long chain of `AND`s
//! or `||`s cannot nest the tree deeply; a looser operator wraps what came
//! before it. Everything that nests otherwise (brackets, calls, `CASE`,
//! unary operators) goes through `P::enter`, which caps the depth.

use super::{object_path, query, starts_query, subquery};
use crate::lsp::sql::parser::{Expected, P, Role, is_structural};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Marker};

/// How tightly operators bind, loosest first.
pub mod power {
    /// MySQL's `:=`.
    pub const ASSIGN: u8 = 1;
    pub const OR: u8 = 2;
    pub const XOR: u8 = 3;
    pub const AND: u8 = 4;
    pub const NOT: u8 = 5;
    pub const IS: u8 = 6;
    pub const COMPARE: u8 = 7;
    /// `BETWEEN`, `IN`, `LIKE` and their kin.
    pub const LIKE: u8 = 8;
    /// Every operator not named here: `||`, `->`, `@>`, ...
    pub const OTHER: u8 = 9;
    pub const ADD: u8 = 10;
    pub const MUL: u8 = 11;
    pub const EXP: u8 = 12;
    pub const AT: u8 = 13;
    pub const COLLATE: u8 = 14;
    pub const UNARY: u8 = 15;
}

/// Words that name a part of a date or time, which stand as arguments of
/// some functions (`EXTRACT(YEAR FROM d)`, `TIMESTAMPDIFF(DAY, a, b)`)
/// and after `INTERVAL`. Sorted, upper case.
pub const UNIT_WORDS: &[&str] = &[
    "CENTURY",
    "DAY",
    "DAYS",
    "DAY_HOUR",
    "DAY_MICROSECOND",
    "DAY_MINUTE",
    "DAY_SECOND",
    "DECADE",
    "DOW",
    "DOY",
    "EPOCH",
    "HOUR",
    "HOURS",
    "HOUR_MICROSECOND",
    "HOUR_MINUTE",
    "HOUR_SECOND",
    "ISODOW",
    "ISOYEAR",
    "MICROSECOND",
    "MICROSECONDS",
    "MILLENNIUM",
    "MILLISECOND",
    "MILLISECONDS",
    "MINUTE",
    "MINUTES",
    "MINUTE_MICROSECOND",
    "MINUTE_SECOND",
    "MONTH",
    "MONTHS",
    "QUARTER",
    "SECOND",
    "SECONDS",
    "SECOND_MICROSECOND",
    "TIMEZONE",
    "TIMEZONE_HOUR",
    "TIMEZONE_MINUTE",
    "WEEK",
    "WEEKS",
    "YEAR",
    "YEARS",
    "YEAR_MONTH",
];

pub fn is_unit(word: &str) -> bool {
    crate::lsp::sql::profile::contains(UNIT_WORDS, word)
}

/// An expression; `None` (with an error) when there is none.
pub fn expr(p: &mut P<'_>) -> Option<CompletedMarker> {
    expr_bp(p, 0)
}

/// What an operator does once its left side is read.
enum Infix {
    /// A plain binary operator of this many tokens.
    Binary(usize),
    Is,
    IsNull,
    Between,
    In,
    Like,
    Collate,
    AtTimeZone,
}

pub fn expr_bp(p: &mut P<'_>, min: u8) -> Option<CompletedMarker> {
    let Some(first) = prefix(p) else {
        if p.at_end() {
            p.error("expected an expression");
        } else {
            p.error(format!("expected an expression, found {}", p.describe()));
        }
        return None;
    };
    // The left side so far: a completed node, or a flat node still open
    // with the power of its operators.
    let mut lhs = Some(first);
    let mut open: Option<(Marker, u8)> = None;
    // Each `IS NULL`, `BETWEEN`, `COLLATE`... wraps what came before it,
    // so a chain of them nests; they count against the nesting cap.
    let mut wrapped = 0;
    while let Some((infix, power)) = peek_infix(p) {
        if power < min {
            break;
        }
        match infix {
            Infix::Binary(tokens) => {
                open = Some(match open.take() {
                    Some((m, at)) if at == power => (m, at),
                    Some((m, _)) => {
                        let done = p.done(m, BINARY_EXPR);
                        (p.precede(done), power)
                    }
                    None => {
                        let left = lhs.take().expect("a left side");
                        (p.precede(left), power)
                    }
                });
                for _ in 0..tokens {
                    if p.at(IDENT) {
                        p.bump_kw();
                    } else {
                        p.bump();
                    }
                }
                if expr_bp(p, power + 1).is_none() {
                    break;
                }
            }
            special => {
                let left = match open.take() {
                    Some((m, _)) => p.done(m, BINARY_EXPR),
                    None => lhs.take().expect("a left side"),
                };
                if !p.enter() {
                    lhs = Some(left);
                    break;
                }
                wrapped += 1;
                let m = p.precede(left);
                let kind = special_infix(p, special, power);
                lhs = Some(p.done(m, kind));
            }
        }
    }
    for _ in 0..wrapped {
        p.leave();
    }
    match open {
        Some((m, _)) => Some(p.done(m, BINARY_EXPR)),
        None => lhs,
    }
}

/// What completion offers after an expression.
const AFTER_EXPRESSION: &[&[&str]] = &[
    &["AND"],
    &["OR"],
    &["IS", "NULL"],
    &["IS", "NOT", "NULL"],
    &["IN"],
    &["NOT", "IN"],
    &["LIKE"],
    &["BETWEEN"],
];

/// The operator after an expression, if one follows, and its power.
fn peek_infix(p: &P<'_>) -> Option<(Infix, u8)> {
    use power::*;
    if p.at_cursor() {
        for phrase in AFTER_EXPRESSION {
            if !(p.no_and && phrase[0] == "AND") {
                p.at_kws(phrase);
            }
        }
        return None;
    }
    if let Some((tokens, power)) = p.profile.grammar.infix(p) {
        return Some((Infix::Binary(tokens), power));
    }
    let syntax = &p.profile.syntax;
    match p.current() {
        OPERATOR => {
            let power = match p.text() {
                "=" | "==" | "<>" | "!=" | "<" | ">" | "<=" | ">=" | "<=>" => COMPARE,
                "+" | "-" => ADD,
                "*" | "/" | "%" | "//" => MUL,
                "^" | "**" => EXP,
                "||" if syntax.pipes_are_or => OR,
                "&&" if syntax.pipes_are_or => AND,
                ":=" => ASSIGN,
                // Never between two expressions.
                "::" | ":" | "=>" | "!" => return None,
                // A pipe between query steps (BigQuery, Spark), unless the
                // dialect builds its own operators from any characters.
                "|>" if !p.profile.lexing.free_operators => return None,
                _ => OTHER,
            };
            Some((Infix::Binary(1), power))
        }
        IDENT => {
            let word = p.text();
            let upper = word.to_ascii_uppercase();
            let found = match upper.as_str() {
                "AND" if !p.no_and => (Infix::Binary(1), AND),
                "OR" => (Infix::Binary(1), OR),
                "IS" => (Infix::Is, IS),
                "ISNULL" | "NOTNULL" => (Infix::IsNull, IS),
                "BETWEEN" => (Infix::Between, LIKE),
                "IN" if !p.no_in => (Infix::In, LIKE),
                "LIKE" | "ILIKE" => (Infix::Like, LIKE),
                "SIMILAR" if p.nth_kw(1, "TO") => (Infix::Like, LIKE),
                "COLLATE" => (Infix::Collate, COLLATE),
                "AT" if p.nth_kw(1, "TIME") || p.nth_kw(1, "LOCAL") => (Infix::AtTimeZone, AT),
                "NOT" => match p.nth_text(1).to_ascii_uppercase().as_str() {
                    "BETWEEN" => (Infix::Between, LIKE),
                    "IN" if !p.no_in => (Infix::In, LIKE),
                    "LIKE" | "ILIKE" | "SIMILAR" | "GLOB" | "REGEXP" | "RLIKE" | "MATCH" => (Infix::Like, LIKE),
                    // Firebird's `NOT CONTAINING` and `NOT STARTING WITH`.
                    "CONTAINING" | "STARTING" if p.profile.grammar.infix_word(p.nth_text(1)).is_some() => {
                        (Infix::Like, LIKE)
                    }
                    // SQLite's `x NOT NULL`.
                    "NULL" if p.nth(1) == IDENT => (Infix::IsNull, IS),
                    _ => return None,
                },
                _ => {
                    let power = p.profile.grammar.infix_word(word)?;
                    match upper.as_str() {
                        "GLOB" | "REGEXP" | "RLIKE" | "MATCH" | "SOUNDS" | "CONTAINING" | "STARTING" => {
                            (Infix::Like, power)
                        }
                        "MEMBER" => (Infix::Binary(2), power),
                        // ClickHouse's `GLOBAL IN` and `GLOBAL NOT IN`.
                        "GLOBAL" if p.nth_kw(1, "IN") => (Infix::Binary(2), power),
                        "GLOBAL" if p.nth_kw(1, "NOT") && p.nth_kw(2, "IN") => (Infix::Binary(3), power),
                        "GLOBAL" => return None,
                        _ => (Infix::Binary(1), power),
                    }
                }
            };
            Some(found)
        }
        _ => None,
    }
}

fn special_infix(p: &mut P<'_>, infix: Infix, power: u8) -> SyntaxKind {
    match infix {
        Infix::Is => {
            p.bump_kw();
            p.eat_kw("NOT");
            if p.at_any_kw(&["NULL", "TRUE", "FALSE", "UNKNOWN", "NORMALIZED", "DOCUMENT"]) {
                p.bump_kw();
            } else if p.at_kws(&["DISTINCT", "FROM"]) {
                p.bump_kw();
                p.bump_kw();
                expr_bp(p, power + 1);
            } else if p.at_kw("JSON") {
                p.bump_kw();
                if p.at_any_kw(&["VALUE", "ARRAY", "OBJECT", "SCALAR"]) {
                    p.bump_kw();
                }
            } else if p.at_kw("OF") && p.nth(1) == L_PAREN {
                p.bump_kw();
                p.bump();
                while !p.at_end() && !p.at(R_PAREN) {
                    if !super::types::type_name(p) {
                        p.bump_token();
                    }
                    p.eat(COMMA);
                }
                p.expect(R_PAREN, "`)`");
            } else {
                // SQLite: `a IS b` compares as `=` does, nulls equal.
                expr_bp(p, power + 1);
            }
            IS_EXPR
        }
        Infix::IsNull => {
            if p.at_kw("NOT") {
                p.bump_kw();
            }
            p.bump_kw();
            IS_EXPR
        }
        Infix::Between => {
            p.eat_kw("NOT");
            p.bump_kw();
            if p.at_any_kw(&["SYMMETRIC", "ASYMMETRIC"]) {
                p.bump_kw();
            }
            expr_bp(p, power + 1);
            p.expect_kw("AND");
            expr_bp(p, power + 1);
            BETWEEN_EXPR
        }
        Infix::In => {
            p.eat_kw("NOT");
            p.bump_kw();
            if p.at(L_PAREN) {
                paren(p);
            } else {
                expr_bp(p, power + 1);
            }
            IN_EXPR
        }
        Infix::Like => {
            p.eat_kw("NOT");
            if p.at_kw("SIMILAR") || p.at_kw("SOUNDS") {
                p.bump_kw();
            }
            let starting = p.nth_kw(0, "STARTING");
            p.bump_kw();
            if starting {
                p.eat_kw("WITH");
            }
            if p.at_any_kw(&["ANY", "ALL", "SOME"]) && p.nth(1) == L_PAREN {
                quantified(p);
            } else {
                expr_bp(p, power + 1);
            }
            if p.eat_kw("ESCAPE") {
                expr_bp(p, power + 1);
            }
            LIKE_EXPR
        }
        Infix::Collate => {
            p.bump_kw();
            if !object_path(p, Role::NewName) && !p.eat(SyntaxKind::STRING) {
                p.error("expected a collation");
            }
            POSTFIX_EXPR
        }
        Infix::AtTimeZone => {
            p.bump_kw();
            if p.eat_kw("LOCAL") {
                return POSTFIX_EXPR;
            }
            p.eat_kw("TIME");
            p.expect_kw("ZONE");
            expr_bp(p, power + 1);
            POSTFIX_EXPR
        }
        Infix::Binary(_) => unreachable!("binary operators are read in expr_bp"),
    }
}

/// A unary operator and its operand, or a primary expression with what
/// follows it.
fn prefix(p: &mut P<'_>) -> Option<CompletedMarker> {
    if p.at_kw("NOT") {
        return Some(unary(p, power::NOT, true));
    }
    if p.at(OPERATOR) && matches!(p.text(), "-" | "+" | "~" | "!" | "@" | "|/" | "||/" | "@-@" | "!!") {
        return Some(unary(p, power::UNARY, false));
    }
    let done = primary(p)?;
    Some(postfix(p, done))
}

fn unary(p: &mut P<'_>, power: u8, keyword: bool) -> CompletedMarker {
    let m = p.start();
    if keyword {
        p.bump_kw();
    } else {
        p.bump();
    }
    if p.enter() {
        expr_bp(p, power);
        p.leave();
    }
    p.done(m, UNARY_EXPR)
}

/// `::type`, `[i]`, `.field` and `.method()` after an expression, all in
/// one flat node.
fn postfix(p: &mut P<'_>, done: CompletedMarker) -> CompletedMarker {
    let grammar = p.profile.grammar;
    if !at_suffix(p) && !grammar.at_postfix(p) {
        return done;
    }
    let m = p.precede(done);
    while at_suffix(p) || grammar.at_postfix(p) {
        // The dialect's own suffixes first: ClickHouse's `t.1` starts with
        // a dot too.
        if grammar.at_postfix(p) {
            let before = p.offset();
            grammar.postfix(p);
            if p.offset() == before {
                break;
            }
        } else if p.at_op("::") {
            p.bump();
            super::types::expect_type(p);
        } else if p.at(L_BRACK) {
            subscript(p);
        } else {
            p.bump();
            if p.at_op("*") {
                p.bump();
            } else if callee_ahead(p) {
                callee(p);
                args(p, "");
            } else if !p.member(Role::Column) {
                // A name cut short after a dot is for completion to fill in.
                break;
            }
        }
    }
    p.done(m, POSTFIX_EXPR)
}

fn at_suffix(p: &P<'_>) -> bool {
    p.at_op("::") || p.at(L_BRACK) || p.at(DOT)
}

/// `[i]`, `[i:j]`, `[:j]`, `[i:j:k]`.
fn subscript(p: &mut P<'_>) {
    p.bump();
    if !p.enter() {
        p.eat(R_BRACK);
        return;
    }
    while !p.at_end() && !p.at(R_BRACK) {
        if p.at_op(":") || (p.at(PARAMETER) && p.text().starts_with(':')) {
            p.bump();
            continue;
        }
        if expr(p).is_none() {
            break;
        }
    }
    p.leave();
    p.expect(R_BRACK, "`]`");
}

/// A value: a literal, a name, a call, a bracketed expression or query,
/// or one of SQL's special forms.
pub fn primary(p: &mut P<'_>) -> Option<CompletedMarker> {
    if p.at_cursor() {
        // At the cursor: every kind of value is welcome.
        p.expecting(Expected::Name(Role::Column));
        for kw in ["CASE", "CAST", "EXISTS", "NOT", "NULL", "TRUE", "FALSE", "INTERVAL"] {
            p.at_kw(kw);
        }
    }
    if let Some(done) = p.profile.grammar.primary(p) {
        return Some(done);
    }
    match p.current() {
        SyntaxKind::NUMBER | PARAMETER => {
            let m = p.start();
            p.bump();
            Some(p.done(m, LITERAL))
        }
        SyntaxKind::STRING | SyntaxKind::UNTERMINATED => {
            let m = p.start();
            p.bump();
            while p.at(SyntaxKind::STRING) {
                p.bump();
            }
            Some(p.done(m, LITERAL))
        }
        L_PAREN => Some(paren(p)),
        L_BRACK if p.profile.syntax.list_literals => Some(list(p)),
        L_BRACE if p.profile.syntax.struct_literals => Some(struct_literal(p)),
        OPERATOR if p.text() == "*" => {
            let m = p.start();
            p.bump();
            Some(p.done(m, STAR))
        }
        // A `?` where a value goes is a placeholder (JDBC's, with
        // PostgreSQL), even where `?` is also an operator (`data ? 'key'`).
        OPERATOR if p.text() == "?" => {
            let m = p.start();
            p.bump_as(PARAMETER);
            Some(p.done(m, LITERAL))
        }
        // Where a value goes, `%` starts no operator: `%s` and `%(name)s`
        // are placeholders of Python's drivers. After a value, `a %s` is
        // still `a` modulo `s`, as the parser reads an operator there.
        OPERATOR if p.text() == "%" && p.profile.lexing.params.percent => percent_placeholder(p),
        IDENT => word(p),
        SyntaxKind::QUOTED_NAME => Some(name_or_call(p)),
        _ => None,
    }
}

/// psycopg's `%s` or `%(name)s`, its pieces side by side, as one value;
/// `None` for a `%` that starts neither.
fn percent_placeholder(p: &mut P<'_>) -> Option<CompletedMarker> {
    let is_s = |p: &P<'_>, n: usize| p.nth(n) == IDENT && p.nth_text(n) == "s" && p.joined(n);
    let pieces = if is_s(p, 1) {
        2
    } else if p.nth(1) == L_PAREN
        && p.joined(1)
        && p.nth(2) == IDENT
        && p.joined(2)
        && p.nth(3) == R_PAREN
        && p.joined(3)
        && is_s(p, 4)
    {
        5
    } else {
        return None;
    };
    let m = p.start();
    for _ in 0..pieces {
        p.bump_as(PARAMETER);
    }
    Some(p.done(m, GLUED))
}

fn word(p: &mut P<'_>) -> Option<CompletedMarker> {
    let upper = p.text().to_ascii_uppercase();
    let next = p.nth(1);
    match upper.as_str() {
        "CASE" => return Some(case(p)),
        "CAST" | "TRY_CAST" | "SAFE_CAST" if next == L_PAREN => return Some(cast(p)),
        "EXISTS" if next == L_PAREN => {
            let m = p.start();
            p.bump_kw();
            paren(p);
            return Some(p.done(m, EXISTS_EXPR));
        }
        "NULL" | "TRUE" | "FALSE" | "DEFAULT" => {
            let m = p.start();
            p.bump_kw();
            return Some(p.done(m, LITERAL));
        }
        "ARRAY" if matches!(next, L_BRACK | L_PAREN) => {
            let m = p.start();
            p.bump_kw();
            if p.at(L_BRACK) {
                list(p);
            } else {
                paren(p);
            }
            return Some(p.done(m, ARRAY_EXPR));
        }
        "ROW" if next == L_PAREN => {
            let m = p.start();
            p.bump_kw();
            paren(p);
            return Some(p.done(m, ROW_EXPR));
        }
        "INTERVAL" if !matches!(next, COMMA | R_PAREN | DOT | SyntaxKind::EOF) => return Some(interval(p)),
        "ANY" | "ALL" | "SOME" if next == L_PAREN => return Some(quantified(p)),
        _ => {}
    }
    // `TIMESTAMP WITH TIME ZONE '...'`
    let zoned = matches!(upper.as_str(), "TIMESTAMP" | "TIME")
        && (p.nth_kw(1, "WITH") || p.nth_kw(1, "WITHOUT"))
        && p.nth_kw(2, "TIME")
        && p.nth_kw(3, "ZONE")
        && p.nth(4) == SyntaxKind::STRING;
    if zoned {
        let m = p.start();
        for _ in 0..4 {
            p.bump_as(TYPE_WORD);
        }
        p.bump();
        return Some(p.done(m, LITERAL));
    }
    // A typed literal: `DATE '2024-01-01'`, `_utf8mb4'x'`.
    if next == SyntaxKind::STRING && (!p.profile.is_reserved(p.text()) || is_typed_literal(&upper)) {
        let m = p.start();
        p.bump_as(TYPE_WORD);
        while p.at(SyntaxKind::STRING) {
            p.bump();
        }
        return Some(p.done(m, LITERAL));
    }
    if next == L_PAREN {
        return Some(name_or_call(p));
    }
    if p.profile.is_bare_function(&upper) {
        let m = p.start();
        callee(p);
        return Some(p.done(m, CALL_EXPR));
    }
    if !p.nth_is_name(0) {
        return None;
    }
    Some(name_or_call(p))
}

fn is_typed_literal(upper: &str) -> bool {
    matches!(
        upper,
        "DATE" | "TIME" | "TIMESTAMP" | "TIMESTAMPTZ" | "DATETIME" | "JSON" | "UUID" | "INTERVAL"
    )
}

/// A column reference (`a`, `t.a`, `s.t.a`), a qualified star (`t.*`) or
/// a function call (`f(x)`, `s.f(x)`).
fn name_or_call(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    if callee_ahead(p) {
        let name = p.text().to_ascii_uppercase();
        callee(p);
        args(p, &name);
        call_suffix(p);
        return p.done(m, CALL_EXPR);
    }
    let path = p.start();
    p.bump_as(name_kind(p));
    // A dot before a number is the dialect's (ClickHouse's `t.1`).
    while p.at(DOT) && p.nth(1) != SyntaxKind::NUMBER {
        if p.nth_op(1, "*") {
            p.bump();
            p.bump();
            p.done(path, OBJECT_NAME);
            super::query::star_modifiers(p);
            return p.done(m, STAR);
        }
        p.bump();
        if !p.member(Role::Column) {
            // A name cut short after a dot is for completion to fill in.
            break;
        }
    }
    p.abandon(path);
    p.done(m, COLUMN_REF)
}

fn name_kind(p: &P<'_>) -> SyntaxKind {
    if p.at(SyntaxKind::QUOTED_NAME) {
        SyntaxKind::QUOTED_NAME
    } else {
        IDENT
    }
}

/// Whether a (possibly qualified) name followed by `(` comes next.
pub fn callee_ahead(p: &P<'_>) -> bool {
    let mut n = 0;
    loop {
        match p.nth(n) {
            // After a dot, a word a clause starts with is not a name: in
            // `SELECT d. FROM (SELECT ...)` the name is still to be typed.
            // `LEFT` and `RIGHT` are string functions too (`s.left(2)`).
            IDENT
                if n > 0
                    && is_structural(p.nth_text(n))
                    && !["LEFT", "RIGHT"].iter().any(|w| p.nth_text(n).eq_ignore_ascii_case(w)) =>
            {
                return false;
            }
            IDENT | SyntaxKind::QUOTED_NAME => {}
            _ => return false,
        }
        match p.nth(n + 1) {
            L_PAREN => return true,
            DOT => n += 2,
            _ => return false,
        }
    }
}

/// The name of a called function: its last word is the function's name,
/// the ones before it its schema.
pub fn callee(p: &mut P<'_>) {
    let m = p.start();
    while p.nth(1) == DOT {
        p.bump_as(name_kind(p));
        p.bump();
    }
    p.bump_as(FUNCTION_NAME);
    p.done(m, OBJECT_NAME);
}

/// A function call's bracketed arguments. `name` is the function's name
/// in upper case, for the few whose arguments read specially
/// (`EXTRACT(YEAR FROM d)`, `POSITION(a IN b)`, `TRIM(LEADING ...)`).
pub fn args(p: &mut P<'_>, name: &str) {
    if p.profile.grammar.arguments(p, name) {
        return;
    }
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_PAREN);
        p.done(m, ARG_LIST);
        return;
    }
    if p.at_any_kw(&["DISTINCT", "ALL"]) {
        p.bump_kw();
    }
    let was_no_in = p.no_in;
    p.no_in = name == "POSITION";
    if name == "EXTRACT" && p.at(IDENT) {
        p.bump_kw();
    }
    // SQL/XML's `XMLELEMENT(NAME item, ...)` and `XMLPI(NAME php, ...)`:
    // the name the element is given, not a column.
    if matches!(name, "XMLELEMENT" | "XMLPI") && p.at_kw("NAME") && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME)
    {
        p.bump_kw();
        p.bump();
        p.eat(COMMA);
    }
    let mut commas = 0;
    while !p.at_end() && !p.at(R_PAREN) {
        // Keywords that part arguments in SQL's special forms:
        // `EXTRACT(YEAR FROM d)`, `SUBSTRING(s FROM 1 FOR 2)`,
        // `GROUP_CONCAT(x SEPARATOR ',')`, `CONVERT(x USING utf8)`.
        if at_argument_keyword(p) {
            // `XMLATTRIBUTES(id AS code)`, `XMLFOREST(total AS amount)`:
            // the name an attribute or element is given, not a column.
            let label = matches!(name, "XMLATTRIBUTES" | "XMLFOREST") && p.at_kw("AS");
            p.bump_kw();
            if label && matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) {
                p.bump();
                if p.eat(COMMA) {
                    commas += 1;
                }
                continue;
            }
            if p.at_kw("OVERFLOW") {
                // `LISTAGG(x, ',' ON OVERFLOW TRUNCATE)`
                while !p.at_end() && !p.at(R_PAREN) {
                    p.bump_token();
                }
            }
            continue;
        }
        if name == "TRIM" && p.at_any_kw(&["LEADING", "TRAILING", "BOTH"]) {
            p.bump_kw();
            continue;
        }
        if name == "CONVERT" && commas == 1 {
            // MySQL's `CONVERT(x, CHAR)` names a type.
            super::types::expect_type(p);
        } else {
            argument(p);
        }
        if p.eat(COMMA) {
            commas += 1;
            continue;
        }
        // What may follow the last argument, in any order:
        // `ARRAY_AGG(x IGNORE NULLS ORDER BY y LIMIT 10)`.
        loop {
            if p.at_kws(&["ORDER", "BY"]) {
                super::query::order_by(p);
            } else if p.at_kw("COLUMNS") && p.nth(1) == L_PAREN {
                // MySQL's `JSON_TABLE(doc, path COLUMNS (...))`.
                p.bump_kw();
                p.bump_balanced();
            } else if p.at_kw("LIMIT") {
                p.bump_kw();
                expr(p);
            } else if p.at_any_kw(&["IGNORE", "RESPECT"]) {
                p.bump_kw();
                p.expect_kw("NULLS");
            } else {
                break;
            }
        }
        if p.at(R_PAREN) || p.at_end() {
            continue;
        }
        if p.eat(COMMA) {
            commas += 1;
            continue;
        }
        if !at_argument_keyword(p) {
            p.recover(format!("expected `,` or `)`, found {}", p.describe()), |p| {
                p.at(COMMA) || p.at(R_PAREN)
            });
            p.eat(COMMA);
        }
    }
    p.no_in = was_no_in;
    p.leave();
    p.expect(R_PAREN, "`)`");
    p.done(m, ARG_LIST);
}

fn at_argument_keyword(p: &P<'_>) -> bool {
    p.at_any_kw(&["FROM", "FOR", "IN", "AS", "PLACING", "USING", "SEPARATOR", "TO", "ON"])
}

/// One argument: an expression, `*`, a query, or a named one (`x => 1`,
/// `x := 1`).
fn argument(p: &mut P<'_>) {
    if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && (p.nth_op(1, "=>") || p.nth_op(1, ":=")) {
        let m = p.start();
        let name = p.start();
        p.bump_as(IDENT);
        p.done(name, NAME);
        p.bump();
        expr(p);
        p.done(m, NAMED_ARG);
        return;
    }
    if p.at_op("*") {
        let m = p.start();
        p.bump();
        super::query::star_modifiers(p);
        p.done(m, STAR);
        return;
    }
    if p.nth_kw(0, "SELECT") || p.nth_kw(0, "WITH") {
        query(p);
        return;
    }
    expr(p);
}

/// What may follow a call: `WITHIN GROUP`, `FILTER`, `IGNORE NULLS`,
/// `OVER`.
pub fn call_suffix(p: &mut P<'_>) {
    if p.at_kws(&["WITHIN", "GROUP"]) {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        if p.expect(L_PAREN, "`(`") {
            super::query::order_by(p);
            p.expect(R_PAREN, "`)`");
        }
        p.done(m, WITHIN_GROUP);
    }
    if p.at_kw("FILTER") && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_kw();
        p.bump();
        if p.expect_kw("WHERE") {
            expr(p);
        }
        p.expect(R_PAREN, "`)`");
        p.done(m, FILTER_CLAUSE);
    }
    if p.at_kws(&["IGNORE", "NULLS"]) || p.at_kws(&["RESPECT", "NULLS"]) {
        p.bump_kw();
        p.bump_kw();
    }
    if p.at_kw("OVER") {
        let m = p.start();
        p.bump_kw();
        if p.at(L_PAREN) {
            window_spec(p);
        } else if !p.name(Role::Window) {
            p.error("expected a window name or `(`");
        }
        p.done(m, OVER_CLAUSE);
    }
}

/// `( [name] [PARTITION BY ...] [ORDER BY ...] [frame] )`
pub fn window_spec(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_PAREN);
        p.done(m, WINDOW_SPEC);
        return;
    }
    if p.at(IDENT) && !p.nth_kw(0, "PARTITION") && !p.nth_kw(0, "ORDER") && !is_frame_start(p) {
        p.name(Role::Window);
    }
    if p.at_kws(&["PARTITION", "BY"]) {
        p.bump_kw();
        p.bump_kw();
        loop {
            expr(p);
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    if p.at_kws(&["ORDER", "BY"]) {
        super::query::order_by(p);
    }
    if is_frame_start(p) {
        frame(p);
    }
    p.leave();
    if !p.at(R_PAREN) && !p.at_end() {
        p.recover(format!("expected `)`, found {}", p.describe()), |p| p.at(R_PAREN));
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, WINDOW_SPEC);
}

fn is_frame_start(p: &P<'_>) -> bool {
    p.at_any_kw(&["ROWS", "RANGE", "GROUPS"])
}

fn frame(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.eat_kw("BETWEEN") {
        frame_bound(p);
        p.expect_kw("AND");
        frame_bound(p);
    } else {
        frame_bound(p);
    }
    if p.eat_kw("EXCLUDE") {
        if p.at_kws(&["CURRENT", "ROW"]) || p.at_kws(&["NO", "OTHERS"]) {
            p.bump_kw();
            p.bump_kw();
        } else if p.at_any_kw(&["GROUP", "TIES"]) {
            p.bump_kw();
        }
    }
    p.done(m, FRAME_CLAUSE);
}

fn frame_bound(p: &mut P<'_>) {
    if p.at_kws(&["UNBOUNDED", "PRECEDING"]) || p.at_kws(&["UNBOUNDED", "FOLLOWING"]) || p.at_kws(&["CURRENT", "ROW"]) {
        p.bump_kw();
        p.bump_kw();
        return;
    }
    let was = p.no_and;
    p.no_and = true;
    expr(p);
    p.no_and = was;
    if p.at_any_kw(&["PRECEDING", "FOLLOWING"]) {
        p.bump_kw();
    } else {
        p.error("expected `PRECEDING` or `FOLLOWING`");
    }
}

/// `( ... )` in an expression: a subquery, one expression, or a row.
pub fn paren(p: &mut P<'_>) -> CompletedMarker {
    if starts_query(p, 1) {
        return subquery(p);
    }
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_PAREN);
        return p.done(m, PAREN_EXPR);
    }
    let was = (p.no_in, p.no_and);
    (p.no_in, p.no_and) = (false, false);
    let mut items = 0;
    while !p.at_end() && !p.at(R_PAREN) {
        if expr(p).is_none() {
            p.recover("", |p| p.at(COMMA) || p.at(R_PAREN));
        }
        items += 1;
        if !p.eat(COMMA) {
            break;
        }
    }
    (p.no_in, p.no_and) = was;
    p.leave();
    if !p.at(R_PAREN) && !p.at_end() {
        p.recover(format!("expected `)`, found {}", p.describe()), |p| p.at(R_PAREN));
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, if items == 1 { PAREN_EXPR } else { ROW_EXPR })
}

/// `[a, b]`, DuckDB's list, and its list comprehension
/// `[x * 2 FOR x IN l IF x > 0]`.
fn list(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_BRACK);
        return p.done(m, ARRAY_EXPR);
    }
    while !p.at_end() && !p.at(R_BRACK) {
        if p.at_any_kw(&["FOR", "IF", "IN"]) {
            p.bump_kw();
            continue;
        }
        let was = p.no_in;
        p.no_in = true;
        let read = expr(p).is_some();
        p.no_in = was;
        if !read {
            p.recover("", |p| p.at(COMMA) || p.at(R_BRACK));
        }
        if !p.eat(COMMA) && !p.at_any_kw(&["FOR", "IF", "IN"]) {
            break;
        }
    }
    p.leave();
    p.expect(R_BRACK, "`]`");
    p.done(m, ARRAY_EXPR)
}

/// `{'a': 1, b: 2}`, DuckDB's struct.
fn struct_literal(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_BRACE);
        return p.done(m, STRUCT_EXPR);
    }
    while !p.at_end() && !p.at(R_BRACE) {
        if matches!(
            p.current(),
            SyntaxKind::STRING | IDENT | SyntaxKind::QUOTED_NAME | SyntaxKind::NUMBER
        ) {
            p.bump();
        } else {
            p.error("expected a key");
        }
        if p.at(PARAMETER) && p.text().starts_with(':') {
            // `{a:b}` lexed `:b` as a parameter.
            p.bump();
        } else {
            if !p.eat_op(":") {
                p.error("expected `:`");
            }
            expr(p);
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.leave();
    p.expect(R_BRACE, "`}`");
    p.done(m, STRUCT_EXPR)
}

fn case(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump_kw();
    if !p.enter() {
        p.eat_kw("END");
        return p.done(m, CASE_EXPR);
    }
    let was = (p.no_in, p.no_and);
    (p.no_in, p.no_and) = (false, false);
    if !p.at_kw("WHEN") {
        expr(p);
    }
    while p.at_kw("WHEN") {
        let w = p.start();
        p.bump_kw();
        expr(p);
        if p.expect_kw("THEN") {
            expr(p);
        }
        p.done(w, WHEN_CLAUSE);
    }
    if p.eat_kw("ELSE") {
        expr(p);
    }
    (p.no_in, p.no_and) = was;
    p.leave();
    if !p.at_kw("END") && !p.at_end() {
        p.recover(format!("expected `END`, found {}", p.describe()), |p| {
            p.nth_kw(0, "END")
        });
    }
    p.expect_kw("END");
    p.done(m, CASE_EXPR)
}

fn cast(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    let callee = p.start();
    p.bump_kw();
    p.done(callee, OBJECT_NAME);
    let args = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_PAREN);
        p.done(args, ARG_LIST);
        return p.done(m, CAST_EXPR);
    }
    expr(p);
    if p.expect_kw("AS") {
        // Teradata's `CAST(x AS FORMAT 'YYYY-MM-DD')`: a format alone.
        if !(p.nth_kw(0, "FORMAT") && p.nth(1) == SyntaxKind::STRING) {
            super::types::expect_type(p);
        }
        if p.eat_kw("FORMAT") {
            expr(p);
        }
    }
    p.leave();
    p.expect(R_PAREN, "`)`");
    p.done(args, ARG_LIST);
    p.done(m, CAST_EXPR)
}

/// `INTERVAL '1 day'`, `INTERVAL 1 DAY`, `INTERVAL '1' DAY TO SECOND`.
fn interval(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump_kw();
    if p.at(SyntaxKind::STRING) {
        p.bump();
    } else {
        expr_bp(p, power::UNARY);
    }
    if p.at(IDENT) && is_unit(p.text()) {
        p.bump_kw();
        if p.at(L_PAREN) {
            p.bump_balanced();
        }
        if p.at_kw("TO") && p.nth(1) == IDENT {
            p.bump_kw();
            p.bump_kw();
        }
    }
    p.done(m, INTERVAL_EXPR)
}

/// `ANY (...)`, `ALL (...)`, `SOME (...)`.
fn quantified(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump_kw();
    paren(p);
    p.done(m, QUANTIFIED)
}
