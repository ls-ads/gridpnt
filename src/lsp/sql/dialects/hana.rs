//! SAP HANA SQL, with SQLScript.
//!
//! `"QUOTED"` names, stored in upper case when written without quotes;
//! `N'...'` and `X'...'` strings; `?` and `:name` parameters (`:t` names a
//! table variable in SQLScript). The one-row table is `DUMMY`. The grammar
//! adds `TOP n` and `LIMIT n OFFSET m`, `WITH HINT (...)`, `FOR SYSTEM_TIME
//! AS OF`, `UPSERT` and `REPLACE`, `NEW ST_Point(...)` and the spatial
//! methods called on a value, and SQLScript: `DO BEGIN ... END`, `DECLARE`,
//! `v := value`, `t = SELECT ...`, conditions, loops and handlers.

use super::procedural;
use crate::lsp::service::{CodeAction, Edit, Query};
use crate::lsp::sql::actions::{self, action, child_at, first_select, select_keyword_end};
use crate::lsp::sql::grammar::{self, expr, other, query, starts_query};
use crate::lsp::sql::model;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax, push_token};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme, Marker};

pub static HANA: Profile = Profile {
    id: "hana",
    // HANA folds a bare name to upper case; a quoted one keeps its letters.
    unquoted_case: Case::Upper,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: false,
        string_prefixes: &["N", "X"],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: true,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["||", "<=", ">=", "<>", "!=", "=>", ":="],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: false,
        pipes_are_or: false,
        qualify: false,
        from_first: false,
        trailing_comma: false,
        struct_literals: false,
        list_literals: false,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: &["DO", "OFFSET", "UNTIL"],
    types: TYPES,
    bare_functions: &[
        "CURRENT_CONNECTION",
        "CURRENT_DATE",
        "CURRENT_SCHEMA",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_TRANSACTION_ISOLATION_LEVEL",
        "CURRENT_USER",
        "CURRENT_UTCDATE",
        "CURRENT_UTCTIME",
        "CURRENT_UTCTIMESTAMP",
        "SESSION_USER",
        "SYSUUID",
    ],
    pseudo_columns: &["$rowid$"],
    system_names: &["_sys_", "dummy", "m_", "public", "sys"],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Top,
        limit_forms: &[RowLimit::Top, RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &HanaGrammar,
};

/// HANA's reserved words, with the words no statement could take as a
/// name.
const RESERVED: &[&str] = &[
    "ALL",
    "ALTER",
    "AND",
    "AS",
    "ASC",
    "BEFORE",
    "BEGIN",
    "BETWEEN",
    "BOTH",
    "BY",
    "CASE",
    "CHAR",
    "CONDITION",
    "CONNECT",
    "CROSS",
    "CUBE",
    "CURRENT_CONNECTION",
    "CURRENT_DATE",
    "CURRENT_SCHEMA",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_TRANSACTION_ISOLATION_LEVEL",
    "CURRENT_USER",
    "CURRENT_UTCDATE",
    "CURRENT_UTCTIME",
    "CURRENT_UTCTIMESTAMP",
    "CURRVAL",
    "CURSOR",
    "DECLARE",
    "DEFERRED",
    "DESC",
    "DISTINCT",
    "ELSE",
    "ELSEIF",
    "END",
    "EXCEPT",
    "EXCEPTION",
    "EXEC",
    "EXISTS",
    "FALSE",
    "FOR",
    "FROM",
    "FULL",
    "GROUP",
    "HAVING",
    "IF",
    "IN",
    "INNER",
    "INOUT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "LATERAL",
    "LEADING",
    "LEFT",
    "LIKE",
    "LIMIT",
    "LOOP",
    "MINUS",
    "NATURAL",
    "NCHAR",
    "NEXTVAL",
    "NOT",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "OUT",
    "PRIOR",
    "RETURN",
    "RETURNS",
    "REVERSE",
    "RIGHT",
    "ROLLUP",
    "ROWID",
    "SELECT",
    "SESSION_USER",
    "SET",
    "SQL",
    "START",
    "SYSUUID",
    "TABLESAMPLE",
    "TOP",
    "TRAILING",
    "TRUE",
    "UNION",
    "UNKNOWN",
    "USING",
    "UTCTIMESTAMP",
    "VALUES",
    "WHEN",
    "WHERE",
    "WHILE",
    "WITH",
];

const TYPES: &[&str] = &[
    "ALPHANUM",
    "BIGINT",
    "BINTEXT",
    "BLOB",
    "BOOLEAN",
    "CLOB",
    "DATE",
    "DECIMAL",
    "DOUBLE",
    "FLOAT",
    "INTEGER",
    "NCLOB",
    "NVARCHAR",
    "REAL",
    "REAL_VECTOR",
    "SECONDDATE",
    "SHORTTEXT",
    "SMALLDECIMAL",
    "SMALLINT",
    "ST_GEOMETRY",
    "ST_POINT",
    "TABLE",
    "TEXT",
    "TIME",
    "TIMESTAMP",
    "TINYINT",
    "VARBINARY",
    "VARCHAR",
];

pub struct HanaGrammar;

impl Grammar for HanaGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        statement(p)
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        top(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::Into => procedural::select_into(p),
            Site::QueryEnd => hint(p),
            _ => false,
        }
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        super::db2::period(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        // `NEW ST_Point(1, 2)`: a value of a structured type.
        if p.nth_kw(0, "NEW") && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) && p.nth(2) == L_PAREN {
            let m = p.start();
            p.bump_kw();
            expr::callee(p);
            expr::args(p, "");
            return Some(p.done(m, CALL_EXPR));
        }
        None
    }

    fn arguments(&self, p: &mut P<'_>, name: &str) -> bool {
        super::oracle::arguments(p, name)
    }

    fn lex_token(&self, rest: &str, _prev: Option<SyntaxKind>, out: &mut Vec<Lexeme>) -> bool {
        push_token(system_variable(rest), out)
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        // `note LIKE_REGEXPR 'urgent|asap' FLAG 'i'`
        (word.eq_ignore_ascii_case("LIKE_REGEXPR") || word.eq_ignore_ascii_case("FLAG")).then_some(expr::power::LIKE)
    }

    fn control_ends(&self) -> bool {
        true
    }

    fn bare_name(&self, name: &str) -> Option<bool> {
        Some(crate::lsp::sql::profile::plain_name(name, "$#") && !HANA.is_reserved(name))
    }

    fn code_actions(&self, _q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
        top_limit_actions(statement, rel, out);
    }
}

/// SQLScript's system variables: `::ROWCOUNT`, `::SQL_ERROR_CODE`.
fn system_variable(rest: &str) -> Option<(SyntaxKind, usize)> {
    let word = rest.strip_prefix("::")?;
    let len = word
        .char_indices()
        .find(|&(_, c)| !(c.is_alphanumeric() || c == '_'))
        .map_or(word.len(), |(at, _)| at);
    (len > 0 && word.starts_with(|c: char| c.is_ascii_alphabetic())).then_some((PARAMETER, 2 + len))
}

fn statement(p: &mut P<'_>) -> bool {
    if p.at_cursor() {
        p.at_any_kw(procedural::PSM_STATEMENTS);
        p.at_any_kw(&["DO", "UPSERT", "REPLACE"]);
        return false;
    }
    if p.current() != IDENT {
        return false;
    }
    if p.nth_kw(0, "DO") && (p.nth_kw(1, "BEGIN") || p.nth(1) == L_PAREN) {
        // An anonymous block: `DO [(parameters)] BEGIN ... END`.
        let m = p.start();
        p.bump_kw();
        if p.at(L_PAREN) {
            procedural::parameters(p);
        }
        if p.at_kw("BEGIN") {
            procedural::block(p, None, &procedural::PSM_BLOCKS);
        }
        p.done(m, BLOCK);
        return true;
    }
    if (p.nth_kw(0, "UPSERT") || (p.nth_kw(0, "REPLACE") && !p.nth_kw(1, "INTO"))) && p.nth(1) != L_PAREN {
        let m = p.start();
        upsert(p, m);
        return true;
    }
    if (p.at_kw("CREATE") || p.at_kw("ALTER")) && routine_ahead(p) {
        routine(p);
        return true;
    }
    if (p.at_kw("EXEC") || p.at_kw("EXECUTE")) && !p.nth_kw(1, "PROCEDURE") {
        let m = p.start();
        p.bump_kw();
        p.eat_kw("IMMEDIATE");
        expr::expr(p);
        other::words_until(p, |_| false);
        p.done(m, OTHER_STMT);
        return true;
    }
    if procedural::psm_statement(p) {
        return true;
    }
    if p.at_kw("BREAK") || p.at_kw("CONTINUE") {
        let m = p.start();
        p.bump_kw();
        p.done(m, CONTROL_STMT);
        return true;
    }
    // `v := value`, `t = SELECT ...`, `arr[1] := value`, a procedure called
    // bare.
    if !grammar::starts_query(p, 0) && !STATEMENT_WORDS.iter().any(|w| p.nth_kw(0, w)) {
        return procedural::call_or_assignment(p, &[":=", "="], false);
    }
    false
}

/// Words SQL statements start with, never the variable an assignment sets.
const STATEMENT_WORDS: &[&str] = &[
    "ALTER",
    "CALL",
    "COMMIT",
    "CREATE",
    "DELETE",
    "DROP",
    "EXPLAIN",
    "GRANT",
    "INSERT",
    "LOCK",
    "MERGE",
    "RENAME",
    "REVOKE",
    "ROLLBACK",
    "SAVEPOINT",
    "SELECT",
    "SET",
    "TRUNCATE",
    "UNLOAD",
    "UPDATE",
    "WITH",
];

/// `UPSERT t [(columns)] {VALUES (...) [WHERE condition | WITH PRIMARY
/// KEY] | query}`, and `REPLACE`, which is the same.
fn upsert(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    let t = p.start();
    if !grammar::object_path(p, Role::Table) {
        p.error(format!("expected a table, found {}", p.describe()));
    }
    p.done(t, TABLE_REF);
    procedural::maybe_columns(p, Role::TargetColumn);
    if p.at_kw("VALUES") {
        query::values(p);
        if p.at_kw("WHERE") {
            let w = p.start();
            p.bump_kw();
            expr::expr(p);
            p.done(w, WHERE_CLAUSE);
        } else if p.at_kws(&["WITH", "PRIMARY", "KEY"]) {
            for _ in 0..3 {
                p.bump_kw();
            }
        }
    } else if starts_query(p, 0) {
        query::query(p);
    } else {
        p.error(format!("expected `VALUES` or a query, found {}", p.describe()));
    }
    p.done(m, INSERT_STMT);
}

/// Whether `CREATE` here makes a procedure or function.
fn routine_ahead(p: &P<'_>) -> bool {
    let n = if p.nth_kw(1, "OR") { 3 } else { 1 };
    ["PROCEDURE", "FUNCTION"].iter().any(|w| p.nth_kw(n, w))
}

/// `CREATE [OR REPLACE] {PROCEDURE | FUNCTION} name (parameters) [RETURNS
/// ...] [LANGUAGE SQLSCRIPT] [SQL SECURITY ...] [READS SQL DATA] AS BEGIN
/// ... END`, the body as far as this piece holds it.
fn routine(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_kw("OR") {
        p.bump_kw();
        p.bump_kw();
    }
    p.bump_kw();
    if !grammar::object_path(p, Role::NewName) {
        p.error(format!("expected a name, found {}", p.describe()));
    }
    if p.at(L_PAREN) {
        procedural::parameters(p);
    }
    while !p.at_end() && !p.at_kw("AS") && !p.at_kw("BEGIN") {
        if p.at_kw("RETURNS") && p.nth_kw(1, "TABLE") && p.nth(2) == L_PAREN {
            p.bump_kw();
            p.bump_kw();
            grammar::ddl::elements(p);
        } else if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    p.eat_kw("AS");
    if p.at_kw("BEGIN") {
        procedural::block(p, None, &procedural::PSM_BLOCKS);
    }
    p.done(m, CREATE_OTHER);
}

/// `TOP n` after `SELECT`, as `TOP_CLAUSE`.
fn top(p: &mut P<'_>) -> bool {
    if !p.at_kw("TOP") || !matches!(p.nth(1), SyntaxKind::NUMBER | PARAMETER | L_PAREN) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.at(L_PAREN) {
        expr::paren(p);
    } else {
        p.bump();
    }
    p.done(m, TOP_CLAUSE);
    true
}

/// `WITH HINT (...)` at the end of a query.
fn hint(p: &mut P<'_>) -> bool {
    if !(p.nth_kw(0, "WITH") && p.nth_kw(1, "HINT") && p.nth(2) == L_PAREN) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    p.bump_balanced();
    p.done(m, DIALECT_CLAUSE);
    true
}

/// A query's `TOP n` written as `LIMIT n` at its end, and back.
fn top_limit_actions(statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let Some((query, at)) = actions::query_at(statement.tree, rel) else {
        return;
    };
    let text = statement.text;
    let top = first_select(query, at)
        .and_then(|(core, core_at)| child_at(core, core_at, SELECT_CLAUSE))
        .and_then(|(clause, clause_at)| child_at(clause, clause_at, TOP_CLAUSE));
    let limit = child_at(query, at, LIMIT_CLAUSE);
    if let Some((top, top_at)) = top
        && limit.is_none()
        && let Some(count) = simple_count(top, top_at, text)
    {
        let range = model::trimmed(top, top_at);
        let end = text[range.end..]
            .find(|c: char| !c.is_whitespace())
            .map_or(range.end, |skip| range.end + skip);
        let query_end = model::trimmed(query, at).end;
        out.push(action(
            "Write the limit as `LIMIT`".into(),
            vec![
                Edit {
                    range: statement.doc(range.start..end),
                    new_text: String::new(),
                },
                Edit {
                    range: statement.doc(query_end..query_end),
                    new_text: format!(" LIMIT {count}"),
                },
            ],
        ));
    }
    if let Some((limit, limit_at)) = limit
        && top.is_none()
        && let Some(count) = actions::clause_count(limit, limit_at, text)
        && let Some(select_end) = select_keyword_end(query, at)
    {
        let range = model::trimmed(limit, limit_at);
        let start = text[..range.start].trim_end().len();
        out.push(action(
            "Write the limit as `TOP`".into(),
            vec![
                Edit {
                    range: statement.doc(select_end..select_end),
                    new_text: format!(" TOP {count}"),
                },
                Edit {
                    range: statement.doc(start..range.end),
                    new_text: String::new(),
                },
            ],
        ));
    }
}

/// The count of `TOP n` when that is all it says.
pub fn simple_count(top: &crate::lsp::syntax::Node, at: usize, _text: &str) -> Option<String> {
    let words: Vec<&str> = top
        .tokens(at)
        .iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| &*t.item.text)
        .collect();
    match words.as_slice() {
        [_, n] if n.chars().all(|c| c.is_ascii_digit()) => Some(n.to_string()),
        _ => None,
    }
}
