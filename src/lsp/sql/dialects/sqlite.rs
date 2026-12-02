//! SQLite and the engines that speak its dialect: libSQL and Turso, D1,
//! rqlite, and Access files, whose queries run in SQLite.
//!
//! Names may be quoted `"x"`, `` `x` `` or `[x]`; parameters are `?`,
//! `?1`, `:name`, `@name` and `$name`; `LIMIT m, n` skips `m` rows. Its
//! grammar adds `PRAGMA`, `INDEXED BY` and the `GLOB`, `MATCH` and `REGEXP`
//! operators.

use crate::lsp::sql::grammar::expr::{self, power};
use crate::lsp::sql::parser::{Expected, P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Style, Syntax};
use crate::lsp::sql::syntax::*;

pub static SQLITE: Profile = Profile {
    id: "sqlite",
    // SQLite (and Access) match a name in any ASCII case, quoted or not.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: true,
        bracket_names: true,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: false,
        string_prefixes: &["X"],
        params: Params {
            dollar_number: true,
            dollar_name: true,
            question: true,
            colon_name: true,
            at_name: true,
            colon_quoted: false,
            percent: false,
        },
        operators: &["->>", "->", "||", "<=", ">=", "<>", "!=", "==", "<<", ">>"],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: true,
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
    clause_words: &[
        "CROSS",
        "FULL",
        "GLOB",
        "INDEXED",
        "INNER",
        "LEFT",
        "MATCH",
        "NATURAL",
        "OFFSET",
        "OUTER",
        "REGEXP",
        "RETURNING",
        "RIGHT",
        "WINDOW",
    ],
    types: &[
        "ANY", "BIGINT", "BLOB", "BOOLEAN", "CHAR", "DATE", "DATETIME", "DECIMAL", "DOUBLE", "FLOAT", "INT", "INTEGER",
        "NUMERIC", "REAL", "TEXT", "VARCHAR",
    ],
    bare_functions: &["CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP"],
    pseudo_columns: &["_rowid_", "oid", "rowid"],
    system_names: &["pragma_", "sqlite_"],
    settings: PRAGMAS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &SqliteGrammar,
};

/// The keywords SQLite never takes as a name.
const RESERVED: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "AS",
    "AUTOINCREMENT",
    "BETWEEN",
    "CASE",
    "CHECK",
    "COLLATE",
    "COMMIT",
    "CONSTRAINT",
    "CREATE",
    "DEFAULT",
    "DEFERRABLE",
    "DELETE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "ESCAPE",
    "EXCEPT",
    "EXISTS",
    "FOREIGN",
    "FROM",
    "GROUP",
    "HAVING",
    "IN",
    "INDEX",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "ISNULL",
    "JOIN",
    "LIKE",
    "LIMIT",
    "NOT",
    "NOTHING",
    "NOTNULL",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "PRIMARY",
    "REFERENCES",
    "SELECT",
    "SET",
    "TABLE",
    "THEN",
    "TO",
    "TRANSACTION",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
];

const PRAGMAS: &[&str] = &[
    "analysis_limit",
    "application_id",
    "auto_vacuum",
    "automatic_index",
    "busy_timeout",
    "cache_size",
    "case_sensitive_like",
    "cell_size_check",
    "collation_list",
    "compile_options",
    "data_version",
    "database_list",
    "defer_foreign_keys",
    "encoding",
    "foreign_key_check",
    "foreign_key_list",
    "foreign_keys",
    "freelist_count",
    "function_list",
    "hard_heap_limit",
    "ignore_check_constraints",
    "incremental_vacuum",
    "index_info",
    "index_list",
    "index_xinfo",
    "integrity_check",
    "journal_mode",
    "journal_size_limit",
    "legacy_alter_table",
    "locking_mode",
    "max_page_count",
    "mmap_size",
    "module_list",
    "optimize",
    "page_count",
    "page_size",
    "pragma_list",
    "query_only",
    "quick_check",
    "read_uncommitted",
    "recursive_triggers",
    "reverse_unordered_selects",
    "secure_delete",
    "shrink_memory",
    "soft_heap_limit",
    "synchronous",
    "table_info",
    "table_list",
    "table_xinfo",
    "temp_store",
    "threads",
    "trusted_schema",
    "user_version",
    "wal_autocheckpoint",
    "wal_checkpoint",
];

pub struct SqliteGrammar;

impl Grammar for SqliteGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_any_kw(&["ATTACH", "DETACH", "VACUUM", "REINDEX", "ANALYZE"]);
        }
        pragma(p)
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        indexed_by(p)
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        infix_word(word)
    }
}

/// `PRAGMA [schema.]name [= value | (value)]` (SQLite and DuckDB).
pub fn pragma(p: &mut P<'_>) -> bool {
    if !p.at_kw("PRAGMA") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.at_cursor() {
        p.expecting(Expected::Name(Role::Setting));
    }
    if !crate::lsp::sql::grammar::object_path(p, Role::Setting) {
        p.error(format!("expected a pragma, found {}", p.describe()));
    }
    // A pragma's value may be a word such as `ON`, `FULL` or `WAL`.
    if p.eat_op("=") {
        if p.at(IDENT) {
            p.bump_token();
        } else {
            expr::expr(p);
        }
    } else if p.at(L_PAREN) {
        p.bump_balanced();
    }
    p.done(m, PRAGMA_STMT);
    true
}

/// `INDEXED BY index` and `NOT INDEXED` after a table.
pub fn indexed_by(p: &mut P<'_>) -> bool {
    if p.nth_kw(0, "INDEXED") && p.nth_kw(1, "BY") {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        p.name(Role::NewName);
        p.done(m, OPTIONS);
        return true;
    }
    if p.nth_kw(0, "NOT") && p.nth_kw(1, "INDEXED") {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        p.done(m, OPTIONS);
        return true;
    }
    false
}

/// `GLOB`, `MATCH` and `REGEXP`, which compare as `LIKE` does.
pub fn infix_word(word: &str) -> Option<u8> {
    match word.to_ascii_uppercase().as_str() {
        "GLOB" | "MATCH" | "REGEXP" => Some(power::LIKE),
        _ => None,
    }
}
