//! CQL, the query language of Cassandra, ScyllaDB and YugabyteDB's YCQL.
//!
//! A query reads one table of a keyspace (`ks.t`): the partition key and
//! clustering columns decide what its `WHERE` may say, and filtering on
//! any other column needs `ALLOW FILTERING`. Bare names are case
//! insensitive (folded to lower case), so a name with a capital letter is
//! always written in double quotes. Beyond the shared grammar CQL has
//! `SELECT JSON`, `TOKEN(pk)`, `CONTAINS` and `CONTAINS KEY`, `PER
//! PARTITION LIMIT`, `ALLOW FILTERING`, `USING TIMEOUT` (and ScyllaDB's
//! `BYPASS CACHE`), `WRITETIME` and `TTL`, collection and user-type
//! literals (`[1, 2]`, `{1, 2}`, `{'k': 1}`, `{street: 'x'}`), UUIDs and
//! durations written bare (`5s`, `1h30m`), `//` comments, `$$` strings,
//! `?` and `:name` markers, `DESCRIBE`, and its own `INSERT`, `UPDATE`,
//! `DELETE`, `BATCH` and `CREATE TABLE` forms.

use std::ops::Range;

use super::forms;
use super::tailored::{self, Hooks, Tailored};
use crate::lsp::catalog::Fetch;
use crate::lsp::service::{CodeAction, Edit, Query};
use crate::lsp::sql::catalog::Lookup;
use crate::lsp::sql::grammar::{self, expr};
use crate::lsp::sql::model::{self, Catalog};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::{SqlService, statement_at};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};

pub static CQL: Profile = Profile {
    id: "cql",
    // CQL folds a bare name to lower case; a quoted one keeps its letters.
    unquoted_case: Case::Lower,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: true,
        string_prefixes: &[],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: true,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["<=", ">=", "!=", "+=", "-="],
        free_operators: false,
        digit_words: true,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: false,
        pipes_are_or: false,
        qualify: false,
        from_first: false,
        trailing_comma: false,
        struct_literals: false,
        list_literals: true,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: &["ALLOW", "BYPASS", "PER"],
    types: TYPES,
    bare_functions: &[],
    pseudo_columns: &[],
    system_names: &["system", "system_"],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &CqlGrammar,
};

pub static SERVICE: Tailored = Tailored {
    sql: SqlService { profile: &CQL },
    hooks: Hooks {
        actions: Some(allow_filtering),
        ..Hooks::NONE
    },
};

/// CQL's reserved words.
const RESERVED: &[&str] = &[
    "ADD",
    "ALLOW",
    "ALTER",
    "AND",
    "APPLY",
    "ASC",
    "AUTHORIZE",
    "BATCH",
    "BEGIN",
    "BY",
    "COLUMNFAMILY",
    "CREATE",
    "DELETE",
    "DESC",
    "DESCRIBE",
    "DROP",
    "ENTRIES",
    "EXECUTE",
    "FROM",
    "FULL",
    "GRANT",
    "IF",
    "IN",
    "INDEX",
    "INFINITY",
    "INSERT",
    "INTO",
    "KEYSPACE",
    "LIMIT",
    "MODIFY",
    "NAN",
    "NORECURSIVE",
    "NOT",
    "NULL",
    "OF",
    "ON",
    "OR",
    "ORDER",
    "PRIMARY",
    "RENAME",
    "REPLACE",
    "REVOKE",
    "SCHEMA",
    "SELECT",
    "SET",
    "TABLE",
    "TO",
    "TOKEN",
    "TRUNCATE",
    "UNLOGGED",
    "UPDATE",
    "USE",
    "USING",
    "VIEW",
    "WHERE",
    "WITH",
];

const TYPES: &[&str] = &[
    "ASCII",
    "BIGINT",
    "BLOB",
    "BOOLEAN",
    "COUNTER",
    "DATE",
    "DECIMAL",
    "DOUBLE",
    "DURATION",
    "FLOAT",
    "FROZEN",
    "INET",
    "INT",
    "LIST",
    "MAP",
    "SET",
    "SMALLINT",
    "TEXT",
    "TIME",
    "TIMESTAMP",
    "TIMEUUID",
    "TINYINT",
    "TUPLE",
    "UUID",
    "VARCHAR",
    "VARINT",
    "VECTOR",
];

pub struct CqlGrammar;

impl Grammar for CqlGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_kws(&["BEGIN", "BATCH"]);
        }
        describe(p) || insert(p) || update(p) || delete(p) || batch(p) || create_table(p)
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        // `SELECT JSON *`: each row as one JSON text.
        if p.at_kw("JSON") && !matches!(p.nth(1), COMMA | SyntaxKind::EOF) && !p.nth_kw(1, "FROM") {
            p.bump_kw();
            return true;
        }
        false
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        if site != Site::QueryEnd {
            return false;
        }
        if p.at_kws(&["PER", "PARTITION", "LIMIT"]) {
            let m = p.start();
            for _ in 0..3 {
                p.bump_kw();
            }
            expr::expr(p);
            p.done(m, DIALECT_CLAUSE);
            return true;
        }
        for phrase in [&["ALLOW", "FILTERING"][..], &["BYPASS", "CACHE"]] {
            if p.at_kws(phrase) {
                let m = p.start();
                p.bump_kw();
                p.bump_kw();
                p.done(m, DIALECT_CLAUSE);
                return true;
            }
        }
        if p.at_kws(&["USING", "TIMEOUT"]) {
            let m = p.start();
            p.bump_kw();
            p.bump_kw();
            expr::expr(p);
            p.done(m, DIALECT_CLAUSE);
            return true;
        }
        // A materialized view's key: `... PRIMARY KEY ((a), b)`.
        if p.at_kws(&["PRIMARY", "KEY"]) {
            let m = p.start();
            p.bump_kw();
            p.bump_kw();
            if p.at(L_PAREN) {
                p.bump_balanced();
            }
            p.done(m, DIALECT_CLAUSE);
            return true;
        }
        false
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        if using(p) {
            return true;
        }
        // CQL names a table by its name alone. An alias (as the shared
        // grammar would read one) is reported, then read as usual, so the
        // rest of the statement still makes sense.
        if !p.at_cursor() && (p.at_kw("AS") || (p.nth_is_name(0) && !p.profile.ends_alias(p.text()))) {
            p.error("CQL has no table aliases");
        }
        false
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        if p.at(L_BRACE) {
            return Some(braces(p));
        }
        if p.at_any_kw(&["NAN", "INFINITY"]) {
            let m = p.start();
            p.bump_kw();
            return Some(p.done(m, LITERAL));
        }
        forms::duration(p)
    }

    fn infix(&self, p: &P<'_>) -> Option<(usize, u8)> {
        if !p.nth_kw(0, "CONTAINS") {
            return None;
        }
        let tokens = if p.nth_kw(1, "KEY") { 2 } else { 1 };
        Some((tokens, expr::power::LIKE))
    }

    fn lex(&self, text: &str, rules: &Lexing) -> Option<Vec<Lexeme>> {
        Some(forms::lex_with(text, rules, |rest, _| {
            if rest.starts_with("//") {
                return Some((SyntaxKind::LINE_COMMENT, forms::run(rest, |c| c != '\n')));
            }
            uuid(rest).map(|len| (SyntaxKind::NUMBER, len))
        }))
    }

    fn bare_name(&self, name: &str) -> Option<bool> {
        // A bare name is folded to lower case, so one with a capital
        // letter, or one starting with `_`, is quoted.
        let bare = name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            && !CQL.is_reserved(name);
        Some(bare)
    }
}

/// The length of a UUID at the start of `text`, written bare as CQL takes
/// it (`123e4567-e89b-12d3-a456-426614174000`).
fn uuid(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.len() < 36 {
        return None;
    }
    for (i, b) in bytes[..36].iter().enumerate() {
        let dash = matches!(i, 8 | 13 | 18 | 23);
        if dash != (*b == b'-') || (!dash && !b.is_ascii_hexdigit()) {
            return None;
        }
    }
    let ends = bytes.get(36).is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'));
    ends.then_some(36)
}

/// `{...}`: a map (`{'k': 1}`), a set (`{1, 2}`) or a user type's value
/// (`{street: 'x'}`, whose field names are the type's, not columns).
fn braces(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_BRACE);
        return p.done(m, STRUCT_EXPR);
    }
    while !p.at_end() && !p.at(R_BRACE) {
        let field = matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && p.nth_op(1, ":");
        if field {
            p.bump_as(IDENT);
        } else if expr::expr(p).is_none() {
            p.recover("", |p| p.at(COMMA) || p.at(R_BRACE));
        }
        if p.eat_op(":") {
            expr::expr(p);
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.leave();
    p.expect(R_BRACE, "`}`");
    p.done(m, STRUCT_EXPR)
}

/// `USING TTL n [AND TIMESTAMP t]` after a table being written.
fn using(p: &mut P<'_>) -> bool {
    if !(p.nth_kw(0, "USING") && (p.nth_kw(1, "TTL") || p.nth_kw(1, "TIMESTAMP"))) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    loop {
        if p.at_any_kw(&["TTL", "TIMESTAMP"]) {
            p.bump_kw();
            expr::expr_bp(p, expr::power::NOT);
        }
        if !p.eat_kw("AND") {
            break;
        }
    }
    p.done(m, OPTIONS);
    true
}

/// `IF NOT EXISTS`, `IF EXISTS` or `IF condition AND ...` at the end of a
/// write: a lightweight transaction.
fn conditions(p: &mut P<'_>) {
    if !p.at_kw("IF") {
        return;
    }
    let m = p.start();
    p.bump_kw();
    if p.at_kws(&["NOT", "EXISTS"]) {
        p.bump_kw();
        p.bump_kw();
    } else if !p.eat_kw("EXISTS") {
        expr::expr(p);
    }
    p.done(m, OPTIONS);
}

/// A table written, as `TABLE_REF`.
fn target(p: &mut P<'_>) {
    let m = p.start();
    if !grammar::object_path(p, Role::Table) {
        p.error(format!("expected a table, found {}", p.describe()));
    }
    p.done(m, TABLE_REF);
}

/// What `DESCRIBE` names after it, and the role of the name that follows.
const DESCRIBED: &[(&str, Option<Role>)] = &[
    ("CLUSTER", None),
    ("SCHEMA", None),
    ("KEYSPACES", None),
    ("TABLES", None),
    ("TYPES", None),
    ("FUNCTIONS", None),
    ("AGGREGATES", None),
    ("KEYSPACE", Some(Role::Schema)),
    ("TABLE", Some(Role::Table)),
    ("TYPE", Some(Role::NewName)),
    ("FUNCTION", Some(Role::NewName)),
    ("AGGREGATE", Some(Role::NewName)),
    ("INDEX", Some(Role::NewName)),
];

/// `DESC[RIBE] [FULL] {CLUSTER | SCHEMA | KEYSPACES | KEYSPACE ks | TABLES
/// | TABLE t | TYPE t | FUNCTION f | INDEX i | MATERIALIZED VIEW v | ... |
/// name}`, the server's description of the schema.
fn describe(p: &mut P<'_>) -> bool {
    if !(p.at_kw("DESCRIBE") || p.at_kw("DESC")) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.eat_kw("FULL");
    if p.at_cursor() {
        for (word, _) in DESCRIBED {
            p.at_kw(word);
        }
        p.at_kws(&["MATERIALIZED", "VIEW"]);
        p.at_name(Role::Table);
    }
    let found = DESCRIBED.iter().find(|(word, _)| p.nth_kw(0, word));
    if let Some((_, role)) = found {
        p.bump_kw();
        if let Some(role) = role {
            name_of(p, *role);
        }
    } else if p.nth_kw(0, "MATERIALIZED") && p.nth_kw(1, "VIEW") {
        p.bump_kw();
        p.bump_kw();
        name_of(p, Role::Table);
    } else if !p.at_end() {
        // A keyspace, or a keyspace's table.
        let two = p.nth(1) == DOT;
        if two {
            name_of(p, Role::Table);
        } else {
            grammar::object_path(p, Role::Table);
        }
    }
    while !p.at_end() {
        p.bump_token();
    }
    p.done(m, DESCRIBE_STMT);
    true
}

/// The name `DESCRIBE` describes; a table as one, so hover shows it.
fn name_of(p: &mut P<'_>, role: Role) {
    if role == Role::Table {
        let m = p.start();
        if grammar::object_path(p, role) {
            p.done(m, TABLE_REF);
        } else {
            p.abandon(m);
        }
    } else {
        grammar::object_path(p, role);
    }
}

/// `INSERT INTO t (columns) VALUES (values)` or `INSERT INTO t JSON
/// 'document' [DEFAULT {NULL | UNSET}]`, then `[IF NOT EXISTS] [USING TTL n
/// [AND TIMESTAMP t]]`.
fn insert(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["INSERT", "INTO"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    target(p);
    if p.eat_kw("JSON") {
        expr::expr(p);
        if p.eat_kw("DEFAULT") && p.at_any_kw(&["NULL", "UNSET"]) {
            p.bump_kw();
        }
    } else {
        if p.at(L_PAREN) {
            grammar::column_list(p, Role::TargetColumn);
        } else {
            p.error(format!("expected `(` or `JSON`, found {}", p.describe()));
        }
        if p.at_kw("VALUES") {
            let values = p.start();
            p.bump_kw();
            if p.at(L_PAREN) {
                expr::paren(p);
            } else {
                p.error(format!("expected `(`, found {}", p.describe()));
            }
            p.done(values, VALUES_CLAUSE);
        } else {
            p.error(format!("expected `VALUES`, found {}", p.describe()));
        }
    }
    conditions(p);
    using(p);
    p.done(m, INSERT_STMT);
    true
}

/// `UPDATE t [USING TTL n] SET a = 1, m['k'] = 2, l = l + [3], u.f = 4
/// WHERE ... [IF EXISTS | IF condition]`
fn update(p: &mut P<'_>) -> bool {
    if !p.at_kw("UPDATE") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    target(p);
    using(p);
    if p.at_kw("SET") {
        let set = p.start();
        p.bump_kw();
        loop {
            let assignment = p.start();
            if !selector(p, Role::TargetColumn) {
                p.error(format!("expected a column, found {}", p.describe()));
            }
            if !(p.eat_op("=") || p.eat_op("+=") || p.eat_op("-=")) {
                p.error(format!("expected `=`, found {}", p.describe()));
            }
            expr::expr(p);
            p.done(assignment, ASSIGNMENT);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.done(set, SET_CLAUSE);
    } else {
        p.error(format!("expected `SET`, found {}", p.describe()));
    }
    where_clause(p);
    conditions(p);
    p.done(m, UPDATE_STMT);
    true
}

/// `DELETE [column, m['k'], ...] FROM t [USING TIMESTAMP t] WHERE ... [IF
/// EXISTS | IF condition]`
fn delete(p: &mut P<'_>) -> bool {
    if !p.at_kw("DELETE") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if !p.at_kw("FROM") && !p.at_end() {
        let columns = p.start();
        loop {
            if !selector(p, Role::TargetColumn) || !p.eat(COMMA) {
                break;
            }
        }
        p.done(columns, COLUMN_LIST);
    }
    if p.expect_kw("FROM") {
        target(p);
    }
    using(p);
    where_clause(p);
    conditions(p);
    p.done(m, DELETE_STMT);
    true
}

/// A column a write names: `a`, `m['k']`, `l[0]`, `u.field`.
fn selector(p: &mut P<'_>, role: Role) -> bool {
    if !p.at_any_name(role) {
        return false;
    }
    let m = p.start();
    p.any_name(role);
    loop {
        if p.at(L_BRACK) {
            p.bump_balanced();
        } else if p.at(DOT) && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
            p.bump();
            p.bump_as(IDENT);
        } else {
            break;
        }
    }
    p.done(m, COLUMN_REF);
    true
}

fn where_clause(p: &mut P<'_>) {
    if p.at_kw("WHERE") {
        let m = p.start();
        p.bump_kw();
        expr::expr(p);
        p.done(m, WHERE_CLAUSE);
    } else {
        p.error(format!("expected `WHERE`, found {}", p.describe()));
    }
}

/// `BEGIN [UNLOGGED | COUNTER] BATCH [USING TIMESTAMP t] write; ... APPLY
/// BATCH`. A document splits a batch at its `;`s, so each part is read on
/// its own; one written without them is read whole.
fn batch(p: &mut P<'_>) -> bool {
    let at_batch = p.nth_kw(0, "BEGIN")
        && (p.nth_kw(1, "BATCH") || (p.nth_kw(1, "UNLOGGED") || p.nth_kw(1, "COUNTER")) && p.nth_kw(2, "BATCH"));
    let at_apply = p.nth_kw(0, "APPLY") && p.nth_kw(1, "BATCH");
    if !at_batch && !at_apply {
        return false;
    }
    let m = p.start();
    if at_batch {
        while !p.nth_kw(0, "BATCH") {
            p.bump_kw();
        }
        p.bump_kw();
        if p.at_kw("USING") {
            let options = p.start();
            p.bump_kw();
            p.eat_kw("TIMESTAMP");
            expr::expr(p);
            p.done(options, OPTIONS);
        }
        while !p.at_end() && !p.at_kws(&["APPLY", "BATCH"]) {
            let write = p.at_kw("INSERT") || p.at_kw("UPDATE") || p.at_kw("DELETE");
            if !write || !(insert(p) || update(p) || delete(p)) {
                p.err_bump(format!(
                    "expected `INSERT`, `UPDATE`, `DELETE` or `APPLY BATCH`, found {}",
                    p.describe()
                ));
            }
        }
    }
    if p.at_kws(&["APPLY", "BATCH"]) {
        p.bump_kw();
        p.bump_kw();
    }
    p.done(m, TRANSACTION_STMT);
    true
}

/// `CREATE TABLE [IF NOT EXISTS] ks.t (column type [STATIC] [PRIMARY
/// KEY], ..., PRIMARY KEY ((a, b), c)) [WITH option AND CLUSTERING ORDER BY
/// (c DESC) ...]`, with CQL's types (`map<text, frozen<list<int>>>`).
fn create_table(p: &mut P<'_>) -> bool {
    let table = p.nth_kw(1, "TABLE") || p.nth_kw(1, "COLUMNFAMILY");
    if !p.nth_kw(0, "CREATE") || !table {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    if p.at_kws(&["IF", "NOT", "EXISTS"]) {
        for _ in 0..3 {
            p.bump_kw();
        }
    }
    if !grammar::object_path(p, Role::NewName) {
        p.error(format!("expected a table name, found {}", p.describe()));
    }
    if p.at(L_PAREN) {
        elements(p);
    } else {
        p.error(format!("expected `(`, found {}", p.describe()));
    }
    if !p.at_end() {
        let options = p.start();
        while !p.at_end() {
            p.bump_token();
        }
        p.done(options, OPTIONS);
    }
    p.done(m, CREATE_TABLE);
    true
}

fn elements(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    if !p.enter() {
        p.eat(R_PAREN);
        p.done(m, TABLE_ELEMENTS);
        return;
    }
    while !p.at_end() && !p.at(R_PAREN) {
        if p.at_kws(&["PRIMARY", "KEY"]) {
            let key = p.start();
            p.bump_kw();
            p.bump_kw();
            if p.at(L_PAREN) {
                expr::paren(p);
            } else {
                p.error(format!("expected `(`, found {}", p.describe()));
            }
            p.done(key, CONSTRAINT);
        } else {
            let column = p.start();
            if p.any_name(Role::NewName) {
                if !cql_type(p) {
                    p.error(format!("expected a type, found {}", p.describe()));
                }
                while p.at_any_kw(&["STATIC", "PRIMARY", "KEY"]) {
                    p.bump_kw();
                }
            } else {
                p.recover(format!("expected a column name, found {}", p.describe()), |p| {
                    p.at(COMMA) || p.at(R_PAREN)
                });
            }
            p.done(column, COLUMN_DEF);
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

/// A CQL type: `int`, `frozen<address>`, `map<text, list<int>>`,
/// `tuple<int, text>`, `vector<float, 3>`.
fn cql_type(p: &mut P<'_>) -> bool {
    if !p.at_any_name(Role::Type) {
        return false;
    }
    let m = p.start();
    p.bump_as(TYPE_WORD);
    while p.at(DOT) && matches!(p.nth(1), IDENT | SyntaxKind::QUOTED_NAME) {
        p.bump();
        p.bump_as(TYPE_WORD);
    }
    if p.at_op("<") && p.enter() {
        p.bump();
        loop {
            if p.at(SyntaxKind::NUMBER) {
                p.bump();
            } else if !cql_type(p) {
                p.error(format!("expected a type, found {}", p.describe()));
                break;
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        p.leave();
        if !p.eat_op(">") {
            p.error(format!("expected `>`, found {}", p.describe()));
        }
    }
    p.done(m, TYPE);
    true
}

// ---------------------------------------------------------------------------
// The code action
// ---------------------------------------------------------------------------

/// "Allow filtering": a query whose `WHERE` filters on a column that is
/// neither part of the key nor (as far as the catalog says) anything else
/// the server can find rows by is refused without `ALLOW FILTERING`.
fn allow_filtering(q: &Query<'_>, range: Range<usize>, out: &mut Vec<CodeAction>) {
    let Some(statement) = statement_at(q, range.start) else {
        return;
    };
    let Some((query, start)) = tailored::top_query(statement.tree) else {
        return;
    };
    let allowed = query
        .tokens(start)
        .iter()
        .any(|t| t.item.text.eq_ignore_ascii_case("FILTERING"));
    if allowed {
        return;
    }
    let model = statement.model();
    let Some(scope) = model.queries.first().and_then(|q| q.first) else {
        return;
    };
    let [relation] = model.scopes[scope].relations.as_slice() else {
        return;
    };
    let Some(path) = relation.table_path() else { return };
    let lookup = Lookup::new(q.catalog, Fetch::Never);
    let Some(columns) = lookup.columns(&path) else {
        return;
    };
    let key = |name: &str| {
        columns.iter().any(|c| {
            c.name.eq_ignore_ascii_case(name) && (c.detail.contains("partition key") || c.detail.contains("clustering"))
        })
    };
    let Some(where_range) = where_of(&model, scope) else {
        return;
    };
    let filtered = model
        .columns
        .iter()
        .filter(|c| c.scope == Some(scope) && c.parts.len() == 1 && model::contains(&where_range, c.range.start))
        .filter_map(|c| c.parts.last())
        .find(|name| columns.iter().any(|c| c.name.eq_ignore_ascii_case(&name.text)) && !key(&name.text));
    let Some(name) = filtered else { return };
    let end = model::trimmed(query, start).end;
    out.push(CodeAction {
        title: format!("Allow filtering (`{}` is not a key column)", name.text),
        kind: "quickfix",
        edits: vec![Edit {
            range: statement.doc(end..end),
            new_text: " ALLOW FILTERING".into(),
        }],
        command: None,
    });
}

/// Where the `WHERE` of a scope is, as the columns it names are found by.
fn where_of(model: &model::Model, scope: usize) -> Option<Range<usize>> {
    let range = model.scopes[scope].range.clone();
    let columns: Vec<&model::ColumnUse> = model
        .columns
        .iter()
        .filter(|c| c.scope == Some(scope) && !c.after_select)
        .collect();
    // The `WHERE` follows the select list and `FROM`: the columns named
    // after the last relation are the condition's.
    let after = model.scopes[scope].relations.last()?.range.end;
    let first = columns.iter().map(|c| c.range.start).filter(|&s| s > after).min()?;
    Some(first..range.end)
}
