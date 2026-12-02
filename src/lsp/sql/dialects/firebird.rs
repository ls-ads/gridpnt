//! Firebird SQL (3.0 to 5.0), with PSQL.
//!
//! `"QUOTED"` names, stored in upper case when written without quotes;
//! `q'{...}'` and `x'..'` strings, `_UTF8 'text'` introducers; `?` and
//! `:name` parameters; the system tables are `RDB$` and `MON$`. The grammar
//! adds `SELECT FIRST n SKIP m`, `ROWS m TO n`, `OFFSET ... FETCH`, `PLAN
//! (...)`, `WITH LOCK`, `UPDATE OR INSERT ... MATCHING`, `NEXT VALUE FOR`,
//! `DATEADD(1 DAY TO d)` and `DATEDIFF(DAY FROM a TO b)`, and PSQL:
//! `EXECUTE BLOCK`, routines, `DECLARE VARIABLE`, `x = value`, `FOR SELECT
//! ... INTO :x DO`, `IF (...) THEN`, `WHILE (...) DO`, `SUSPEND`, `WHEN
//! ... DO` handlers, and isql's `SET TERM`.

use super::procedural::{self, Blocks};
use crate::lsp::service::{CodeAction, Edit, Query};
use crate::lsp::sql::actions::{self, action, child_at, clause_count, first_select, select_keyword_end};
use crate::lsp::sql::grammar::{self, expr, other, query, starts_query};
use crate::lsp::sql::model;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax, push_token};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme, Marker};

pub static FIREBIRD: Profile = Profile {
    id: "firebird",
    // Firebird folds a bare name to upper case; a quoted one keeps its
    // letters.
    unquoted_case: Case::Upper,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: false,
        string_prefixes: &["X"],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: true,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &[
            "||", "<=", ">=", "<>", "!=", "^=", "~=", "!<", "!>", "^<", "^>", "~<", "~>",
        ],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: true,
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
    clause_words: &["DO", "MATCHING", "SKIP"],
    types: TYPES,
    bare_functions: &[
        "CURRENT_CONNECTION",
        "CURRENT_DATE",
        "CURRENT_ROLE",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_TRANSACTION",
        "CURRENT_USER",
        "DELETING",
        "GDSCODE",
        "INSERTING",
        "LOCALTIME",
        "LOCALTIMESTAMP",
        "RDB$DB_KEY",
        "RDB$RECORD_VERSION",
        "RESETTING",
        "ROW_COUNT",
        "SQLCODE",
        "SQLSTATE",
        "UPDATING",
        "USER",
    ],
    pseudo_columns: &["rdb$db_key", "rdb$record_version"],
    system_names: &["mon$", "rdb$", "sec$"],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Fetch,
        limit_forms: &[RowLimit::Fetch],
        quote: ('"', '"'),
    },
    grammar: &FirebirdGrammar,
};

/// Firebird's reserved words.
const RESERVED: &[&str] = &[
    "ADD",
    "ADMIN",
    "ALL",
    "ALTER",
    "AND",
    "ANY",
    "AS",
    "AT",
    "AVG",
    "BEGIN",
    "BETWEEN",
    "BIGINT",
    "BIT_LENGTH",
    "BLOB",
    "BOOLEAN",
    "BOTH",
    "BY",
    "CASE",
    "CAST",
    "CHAR",
    "CHARACTER",
    "CHARACTER_LENGTH",
    "CHAR_LENGTH",
    "CHECK",
    "CLOSE",
    "COLLATE",
    "COLUMN",
    "COMMIT",
    "CONNECT",
    "CONSTRAINT",
    "CORR",
    "COUNT",
    "COVAR_POP",
    "COVAR_SAMP",
    "CREATE",
    "CROSS",
    "CURRENT",
    "CURRENT_CONNECTION",
    "CURRENT_DATE",
    "CURRENT_ROLE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_TRANSACTION",
    "CURRENT_USER",
    "CURSOR",
    "DATE",
    "DAY",
    "DEC",
    "DECFLOAT",
    "DECIMAL",
    "DECLARE",
    "DEFAULT",
    "DELETE",
    "DELETING",
    "DETERMINISTIC",
    "DISCONNECT",
    "DISTINCT",
    "DOUBLE",
    "DROP",
    "ELSE",
    "END",
    "ESCAPE",
    "EXECUTE",
    "EXISTS",
    "EXTERNAL",
    "EXTRACT",
    "FALSE",
    "FETCH",
    "FILTER",
    "FLOAT",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "FUNCTION",
    "GDSCODE",
    "GLOBAL",
    "GRANT",
    "GROUP",
    "HAVING",
    "HOUR",
    "IN",
    "INDEX",
    "INNER",
    "INSENSITIVE",
    "INSERT",
    "INSERTING",
    "INT",
    "INT128",
    "INTEGER",
    "INTO",
    "IS",
    "JOIN",
    "LATERAL",
    "LEADING",
    "LEFT",
    "LIKE",
    "LOCAL",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "LONG",
    "LOWER",
    "MAX",
    "MERGE",
    "MIN",
    "MINUTE",
    "MONTH",
    "NATIONAL",
    "NATURAL",
    "NCHAR",
    "NO",
    "NOT",
    "NULL",
    "NUMERIC",
    "OCTET_LENGTH",
    "OF",
    "OFFSET",
    "ON",
    "ONLY",
    "OPEN",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PARAMETER",
    "PLAN",
    "POSITION",
    "POST_EVENT",
    "PRECISION",
    "PRIMARY",
    "PROCEDURE",
    "PUBLICATION",
    "RDB$DB_KEY",
    "RDB$ERROR",
    "RDB$GET_CONTEXT",
    "RDB$GET_TRANSACTION_CN",
    "RDB$RECORD_VERSION",
    "RDB$ROLE_IN_USE",
    "RDB$SET_CONTEXT",
    "RDB$SYSTEM_PRIVILEGE",
    "REAL",
    "RECORD_VERSION",
    "RECREATE",
    "RECURSIVE",
    "REFERENCES",
    "REGR_AVGX",
    "REGR_AVGY",
    "REGR_COUNT",
    "REGR_INTERCEPT",
    "REGR_R2",
    "REGR_SLOPE",
    "REGR_SXX",
    "REGR_SXY",
    "REGR_SYY",
    "RELEASE",
    "RESETTING",
    "RETURN",
    "RETURNING_VALUES",
    "RETURNS",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROW",
    "ROWS",
    "ROW_COUNT",
    "SAVEPOINT",
    "SCROLL",
    "SECOND",
    "SELECT",
    "SENSITIVE",
    "SET",
    "SIMILAR",
    "SMALLINT",
    "SOME",
    "SQLCODE",
    "SQLSTATE",
    "START",
    "STDDEV_POP",
    "STDDEV_SAMP",
    "SUM",
    "TABLE",
    "THEN",
    "TIME",
    "TIMESTAMP",
    "TIMEZONE_HOUR",
    "TIMEZONE_MINUTE",
    "TO",
    "TRAILING",
    "TRIGGER",
    "TRIM",
    "TRUE",
    "UNBOUNDED",
    "UNION",
    "UNIQUE",
    "UNKNOWN",
    "UPDATE",
    "UPDATING",
    "UPPER",
    "USER",
    "USING",
    "VALUE",
    "VALUES",
    "VARBINARY",
    "VARCHAR",
    "VARIABLE",
    "VARYING",
    "VAR_POP",
    "VAR_SAMP",
    "VIEW",
    "WHEN",
    "WHERE",
    "WHILE",
    "WINDOW",
    "WITH",
    "WITHOUT",
    "YEAR",
];

const TYPES: &[&str] = &[
    "BIGINT",
    "BINARY",
    "BLOB",
    "BOOLEAN",
    "CHAR",
    "DATE",
    "DECFLOAT",
    "DECIMAL",
    "DOUBLE PRECISION",
    "FLOAT",
    "INT128",
    "INTEGER",
    "NCHAR",
    "NUMERIC",
    "REAL",
    "SMALLINT",
    "TIME",
    "TIME WITH TIME ZONE",
    "TIMESTAMP",
    "TIMESTAMP WITH TIME ZONE",
    "VARBINARY",
    "VARCHAR",
];

/// The date parts `DATEADD`, `DATEDIFF`, `EXTRACT`, `FIRST_DAY` and
/// `LAST_DAY` take.
const UNITS: &[&str] = &[
    "DAY",
    "HOUR",
    "MILLISECOND",
    "MINUTE",
    "MONTH",
    "QUARTER",
    "SECOND",
    "WEEK",
    "WEEKDAY",
    "YEAR",
    "YEARDAY",
];

const BLOCKS: Blocks = Blocks {
    after_begin: &[],
    exception: false,
    after_end: &[],
    end_name: false,
};

/// PSQL's statements, offered where one may start.
const STATEMENTS: &[&str] = &[
    "BEGIN",
    "BREAK",
    "CLOSE",
    "CONTINUE",
    "DECLARE",
    "EXCEPTION",
    "EXECUTE",
    "EXIT",
    "FETCH",
    "FOR",
    "IF",
    "LEAVE",
    "OPEN",
    "POST_EVENT",
    "SUSPEND",
    "WHEN",
    "WHILE",
];

pub struct FirebirdGrammar;

impl Grammar for FirebirdGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        statement(p)
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        first_skip(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::Into => procedural::select_into(p),
            Site::InSelect => plan(p),
            Site::QueryEnd => query_end(p),
            _ => false,
        }
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        if p.nth_kw(0, "NEXT") && p.nth_kw(1, "VALUE") && p.nth_kw(2, "FOR") {
            let m = p.start();
            for _ in 0..3 {
                p.bump_kw();
            }
            grammar::object_path(p, Role::NewName);
            return Some(p.done(m, CALL_EXPR));
        }
        None
    }

    fn lex_token(&self, rest: &str, _prev: Option<SyntaxKind>, out: &mut Vec<Lexeme>) -> bool {
        push_token(super::oracle::q_string(rest), out)
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        // `name CONTAINING 'x'`, `name STARTING WITH 'Ac'`.
        (word.eq_ignore_ascii_case("CONTAINING") || word.eq_ignore_ascii_case("STARTING")).then_some(expr::power::LIKE)
    }

    fn arguments(&self, p: &mut P<'_>, name: &str) -> bool {
        if !matches!(name, "DATEADD" | "DATEDIFF" | "FIRST_DAY" | "LAST_DAY") {
            return false;
        }
        // `DATEADD(1 DAY TO d)`, `DATEADD(DAY, 1, d)`, `DATEDIFF(DAY FROM a
        // TO b)`, `FIRST_DAY(OF MONTH FROM d)`: the date part a word.
        let m = p.start();
        p.bump();
        while !p.at_end() && !p.at(R_PAREN) {
            if p.at(IDENT) && crate::lsp::sql::profile::contains(UNITS, p.text()) {
                p.bump_kw();
            } else if p.at_any_kw(&["TO", "FROM", "OF"]) || p.at(COMMA) {
                p.bump();
            } else if expr::expr(p).is_none() {
                p.recover("", |p| p.at(COMMA) || p.at(R_PAREN));
            }
        }
        p.expect(R_PAREN, "`)`");
        p.done(m, ARG_LIST);
        true
    }

    fn ends_statement(&self, p: &P<'_>) -> bool {
        // isql's terminator after `SET TERM ^` (`END^`), and in PSQL what
        // follows a block's `END`, which takes no `;`.
        !p.at_cursor() && (terminator_ahead(p) || (p.prev_text().eq_ignore_ascii_case("END") && !p.at_end()))
    }

    fn bare_name(&self, name: &str) -> Option<bool> {
        // `RDB$RELATIONS`
        Some(crate::lsp::sql::profile::plain_name(name, "$") && !FIREBIRD.is_reserved(name))
    }

    fn code_actions(&self, _q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
        limit_actions(statement, rel, out);
    }
}

/// Whether an isql terminator stands here (`^`, `!!`, `#`, `$`, set by
/// `SET TERM`), or a statement after one. None of these characters is an
/// operator of its own in Firebird.
fn terminator_ahead(p: &P<'_>) -> bool {
    let is_term = |text: &str| matches!(text, "^" | "!" | "#" | "$" | "&" | "~");
    (p.at(OPERATOR) && is_term(p.text())) || (is_term(p.prev_text()) && !p.at_end())
}

fn statement(p: &mut P<'_>) -> bool {
    if p.at_cursor() {
        p.at_any_kw(STATEMENTS);
        return false;
    }
    if p.at(OPERATOR) && terminator_ahead(p) {
        let m = p.start();
        p.bump();
        p.done(m, BATCH_SEPARATOR);
        return true;
    }
    if procedural::labeled(p) {
        return true;
    }
    if p.current() != IDENT && p.current() != PARAMETER {
        return false;
    }
    let word = p.text().to_ascii_uppercase();
    match word.as_str() {
        "SET" if p.nth_kw(1, "TERM") => {
            // `SET TERM ^ ;`: isql's terminator, to the end of the line.
            let m = p.start();
            p.bump_kw();
            p.bump_kw();
            while !p.at_end() && !p.starts_line(0) {
                p.bump_token();
            }
            p.done(m, OTHER_STMT);
        }
        "EXECUTE" if p.nth_kw(1, "BLOCK") => execute_block(p),
        "EXECUTE" if p.nth_kw(1, "PROCEDURE") || p.nth_kw(1, "STATEMENT") => {
            let m = p.start();
            p.bump_kw();
            p.bump_kw();
            other::words_until(p, |_| false);
            p.done(m, CALL_STMT);
        }
        "BEGIN" => {
            psql_block(p, None);
        }
        "END" => procedural::stray_end(p, &[], false),
        "DECLARE" => declare(p),
        "IF" => {
            let m = p.start();
            p.bump_kw();
            expr::expr(p);
            p.expect_kw("THEN");
            procedural::one_statement(p);
            if p.eat_kw("ELSE") {
                procedural::one_statement(p);
            }
            p.done(m, CONTROL_STMT);
        }
        "ELSE" => {
            let m = p.start();
            p.bump_kw();
            procedural::one_statement(p);
            p.done(m, CONTROL_STMT);
        }
        "WHILE" => {
            let m = p.start();
            p.bump_kw();
            expr::expr(p);
            procedural::loop_body(p, "DO", "WHILE", true);
            p.done(m, CONTROL_STMT);
        }
        "FOR" if starts_query(p, 1) || p.nth_kw(1, "EXECUTE") => {
            // `FOR SELECT ... INTO :x DO statement`
            let m = p.start();
            p.bump_kw();
            if starts_query(p, 0) {
                query::query(p);
            } else {
                while !p.at_end() && !p.at_kw("DO") {
                    p.bump_token();
                }
            }
            if p.eat_kw("AS") {
                p.eat_kw("CURSOR");
                p.name(Role::NewName);
            }
            procedural::loop_body(p, "DO", "FOR", true);
            p.done(m, CONTROL_STMT);
        }
        "WHEN" => {
            // A handler: `WHEN {ANY | SQLCODE n | GDSCODE x | EXCEPTION e}
            // [, ...] DO statement`.
            let m = p.start();
            p.bump_kw();
            while !p.at_end() && !p.at_kw("DO") {
                p.bump_token();
            }
            procedural::loop_body(p, "DO", "WHEN", true);
            p.done(m, CONTROL_STMT);
        }
        "SUSPEND" | "EXIT" | "BREAK" => {
            let m = p.start();
            p.bump_kw();
            p.done(m, CONTROL_STMT);
        }
        "LEAVE" | "CONTINUE" => {
            let m = p.start();
            p.bump_kw();
            if p.at(IDENT) {
                p.name(Role::NewName);
            }
            p.done(m, CONTROL_STMT);
        }
        "EXCEPTION" => {
            let m = p.start();
            p.bump_kw();
            other::words_until(p, |_| false);
            p.done(m, CONTROL_STMT);
        }
        "POST_EVENT" => {
            let m = p.start();
            p.bump_kw();
            expr::expr(p);
            p.done(m, CALL_STMT);
        }
        "IN" if p.nth_kw(1, "AUTONOMOUS") => {
            let m = p.start();
            p.bump_kw();
            p.bump_kw();
            p.expect_kw("TRANSACTION");
            procedural::loop_body(p, "DO", "", true);
            p.done(m, CONTROL_STMT);
        }
        "OPEN" | "CLOSE" | "FETCH" => {
            let m = p.start();
            p.bump_kw();
            while !p.at_end() && !p.at_kw("INTO") {
                p.bump_token();
            }
            if p.eat_kw("INTO") {
                super::oracle::into_targets(p);
            }
            p.done(m, OTHER_STMT);
        }
        "UPDATE" if p.nth_kw(1, "OR") && p.nth_kw(2, "INSERT") => {
            let m = p.start();
            update_or_insert(p, m);
        }
        "CREATE" | "ALTER" | "RECREATE" if routine_ahead(p) => routine(p),
        _ => {
            // `x = value`, `:x = value`, `NEW.total = value`.
            if !grammar::starts_query(p, 0)
                && ![
                    "SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "SET", "WITH", "GRANT", "REVOKE", "COMMIT",
                ]
                .iter()
                .any(|w| p.nth_kw(0, w))
            {
                return procedural::call_or_assignment(p, &["="], false);
            }
            return false;
        }
    }
    true
}

/// A block of PSQL: `BEGIN statements [WHEN ... DO ...] END`.
fn psql_block(p: &mut P<'_>, m: Option<Marker>) -> CompletedMarker {
    procedural::block(p, m, &BLOCKS)
}

/// `DECLARE [VARIABLE] name type [NOT NULL] [= | DEFAULT value]`, `DECLARE
/// name CURSOR FOR (query)`, and the subroutines of Firebird 3: `DECLARE
/// {PROCEDURE | FUNCTION} name ...`.
fn declare(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_kw("PROCEDURE") || p.at_kw("FUNCTION") {
        p.bump_kw();
        heading(p);
        p.done(m, DECLARE_STMT);
        return;
    }
    p.eat_kw("VARIABLE");
    if procedural::variable(p) {
        if p.at_kw("CURSOR") || p.at_kw("SCROLL") || p.at_kw("NO") {
            while !p.at_end() && !p.at_kw("FOR") {
                p.bump_kw();
            }
            if p.eat_kw("FOR") {
                if p.at(L_PAREN) {
                    grammar::subquery(p);
                } else if starts_query(p, 0) {
                    query::query(p);
                }
            }
        } else {
            procedural::declaration_rest(p);
        }
    } else if !p.at_cursor() {
        p.error(format!("expected a variable, found {}", p.describe()));
    }
    p.done(m, DECLARE_STMT);
}

/// A routine's name, parameters, `RETURNS (...)` or `RETURNS type`, up to
/// `AS`, then its declarations and block as this piece holds them.
fn heading(p: &mut P<'_>) {
    if !grammar::object_path(p, Role::NewName) {
        p.error(format!("expected a name, found {}", p.describe()));
    }
    if p.at(L_PAREN) {
        procedural::parameters(p);
    }
    if p.eat_kw("RETURNS") {
        if p.at(L_PAREN) {
            procedural::parameters(p);
        } else {
            procedural::declared_type(p);
        }
    }
    while !p.at_end() && !p.at_kw("AS") && !p.at_kw("BEGIN") {
        if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    p.eat_kw("AS");
    body(p);
}

/// What follows a routine's `AS` in this piece: declarations, then its
/// block.
fn body(p: &mut P<'_>) {
    while p.at_kw("DECLARE") {
        declare(p);
    }
    if p.at_kw("BEGIN") {
        psql_block(p, None);
    }
}

/// `EXECUTE BLOCK [(parameters)] [RETURNS (parameters)] AS [declarations]
/// BEGIN ... END`.
fn execute_block(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    if p.at(L_PAREN) {
        procedural::parameters(p);
    }
    if p.eat_kw("RETURNS") && p.at(L_PAREN) {
        procedural::parameters(p);
    }
    if p.expect_kw("AS") {
        body(p);
    }
    p.done(m, BLOCK);
}

/// Whether `CREATE [OR ALTER]`, `ALTER` or `RECREATE` here makes a
/// procedure, function or trigger.
fn routine_ahead(p: &P<'_>) -> bool {
    let n = if p.nth_kw(1, "OR") { 3 } else { 1 };
    ["PROCEDURE", "FUNCTION", "TRIGGER"].iter().any(|w| p.nth_kw(n, w))
}

/// `{CREATE [OR ALTER] | ALTER | RECREATE} {PROCEDURE | FUNCTION |
/// TRIGGER} name ...`.
fn routine(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_kw("OR") {
        p.bump_kw();
        p.bump_kw();
    }
    let trigger = p.at_kw("TRIGGER");
    p.bump_kw();
    if trigger {
        grammar::object_path(p, Role::NewName);
        // `FOR t [ACTIVE] {BEFORE | AFTER} INSERT [OR UPDATE] [POSITION n]`,
        // up to `AS`.
        while !p.at_end() && !p.at_kw("AS") {
            p.bump_token();
        }
        p.eat_kw("AS");
        body(p);
    } else {
        heading(p);
    }
    p.done(m, CREATE_OTHER);
}

/// `UPDATE OR INSERT INTO t [(columns)] VALUES (...) [MATCHING (columns)]
/// [RETURNING ...]`.
fn update_or_insert(p: &mut P<'_>, m: Marker) {
    for _ in 0..3 {
        p.bump_kw();
    }
    p.expect_kw("INTO");
    let t = p.start();
    if !grammar::object_path(p, Role::Table) {
        p.error(format!("expected a table, found {}", p.describe()));
    }
    p.done(t, TABLE_REF);
    procedural::maybe_columns(p, Role::TargetColumn);
    if p.at_kw("VALUES") {
        query::values(p);
    } else if starts_query(p, 0) {
        query::query(p);
    } else {
        p.error(format!("expected `VALUES` or a query, found {}", p.describe()));
    }
    if p.eat_kw("MATCHING") && p.at(L_PAREN) {
        grammar::column_list(p, Role::TargetColumn);
    }
    if p.at_kw("RETURNING") {
        let r = p.start();
        p.bump_kw();
        other::words_until(p, |_| false);
        p.done(r, RETURNING_CLAUSE);
    }
    p.done(m, INSERT_STMT);
}

/// `FIRST n` and `SKIP m` after `SELECT`, as `TOP_CLAUSE`.
fn first_skip(p: &mut P<'_>) -> bool {
    let at = |p: &P<'_>| {
        (p.nth_kw(0, "FIRST") || p.nth_kw(0, "SKIP")) && matches!(p.nth(1), SyntaxKind::NUMBER | PARAMETER | L_PAREN)
    };
    if !at(p) {
        // At the cursor, `FIRST` is what may come here.
        p.at_kw("FIRST");
        return false;
    }
    let m = p.start();
    while at(p) {
        p.bump_kw();
        if p.at(L_PAREN) {
            expr::paren(p);
        } else {
            p.bump();
        }
    }
    p.done(m, TOP_CLAUSE);
    true
}

/// `PLAN (...)`, `PLAN JOIN (...)`, `PLAN SORT (...)`, before `ORDER BY`.
fn plan(p: &mut P<'_>) -> bool {
    if !p.at_kw("PLAN") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    while p.at_any_kw(&["JOIN", "SORT", "MERGE", "HASH"]) {
        p.bump_kw();
    }
    if p.at(L_PAREN) {
        p.bump_balanced();
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `ROWS m [TO n]`, `PLAN`, `WITH LOCK [SKIP LOCKED]`, and PSQL's `INTO
/// :x` at the end.
fn query_end(p: &mut P<'_>) -> bool {
    if p.at_kw("ROWS") {
        let m = p.start();
        p.bump_kw();
        expr::expr_bp(p, expr::power::ADD);
        if p.eat_kw("TO") {
            expr::expr_bp(p, expr::power::ADD);
        }
        p.done(m, LIMIT_CLAUSE);
        return true;
    }
    if plan(p) {
        return true;
    }
    if p.at_kws(&["WITH", "LOCK"]) {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        p.eat_kws(&["SKIP", "LOCKED"]);
        p.done(m, LOCK_CLAUSE);
        return true;
    }
    procedural::select_into(p)
}

/// A query's limit written another way Firebird reads it: `FIRST n` (any
/// version) and `FETCH FIRST n ROWS ONLY` (3.0 and later), either way, and
/// `ROWS n` as `FETCH FIRST`.
fn limit_actions(statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let Some((query, at)) = actions::query_at(statement.tree, rel) else {
        return;
    };
    let text = statement.text;
    let first = first_select(query, at)
        .and_then(|(core, core_at)| child_at(core, core_at, SELECT_CLAUSE))
        .and_then(|(clause, clause_at)| child_at(clause, clause_at, TOP_CLAUSE));
    let fetch = child_at(query, at, FETCH_CLAUSE);
    let rows = child_at(query, at, LIMIT_CLAUSE);
    let end = model::trimmed(query, at).end;
    if let Some((first, first_at)) = first
        && fetch.is_none()
        && rows.is_none()
        && let Some(count) = super::hana::simple_count(first, first_at, text)
        && first_word(first).eq_ignore_ascii_case("FIRST")
    {
        let range = model::trimmed(first, first_at);
        let after = text[range.end..]
            .find(|c: char| !c.is_whitespace())
            .map_or(range.end, |skip| range.end + skip);
        out.push(action(
            "Write the limit as `FETCH FIRST`".into(),
            vec![
                Edit {
                    range: statement.doc(range.start..after),
                    new_text: String::new(),
                },
                Edit {
                    range: statement.doc(end..end),
                    new_text: format!(" FETCH FIRST {count} ROWS ONLY"),
                },
            ],
        ));
    }
    let as_first = |clause: &crate::lsp::syntax::Node, clause_at: usize, count: String, title: &str| {
        let select_end = select_keyword_end(query, at)?;
        let range = model::trimmed(clause, clause_at);
        let start = text[..range.start].trim_end().len();
        Some(action(
            title.into(),
            vec![
                Edit {
                    range: statement.doc(select_end..select_end),
                    new_text: format!(" FIRST {count}"),
                },
                Edit {
                    range: statement.doc(start..range.end),
                    new_text: String::new(),
                },
            ],
        ))
    };
    if first.is_none()
        && let Some((fetch, fetch_at)) = fetch
        && child_at(query, at, OFFSET_CLAUSE).is_none()
        && let Some(count) = clause_count(fetch, fetch_at, text)
    {
        out.extend(as_first(fetch, fetch_at, count, "Write the limit as `FIRST`"));
    }
    if let Some((rows, rows_at)) = rows
        && let Some(count) = rows_count(rows, rows_at, text)
    {
        let range = model::trimmed(rows, rows_at);
        out.push(action(
            "Write the limit as `FETCH FIRST`".into(),
            vec![Edit {
                range: statement.doc(range),
                new_text: format!("FETCH FIRST {count} ROWS ONLY"),
            }],
        ));
    }
}

fn first_word(node: &crate::lsp::syntax::Node) -> String {
    node.tokens(0)
        .iter()
        .find(|t| !t.item.kind.is_trivia())
        .map(|t| t.item.text.to_string())
        .unwrap_or_default()
}

/// The count of `ROWS n` (not `ROWS m TO n`).
fn rows_count(rows: &crate::lsp::syntax::Node, at: usize, _text: &str) -> Option<String> {
    let words: Vec<String> = rows
        .tokens(at)
        .iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| t.item.text.to_string())
        .collect();
    match words.as_slice() {
        [rows, n] if rows.eq_ignore_ascii_case("ROWS") && n.chars().all(|c| c.is_ascii_digit()) => Some(n.clone()),
        _ => None,
    }
}
