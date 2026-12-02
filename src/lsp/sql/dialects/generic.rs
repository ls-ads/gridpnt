//! Generic SQL: what a document with no other clue is read as. It accepts
//! what the families of wave L2 (PostgreSQL, MySQL, SQLite, DuckDB) accept
//! where they do not conflict, so a statement written for any of them is
//! not marked wrong; its reserved words are only those nearly every
//! dialect reserves.

use super::{duckdb, mysql, sqlite};
use crate::lsp::sql::parser::P;
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::syntax::parser::CompletedMarker;

pub static GENERIC: Profile = Profile {
    id: "generic",
    // The database is not known. The SQL standard folds a bare name to
    // upper case, but most engines gridpnt reaches keep a name as written
    // or fold it to lower case, so no fold is guessed: a name is quoted as
    // it is written, and a catalog name only where its characters need it.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: true,
        backtick_names: true,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: true,
        string_prefixes: &["B", "E", "N", "X"],
        params: Params {
            dollar_number: true,
            dollar_name: true,
            question: true,
            colon_name: true,
            at_name: true,
            colon_quoted: true,
            percent: true,
        },
        operators: &[
            "!~~*", "->>", "#>>", "<=>", "!~*", "~~*", "!~~", "<->", "::", "->", "#>", "@>", "<@", "||", "<=", ">=",
            "<>", "!=", "==", "<<", ">>", ":=", "=>", "**", "//", "&&", "~*", "!~", "~~", "^@", "@@",
        ],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: true,
        fetch_first: true,
        pipes_are_or: false,
        qualify: true,
        from_first: true,
        trailing_comma: true,
        struct_literals: true,
        list_literals: true,
        multi_table_dml: true,
        file_tables: true,
        empty_select_list: true,
    },
    reserved: RESERVED,
    clause_words: CLAUSE_WORDS,
    types: TYPES,
    bare_functions: &[
        "CURRENT_CATALOG",
        "CURRENT_DATE",
        "CURRENT_ROLE",
        "CURRENT_SCHEMA",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_USER",
        "LOCALTIME",
        "LOCALTIMESTAMP",
        "SESSION_USER",
        "SYSTEM_USER",
    ],
    pseudo_columns: &[
        "_rowid_", "cmax", "cmin", "ctid", "oid", "rowid", "tableoid", "xmax", "xmin",
    ],
    system_names: &[
        "dual",
        "duckdb_",
        "information_schema",
        "mysql",
        "performance_schema",
        "pg_",
        "sqlite_",
        "sys",
    ],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit, RowLimit::Fetch],
        quote: ('"', '"'),
    },
    grammar: &GenericGrammar,
};

/// Reserved in nearly every dialect.
const RESERVED: &[&str] = &[
    "ALL",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "BETWEEN",
    "BY",
    "CASE",
    "CAST",
    "CHECK",
    "COLLATE",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DISTINCT",
    "DROP",
    "ELSE",
    "END",
    "EXCEPT",
    "EXISTS",
    "FALSE",
    "FETCH",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "GROUP",
    "HAVING",
    "IN",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NATURAL",
    "NOT",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "PRIMARY",
    "REFERENCES",
    "RIGHT",
    "SELECT",
    "SET",
    "SOME",
    "TABLE",
    "THEN",
    "TO",
    "TRUE",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "WITH",
];

/// Words some dialect starts a clause with, so none is taken as an alias.
const CLAUSE_WORDS: &[&str] = &[
    "ANTI",
    "APPLY",
    "ASOF",
    "FORCE",
    "GLOB",
    "IGNORE",
    "ILIKE",
    "INDEXED",
    "ISNULL",
    "LATERAL",
    "LOCK",
    "MINUS",
    "NOTNULL",
    "OFFSET",
    "OVERRIDING",
    "PARTITION",
    "PIVOT",
    "POSITIONAL",
    "QUALIFY",
    "REGEXP",
    "RETURNING",
    "RLIKE",
    "SEMI",
    "STRAIGHT_JOIN",
    "TABLESAMPLE",
    "UNPIVOT",
    "USE",
    "WINDOW",
];

const TYPES: &[&str] = &[
    "BIGINT",
    "BINARY",
    "BIT",
    "BLOB",
    "BOOLEAN",
    "CHAR",
    "CHARACTER",
    "DATE",
    "DATETIME",
    "DECIMAL",
    "DOUBLE",
    "DOUBLE PRECISION",
    "FLOAT",
    "INT",
    "INTEGER",
    "INTERVAL",
    "JSON",
    "NUMERIC",
    "REAL",
    "SMALLINT",
    "TEXT",
    "TIME",
    "TIMESTAMP",
    "TINYINT",
    "UUID",
    "VARBINARY",
    "VARCHAR",
];

/// The grammar of every family of wave L2, where they do not conflict.
pub struct GenericGrammar;

impl Grammar for GenericGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        sqlite::pragma(p) || duckdb::summarize(p)
    }

    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        mysql::select_modifier(p) || top(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        mysql::clause(p, site) || duckdb::clause(p, site)
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        mysql::table_suffix(p) || sqlite::indexed_by(p) || duckdb::pivot(p)
    }

    fn table(&self, p: &mut P<'_>) -> bool {
        mysql::table_list(p)
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        duckdb::join(p) || mysql::straight_join(p) || apply(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        mysql::primary(p).or_else(|| duckdb::primary(p))
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        mysql::infix_word(word).or_else(|| sqlite::infix_word(word))
    }
}

/// `TOP n [PERCENT] [WITH TIES]`, as SQL Server and Access write a limit.
fn top(p: &mut P<'_>) -> bool {
    if !p.at_kw("TOP")
        || !matches!(
            p.nth(1),
            crate::lsp::syntax::SyntaxKind::NUMBER | crate::lsp::sql::syntax::L_PAREN
        )
    {
        return false;
    }
    p.bump_kw();
    if p.at(crate::lsp::sql::syntax::L_PAREN) {
        crate::lsp::sql::grammar::expr::paren(p);
    } else {
        p.bump();
    }
    p.eat_kw("PERCENT");
    p.eat_kws(&["WITH", "TIES"]);
    true
}

/// SQL Server's `CROSS APPLY` and `OUTER APPLY`.
fn apply(p: &mut P<'_>) -> bool {
    if !(p.nth_kw(0, "CROSS") || p.nth_kw(0, "OUTER")) || !p.nth_kw(1, "APPLY") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    crate::lsp::sql::grammar::query::table_ref(p);
    p.done(m, crate::lsp::sql::syntax::JOIN_CLAUSE);
    true
}
