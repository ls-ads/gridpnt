//! Oracle Database SQL, with PL/SQL and SQL*Plus.
//!
//! Strings may be `q'[...]'` (any delimiter, a lone quote inside it read
//! as text) or `N'...'`; `:name` and `:1` are binds, `&name` substitution
//! variables; `emp@remote` reads through a database link. Unquoted names are
//! stored in upper case. The grammar adds hierarchical queries (`START
//! WITH`, `CONNECT BY`, `PRIOR`, `ORDER SIBLINGS BY`), `(+)` outer joins,
//! `MODEL`, `PIVOT` and `UNPIVOT`, `MATCH_RECOGNIZE`, flashback (`AS OF`,
//! `VERSIONS BETWEEN`), `SAMPLE`, `KEEP (DENSE_RANK ...)`, `INSERT ALL`,
//! `LOG ERRORS`, `SELECT ... [BULK COLLECT] INTO` variables, PL/SQL blocks
//! and their declarations, and SQL*Plus commands on lines of their own
//! (`SET SERVEROUTPUT ON`, `PROMPT`, `/`, `@script`).

use super::procedural::{self, Blocks};
use crate::lsp::service::{CodeAction, Edit, Query};
use crate::lsp::sql::actions::{self, action, child_at, clause_count};
use crate::lsp::sql::grammar::{self, expr, other, query, starts_query, types};
use crate::lsp::sql::model;
use crate::lsp::sql::parser::{Expected, P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax, push_token};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};
use crate::lsp::syntax::{Element, Node, SyntaxKind};

pub static ORACLE: Profile = Profile {
    id: "oracle",
    // Oracle folds a bare name to upper case; a quoted one keeps its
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
        string_prefixes: &["N"],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: true,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["||", "<=", ">=", "<>", "!=", "^=", "~=", "=>", ":=", "**", "<<", ">>"],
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
    clause_words: CLAUSE_WORDS,
    types: TYPES,
    bare_functions: &[
        "CURRENT_DATE",
        "CURRENT_TIMESTAMP",
        "DBTIMEZONE",
        "LEVEL",
        "LOCALTIMESTAMP",
        "ROWID",
        "ROWNUM",
        "SESSIONTIMEZONE",
        "SYSDATE",
        "SYSTIMESTAMP",
        "UID",
        "USER",
    ],
    pseudo_columns: &[
        "column_value",
        "connect_by_iscycle",
        "connect_by_isleaf",
        "level",
        "object_id",
        "object_value",
        "ora_rowscn",
        "rowid",
        "rownum",
        "versions_endscn",
        "versions_endtime",
        "versions_operation",
        "versions_startscn",
        "versions_starttime",
        "versions_xid",
    ],
    system_names: &[
        "all_", "cdb_", "dba_", "dbms_", "dual", "gv$", "sys", "system", "user_", "utl_", "v$",
    ],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Fetch,
        limit_forms: &[RowLimit::Fetch],
        quote: ('"', '"'),
    },
    grammar: &OracleGrammar,
};

/// Oracle's reserved words (`V$RESERVED_WORDS` marked reserved).
const RESERVED: &[&str] = &[
    "ACCESS",
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "AUDIT",
    "BETWEEN",
    "BY",
    "CHAR",
    "CHECK",
    "CLUSTER",
    "COLUMN",
    "COMMENT",
    "COMPRESS",
    "CONNECT",
    "CREATE",
    "CURRENT",
    "DATE",
    "DECIMAL",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DISTINCT",
    "DROP",
    "ELSE",
    "EXCLUSIVE",
    "EXISTS",
    "FILE",
    "FLOAT",
    "FOR",
    "FROM",
    "GRANT",
    "GROUP",
    "HAVING",
    "IDENTIFIED",
    "IMMEDIATE",
    "IN",
    "INCREMENT",
    "INDEX",
    "INITIAL",
    "INSERT",
    "INTEGER",
    "INTERSECT",
    "INTO",
    "IS",
    "LEVEL",
    "LIKE",
    "LOCK",
    "LONG",
    "MAXEXTENTS",
    "MINUS",
    "MLSLABEL",
    "MODE",
    "MODIFY",
    "NOAUDIT",
    "NOCOMPRESS",
    "NOT",
    "NOWAIT",
    "NULL",
    "NUMBER",
    "OF",
    "OFFLINE",
    "ON",
    "ONLINE",
    "OPTION",
    "OR",
    "ORDER",
    "PCTFREE",
    "PRIOR",
    "PRIVILEGES",
    "PUBLIC",
    "RAW",
    "RENAME",
    "RESOURCE",
    "REVOKE",
    "ROW",
    "ROWID",
    "ROWNUM",
    "ROWS",
    "SELECT",
    "SESSION",
    "SET",
    "SHARE",
    "SIZE",
    "SMALLINT",
    "START",
    "SUCCESSFUL",
    "SYNONYM",
    "SYSDATE",
    "TABLE",
    "THEN",
    "TO",
    "TRIGGER",
    "UID",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USER",
    "VALIDATE",
    "VALUES",
    "VARCHAR",
    "VARCHAR2",
    "VIEW",
    "WHENEVER",
    "WHERE",
    "WITH",
];

/// Words a clause starts with that Oracle does not reserve, so none is
/// taken as an alias written without `AS`.
const CLAUSE_WORDS: &[&str] = &[
    "APPLY",
    "BULK",
    "CROSS",
    "EXCEPT",
    "FETCH",
    "FULL",
    "INNER",
    "JOIN",
    "KEEP",
    "LATERAL",
    "LEFT",
    "LOG",
    "MATCH_RECOGNIZE",
    "MODEL",
    "NATURAL",
    "OFFSET",
    "OUTER",
    "PARTITION",
    "PIVOT",
    "RETURN",
    "RETURNING",
    "RIGHT",
    "SAMPLE",
    "SUBPARTITION",
    "UNPIVOT",
    "USING",
    "VERSIONS",
    "WINDOW",
];

const TYPES: &[&str] = &[
    "BINARY_DOUBLE",
    "BINARY_FLOAT",
    "BINARY_INTEGER",
    "BFILE",
    "BLOB",
    "BOOLEAN",
    "CHAR",
    "CLOB",
    "DATE",
    "FLOAT",
    "INTEGER",
    "INTERVAL DAY TO SECOND",
    "INTERVAL YEAR TO MONTH",
    "JSON",
    "LONG RAW",
    "NCHAR",
    "NCLOB",
    "NUMBER",
    "NVARCHAR2",
    "PLS_INTEGER",
    "RAW",
    "ROWID",
    "SYS_REFCURSOR",
    "TIMESTAMP",
    "TIMESTAMP WITH LOCAL TIME ZONE",
    "TIMESTAMP WITH TIME ZONE",
    "UROWID",
    "VARCHAR2",
    "VECTOR",
    "XMLTYPE",
];

/// What SQL*Plus's `SET` takes.
const SETTINGS: &[&str] = &[
    "AUTOCOMMIT",
    "AUTOTRACE",
    "DEFINE",
    "ECHO",
    "FEEDBACK",
    "HEADING",
    "LINESIZE",
    "LONG",
    "NUMWIDTH",
    "PAGESIZE",
    "SERVEROUTPUT",
    "SQLBLANKLINES",
    "TERMOUT",
    "TIMING",
    "TRIMOUT",
    "TRIMSPOOL",
    "VERIFY",
    "WRAP",
];

/// SQL*Plus commands, each read to the end of its line.
const SQLPLUS: &[&str] = &[
    "ACCEPT",
    "BREAK",
    "BTITLE",
    "CLEAR",
    "COL",
    "COLUMN",
    "COMPUTE",
    "CONN",
    "CONNECT",
    "DEFINE",
    "DESC",
    "DESCRIBE",
    "DISCONNECT",
    "EXEC",
    "EXECUTE",
    "EXIT",
    "HOST",
    "PASSWORD",
    "PAUSE",
    "PRINT",
    "PROMPT",
    "QUIT",
    "REM",
    "REMARK",
    "REPFOOTER",
    "REPHEADER",
    "RUN",
    "SET",
    "SHOW",
    "SPOOL",
    "START",
    "STORE",
    "TIMING",
    "TTITLE",
    "UNDEFINE",
    "VAR",
    "VARIABLE",
    "WHENEVER",
];

/// Statements of SQL and PL/SQL that a word starts, offered where one may
/// start and never taken for the name a declaration begins with.
const STATEMENTS: &[&str] = &[
    "ALTER",
    "ANALYZE",
    "AUDIT",
    "BEGIN",
    "CALL",
    "CASE",
    "CLOSE",
    "COMMENT",
    "COMMIT",
    "CONTINUE",
    "CREATE",
    "DECLARE",
    "DELETE",
    "DROP",
    "ELSE",
    "ELSIF",
    "END",
    "EXCEPTION",
    "EXECUTE",
    "EXIT",
    "EXPLAIN",
    "FETCH",
    "FLASHBACK",
    "FOR",
    "FORALL",
    "GOTO",
    "GRANT",
    "IF",
    "INSERT",
    "LOCK",
    "LOOP",
    "MERGE",
    "NOAUDIT",
    "NULL",
    "OPEN",
    "PIPE",
    "PURGE",
    "RAISE",
    "RENAME",
    "RETURN",
    "REVOKE",
    "ROLLBACK",
    "SAVEPOINT",
    "SELECT",
    "SET",
    "TRUNCATE",
    "UPDATE",
    "VALUES",
    "WHEN",
    "WHILE",
    "WITH",
];

const BLOCKS: Blocks = Blocks {
    after_begin: &[],
    exception: true,
    after_end: &["IF", "LOOP", "CASE"],
    end_name: true,
};

pub struct OracleGrammar;

impl Grammar for OracleGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        statement(p)
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        // `UNIQUE`, Oracle's other word for `DISTINCT`.
        if p.nth_kw(0, "UNIQUE") {
            p.bump_kw();
            return true;
        }
        false
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::Into => into(p),
            Site::AfterFrom | Site::InSelect => hierarchy(p) || (site == Site::InSelect && model_clause(p)),
            Site::QueryEnd => siblings(p),
            _ => false,
        }
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        table_suffix(p)
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        super::tsql::apply_join(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        primary(p)
    }

    fn lex_token(&self, rest: &str, _prev: Option<SyntaxKind>, out: &mut Vec<Lexeme>) -> bool {
        push_token(token(rest), out)
    }

    fn ends_statement(&self, p: &P<'_>) -> bool {
        ends_statement(p)
    }

    fn arguments(&self, p: &mut P<'_>, name: &str) -> bool {
        arguments(p, name)
    }

    fn at_postfix(&self, p: &P<'_>) -> bool {
        at_postfix(p)
    }

    fn postfix(&self, p: &mut P<'_>) {
        postfix(p)
    }

    fn control_ends(&self) -> bool {
        true
    }

    fn bare_name(&self, name: &str) -> Option<bool> {
        // `V$SESSION`, `SERIAL#`
        Some(crate::lsp::sql::profile::plain_name(name, "$#") && !ORACLE.is_reserved(name))
    }

    fn code_actions(&self, _q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
        rownum_actions(statement, rel, out);
    }
}

// ---------------------------------------------------------------------------
// Lexing
// ---------------------------------------------------------------------------

/// `q'[...]'` and `nq'...'` strings, `:1` binds, `&name` substitution
/// variables, and names holding `#`.
pub fn token(rest: &str) -> Option<(SyntaxKind, usize)> {
    let bytes = rest.as_bytes();
    let first = bytes[0];
    if first == b':' && bytes.get(1).is_some_and(u8::is_ascii_digit) {
        let digits = bytes[1..].iter().take_while(|b| b.is_ascii_digit()).count();
        return Some((PARAMETER, 1 + digits));
    }
    if first == b'&' {
        let amps = bytes.iter().take_while(|b| **b == b'&').count();
        let word = rest[amps..]
            .char_indices()
            .find(|&(_, c)| !(c.is_alphanumeric() || c == '_'))
            .map_or(rest.len() - amps, |(at, _)| at);
        if amps <= 2 && word > 0 {
            return Some((PARAMETER, amps + word));
        }
        return None;
    }
    if let Some(found) = q_string(rest) {
        return Some(found);
    }
    // A name may hold `#` and `$` after its first letter (`serial#`).
    if first.is_ascii_alphabetic() {
        let len = rest
            .char_indices()
            .find(|&(_, c)| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '#')))
            .map_or(rest.len(), |(at, _)| at);
        if rest[..len].contains('#') {
            return Some((IDENT, len));
        }
    }
    None
}

/// A string in alternative quoting: `q'<delimiter>...<delimiter>'`,
/// with `N` before it for a national one. Brackets pair up; any other
/// character ends the string where it is followed by the quote.
pub fn q_string(rest: &str) -> Option<(SyntaxKind, usize)> {
    let bytes = rest.as_bytes();
    let prefix = if bytes.len() > 2 && bytes[..2].eq_ignore_ascii_case(b"nq") {
        2
    } else if !bytes.is_empty() && bytes[0].eq_ignore_ascii_case(&b'q') {
        1
    } else {
        return None;
    };
    if bytes.get(prefix) != Some(&b'\'') {
        return None;
    }
    let open = rest[prefix + 1..].chars().next()?;
    if open.is_whitespace() || open == '\'' {
        return None;
    }
    let close = match open {
        '[' => ']',
        '{' => '}',
        '(' => ')',
        '<' => '>',
        c => c,
    };
    let body = prefix + 1 + open.len_utf8();
    let mut search = body;
    while let Some(at) = rest[search..].find(close) {
        let end = search + at + close.len_utf8();
        if rest[end..].starts_with('\'') {
            return Some((SyntaxKind::STRING, end + 1));
        }
        search = end;
    }
    Some((SyntaxKind::UNTERMINATED, rest.len()))
}

// ---------------------------------------------------------------------------
// Statements
// ---------------------------------------------------------------------------

/// Whether a statement starts on this line although no `;` came before:
/// a SQL*Plus command or `/`, or a statement after one.
fn ends_statement(p: &P<'_>) -> bool {
    if p.at_cursor() {
        return false;
    }
    if !p.starts_line(0) {
        return false;
    }
    // `ON DELETE`, `BEFORE INSERT OR UPDATE`, `GRANT SELECT,\nINSERT`: what
    // a statement acts on, not a new one.
    let prev = p.prev_text();
    let object = ["DELETE", "INSERT", "SELECT", "UPDATE", "EXECUTE"]
        .iter()
        .any(|w| p.nth_kw(0, w));
    let acted_on = [",", "ON", "OF", "OR", "BEFORE", "AFTER", "FOR", "GRANT", "REVOKE"]
        .iter()
        .any(|w| prev.eq_ignore_ascii_case(w));
    if object && acted_on {
        return false;
    }
    p.at_op("/") || p.at_op("@") || sqlplus_ahead(p) || STATEMENTS.iter().any(|w| p.nth_kw(0, w))
}

/// Whether a SQL*Plus command starts here, at the start of a line.
fn sqlplus_ahead(p: &P<'_>) -> bool {
    if !p.starts_line(0) || !SQLPLUS.iter().any(|w| p.nth_kw(0, w)) {
        return false;
    }
    if p.nth_kw(0, "SET") {
        return !["TRANSACTION", "ROLE", "CONSTRAINT", "CONSTRAINTS"]
            .iter()
            .any(|w| p.nth_kw(1, w));
    }
    if p.nth_kw(0, "EXECUTE") || p.nth_kw(0, "EXEC") {
        return !p.nth_kw(1, "IMMEDIATE");
    }
    if p.nth_kw(0, "START") {
        return !p.nth_kw(1, "WITH");
    }
    if p.nth_kw(0, "EXIT") {
        // PL/SQL's `EXIT [label] WHEN ...` and a bare `EXIT` in a loop.
        return ["SUCCESS", "FAILURE", "WARNING", "COMMIT", "ROLLBACK", "SQL"]
            .iter()
            .any(|w| p.nth_kw(1, w))
            || p.nth(1) == SyntaxKind::NUMBER;
    }
    if p.nth_kw(0, "SHOW") || p.nth_kw(0, "DESC") || p.nth_kw(0, "DESCRIBE") || p.nth_kw(0, "PRINT") {
        return true;
    }
    true
}

fn statement(p: &mut P<'_>) -> bool {
    if p.at_cursor() {
        p.at_any_kw(STATEMENTS);
        return false;
    }
    // SQL*Plus: `/` alone runs the block above; `@file` runs a script.
    if p.at_op("/") && p.starts_line(0) {
        let m = p.start();
        p.bump();
        p.done(m, BATCH_SEPARATOR);
        return true;
    }
    if p.at_op("@") && p.starts_line(0) {
        line(p);
        return true;
    }
    if procedural::labeled(p) {
        return true;
    }
    if p.current() != IDENT {
        return false;
    }
    if sqlplus_ahead(p) {
        if p.nth_kw(0, "SET") && p.at_cursor() {
            p.expecting(Expected::Name(Role::Setting));
        }
        line(p);
        return true;
    }
    let word = p.text().to_ascii_uppercase();
    match word.as_str() {
        "DECLARE" => {
            let m = p.start();
            p.bump_kw();
            declare_section(p, m);
        }
        "BEGIN" => {
            procedural::block(p, None, &BLOCKS);
        }
        "END" => procedural::stray_end(p, BLOCKS.after_end, true),
        "EXCEPTION" if !p.nth_op(1, ":=") => {
            let m = p.start();
            p.bump_kw();
            procedural::handlers(p);
            p.done(m, CONTROL_STMT);
        }
        "WHEN" => procedural::when_then(p, &|p| p.at_kw("WHEN") || p.at_kw("END")),
        "IF" | "ELSIF" | "ELSE" => procedural::if_then(p),
        "CASE" => case_statement(p),
        "LOOP" => {
            let m = p.start();
            procedural::loop_body(p, "LOOP", "LOOP", false);
            p.done(m, CONTROL_STMT);
        }
        "WHILE" => {
            let m = p.start();
            p.bump_kw();
            expr::expr(p);
            procedural::loop_body(p, "LOOP", "LOOP", false);
            p.done(m, CONTROL_STMT);
        }
        "FOR" => {
            let m = p.start();
            p.bump_kw();
            procedural::variable(p);
            p.expect_kw("IN");
            p.eat_kw("REVERSE");
            procedural::header_until(p, "LOOP");
            procedural::loop_body(p, "LOOP", "LOOP", false);
            p.done(m, CONTROL_STMT);
        }
        "FORALL" => {
            let m = p.start();
            p.bump_kw();
            procedural::variable(p);
            p.expect_kw("IN");
            while !p.at_end() && !grammar::starts_dml(p) && !p.at_kw("EXECUTE") {
                p.bump_token();
            }
            procedural::one_statement(p);
            p.done(m, CONTROL_STMT);
        }
        "EXIT" | "CONTINUE" => {
            let m = p.start();
            p.bump_kw();
            if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && !p.at_kw("WHEN") {
                p.name(Role::NewName);
            }
            if p.eat_kw("WHEN") {
                expr::expr(p);
            }
            p.done(m, CONTROL_STMT);
        }
        "RETURN" => {
            let m = p.start();
            p.bump_kw();
            if !p.at_end() {
                expr::expr(p);
            }
            p.done(m, CONTROL_STMT);
        }
        "RAISE" => {
            let m = p.start();
            p.bump_kw();
            if !p.at_end() {
                grammar::object_path(p, Role::NewName);
            }
            p.done(m, CONTROL_STMT);
        }
        "GOTO" => {
            let m = p.start();
            p.bump_kw();
            p.expect_name(Role::NewName, "a label");
            p.done(m, CONTROL_STMT);
        }
        "NULL" if p.nth(1) == SyntaxKind::EOF => {
            let m = p.start();
            p.bump_kw();
            p.done(m, CONTROL_STMT);
        }
        "PIPE" if p.nth_kw(1, "ROW") => {
            let m = p.start();
            p.bump_kw();
            p.bump_kw();
            expr::paren(p);
            p.done(m, CALL_STMT);
        }
        "OPEN" | "FETCH" | "CLOSE" => cursor_statement(p),
        "EXECUTE" | "EXEC" if p.nth_kw(1, "IMMEDIATE") => {
            let m = p.start();
            p.bump_kw();
            p.bump_kw();
            expr::expr(p);
            other::words_until(p, |_| false);
            p.done(m, OTHER_STMT);
        }
        "CURSOR" | "TYPE" | "SUBTYPE" | "PRAGMA" | "PROCEDURE" | "FUNCTION" => {
            let m = p.start();
            declaration(p);
            p.done(m, DECLARE_STMT);
        }
        "CREATE" if routine_ahead(p) => routine(p),
        "WITH" if p.nth_kw(1, "FUNCTION") || p.nth_kw(1, "PROCEDURE") => {
            // 12c's `WITH FUNCTION f ... IS BEGIN ... END; SELECT f(x) FROM
            // t`: the function, as far as this piece holds it.
            let m = p.start();
            p.bump_kw();
            heading(p);
            p.done(m, CREATE_OTHER);
        }
        "EXPLAIN" if p.nth_kw(1, "PLAN") => {
            // `EXPLAIN PLAN [SET STATEMENT_ID = 'x'] [INTO table] FOR
            // statement`
            let m = p.start();
            p.bump_kw();
            p.bump_kw();
            if p.eat_kw("SET") {
                p.bump_token();
                p.eat_op("=");
                expr::expr(p);
            }
            if p.eat_kw("INTO") {
                grammar::object_path(p, Role::Table);
            }
            if p.expect_kw("FOR") {
                procedural::one_statement(p);
            }
            p.done(m, EXPLAIN_STMT);
        }
        "INSERT" if p.nth_kw(1, "ALL") || p.nth_kw(1, "FIRST") => insert_all(p),
        "INSERT" | "UPDATE" | "MERGE" => {
            let m = p.start();
            match word.as_str() {
                "INSERT" => grammar::dml::insert(p, m),
                "UPDATE" => grammar::dml::update(p, m),
                _ => grammar::dml::merge(p, m),
            }
            log_errors(p);
        }
        "DELETE" => delete(p),
        _ => {
            if STATEMENTS.iter().any(|w| p.nth_kw(0, w)) {
                return false;
            }
            if procedural::call_or_assignment(p, &[":="], true) {
                return true;
            }
            // A declaration in a declare section: `v_total NUMBER := 0`,
            // `e_none EXCEPTION`, `c_rate CONSTANT NUMBER := 2`.
            if declaration_ahead(p) {
                let m = p.start();
                declaration(p);
                p.done(m, DECLARE_STMT);
                return true;
            }
            return false;
        }
    }
    true
}

/// Whether a declaration starts here: a name, then a type (reserved or
/// not), `CONSTANT` or `EXCEPTION`, or a name with `%TYPE` or `%ROWTYPE`.
fn declaration_ahead(p: &P<'_>) -> bool {
    if !matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
        return false;
    }
    let second = p.nth_text(1);
    if ["CONSTANT", "EXCEPTION"].iter().any(|w| second.eq_ignore_ascii_case(w)) {
        return true;
    }
    let a_type = p.profile.types.iter().any(|t| {
        t.split(' ')
            .next()
            .is_some_and(|first| first.eq_ignore_ascii_case(second))
    });
    a_type || !p.profile.is_reserved(second)
}

/// A SQL*Plus command, to the end of its line.
fn line(p: &mut P<'_>) {
    let m = p.start();
    p.bump_token();
    while !p.at_end() && !p.starts_line(0) {
        p.bump_token();
    }
    p.done(m, OTHER_STMT);
}

/// The declarations after `DECLARE` (or a routine's `IS`), and the block
/// after them, into `m`.
fn declare_section(p: &mut P<'_>, m: crate::lsp::syntax::parser::Marker) {
    while !p.at_end() && !p.at_kw("BEGIN") {
        let at = p.offset();
        declaration(p);
        if p.offset() == at {
            p.err_bump(format!("expected a declaration, found {}", p.describe()));
        }
    }
    if p.at_kw("BEGIN") {
        procedural::block(p, None, &BLOCKS);
    }
    p.done(m, DECLARE_STMT);
}

/// One declaration: `name [CONSTANT] type [NOT NULL] [:= value]`, `name
/// EXCEPTION`, `CURSOR name [(parameters)] [RETURN type] IS query`, `TYPE
/// name IS ...`, `SUBTYPE`, `PRAGMA`, or a routine's heading.
fn declaration(p: &mut P<'_>) {
    if p.at_kw("CURSOR") {
        p.bump_kw();
        procedural::variable(p);
        procedural::cursor_rest(p);
        return;
    }
    if p.at_kw("TYPE") || p.at_kw("SUBTYPE") {
        p.bump_kw();
        procedural::variable(p);
        other::words_until(p, |_| false);
        return;
    }
    if p.at_kw("PRAGMA") {
        p.bump_kw();
        other::words_until(p, |_| false);
        return;
    }
    if p.at_kw("PROCEDURE") || p.at_kw("FUNCTION") {
        heading(p);
        return;
    }
    if procedural::variable(p) {
        procedural::declaration_rest(p);
    }
}

/// `PROCEDURE name [(parameters)]` or `FUNCTION name [(parameters)] RETURN
/// type [options]`, then `IS` or `AS` and what follows, or nothing (a
/// package's specification).
fn heading(p: &mut P<'_>) {
    p.bump_kw();
    if !grammar::object_path(p, Role::NewName) {
        p.error(format!("expected a name, found {}", p.describe()));
    }
    if p.at(L_PAREN) {
        procedural::parameters(p);
    }
    if p.eat_kw("RETURN") {
        procedural::declared_type(p);
    }
    while !p.at_end() && !p.at_kw("IS") && !p.at_kw("AS") {
        if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    if p.eat_kw("IS") || p.eat_kw("AS") {
        if p.at_kw("LANGUAGE") || p.at_kw("EXTERNAL") {
            other::words_until(p, |_| false);
            return;
        }
        let inner = p.start();
        declare_section(p, inner);
    }
}

/// Whether `CREATE` here makes a procedure, function, package, trigger or
/// type, whose body is PL/SQL.
fn routine_ahead(p: &P<'_>) -> bool {
    let mut n = 1;
    if p.nth_kw(1, "OR") && p.nth_kw(2, "REPLACE") {
        n = 3;
    }
    while ["EDITIONABLE", "NONEDITIONABLE", "EDITIONING"]
        .iter()
        .any(|w| p.nth_kw(n, w))
    {
        n += 1;
    }
    ["PROCEDURE", "FUNCTION", "PACKAGE", "TRIGGER", "TYPE"]
        .iter()
        .any(|w| p.nth_kw(n, w))
}

/// `CREATE [OR REPLACE] {PROCEDURE | FUNCTION | PACKAGE [BODY] | TRIGGER |
/// TYPE [BODY]} name ...`: the heading, then the declarations and block it
/// holds in this piece.
fn routine(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_kw("OR") {
        p.bump_kw();
        p.eat_kw("REPLACE");
    }
    while p.at_any_kw(&["EDITIONABLE", "NONEDITIONABLE", "EDITIONING"]) {
        p.bump_kw();
    }
    if p.at_kw("PROCEDURE") || p.at_kw("FUNCTION") {
        heading(p);
        p.done(m, CREATE_OTHER);
        return;
    }
    let trigger = p.at_kw("TRIGGER");
    p.bump_kw();
    p.eat_kw("BODY");
    if !grammar::object_path(p, Role::NewName) {
        p.error(format!("expected a name, found {}", p.describe()));
    }
    if trigger {
        // Its events and table, up to `DECLARE` or `BEGIN`.
        while !p.at_end() && !p.at_kw("DECLARE") && !p.at_kw("BEGIN") && !p.at_kws(&["COMPOUND", "TRIGGER"]) {
            if p.at_kw("ON") {
                p.bump_kw();
                if !p.eat_kw("DATABASE") && !p.eat_kw("SCHEMA") {
                    grammar::object_path(p, Role::Table);
                }
            } else if p.at_kw("WHEN") && p.nth(1) == L_PAREN {
                p.bump_kw();
                expr::paren(p);
            } else if p.at(L_PAREN) {
                p.bump_balanced();
            } else {
                p.bump_token();
            }
        }
        if p.at_kw("DECLARE") {
            let inner = p.start();
            p.bump_kw();
            declare_section(p, inner);
        } else if p.at_kw("BEGIN") {
            procedural::block(p, None, &BLOCKS);
        } else {
            other::words_until(p, |_| false);
        }
    } else {
        // A package or type: `AUTHID ...`, then `IS` or `AS` and its first
        // declaration; a type's `AS OBJECT (...)`.
        while !p.at_end() && !p.at_kw("IS") && !p.at_kw("AS") {
            p.bump_token();
        }
        if p.eat_kw("IS") || p.eat_kw("AS") {
            if p.at_any_kw(&["OBJECT", "TABLE", "VARRAY", "VARYING", "REF", "ENUM"]) {
                other::words_until(p, |_| false);
            } else {
                let inner = p.start();
                declare_section(p, inner);
            }
        }
    }
    p.done(m, CREATE_OTHER);
}

/// A `CASE` statement: `CASE [selector] WHEN ... THEN statements ... [ELSE
/// statements] END CASE`.
fn case_statement(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if !p.at_kw("WHEN") {
        expr::expr(p);
    }
    while p.at_kw("WHEN") {
        procedural::when_then(p, &|p| p.at_kw("WHEN") || p.at_kw("ELSE") || p.at_kw("END"));
    }
    if p.eat_kw("ELSE") {
        procedural::statements(p, &|p| p.at_kw("END"));
    }
    if p.eat_kw("END") {
        p.eat_kw("CASE");
    }
    p.done(m, CONTROL_STMT);
}

/// `OPEN cursor [(arguments)] [FOR query [USING ...]]`, `FETCH cursor
/// [BULK COLLECT] INTO ... [LIMIT n]`, `CLOSE cursor`.
fn cursor_statement(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if !p.eat(PARAMETER) && !grammar::object_path(p, Role::NewName) {
        p.error(format!("expected a cursor, found {}", p.describe()));
    }
    if p.at(L_PAREN) {
        expr::paren(p);
    }
    if p.eat_kw("FOR") {
        if starts_query(p, 0) {
            query::query(p);
        } else {
            expr::expr(p);
        }
    }
    other::words_until(p, |_| false);
    p.done(m, OTHER_STMT);
}

/// `DELETE [FROM] t [alias] [WHERE ...] [RETURNING ...] [LOG ERRORS ...]`.
fn delete(p: &mut P<'_>) {
    let m = p.start();
    if p.nth_kw(1, "FROM") {
        grammar::dml::delete(p, m);
        log_errors(p);
        return;
    }
    p.bump_kw();
    let t = p.start();
    if !grammar::object_path(p, Role::Table) && !p.at(L_PAREN) {
        p.error(format!("expected a table, found {}", p.describe()));
    } else if p.at(L_PAREN) {
        grammar::subquery(p);
    }
    table_suffix(p);
    query::alias(p, false);
    p.done(t, TABLE_REF);
    if p.at_kw("WHERE") {
        let w = p.start();
        p.bump_kw();
        expr::expr(p);
        p.done(w, WHERE_CLAUSE);
    }
    if p.at_kw("RETURNING") || p.at_kw("RETURN") {
        let r = p.start();
        p.bump_kw();
        other::words_until(p, |p| p.at_kw("LOG"));
        p.done(r, RETURNING_CLAUSE);
    }
    p.done(m, DELETE_STMT);
    log_errors(p);
}

/// `LOG ERRORS [INTO table] [('tag')] [REJECT LIMIT n | UNLIMITED]` after
/// a statement that changes rows.
fn log_errors(p: &mut P<'_>) {
    if !p.at_kws(&["LOG", "ERRORS"]) {
        return;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    other::words_until(p, |_| false);
    p.done(m, OPTIONS);
}

/// `INSERT {ALL | FIRST} [WHEN condition THEN] INTO t [(columns)] [VALUES
/// (...)] ... [ELSE INTO ...] query`.
fn insert_all(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    loop {
        if p.at_kw("WHEN") {
            p.bump_kw();
            expr::expr(p);
            p.expect_kw("THEN");
        } else if p.at_kw("ELSE") {
            p.bump_kw();
        } else if p.at_kw("INTO") {
            p.bump_kw();
            let t = p.start();
            if !grammar::object_path(p, Role::Table) {
                p.error(format!("expected a table, found {}", p.describe()));
            }
            p.done(t, TABLE_REF);
            procedural::maybe_columns(p, Role::TargetColumn);
            if p.at_kw("VALUES") {
                query::values(p);
            }
        } else {
            break;
        }
    }
    if starts_query(p, 0) {
        query::query(p);
    } else {
        p.error(format!("expected a query, found {}", p.describe()));
    }
    p.done(m, INSERT_STMT);
}

// ---------------------------------------------------------------------------
// Queries
// ---------------------------------------------------------------------------

/// `[BULK COLLECT] INTO target, ...` after a select list: PL/SQL variables
/// and binds, never a new table.
fn into(p: &mut P<'_>) -> bool {
    let bulk = p.nth_kw(0, "BULK") && p.nth_kw(1, "COLLECT") && p.nth_kw(2, "INTO");
    if !bulk && !p.at_kw("INTO") {
        return false;
    }
    let m = p.start();
    if bulk {
        p.bump_kw();
        p.bump_kw();
    }
    p.bump_kw();
    into_targets(p);
    p.done(m, INTO_CLAUSE);
    true
}

/// The variables an `INTO` fills: names (a record's fields too) and binds.
pub fn into_targets(p: &mut P<'_>) {
    loop {
        if p.at(PARAMETER) {
            p.bump();
        } else if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && !p.at_kw("FROM") {
            p.bump_as(IDENT);
            while p.at(DOT) && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
                p.bump();
                p.bump_as(IDENT);
            }
            if p.at(L_PAREN) {
                // `INTO arr(i)`
                p.bump_balanced();
            }
        } else {
            if !p.at_cursor() {
                p.error(format!("expected a variable, found {}", p.describe()));
            }
            break;
        }
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// `START WITH condition` and `CONNECT BY [NOCYCLE] condition`, either
/// first, each a `DIALECT_CLAUSE`.
fn hierarchy(p: &mut P<'_>) -> bool {
    let mut found = false;
    loop {
        if p.at_kws(&["START", "WITH"]) {
            let m = p.start();
            p.bump_kw();
            p.bump_kw();
            expr::expr(p);
            p.done(m, DIALECT_CLAUSE);
        } else if p.at_kws(&["CONNECT", "BY"]) {
            let m = p.start();
            p.bump_kw();
            p.bump_kw();
            p.eat_kw("NOCYCLE");
            expr::expr(p);
            p.done(m, DIALECT_CLAUSE);
        } else {
            break;
        }
        found = true;
    }
    found
}

/// `MODEL ... DIMENSION BY (...) MEASURES (...) [RULES ...] (rules)`, read
/// as words and groups up to what follows it.
fn model_clause(p: &mut P<'_>) -> bool {
    if !p.at_kw("MODEL") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    while !p.at_end()
        && !p.at(R_PAREN)
        && !p.at_kws(&["ORDER", "BY"])
        && !p.at_kws(&["ORDER", "SIBLINGS"])
        && !p.at_any_kw(&["UNION", "INTERSECT", "MINUS", "EXCEPT", "FETCH", "OFFSET"])
    {
        if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `ORDER SIBLINGS BY ...` of a hierarchical query.
fn siblings(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["ORDER", "SIBLINGS", "BY"]) {
        return false;
    }
    let m = p.start();
    for _ in 0..3 {
        p.bump_kw();
    }
    loop {
        let item = p.start();
        expr::expr(p);
        if p.at_any_kw(&["ASC", "DESC"]) {
            p.bump_kw();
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
    p.done(m, ORDER_BY_CLAUSE);
    true
}

/// What may follow a table: `@dblink`, `PARTITION (p)`, `SAMPLE (n)`, `AS
/// OF ...`, `VERSIONS BETWEEN ...`, `PIVOT`, `UNPIVOT` and
/// `MATCH_RECOGNIZE`.
fn table_suffix(p: &mut P<'_>) -> bool {
    if p.at_op("@") && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
        let m = p.start();
        p.bump();
        p.bump_as(IDENT);
        while p.at(DOT) && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
            p.bump();
            p.bump_as(IDENT);
        }
        p.done(m, OPTIONS);
        return true;
    }
    if (p.nth_kw(0, "PARTITION") || p.nth_kw(0, "SUBPARTITION")) && (p.nth(1) == L_PAREN || p.nth_kw(1, "FOR")) {
        let m = p.start();
        p.bump_kw();
        p.eat_kw("FOR");
        p.bump_balanced();
        p.done(m, OPTIONS);
        return true;
    }
    if p.nth_kw(0, "SAMPLE") && (p.nth(1) == L_PAREN || p.nth_kw(1, "BLOCK")) {
        let m = p.start();
        p.bump_kw();
        p.eat_kw("BLOCK");
        if p.at(L_PAREN) {
            p.bump_balanced();
        }
        if p.eat_kw("SEED") && p.at(L_PAREN) {
            p.bump_balanced();
        }
        p.done(m, OPTIONS);
        return true;
    }
    if p.nth_kw(0, "AS") && p.nth_kw(1, "OF") && ["TIMESTAMP", "SCN", "PERIOD"].iter().any(|w| p.nth_kw(2, w)) {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        p.bump_kw();
        if p.eat_kw("FOR") {
            p.name(Role::NewName);
        }
        expr::expr(p);
        p.done(m, OPTIONS);
        return true;
    }
    if p.nth_kw(0, "VERSIONS") && (p.nth_kw(1, "BETWEEN") || p.nth_kw(1, "PERIOD")) {
        let m = p.start();
        p.bump_kw();
        if p.eat_kw("PERIOD") {
            p.eat_kw("FOR");
            p.name(Role::NewName);
        }
        p.expect_kw("BETWEEN");
        if p.at_any_kw(&["TIMESTAMP", "SCN"]) {
            p.bump_kw();
        }
        let was = p.no_and;
        p.no_and = true;
        expr::expr(p);
        p.no_and = was;
        p.expect_kw("AND");
        expr::expr(p);
        p.done(m, OPTIONS);
        return true;
    }
    let pivot = (p.nth_kw(0, "PIVOT") && (p.nth(1) == L_PAREN || p.nth_kw(1, "XML")))
        || (p.nth_kw(0, "UNPIVOT") && (p.nth(1) == L_PAREN || p.nth_kw(1, "INCLUDE") || p.nth_kw(1, "EXCLUDE")))
        || (p.nth_kw(0, "MATCH_RECOGNIZE") && p.nth(1) == L_PAREN);
    if pivot {
        let m = p.start();
        p.bump_kw();
        while p.at_any_kw(&["XML", "INCLUDE", "EXCLUDE", "NULLS"]) {
            p.bump_kw();
        }
        if p.at(L_PAREN) {
            p.bump_balanced();
        }
        p.done(m, OPTIONS);
        // The rows it makes are a table of their own, with their own name.
        query::alias(p, true);
        return true;
    }
    false
}

/// `PRIOR x`, `CONNECT_BY_ROOT x`, a column with `(+)` after it (left for
/// `postfix`), and `NEW type(...)`.
fn primary(p: &mut P<'_>) -> Option<CompletedMarker> {
    if p.nth_kw(0, "PRIOR") || (p.nth_kw(0, "CONNECT_BY_ROOT") && p.nth(1) != L_PAREN) {
        let m = p.start();
        p.bump_kw();
        if p.enter() {
            expr::expr_bp(p, expr::power::UNARY);
            p.leave();
        }
        return Some(p.done(m, UNARY_EXPR));
    }
    if p.nth_kw(0, "NEW") && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) && expr_call_after(p, 1) {
        let m = p.start();
        p.bump_kw();
        expr::callee(p);
        expr::args(p, "");
        return Some(p.done(m, CALL_EXPR));
    }
    outer_join_column(p)
}

/// Whether a name at `n` is called (`name(` or `a.b(`).
fn expr_call_after(p: &P<'_>, n: usize) -> bool {
    let mut at = n;
    while matches!(p.nth(at), IDENT | SyntaxKind::QUOTED_NAME) && p.nth(at + 1) == DOT {
        at += 2;
    }
    p.nth(at + 1) == L_PAREN
}

/// A column named before `(+)`: the column alone, so `(+)` is not read as
/// its arguments.
fn outer_join_column(p: &mut P<'_>) -> Option<CompletedMarker> {
    if !matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) {
        return None;
    }
    let mut n = 0;
    while matches!(p.nth(n), IDENT | SyntaxKind::QUOTED_NAME) && p.nth(n + 1) == DOT {
        n += 2;
    }
    if !(matches!(p.nth(n), IDENT | SyntaxKind::QUOTED_NAME)
        && p.nth(n + 1) == L_PAREN
        && p.nth_op(n + 2, "+")
        && p.nth(n + 3) == R_PAREN)
    {
        return None;
    }
    let m = p.start();
    for i in 0..=n {
        if i % 2 == 1 {
            p.bump();
        } else {
            let kind = if p.at(SyntaxKind::QUOTED_NAME) {
                SyntaxKind::QUOTED_NAME
            } else {
                IDENT
            };
            p.bump_as(kind);
        }
    }
    Some(p.done(m, COLUMN_REF))
}

/// Whether `(+)` follows a column, or `KEEP (...)` an aggregate.
fn at_postfix(p: &P<'_>) -> bool {
    (p.at(L_PAREN) && p.nth_op(1, "+") && p.nth(2) == R_PAREN) || (p.nth_kw(0, "KEEP") && p.nth(1) == L_PAREN)
}

/// `(+)` after a column, and `KEEP (DENSE_RANK FIRST ORDER BY ...)` after
/// an aggregate, with its `OVER (...)`: the suffix `at_postfix` found.
fn postfix(p: &mut P<'_>) {
    if p.at(L_PAREN) {
        p.bump();
        p.bump();
        p.bump();
        return;
    }
    p.bump_kw();
    p.bump();
    if p.at_kw("DENSE_RANK") {
        p.bump_kw();
    }
    if p.at_any_kw(&["FIRST", "LAST"]) {
        p.bump_kw();
    }
    if p.at_kws(&["ORDER", "BY"]) {
        query::order_by(p);
    }
    p.expect(R_PAREN, "`)`");
    if p.at_kw("OVER") && p.nth(1) == L_PAREN {
        let over = p.start();
        p.bump_kw();
        expr::window_spec(p);
        p.done(over, OVER_CLAUSE);
    }
}

/// Words that part the arguments of the XML and JSON functions and of the
/// conversion functions' error handling.
const ARGUMENT_WORDS: &[&str] = &[
    "ABSENT",
    "AFTER",
    "ALL",
    "ALLOW",
    "ARRAY",
    "AS",
    "ASCII",
    "BY",
    "COLUMNS",
    "CONDITIONAL",
    "CONTENT",
    "CONVERSION",
    "DEFAULT",
    "DOCUMENT",
    "EMPTY",
    "ERROR",
    "EXISTS",
    "FALSE",
    "FLAG",
    "FORMAT",
    "FROM",
    "GROUP",
    "IN",
    "JSON",
    "KEY",
    "LAX",
    "NAME",
    "NULL",
    "OCCURRENCE",
    "ON",
    "ORDINALITY",
    "PASSING",
    "PATH",
    "PRETTY",
    "REF",
    "RETURNING",
    "SCALARS",
    "START",
    "STRICT",
    "TRUE",
    "TRUNCATE",
    "UNCONDITIONAL",
    "VALUE",
    "WITH",
    "WITHOUT",
    "WRAPPER",
];

/// The arguments of the functions whose syntax is made of words
/// (`XMLTABLE('/a' PASSING x COLUMNS ...)`, `JSON_VALUE(doc, '$.a'
/// RETURNING NUMBER DEFAULT 0 ON ERROR)`, `TO_NUMBER(s DEFAULT 0 ON
/// CONVERSION ERROR)`, HANA's `REPLACE_REGEXPR('x' IN s WITH '')`):
/// expressions with those words between them.
pub fn arguments(p: &mut P<'_>, name: &str) -> bool {
    let worded = name.starts_with("XML")
        || name.starts_with("JSON_")
        || name.ends_with("_REGEXPR")
        || matches!(
            name,
            "TO_NUMBER" | "TO_DATE" | "TO_TIMESTAMP" | "TO_BINARY_DOUBLE" | "TO_BINARY_FLOAT"
        );
    if !worded {
        return false;
    }
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_PAREN);
        p.done(m, ARG_LIST);
        return true;
    }
    while !p.at_end() && !p.at(R_PAREN) {
        if p.at_kws(&["ORDER", "BY"]) {
            // `JSON_ARRAYAGG(x ORDER BY y)`
            query::order_by(p);
        } else if p.at_kw("COLUMNS") {
            // `COLUMNS (id NUMBER PATH '$.id', ...)`, or XMLTABLE's
            // `COLUMNS id NUMBER PATH 'id', ...` to the end.
            p.bump_kw();
            while !p.at_end() && !p.at(R_PAREN) {
                p.bump_balanced();
            }
        } else if p.at(IDENT)
            && crate::lsp::sql::profile::contains(ARGUMENT_WORDS, p.text())
            && !matches!(p.nth(1), DOT | L_PAREN)
        {
            p.bump_kw();
            // A type after `RETURNING` or `AS`.
            if matches!(p.prev_text().to_ascii_uppercase().as_str(), "RETURNING") && matches!(p.current(), IDENT) {
                types::type_name(p);
            }
        } else if p.at(COMMA) {
            p.bump();
        } else if expr::expr(p).is_none() {
            p.recover("", |p| p.at(COMMA) || p.at(R_PAREN));
        }
    }
    p.leave();
    p.expect(R_PAREN, "`)`");
    p.done(m, ARG_LIST);
    true
}

// ---------------------------------------------------------------------------
// Code actions
// ---------------------------------------------------------------------------

/// A query's `WHERE ROWNUM <= n` written as `FETCH FIRST n ROWS ONLY`, and
/// its `FETCH FIRST n ROWS ONLY` written with `ROWNUM` for servers before
/// 12c (inside a subquery when the query is ordered, as `ROWNUM` counts
/// rows before they are sorted).
fn rownum_actions(statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let Some((query, at)) = actions::query_at(statement.tree, rel) else {
        return;
    };
    let text = statement.text;
    let ordered = child_at(query, at, ORDER_BY_CLAUSE).is_some();
    let fetch = child_at(query, at, FETCH_CLAUSE);
    let Some((core, core_at)) = actions::first_select(query, at) else {
        return;
    };
    let wheres = child_at(core, core_at, WHERE_CLAUSE);
    if let Some((fetch, fetch_at)) = fetch
        && let Some(count) = clause_count(fetch, fetch_at, text)
        && child_at(query, at, OFFSET_CLAUSE).is_none()
    {
        let fetch_range = model::trimmed(fetch, fetch_at);
        let cut = text[..fetch_range.start].trim_end().len()..fetch_range.end;
        let edits = if ordered {
            let range = model::trimmed(query, at);
            let inner = format!("{}{}", &text[range.start..cut.start], &text[cut.end..range.end]);
            vec![Edit {
                range: statement.doc(range),
                new_text: format!("SELECT * FROM ({inner}) WHERE ROWNUM <= {count}"),
            }]
        } else {
            let mut edits = vec![Edit {
                range: statement.doc(cut),
                new_text: String::new(),
            }];
            let condition = match wheres {
                Some((w, w_at)) => {
                    let end = model::trimmed(w, w_at).end;
                    let body = model::trimmed(w, w_at);
                    // `WHERE a OR b AND ROWNUM <= n` would bind wrongly:
                    // bracket a condition that holds an `OR`.
                    let words = &text[body.clone()];
                    if words.to_ascii_uppercase().contains(" OR ") {
                        let first = w
                            .children()
                            .iter()
                            .find(|c| matches!(c, Element::Node(_)))
                            .map(Element::len)
                            .unwrap_or(0);
                        let expr_start = end - first;
                        edits.push(Edit {
                            range: statement.doc(expr_start..expr_start),
                            new_text: "(".into(),
                        });
                        (end, format!(") AND ROWNUM <= {count}"))
                    } else {
                        (end, format!(" AND ROWNUM <= {count}"))
                    }
                }
                None => {
                    let from = child_at(core, core_at, FROM_CLAUSE).map(|(f, f_at)| model::trimmed(f, f_at).end);
                    let Some(end) = from else { return };
                    (end, format!(" WHERE ROWNUM <= {count}"))
                }
            };
            edits.push(Edit {
                range: statement.doc(condition.0..condition.0),
                new_text: condition.1,
            });
            edits
        };
        out.push(action("Write the limit with `ROWNUM`".into(), edits));
        return;
    }
    // `WHERE ROWNUM <= n` (or `< n`), alone or as the last `AND`.
    let Some((w, w_at)) = wheres else { return };
    if ordered || fetch.is_some() {
        return;
    }
    let Some((cut, count)) = rownum_condition(w, w_at, text) else {
        return;
    };
    let end = model::trimmed(query, at).end;
    out.push(action(
        "Write the limit as `FETCH FIRST`".into(),
        vec![
            Edit {
                range: statement.doc(cut),
                new_text: String::new(),
            },
            Edit {
                range: statement.doc(end..end),
                new_text: format!(" FETCH FIRST {count} ROWS ONLY"),
            },
        ],
    ));
}

/// In a `WHERE` that is `ROWNUM <= n` or ends `AND ROWNUM <= n`: the text
/// to cut and the row count.
fn rownum_condition(w: &Node, at: usize, text: &str) -> Option<(std::ops::Range<usize>, String)> {
    let tokens: Vec<_> = w.tokens(at).into_iter().filter(|t| !t.item.kind.is_trivia()).collect();
    let n = tokens.len();
    if n < 4 {
        return None;
    }
    let [rownum, op, count] = [&tokens[n - 3], &tokens[n - 2], &tokens[n - 1]];
    let words_ok = rownum.item.text.eq_ignore_ascii_case("ROWNUM")
        && matches!(&*op.item.text, "<=" | "<")
        && count.item.kind == SyntaxKind::NUMBER;
    if !words_ok {
        return None;
    }
    let limit: u64 = count.item.text.parse().ok()?;
    let limit = if &*op.item.text == "<" {
        limit.checked_sub(1)?
    } else {
        limit
    };
    let before = &tokens[n - 4];
    let cut_start = if n == 4 {
        // `WHERE ROWNUM <= n`: the whole clause, and the space before it.
        text[..before.start].trim_end().len()
    } else if before.item.text.eq_ignore_ascii_case("AND") {
        // `... AND ROWNUM <= n`, unless an `OR` binds around it.
        if tokens.iter().any(|t| t.item.text.eq_ignore_ascii_case("OR")) {
            return None;
        }
        text[..before.start].trim_end().len()
    } else {
        return None;
    };
    Some((cut_start..count.start + count.item.len(), limit.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q_strings_end_at_their_delimiter_and_a_quote() {
        assert_eq!(q_string("q'[it's]' x"), Some((SyntaxKind::STRING, 9)));
        assert_eq!(q_string("Q'{a}b}'"), Some((SyntaxKind::STRING, 8)));
        assert_eq!(q_string("nq'!x!'"), Some((SyntaxKind::STRING, 7)));
        assert_eq!(q_string("q'<a>'"), Some((SyntaxKind::STRING, 6)));
        assert_eq!(q_string("q'[open").map(|t| t.0), Some(SyntaxKind::UNTERMINATED));
        assert_eq!(q_string("quantity"), None);
        assert_eq!(q_string("q 'x'"), None);
    }

    #[test]
    fn binds_and_substitution_variables_are_parameters() {
        assert_eq!(token(":1 "), Some((PARAMETER, 2)));
        assert_eq!(token("&&dept "), Some((PARAMETER, 6)));
        assert_eq!(token("& x"), None);
    }
}
