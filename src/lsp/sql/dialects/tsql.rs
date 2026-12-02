//! T-SQL: SQL Server, Azure SQL, Fabric, Synapse and Dataverse.
//!
//! Names are quoted `[x]` (a `]` inside doubled) or `"x"`; `@x` is a
//! variable and `@@x` a global; `N'...'` is a Unicode string, `0x1F` binary
//! and `$1.50` money; `#t` and `##t` name temporary tables; a name may have
//! four parts or leave its schema to the default (`db..t`). Statements need
//! no `;` between them, and `GO` on a line of its own ends a batch. The
//! grammar adds `TOP`, `OFFSET ... FETCH`, `CROSS` and `OUTER APPLY`, join
//! and table hints, `PIVOT` and `UNPIVOT`, `OUTPUT`, `OPTION (...)`, `FOR
//! XML` and `FOR JSON`, `CONVERT(type, value)`, and procedural code:
//! `DECLARE`, `SET`, `IF ... ELSE`, `WHILE`, `BEGIN ... END`, `TRY ...
//! CATCH`, `EXEC`, `PRINT`, `RAISERROR`, `THROW`, cursors and labels.

use super::procedural::{self, Blocks};
use crate::lsp::service::{CodeAction, Query};
use crate::lsp::sql::actions::{self, action, child_at, clause_count, first_select, select_keyword_end};
use crate::lsp::sql::grammar::{self, expr, query, starts_query, types};
use crate::lsp::sql::model;
use crate::lsp::sql::parser::{Expected, P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax, push_token};
use crate::lsp::sql::service::Stmt;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme, Marker};
use crate::lsp::syntax::{Node, SyntaxKind};

pub static TSQL: Profile = Profile {
    id: "tsql",
    // SQL Server matches names by the database's collation, the same in
    // brackets or not.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: true,
        backtick_names: false,
        bracket_names: true,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: false,
        string_prefixes: &["N"],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: false,
            colon_name: false,
            at_name: true,
            colon_quoted: false,
            percent: false,
        },
        operators: &[
            "::", "!<", "!>", "<>", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "&=", "^=", "|=", "||",
        ],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: false,
        // Only after `OFFSET`, and `FETCH` also starts a cursor statement:
        // read by `clause`.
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
    clause_words: &["APPLY", "GO", "OFFSET", "OUTPUT", "THROW", "USING", "WINDOW"],
    types: TYPES,
    bare_functions: &[
        "CURRENT_DATE",
        "CURRENT_TIMESTAMP",
        "CURRENT_USER",
        "SESSION_USER",
        "SYSTEM_USER",
        "USER",
    ],
    pseudo_columns: &[
        "$action",
        "$edge_id",
        "$from_id",
        "$identity",
        "$node_id",
        "$rowguid",
        "$to_id",
        "identitycol",
        "rowguidcol",
    ],
    system_names: &["#", "information_schema", "master", "model", "msdb", "sys", "tempdb"],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Top,
        limit_forms: &[RowLimit::Top, RowLimit::Fetch],
        quote: ('[', ']'),
    },
    grammar: &TsqlGrammar,
};

/// SQL Server's reserved keywords.
const RESERVED: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "AUTHORIZATION",
    "BACKUP",
    "BEGIN",
    "BETWEEN",
    "BREAK",
    "BROWSE",
    "BULK",
    "BY",
    "CASCADE",
    "CASE",
    "CHECK",
    "CHECKPOINT",
    "CLOSE",
    "CLUSTERED",
    "COALESCE",
    "COLLATE",
    "COLUMN",
    "COMMIT",
    "COMPUTE",
    "CONSTRAINT",
    "CONTAINS",
    "CONTAINSTABLE",
    "CONTINUE",
    "CONVERT",
    "CREATE",
    "CROSS",
    "CURRENT",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "CURSOR",
    "DATABASE",
    "DBCC",
    "DEALLOCATE",
    "DECLARE",
    "DEFAULT",
    "DELETE",
    "DENY",
    "DESC",
    "DISK",
    "DISTINCT",
    "DISTRIBUTED",
    "DOUBLE",
    "DROP",
    "DUMP",
    "ELSE",
    "END",
    "ERRLVL",
    "ESCAPE",
    "EXCEPT",
    "EXEC",
    "EXECUTE",
    "EXISTS",
    "EXIT",
    "EXTERNAL",
    "FETCH",
    "FILE",
    "FILLFACTOR",
    "FOR",
    "FOREIGN",
    "FREETEXT",
    "FREETEXTTABLE",
    "FROM",
    "FULL",
    "FUNCTION",
    "GOTO",
    "GRANT",
    "GROUP",
    "HAVING",
    "HOLDLOCK",
    "IDENTITY",
    "IDENTITYCOL",
    "IDENTITY_INSERT",
    "IF",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "KEY",
    "KILL",
    "LEFT",
    "LIKE",
    "LINENO",
    "LOAD",
    "MERGE",
    "NATIONAL",
    "NOCHECK",
    "NONCLUSTERED",
    "NOT",
    "NULL",
    "NULLIF",
    "OF",
    "OFF",
    "OFFSETS",
    "ON",
    "OPEN",
    "OPENDATASOURCE",
    "OPENQUERY",
    "OPENROWSET",
    "OPENXML",
    "OPTION",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PERCENT",
    "PIVOT",
    "PLAN",
    "PRECISION",
    "PRIMARY",
    "PRINT",
    "PROC",
    "PROCEDURE",
    "PUBLIC",
    "RAISERROR",
    "READ",
    "READTEXT",
    "RECONFIGURE",
    "REFERENCES",
    "REPLICATION",
    "RESTORE",
    "RESTRICT",
    "RETURN",
    "REVERT",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROWCOUNT",
    "ROWGUIDCOL",
    "RULE",
    "SAVE",
    "SCHEMA",
    "SECURITYAUDIT",
    "SELECT",
    "SEMANTICKEYPHRASETABLE",
    "SEMANTICSIMILARITYDETAILSTABLE",
    "SEMANTICSIMILARITYTABLE",
    "SESSION_USER",
    "SET",
    "SETUSER",
    "SHUTDOWN",
    "SOME",
    "STATISTICS",
    "SYSTEM_USER",
    "TABLE",
    "TABLESAMPLE",
    "TEXTSIZE",
    "THEN",
    "TO",
    "TOP",
    "TRAN",
    "TRANSACTION",
    "TRIGGER",
    "TRUNCATE",
    "TRY_CONVERT",
    "TSEQUAL",
    "UNION",
    "UNIQUE",
    "UNPIVOT",
    "UPDATE",
    "UPDATETEXT",
    "USE",
    "USER",
    "VALUES",
    "VARYING",
    "VIEW",
    "WAITFOR",
    "WHEN",
    "WHERE",
    "WHILE",
    "WITH",
    "WRITETEXT",
];

const TYPES: &[&str] = &[
    "BIGINT",
    "BINARY",
    "BIT",
    "CHAR",
    "CURSOR",
    "DATE",
    "DATETIME",
    "DATETIME2",
    "DATETIMEOFFSET",
    "DECIMAL",
    "FLOAT",
    "GEOGRAPHY",
    "GEOMETRY",
    "HIERARCHYID",
    "IMAGE",
    "INT",
    "JSON",
    "MONEY",
    "NCHAR",
    "NTEXT",
    "NUMERIC",
    "NVARCHAR",
    "REAL",
    "ROWVERSION",
    "SMALLDATETIME",
    "SMALLINT",
    "SMALLMONEY",
    "SQL_VARIANT",
    "SYSNAME",
    "TABLE",
    "TEXT",
    "TIME",
    "TINYINT",
    "UNIQUEIDENTIFIER",
    "VARBINARY",
    "VARCHAR",
    "XML",
];

/// The options `SET` takes.
const SETTINGS: &[&str] = &[
    "ANSI_NULLS",
    "ANSI_PADDING",
    "ANSI_WARNINGS",
    "ARITHABORT",
    "CONCAT_NULL_YIELDS_NULL",
    "CONTEXT_INFO",
    "DATEFIRST",
    "DATEFORMAT",
    "DEADLOCK_PRIORITY",
    "FMTONLY",
    "IDENTITY_INSERT",
    "IMPLICIT_TRANSACTIONS",
    "LANGUAGE",
    "LOCK_TIMEOUT",
    "NOCOUNT",
    "NOEXEC",
    "NUMERIC_ROUNDABORT",
    "PARSEONLY",
    "QUERY_GOVERNOR_COST_LIMIT",
    "QUOTED_IDENTIFIER",
    "ROWCOUNT",
    "SHOWPLAN_ALL",
    "SHOWPLAN_TEXT",
    "SHOWPLAN_XML",
    "STATISTICS IO",
    "STATISTICS PROFILE",
    "STATISTICS TIME",
    "STATISTICS XML",
    "TEXTSIZE",
    "TRANSACTION ISOLATION LEVEL",
    "XACT_ABORT",
];

/// What a statement may start with, offered where one may start.
const STATEMENTS: &[&str] = &[
    "BEGIN",
    "BREAK",
    "CLOSE",
    "COMMIT",
    "CONTINUE",
    "DEALLOCATE",
    "DECLARE",
    "DELETE",
    "ELSE",
    "END",
    "EXEC",
    "FETCH",
    "GO",
    "GOTO",
    "IF",
    "INSERT",
    "MERGE",
    "OPEN",
    "PRINT",
    "RAISERROR",
    "RETURN",
    "ROLLBACK",
    "SAVE",
    "SELECT",
    "SET",
    "THROW",
    "TRUNCATE",
    "UPDATE",
    "USE",
    "WAITFOR",
    "WHILE",
    "WITH",
];

/// Statements that start with one of these words, whatever follows.
const STARTS: &[&str] = &[
    "BACKUP",
    "BEGIN",
    "BREAK",
    "BULK",
    "CHECKPOINT",
    "CLOSE",
    "COMMIT",
    "CONTINUE",
    "DBCC",
    "DEALLOCATE",
    "DECLARE",
    "DELETE",
    "DENY",
    "ELSE",
    "END",
    "EXEC",
    "EXECUTE",
    "GOTO",
    "GRANT",
    "IF",
    "INSERT",
    "KILL",
    "MERGE",
    "OPEN",
    "PRINT",
    "RAISERROR",
    "READTEXT",
    "RECONFIGURE",
    "RESTORE",
    "RETURN",
    "REVERT",
    "REVOKE",
    "ROLLBACK",
    "SAVE",
    "SELECT",
    "SETUSER",
    "SHUTDOWN",
    "THROW",
    "UPDATE",
    "UPDATETEXT",
    "USE",
    "WAITFOR",
    "WHILE",
    "WRITETEXT",
];

/// What `CREATE`, `ALTER` and `DROP` name when they start a statement.
const OBJECTS: &[&str] = &[
    "AGGREGATE",
    "APPLICATION",
    "ASSEMBLY",
    "CERTIFICATE",
    "CLUSTERED",
    "COLUMNSTORE",
    "CREDENTIAL",
    "DATABASE",
    "DEFAULT",
    "EVENT",
    "EXTERNAL",
    "FULLTEXT",
    "FUNCTION",
    "INDEX",
    "LOGIN",
    "MASTER",
    "NONCLUSTERED",
    "OR",
    "PARTITION",
    "PRIMARY",
    "PROC",
    "PROCEDURE",
    "ROLE",
    "RULE",
    "SCHEMA",
    "SECURITY",
    "SEQUENCE",
    "SERVER",
    "SPATIAL",
    "STATISTICS",
    "SYNONYM",
    "TABLE",
    "TRIGGER",
    "TYPE",
    "UNIQUE",
    "USER",
    "VIEW",
    "XML",
];

/// Words after which a word for reading or changing data is what a
/// statement acts on, not a new statement (`ON DELETE`, `AFTER INSERT`,
/// `INSTEAD OF UPDATE`, `WITH EXECUTE AS`).
const NOT_AFTER: &[&str] = &[",", "AFTER", "DENY", "FOR", "GRANT", "OF", "ON", "REVOKE", "WITH"];

const BLOCKS: Blocks = Blocks {
    after_begin: &[&["TRY"], &["CATCH"]],
    exception: false,
    after_end: &["TRY", "CATCH", "CONVERSATION"],
    end_name: false,
};

pub struct TsqlGrammar;

impl Grammar for TsqlGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        statement(p)
    }

    fn bare_name(&self, name: &str) -> Option<bool> {
        // A temporary table's `#recent` and `##shared`; `$`, `#` and `@`
        // may follow the first letter. Names compare in any case under
        // most collations, so case never calls for brackets.
        let rest = name
            .strip_prefix("##")
            .or_else(|| name.strip_prefix('#'))
            .unwrap_or(name);
        Some(crate::lsp::sql::profile::plain_name(rest, "$#@") && !TSQL.is_reserved(name))
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        top(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        site == Site::QueryEnd && query_end(p)
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        table_suffix(p)
    }

    fn table(&self, p: &mut P<'_>) -> bool {
        // `FROM @doc.nodes('/orders/order') AS o(x)`, and a column's
        // `.nodes(...)` after `CROSS APPLY`: an XML method's rows.
        let method = p.nth(1) == DOT && nodes_call_ahead(p);
        if method {
            expr::expr(p);
        }
        method
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        join(p)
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

    fn code_actions(&self, _q: &Query<'_>, statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
        limit_actions(statement, rel, out);
    }
}

/// Whether a name path here ends in a call of `nodes` (`@x.nodes(`,
/// `t.col.nodes(`).
fn nodes_call_ahead(p: &P<'_>) -> bool {
    let mut n = 0;
    while matches!(p.nth(n), PARAMETER | IDENT | SyntaxKind::QUOTED_NAME) && p.nth(n + 1) == DOT {
        n += 2;
    }
    p.nth_kw(n, "nodes") && p.nth(n + 1) == L_PAREN
}

// ---------------------------------------------------------------------------
// Lexing
// ---------------------------------------------------------------------------

/// `#temp` and `##global` names, `[bracketed]` names with `]]` inside,
/// money (`$1.50`), and `$action` and its kin.
fn token(rest: &str) -> Option<(SyntaxKind, usize)> {
    let bytes = rest.as_bytes();
    match bytes[0] {
        b'#' => {
            let hashes = bytes.iter().take_while(|b| **b == b'#').count();
            let word = name_len(&rest[hashes..]);
            (word > 0 && hashes <= 2).then_some((IDENT, hashes + word))
        }
        b'[' => {
            let mut i = 1;
            while i < bytes.len() {
                if bytes[i] == b']' {
                    if bytes.get(i + 1) == Some(&b']') {
                        i += 2;
                        continue;
                    }
                    return Some((SyntaxKind::QUOTED_NAME, i + 1));
                }
                i += 1;
            }
            Some((SyntaxKind::UNTERMINATED, rest.len()))
        }
        b'$' => {
            let next = bytes.get(1).copied().unwrap_or(0);
            if next.is_ascii_digit() || (next == b'.' && bytes.get(2).is_some_and(u8::is_ascii_digit)) {
                let digits = rest[1..]
                    .bytes()
                    .take_while(|b| b.is_ascii_digit() || *b == b'.')
                    .count();
                return Some((SyntaxKind::NUMBER, 1 + digits));
            }
            let word = name_len(&rest[1..]);
            (word > 0 && next.is_ascii_alphabetic()).then_some((IDENT, 1 + word))
        }
        _ => None,
    }
}

/// The length of the T-SQL name at the start of `text`: letters, digits,
/// `_`, `@`, `#` and `$`.
fn name_len(text: &str) -> usize {
    text.char_indices()
        .find(|&(_, c)| !(c.is_alphanumeric() || matches!(c, '_' | '@' | '#' | '$')))
        .map_or(text.len(), |(at, _)| at)
}

// ---------------------------------------------------------------------------
// Statements
// ---------------------------------------------------------------------------

/// Whether a new statement starts here with no `;` before it.
fn ends_statement(p: &P<'_>) -> bool {
    if p.at_cursor() {
        // On a new line after a statement, the statements are offered too.
        if p.starts_line(0) {
            p.at_any_kw(STATEMENTS);
        }
        return false;
    }
    if p.current() != IDENT {
        return false;
    }
    let prev = p.prev_text();
    let object = ["DELETE", "EXEC", "EXECUTE", "INSERT", "SELECT", "UPDATE"]
        .iter()
        .any(|w| p.nth_kw(0, w));
    if object && NOT_AFTER.iter().any(|w| prev.eq_ignore_ascii_case(w)) {
        return false;
    }
    if STARTS.iter().any(|w| p.nth_kw(0, w)) {
        return true;
    }
    if p.nth_kw(0, "GO") {
        return p.starts_line(0);
    }
    if p.nth_kw(0, "SET") {
        return matches!(p.nth(1), PARAMETER | IDENT);
    }
    if p.nth_kw(0, "WITH") {
        return starts_query(p, 0);
    }
    if p.nth_kw(0, "CREATE") || p.nth_kw(0, "ALTER") || p.nth_kw(0, "DROP") {
        return OBJECTS.iter().any(|w| p.nth_kw(1, w));
    }
    if p.nth_kw(0, "TRUNCATE") {
        return p.nth_kw(1, "TABLE");
    }
    if p.nth_kw(0, "FETCH") {
        return !p.nth_kw(1, "FIRST") || p.nth_kw(2, "FROM");
    }
    if p.nth_kw(0, "ENABLE") || p.nth_kw(0, "DISABLE") {
        return p.nth_kw(1, "TRIGGER");
    }
    // A label: `retry:`.
    p.nth_op(1, ":")
}

fn statement(p: &mut P<'_>) -> bool {
    if p.at_cursor() {
        p.at_any_kw(STATEMENTS);
        return false;
    }
    if p.current() != IDENT {
        return false;
    }
    if p.nth_kw(0, "GO") && p.starts_line(0) {
        go(p);
        return true;
    }
    if procedural::label(p) {
        return true;
    }
    let word = p.text().to_ascii_uppercase();
    match word.as_str() {
        "BEGIN" => begin(p),
        "END" => procedural::stray_end(p, BLOCKS.after_end, false),
        "ELSE" => {
            let m = p.start();
            p.bump_kw();
            procedural::one_statement(p);
            p.done(m, CONTROL_STMT);
        }
        "IF" | "WHILE" => condition(p),
        "DECLARE" => declare(p),
        "SET" if matches!(p.nth(1), PARAMETER | IDENT | SyntaxKind::EOF) => set(p),
        "PRINT" => {
            let m = p.start();
            p.bump_kw();
            expr::expr(p);
            p.done(m, CALL_STMT);
        }
        "RAISERROR" => raiserror(p),
        "THROW" => throw(p),
        "RETURN" | "BREAK" | "CONTINUE" | "GOTO" | "WAITFOR" => flow(p),
        "EXEC" | "EXECUTE" => {
            let m = p.start();
            exec(p, m);
        }
        "INSERT" => {
            let m = p.start();
            insert(p, m);
        }
        "UPDATE" if !p.nth_kw(1, "STATISTICS") => {
            let m = p.start();
            update(p, m);
        }
        "DELETE" => {
            let m = p.start();
            delete(p, m);
        }
        "MERGE" => {
            let m = p.start();
            merge(p, m);
        }
        "WITH" if starts_query(p, 0) => with(p),
        "CREATE" | "ALTER" if routine_ahead(p) => routine(p),
        "CREATE" | "ALTER" if p.nth_kw(if p.nth_kw(1, "OR") { 3 } else { 1 }, "VIEW") => view(p),
        "GRANT" | "DENY" | "REVOKE" => permissions(p),
        "OPEN" | "CLOSE" | "DEALLOCATE" => cursor_statement(p),
        "FETCH" => fetch_cursor(p),
        "COMMIT" | "ROLLBACK" | "SAVE" => transaction(p),
        "USE" => {
            let m = p.start();
            p.bump_kw();
            if !grammar::object_path(p, Role::Schema) {
                p.error(format!("expected a database, found {}", p.describe()));
            }
            p.done(m, USE_STMT);
        }
        _ => return false,
    }
    true
}

/// `GO [count]` on a line of its own.
fn go(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at(SyntaxKind::NUMBER) && !p.starts_line(0) {
        p.bump();
    }
    p.done(m, BATCH_SEPARATOR);
}

/// `BEGIN ... END`, `BEGIN TRY`, `BEGIN CATCH`, or `BEGIN TRAN[SACTION]`.
fn begin(p: &mut P<'_>) {
    let transaction = ["TRAN", "TRANSACTION", "DISTRIBUTED"].iter().any(|w| p.nth_kw(1, w));
    if transaction {
        let m = p.start();
        p.bump_kw();
        p.eat_kw("DISTRIBUTED");
        if p.at_kw("TRAN") || p.at_kw("TRANSACTION") {
            p.bump_kw();
        }
        transaction_name(p);
        if p.at_kws(&["WITH", "MARK"]) {
            p.bump_kw();
            p.bump_kw();
            p.eat(SyntaxKind::STRING);
        }
        p.done(m, TRANSACTION_STMT);
        return;
    }
    if p.nth_kw(1, "DIALOG") || p.nth_kw(1, "CONVERSATION") {
        let m = p.start();
        grammar::other::words(p, m, OTHER_STMT);
        return;
    }
    procedural::block(p, None, &BLOCKS);
}

/// The name of a transaction or savepoint, on the line of its statement.
fn transaction_name(p: &mut P<'_>) {
    if p.at_end() || p.starts_line(0) || ends_statement(p) {
        return;
    }
    if p.at(PARAMETER) {
        p.bump();
    } else if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) {
        p.name(Role::NewName);
    }
}

/// `COMMIT [TRAN] [name]`, `ROLLBACK [TRAN] [name]`, `SAVE TRAN name`.
fn transaction(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_any_kw(&["TRAN", "TRANSACTION", "WORK"]) {
        p.bump_kw();
    }
    transaction_name(p);
    if p.at_kw("WITH") && p.nth(1) == L_PAREN {
        // `COMMIT WITH (DELAYED_DURABILITY = ON)`
        p.bump_kw();
        p.bump_balanced();
    }
    p.done(m, TRANSACTION_STMT);
}

/// `IF condition statement [ELSE statement]` or `WHILE condition
/// statement`.
fn condition(p: &mut P<'_>) {
    let m = p.start();
    let is_if = p.nth_kw(0, "IF");
    p.bump_kw();
    expr::expr(p);
    procedural::one_statement(p);
    if is_if && p.at_kw("ELSE") {
        p.bump_kw();
        procedural::one_statement(p);
    }
    p.done(m, CONTROL_STMT);
}

/// `RETURN [value]`, `BREAK`, `CONTINUE`, `GOTO label`, `WAITFOR DELAY
/// 'time'`.
fn flow(p: &mut P<'_>) {
    let m = p.start();
    let word = p.text().to_ascii_uppercase();
    p.bump_kw();
    match word.as_str() {
        "RETURN" => {
            if !p.at_end() && !ends_statement(p) {
                expr::expr(p);
            }
        }
        "GOTO" => {
            p.expect_name(Role::NewName, "a label");
        }
        "WAITFOR" => {
            if p.at_any_kw(&["DELAY", "TIME"]) {
                p.bump_kw();
                expr::expr(p);
            } else if p.at(L_PAREN) {
                p.bump_balanced();
                if p.eat(COMMA) && p.eat_kw("TIMEOUT") {
                    expr::expr(p);
                }
            }
        }
        _ => {}
    }
    p.done(m, CONTROL_STMT);
}

/// `RAISERROR (message, severity, state [, argument ...]) [WITH option,
/// ...]`.
fn raiserror(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at(L_PAREN) {
        expr::paren(p);
    } else if !p.at_end() {
        // The old form: `RAISERROR 50001 'message'`.
        expr::expr(p);
        if p.at(SyntaxKind::STRING) {
            p.bump();
        }
    }
    if p.eat_kw("WITH") {
        loop {
            if p.at_any_kw(&["LOG", "NOWAIT", "SETERROR"]) {
                p.bump_kw();
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    p.done(m, CALL_STMT);
}

/// `THROW` (again, in a `CATCH`) or `THROW number, message, state`.
fn throw(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if !p.at_end() && !p.starts_line(0) && !ends_statement(p) {
        loop {
            expr::expr(p);
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    p.done(m, CALL_STMT);
}

/// `DECLARE @v type [= value], @t TABLE (...), c CURSOR ... FOR query`.
fn declare(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    loop {
        if p.at(PARAMETER) {
            procedural::variable(p);
            if p.at_kw("AS") {
                p.bump_kw();
            }
            if p.at_kw("CURSOR") && !["FOR", "LOCAL", "GLOBAL", "SCROLL"].iter().any(|w| p.nth_kw(1, w)) {
                p.bump_kw();
            } else {
                procedural::declaration_rest(p);
            }
        } else if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) {
            procedural::variable(p);
            procedural::cursor_rest(p);
        } else {
            if p.at_cursor() {
                p.expecting(Expected::Name(Role::NewName));
            } else {
                p.error(format!("expected a variable, found {}", p.describe()));
            }
            break;
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(m, DECLARE_STMT);
}

/// `SET @v = value` (or `+=`, ...), `SET option[, option] {ON | OFF |
/// value}`, `SET TRANSACTION ISOLATION LEVEL ...`, `SET IDENTITY_INSERT t
/// ON`.
fn set(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_cursor() {
        p.expecting(Expected::Name(Role::Setting));
    }
    if p.at(PARAMETER) {
        p.bump();
        // `SET @x.method(...)`, rare, is read as an expression.
        let assign = ["=", "+=", "-=", "*=", "/=", "%=", "&=", "^=", "|="];
        if assign.iter().any(|op| p.at_op(op)) {
            p.bump();
            if p.at_kw("CURSOR") {
                procedural::cursor_rest(p);
            } else {
                expr::expr(p);
            }
        } else if p.at(DOT) {
            expr::expr(p);
        } else {
            p.error(format!("expected `=`, found {}", p.describe()));
        }
    } else if p.at_kws(&["TRANSACTION", "ISOLATION", "LEVEL"]) {
        for _ in 0..3 {
            p.bump_kw();
        }
        if p.at_any_kw(&["READ", "REPEATABLE"]) {
            p.bump_kw();
            if p.at_any_kw(&["UNCOMMITTED", "COMMITTED", "READ"]) {
                p.bump_kw();
            }
        } else if p.at_any_kw(&["SNAPSHOT", "SERIALIZABLE"]) {
            p.bump_kw();
        } else {
            p.error(format!("expected an isolation level, found {}", p.describe()));
        }
    } else if p.at_kw("IDENTITY_INSERT") {
        p.bump_kw();
        grammar::object_path(p, Role::Table);
        on_off(p);
    } else {
        loop {
            if !matches!(p.current(), IDENT) || p.at_kw("ON") || p.at_kw("OFF") {
                break;
            }
            let two_words = p.nth_kw(0, "STATISTICS");
            p.bump_as(IDENT);
            if two_words && p.at(IDENT) && !p.at_kw("ON") && !p.at_kw("OFF") {
                p.bump_as(IDENT);
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        if !on_off(p) && !p.at_end() && !ends_statement(p) {
            // `SET DATEFORMAT dmy`, `SET DEADLOCK_PRIORITY -5`.
            if p.at_op("-") {
                p.bump();
            }
            p.bump_token();
        }
    }
    p.done(m, SET_STMT);
}

fn on_off(p: &mut P<'_>) -> bool {
    if p.at_kw("ON") || p.at_kw("OFF") {
        p.bump_kw();
        return true;
    }
    false
}

/// `EXEC [@status =] procedure [argument, ...]`, `EXEC ('text')`, `EXEC
/// AS USER = 'name'`, into `m`.
fn exec(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    if p.at_kw("AS") {
        p.bump_kw();
        grammar::other::words_until(p, |_| false);
        p.done(m, OTHER_STMT);
        return;
    }
    if p.at(L_PAREN) {
        expr::paren(p);
        if p.eat_kw("AT") {
            p.name(Role::NewName);
        }
        p.done(m, CALL_STMT);
        return;
    }
    if p.at(PARAMETER) && p.nth_op(1, "=") {
        p.bump();
        p.bump();
    }
    if p.at(PARAMETER) {
        p.bump();
    } else if !grammar::object_path(p, Role::Function) {
        p.error(format!("expected a procedure, found {}", p.describe()));
    }
    // `proc;1`, a numbered procedure, is rare enough to leave out.
    if !p.at_end() && !p.starts_line(0) && !ends_statement(p) || p.at(PARAMETER) {
        loop {
            argument(p);
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    if p.at_kw("WITH") && !starts_query(p, 0) {
        p.bump_kw();
        grammar::other::words_until(p, |_| false);
    }
    p.done(m, CALL_STMT);
}

/// One argument of `EXEC`: `[@name =] value [OUTPUT]` or `DEFAULT`.
fn argument(p: &mut P<'_>) {
    if p.at(PARAMETER) && p.nth_op(1, "=") {
        p.bump();
        p.bump();
    }
    if !p.eat_kw("DEFAULT") {
        expr::expr(p);
    }
    if p.at_any_kw(&["OUTPUT", "OUT", "READONLY"]) {
        p.bump_kw();
    }
}

// ---------------------------------------------------------------------------
// Queries and data
// ---------------------------------------------------------------------------

/// `TOP (n) [PERCENT] [WITH TIES]` or `TOP n ...`, as `TOP_CLAUSE`.
fn top(p: &mut P<'_>) -> bool {
    if !p.at_kw("TOP") || !matches!(p.nth(1), SyntaxKind::NUMBER | L_PAREN | PARAMETER) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.at(L_PAREN) {
        expr::paren(p);
    } else {
        p.bump();
    }
    p.eat_kw("PERCENT");
    p.eat_kws(&["WITH", "TIES"]);
    p.done(m, TOP_CLAUSE);
    true
}

/// `OPTION (...)`, `FOR XML ...`, `FOR JSON ...`, `FOR BROWSE`, and the
/// `FETCH` after `OFFSET`.
fn query_end(p: &mut P<'_>) -> bool {
    if p.at_kw("OPTION") && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_kw();
        p.bump_balanced();
        p.done(m, DIALECT_CLAUSE);
        return true;
    }
    if p.nth_kw(0, "FOR") && (p.nth_kw(1, "XML") || p.nth_kw(1, "JSON") || p.nth_kw(1, "BROWSE")) {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        // `PATH('row'), TYPE, ROOT('rows'), ELEMENTS XSINIL`
        while matches!(p.current(), IDENT) {
            p.bump_kw();
            if p.at(L_PAREN) {
                p.bump_balanced();
            }
            while p.at(IDENT) && !p.at_kw("OPTION") && !p.at_kw("FOR") && !ends_statement(p) {
                p.bump_kw();
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        p.done(m, DIALECT_CLAUSE);
        return true;
    }
    if p.at_kw("FETCH") && (p.nth_kw(1, "FIRST") || p.nth_kw(1, "NEXT")) && !p.nth_kw(2, "FROM") {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        if !p.at_kw("ROW") && !p.at_kw("ROWS") {
            expr::expr(p);
            p.eat_kw("PERCENT");
        }
        if p.at_any_kw(&["ROW", "ROWS"]) {
            p.bump_kw();
        } else {
            p.error("expected `ROWS`");
        }
        if !p.eat_kw("ONLY") && !p.eat_kws(&["WITH", "TIES"]) {
            p.error("expected `ONLY`");
        }
        p.done(m, FETCH_CLAUSE);
        return true;
    }
    false
}

/// The hints a table may take (`WITH (NOLOCK)`, the old `(NOLOCK)`),
/// `PIVOT (...)`, `UNPIVOT (...)` and `FOR SYSTEM_TIME ...`.
fn table_suffix(p: &mut P<'_>) -> bool {
    if p.at_kw("WITH") && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_kw();
        p.bump_balanced();
        p.done(m, OPTIONS);
        return true;
    }
    if p.at(L_PAREN) && HINTS.iter().any(|h| p.nth_kw(1, h)) {
        let m = p.start();
        p.bump_balanced();
        p.done(m, OPTIONS);
        return true;
    }
    if super::duckdb::pivot(p) {
        // The pivoted rows are a table of their own, with their own name.
        query::alias(p, true);
        return true;
    }
    if p.nth_kw(0, "FOR") && p.nth_kw(1, "SYSTEM_TIME") {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        if p.at_kws(&["AS", "OF"]) {
            p.bump_kw();
            p.bump_kw();
            expr::expr(p);
        } else if p.at_kw("FROM") {
            p.bump_kw();
            expr::expr_bp(p, expr::power::ADD);
            p.expect_kw("TO");
            expr::expr_bp(p, expr::power::ADD);
        } else if p.at_kw("BETWEEN") {
            p.bump_kw();
            let was = p.no_and;
            p.no_and = true;
            expr::expr(p);
            p.no_and = was;
            p.expect_kw("AND");
            expr::expr(p);
        } else if p.at_kws(&["CONTAINED", "IN"]) {
            p.bump_kw();
            p.bump_kw();
            expr::paren(p);
        } else {
            p.eat_kw("ALL");
        }
        p.done(m, OPTIONS);
        return true;
    }
    false
}

/// Table hints, as the old form without `WITH` names them.
const HINTS: &[&str] = &[
    "FORCESCAN",
    "FORCESEEK",
    "HOLDLOCK",
    "INDEX",
    "NOEXPAND",
    "NOLOCK",
    "NOWAIT",
    "PAGLOCK",
    "READCOMMITTED",
    "READCOMMITTEDLOCK",
    "READPAST",
    "READUNCOMMITTED",
    "REPEATABLEREAD",
    "ROWLOCK",
    "SERIALIZABLE",
    "SNAPSHOT",
    "TABLOCK",
    "TABLOCKX",
    "UPDLOCK",
    "XLOCK",
];

/// `CROSS APPLY` and `OUTER APPLY` (SQL Server, Oracle 12c and later).
pub fn apply_join(p: &mut P<'_>) -> bool {
    if !(p.nth_kw(0, "CROSS") || p.nth_kw(0, "OUTER")) || !p.nth_kw(1, "APPLY") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    query::table_ref(p);
    p.done(m, JOIN_CLAUSE);
    true
}

/// `CROSS APPLY`, `OUTER APPLY`, and joins with a hint (`INNER HASH
/// JOIN`).
fn join(p: &mut P<'_>) -> bool {
    if apply_join(p) {
        return true;
    }
    let hinted =
        |n: usize| ["LOOP", "HASH", "MERGE", "REMOTE"].iter().any(|h| p.nth_kw(n, h)) && p.nth_kw(n + 1, "JOIN");
    let at = if p.nth_kw(0, "INNER") {
        1
    } else if ["LEFT", "RIGHT", "FULL"].iter().any(|w| p.nth_kw(0, w)) {
        if p.nth_kw(1, "OUTER") { 2 } else { 1 }
    } else {
        return false;
    };
    if !hinted(at) {
        return false;
    }
    let m = p.start();
    for _ in 0..at + 2 {
        p.bump_kw();
    }
    query::table_ref(p);
    query::join_condition(p);
    p.done(m, JOIN_CLAUSE);
    true
}

/// `NEXT VALUE FOR sequence [OVER (ORDER BY ...)]`.
fn primary(p: &mut P<'_>) -> Option<CompletedMarker> {
    if p.nth_kw(0, "NEXT") && p.nth_kw(1, "VALUE") && p.nth_kw(2, "FOR") {
        let m = p.start();
        for _ in 0..3 {
            p.bump_kw();
        }
        grammar::object_path(p, Role::NewName);
        if p.at_kw("OVER") && p.nth(1) == L_PAREN {
            p.bump_kw();
            expr::window_spec(p);
        }
        return Some(p.done(m, CALL_EXPR));
    }
    None
}

/// Calls whose arguments read their own way: `CONVERT(type, value
/// [, style])`, `PARSE(text AS type [USING culture])`, the date part first
/// of `DATEADD` and its kin, and the provider text of `OPENROWSET`.
fn arguments(p: &mut P<'_>, name: &str) -> bool {
    match name {
        "CONVERT" | "TRY_CONVERT" => {
            let m = p.start();
            p.bump();
            types::expect_type(p);
            rest_of_arguments(p, m)
        }
        "PARSE" | "TRY_PARSE" => {
            let m = p.start();
            p.bump();
            expr::expr(p);
            if p.expect_kw("AS") {
                types::expect_type(p);
            }
            if p.eat_kw("USING") {
                expr::expr(p);
            }
            p.expect(R_PAREN, "`)`");
            p.done(m, ARG_LIST);
            true
        }
        "DATEADD" | "DATEDIFF" | "DATEDIFF_BIG" | "DATEPART" | "DATENAME" | "DATETRUNC" | "DATE_BUCKET" => {
            if !matches!(p.nth(1), IDENT) || p.nth(2) != COMMA {
                return false;
            }
            let m = p.start();
            p.bump();
            // The date part (`day`, `dd`, `mi`): a word, not a column.
            p.bump_kw();
            rest_of_arguments(p, m)
        }
        "OPENROWSET" | "OPENQUERY" | "OPENDATASOURCE" | "OPENXML" => {
            let m = p.start();
            p.bump_balanced();
            p.done(m, ARG_LIST);
            true
        }
        _ => false,
    }
}

/// `, argument, ... )` after the first of a call, into the `ARG_LIST` `m`.
fn rest_of_arguments(p: &mut P<'_>, m: Marker) -> bool {
    while p.eat(COMMA) {
        expr::expr(p);
    }
    if !p.at(R_PAREN) && !p.at_end() {
        p.recover(format!("expected `,` or `)`, found {}", p.describe()), |p| {
            p.at(R_PAREN)
        });
    }
    p.expect(R_PAREN, "`)`");
    p.done(m, ARG_LIST);
    true
}

/// `WITH name AS (...), ...` and the statement it belongs to.
fn with(p: &mut P<'_>) {
    let m = p.start();
    query::with_clause(p);
    if p.at_kw("INSERT") {
        insert(p, m);
    } else if p.at_kw("UPDATE") {
        update(p, m);
    } else if p.at_kw("DELETE") {
        delete(p, m);
    } else if p.at_kw("MERGE") {
        merge(p, m);
    } else {
        query::query_rest(p, m);
    }
}

/// The table a statement writes: a name or a table variable, with its
/// hints, as `TABLE_REF`.
fn target(p: &mut P<'_>, alias: bool) {
    let m = p.start();
    if p.at(PARAMETER) {
        p.bump();
    } else if !grammar::object_path(p, Role::Table) {
        p.error(format!("expected a table, found {}", p.describe()));
    }
    table_suffix(p);
    if alias {
        query::alias(p, false);
        table_suffix(p);
    }
    p.done(m, TABLE_REF);
}

/// `INSERT [TOP (n)] [INTO] t [(columns)] [OUTPUT ...] {VALUES ... |
/// query | EXEC ... | DEFAULT VALUES}`.
fn insert(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    top(p);
    p.eat_kw("INTO");
    target(p, false);
    procedural::maybe_columns(p, Role::TargetColumn);
    output(p);
    if p.at_kws(&["DEFAULT", "VALUES"]) {
        p.bump_kw();
        p.bump_kw();
    } else if p.at_kw("VALUES") {
        query::values(p);
    } else if starts_query(p, 0) {
        query::query(p);
    } else if p.at_kw("EXEC") || p.at_kw("EXECUTE") {
        let call = p.start();
        exec(p, call);
    } else {
        p.error(format!("expected `VALUES` or a query, found {}", p.describe()));
    }
    option(p);
    p.done(m, INSERT_STMT);
}

/// `UPDATE [TOP (n)] t SET ... [OUTPUT ...] [FROM ...] [WHERE ...]
/// [OPTION (...)]`.
fn update(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    top(p);
    target(p, false);
    if p.at_kw("SET") {
        set_clause(p);
    } else {
        p.error(format!("expected `SET`, found {}", p.describe()));
    }
    output(p);
    if p.at_kw("FROM") {
        query::from_clause(p);
    }
    where_clause(p);
    option(p);
    p.done(m, UPDATE_STMT);
}

/// `DELETE [TOP (n)] [FROM] t [OUTPUT ...] [FROM ...] [WHERE ...]
/// [OPTION (...)]`.
fn delete(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    top(p);
    p.eat_kw("FROM");
    target(p, false);
    output(p);
    if p.at_kw("FROM") {
        query::from_clause(p);
    }
    where_clause(p);
    option(p);
    p.done(m, DELETE_STMT);
}

/// `MERGE [TOP (n)] [INTO] t [AS x] USING source ON condition WHEN ...
/// [OUTPUT ...] [OPTION (...)]`.
fn merge(p: &mut P<'_>, m: Marker) {
    p.bump_kw();
    top(p);
    p.eat_kw("INTO");
    target(p, true);
    if p.at_kw("USING") {
        let u = p.start();
        p.bump_kw();
        query::table_ref(p);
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
        if p.at_kws(&["BY", "TARGET"]) || p.at_kws(&["BY", "SOURCE"]) {
            p.bump_kw();
            p.bump_kw();
        }
        if p.eat_kw("AND") {
            expr::expr(p);
        }
        if p.expect_kw("THEN") {
            if p.at_kw("UPDATE") {
                p.bump_kw();
                if p.at_kw("SET") {
                    set_clause(p);
                } else {
                    p.error("expected `SET`");
                }
            } else if p.eat_kw("DELETE") {
            } else if p.at_kw("INSERT") {
                p.bump_kw();
                procedural::maybe_columns(p, Role::TargetColumn);
                if p.at_kws(&["DEFAULT", "VALUES"]) {
                    p.bump_kw();
                    p.bump_kw();
                } else if p.at_kw("VALUES") {
                    query::values(p);
                }
            } else {
                p.error("expected `UPDATE`, `DELETE` or `INSERT`");
            }
        }
        p.done(w, MERGE_WHEN);
    }
    output(p);
    option(p);
    p.done(m, MERGE_STMT);
}

/// `SET column = value, @v = column = value, column += value, ...`
fn set_clause(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    loop {
        let a = p.start();
        if p.at(PARAMETER) {
            p.bump();
        } else if p.at_any_name(Role::TargetColumn) {
            let column = p.start();
            p.any_name(Role::TargetColumn);
            while p.at(DOT) {
                p.bump();
                if !p.member(Role::TargetColumn) {
                    break;
                }
            }
            p.done(column, COLUMN_REF);
            // `col.WRITE(...)`, `col.method(...)`: a call, no `=`.
            if p.at(L_PAREN) {
                p.bump_balanced();
                p.done(a, ASSIGNMENT);
                if !p.eat(COMMA) {
                    break;
                }
                continue;
            }
        } else {
            p.error(format!("expected a column, found {}", p.describe()));
        }
        let assign = ["=", "+=", "-=", "*=", "/=", "%=", "&=", "^=", "|="];
        if assign.iter().any(|op| p.at_op(op)) {
            p.bump();
        } else {
            p.error(format!("expected `=`, found {}", p.describe()));
        }
        expr::expr(p);
        p.done(a, ASSIGNMENT);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(m, SET_CLAUSE);
}

/// `WHERE condition` or `WHERE CURRENT OF cursor`.
fn where_clause(p: &mut P<'_>) {
    if !p.at_kw("WHERE") {
        return;
    }
    let m = p.start();
    p.bump_kw();
    if p.at_kws(&["CURRENT", "OF"]) {
        p.bump_kw();
        p.bump_kw();
        p.eat_kw("GLOBAL");
        if !p.eat(PARAMETER) {
            p.name(Role::NewName);
        }
    } else {
        expr::expr(p);
    }
    p.done(m, WHERE_CLAUSE);
}

/// `OUTPUT item, ... [INTO target [(columns)]]`, as `RETURNING_CLAUSE`;
/// there may be two (one into a table, one returned).
fn output(p: &mut P<'_>) {
    while p.at_kw("OUTPUT") {
        let m = p.start();
        p.bump_kw();
        loop {
            let item = p.start();
            if p.at_op("*") {
                let star = p.start();
                p.bump();
                p.done(star, STAR);
            } else {
                expr::expr(p);
                query::alias(p, false);
            }
            p.done(item, SELECT_ITEM);
            if !p.eat(COMMA) {
                break;
            }
        }
        if p.eat_kw("INTO") {
            let t = p.start();
            if p.at(PARAMETER) {
                p.bump();
            } else {
                grammar::object_path(p, Role::Table);
            }
            p.done(t, OPTIONS);
            procedural::maybe_columns(p, Role::Column);
        }
        p.done(m, RETURNING_CLAUSE);
    }
}

/// `OPTION (hint, ...)` at the end of a statement.
fn option(p: &mut P<'_>) {
    if p.at_kw("OPTION") && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_kw();
        p.bump_balanced();
        p.done(m, DIALECT_CLAUSE);
    }
}

// ---------------------------------------------------------------------------
// Routines, permissions and cursors
// ---------------------------------------------------------------------------

/// Whether `CREATE` or `ALTER` here makes a procedure, function or
/// trigger, whose body follows its `AS`.
fn routine_ahead(p: &P<'_>) -> bool {
    let at = if p.nth_kw(1, "OR") { 3 } else { 1 };
    ["PROC", "PROCEDURE", "FUNCTION", "TRIGGER"]
        .iter()
        .any(|w| p.nth_kw(at, w))
}

/// `CREATE [OR ALTER] {PROCEDURE | FUNCTION | TRIGGER} name ... AS`: the
/// name, the parameters (each a `VARIABLE`), what it returns or fires on,
/// up to `AS`. The body that follows is read as the statements it is.
fn routine(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_kw("OR") {
        p.bump_kw();
        p.eat_kw("ALTER");
    }
    let kind = p.text().to_ascii_uppercase();
    p.bump_kw();
    if !grammar::object_path(p, Role::NewName) {
        p.error(format!("expected a name, found {}", p.describe()));
    }
    if kind == "FUNCTION" {
        if p.at(L_PAREN) {
            procedural::parameters(p);
        }
        if p.eat_kw("RETURNS") {
            if p.at(PARAMETER) {
                // `RETURNS @result TABLE (...)`
                procedural::variable(p);
                if p.eat_kw("TABLE") && p.at(L_PAREN) {
                    grammar::ddl::elements(p);
                }
            } else if !p.eat_kw("TABLE") {
                types::expect_type(p);
            }
        }
    } else if kind == "TRIGGER" {
        if p.eat_kw("ON") {
            if p.at_kws(&["ALL", "SERVER"]) {
                p.bump_kw();
                p.bump_kw();
            } else if !p.eat_kw("DATABASE") {
                grammar::object_path(p, Role::Table);
            }
        }
    } else if p.at(L_PAREN) {
        procedural::parameters(p);
    } else {
        // A procedure's parameters need no brackets: `@a int = 1, @b ...`.
        while p.at(PARAMETER) {
            procedural::parameter(p, &|p| {
                p.at(COMMA) || p.at_kw("AS") || p.at_kw("WITH") || p.at_kw("FOR")
            });
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    // Options, `FOR REPLICATION`, a trigger's events, up to `AS`.
    while !p.at_end() && !p.at_kw("AS") {
        if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    if p.eat_kw("AS") && p.at_kws(&["EXTERNAL", "NAME"]) {
        p.bump_kw();
        p.bump_kw();
        grammar::object_path(p, Role::NewName);
    }
    p.done(m, CREATE_OTHER);
}

/// `CREATE [OR ALTER] VIEW name [(columns)] [WITH SCHEMABINDING, ...] AS
/// query [WITH CHECK OPTION]`.
fn view(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_kw("OR") {
        p.bump_kw();
        p.eat_kw("ALTER");
    }
    p.bump_kw();
    if !grammar::object_path(p, Role::NewName) {
        p.error(format!("expected a view name, found {}", p.describe()));
    }
    procedural::maybe_columns(p, Role::NewName);
    // Options, never a CTE (`WITH SCHEMABINDING AS SELECT` reads like one).
    if p.at_kw("WITH") {
        p.bump_kw();
        loop {
            if p.at_any_kw(&["SCHEMABINDING", "ENCRYPTION", "VIEW_METADATA"]) {
                p.bump_kw();
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    if p.expect_kw("AS") {
        if starts_query(p, 0) {
            query::query(p);
        } else {
            p.error(format!("expected a query, found {}", p.describe()));
        }
    }
    if p.at_kws(&["WITH", "CHECK", "OPTION"]) {
        for _ in 0..3 {
            p.bump_kw();
        }
    }
    p.done(m, CREATE_VIEW);
}

/// `GRANT`, `DENY` and `REVOKE`: what, on what, to or from whom.
fn permissions(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    while !p.at_end() && !p.at_kw("TO") && !p.at_kw("FROM") {
        if p.at_kw("ON") {
            p.bump_kw();
            // `ON SCHEMA::sales`, `ON OBJECT::dbo.t`, `ON dbo.t (col)`.
            if p.at(IDENT) && p.nth_op(1, "::") {
                p.bump_kw();
                p.bump();
            }
            grammar::object_path(p, Role::Table);
        } else if p.at(L_PAREN) {
            p.bump_balanced();
        } else {
            p.bump_token();
        }
    }
    if p.eat_kw("TO") || p.eat_kw("FROM") {
        loop {
            if !p.any_name(Role::NewName) {
                break;
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    if p.at_kws(&["WITH", "GRANT", "OPTION"]) {
        for _ in 0..3 {
            p.bump_kw();
        }
    }
    p.eat_kw("CASCADE");
    if p.eat_kw("AS") {
        p.any_name(Role::NewName);
    }
    p.done(m, OTHER_STMT);
}

/// `OPEN cursor`, `CLOSE cursor`, `DEALLOCATE cursor`.
fn cursor_statement(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    p.eat_kw("GLOBAL");
    if !p.eat(PARAMETER) && !p.name(Role::NewName) {
        p.error(format!("expected a cursor, found {}", p.describe()));
    }
    p.done(m, OTHER_STMT);
}

/// `FETCH [NEXT | PRIOR | FIRST | LAST | ABSOLUTE n | RELATIVE n] [FROM]
/// cursor [INTO @a, ...]`.
fn fetch_cursor(p: &mut P<'_>) {
    let m = p.start();
    p.bump_kw();
    if p.at_any_kw(&["NEXT", "PRIOR", "FIRST", "LAST"]) {
        p.bump_kw();
    } else if p.at_any_kw(&["ABSOLUTE", "RELATIVE"]) {
        p.bump_kw();
        expr::expr_bp(p, expr::power::ADD);
    }
    p.eat_kw("FROM");
    p.eat_kw("GLOBAL");
    if !p.eat(PARAMETER) && !p.name(Role::NewName) {
        p.error(format!("expected a cursor, found {}", p.describe()));
    }
    if p.eat_kw("INTO") {
        loop {
            if !p.eat(PARAMETER) {
                p.error(format!("expected a variable, found {}", p.describe()));
                break;
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    }
    p.done(m, OTHER_STMT);
}

// ---------------------------------------------------------------------------
// Code actions
// ---------------------------------------------------------------------------

/// A query's `TOP n` written as `OFFSET 0 ROWS FETCH NEXT n ROWS ONLY`
/// (which needs its `ORDER BY`), and back.
fn limit_actions(statement: &Stmt<'_>, rel: usize, out: &mut Vec<CodeAction>) {
    let Some((query, at)) = actions::query_at(statement.tree, rel) else {
        return;
    };
    let text = statement.text;
    let order = child_at(query, at, ORDER_BY_CLAUSE);
    let offset = child_at(query, at, OFFSET_CLAUSE);
    let fetch = child_at(query, at, FETCH_CLAUSE);
    if let Some((top, top_at)) = top_of(query, at)
        && let Some(count) = top_count(top, top_at, text)
        && let Some((order, order_at)) = order
        && offset.is_none()
    {
        let top_range = model::trimmed(top, top_at);
        // The `TOP n` and the space after it.
        let end = text[top_range.end..]
            .find(|c: char| !c.is_whitespace())
            .map_or(top_range.end, |skip| top_range.end + skip);
        let order_end = model::trimmed(order, order_at).end;
        out.push(action(
            "Write the limit as `OFFSET ... FETCH`".into(),
            vec![
                crate::lsp::service::Edit {
                    range: statement.doc(top_range.start..end),
                    new_text: String::new(),
                },
                crate::lsp::service::Edit {
                    range: statement.doc(order_end..order_end),
                    new_text: format!(" OFFSET 0 ROWS FETCH NEXT {count} ROWS ONLY"),
                },
            ],
        ));
    }
    if let (Some((offset, offset_at)), Some((fetch, fetch_at))) = (offset, fetch)
        && offset_is_zero(offset, offset_at, text)
        && let Some(count) = fetch_count(fetch, fetch_at, text)
        && top_of(query, at).is_none()
        && let Some(select_end) = select_keyword_end(query, at)
    {
        let start = model::trimmed(offset, offset_at).start;
        let end = model::trimmed(fetch, fetch_at).end;
        // The space before `OFFSET` goes with it.
        let start = text[..start].trim_end().len();
        out.push(action(
            "Write the limit as `TOP`".into(),
            vec![
                crate::lsp::service::Edit {
                    range: statement.doc(select_end..select_end),
                    new_text: format!(" TOP {count}"),
                },
                crate::lsp::service::Edit {
                    range: statement.doc(start..end),
                    new_text: String::new(),
                },
            ],
        ));
    }
}

/// The `TOP_CLAUSE` of a query's first `SELECT`, and where it starts.
fn top_of(query: &Node, at: usize) -> Option<(&Node, usize)> {
    let (core, core_at) = first_select(query, at)?;
    let (clause, clause_at) = child_at(core, core_at, SELECT_CLAUSE)?;
    child_at(clause, clause_at, TOP_CLAUSE)
}

/// The count of `TOP n` or `TOP (n)` when that is all it says.
fn top_count(top: &Node, at: usize, text: &str) -> Option<String> {
    let words: Vec<&str> = top
        .tokens(at)
        .iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| &*t.item.text)
        .collect();
    match words.as_slice() {
        [_, n] if n.chars().all(|c| c.is_ascii_digit()) => Some(n.to_string()),
        [_, "(", n, ")"] if n.chars().all(|c| c.is_ascii_digit() || c == '@' || c.is_alphanumeric()) => {
            let _ = text;
            Some(n.to_string())
        }
        _ => None,
    }
}

/// Whether `OFFSET 0 ROWS`.
fn offset_is_zero(offset: &Node, at: usize, _text: &str) -> bool {
    let words: Vec<String> = offset
        .tokens(at)
        .iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| t.item.text.to_ascii_uppercase())
        .collect();
    matches!(words.as_slice(), [_, zero, rows] if zero == "0" && (rows == "ROWS" || rows == "ROW"))
}

/// The count of `FETCH {FIRST | NEXT} n ROWS ONLY`.
fn fetch_count(fetch: &Node, at: usize, text: &str) -> Option<String> {
    clause_count(fetch, at, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::sql::lexer;

    fn pieces(text: &str) -> Vec<(SyntaxKind, String)> {
        let mut at = 0;
        lexer::lex_with(text, &TSQL.lexing, TSQL.grammar)
            .into_iter()
            .map(|l| {
                let piece = text[at..at + l.len].to_string();
                at += l.len;
                (l.kind, piece)
            })
            .filter(|(k, _)| *k != SyntaxKind::WHITESPACE)
            .collect()
    }

    #[test]
    fn names_strings_and_numbers_are_read_the_t_sql_way() {
        let got = pieces("SELECT [a]]b], #t, ##g, @v, @@ROWCOUNT, N'é', $1.50, 0x1F, $action FROM db..t");
        for expected in [
            (SyntaxKind::QUOTED_NAME, "[a]]b]"),
            (IDENT, "#t"),
            (IDENT, "##g"),
            (PARAMETER, "@v"),
            (PARAMETER, "@@ROWCOUNT"),
            (SyntaxKind::STRING, "N'é'"),
            (SyntaxKind::NUMBER, "$1.50"),
            (SyntaxKind::NUMBER, "0x1F"),
            (IDENT, "$action"),
        ] {
            assert!(
                got.contains(&(expected.0, expected.1.to_string())),
                "{expected:?} in {got:?}"
            );
        }
    }
}
