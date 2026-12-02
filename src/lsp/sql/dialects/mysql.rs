//! MySQL and the engines that speak its dialect: MariaDB, TiDB,
//! SingleStore, StarRocks, Doris, PlanetScale, Vitess, Dolt, OceanBase.
//!
//! Backticks quote names and double quotes strings (without
//! `ANSI_QUOTES`), a backslash escapes inside strings, `#` starts a
//! comment, `@v` and `@@v` are variables, `||` is `OR`, and `LIMIT m, n`
//! skips `m` rows. Its grammar adds select modifiers, index hints,
//! `STRAIGHT_JOIN`, `MATCH ... AGAINST`, word operators (`DIV`, `XOR`,
//! `REGEXP`, `SOUNDS LIKE`, `MEMBER OF`), `WITH ROLLUP` and `LOCK IN
//! SHARE MODE`.

use crate::lsp::sql::grammar::expr::{self, power};
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::CompletedMarker;

pub static MYSQL: Profile = Profile {
    id: "mysql",
    // MySQL never folds a name, and backticks do not make one match case
    // for case: whether table names match in any case is the server's
    // `lower_case_table_names`, quoted or not.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: true,
        nested_comments: false,
        backtick_names: true,
        bracket_names: false,
        double_quote_strings: true,
        backslash_escapes: true,
        dollar_quotes: false,
        string_prefixes: &["B", "N", "X"],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: true,
            at_name: true,
            colon_quoted: false,
            percent: true,
        },
        operators: &["<=>", "->>", "->", ":=", "&&", "||", "<=", ">=", "<>", "!=", "<<", ">>"],
        free_operators: false,
        digit_words: true,
    },
    syntax: Syntax {
        limit_comma: true,
        fetch_first: false,
        pipes_are_or: true,
        qualify: false,
        from_first: false,
        trailing_comma: false,
        struct_literals: false,
        list_literals: false,
        multi_table_dml: true,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: &["RETURNING"],
    types: TYPES,
    bare_functions: &[
        "CURRENT_DATE",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_USER",
        "LOCALTIME",
        "LOCALTIMESTAMP",
        "UTC_DATE",
        "UTC_TIME",
        "UTC_TIMESTAMP",
    ],
    pseudo_columns: &["_rowid"],
    system_names: &["dual", "information_schema", "mysql", "performance_schema", "sys"],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('`', '`'),
    },
    grammar: &MysqlGrammar,
};

/// MySQL 8's reserved words.
const RESERVED: &[&str] = &[
    "ACCESSIBLE",
    "ADD",
    "ALL",
    "ALTER",
    "ANALYZE",
    "AND",
    "AS",
    "ASC",
    "ASENSITIVE",
    "BEFORE",
    "BETWEEN",
    "BIGINT",
    "BINARY",
    "BLOB",
    "BOTH",
    "BY",
    "CALL",
    "CASCADE",
    "CASE",
    "CHANGE",
    "CHAR",
    "CHARACTER",
    "CHECK",
    "COLLATE",
    "COLUMN",
    "CONDITION",
    "CONSTRAINT",
    "CONTINUE",
    "CONVERT",
    "CREATE",
    "CROSS",
    "CUBE",
    "CUME_DIST",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "CURSOR",
    "DATABASE",
    "DATABASES",
    "DAY_HOUR",
    "DAY_MICROSECOND",
    "DAY_MINUTE",
    "DAY_SECOND",
    "DEC",
    "DECIMAL",
    "DECLARE",
    "DEFAULT",
    "DELAYED",
    "DELETE",
    "DENSE_RANK",
    "DESC",
    "DESCRIBE",
    "DETERMINISTIC",
    "DISTINCT",
    "DISTINCTROW",
    "DIV",
    "DOUBLE",
    "DROP",
    "DUAL",
    "EACH",
    "ELSE",
    "ELSEIF",
    "EMPTY",
    "ENCLOSED",
    "ESCAPED",
    "EXCEPT",
    "EXISTS",
    "EXIT",
    "EXPLAIN",
    "FALSE",
    "FETCH",
    "FIRST_VALUE",
    "FLOAT",
    "FOR",
    "FORCE",
    "FOREIGN",
    "FROM",
    "FULLTEXT",
    "FUNCTION",
    "GENERATED",
    "GET",
    "GRANT",
    "GROUP",
    "GROUPING",
    "GROUPS",
    "HAVING",
    "HIGH_PRIORITY",
    "HOUR_MICROSECOND",
    "HOUR_MINUTE",
    "HOUR_SECOND",
    "IF",
    "IGNORE",
    "IN",
    "INDEX",
    "INFILE",
    "INNER",
    "INOUT",
    "INSENSITIVE",
    "INSERT",
    "INT",
    "INTEGER",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "IS",
    "ITERATE",
    "JOIN",
    "JSON_TABLE",
    "KEY",
    "KEYS",
    "KILL",
    "LAG",
    "LAST_VALUE",
    "LATERAL",
    "LEAD",
    "LEADING",
    "LEAVE",
    "LEFT",
    "LIKE",
    "LIMIT",
    "LINEAR",
    "LINES",
    "LOAD",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "LOCK",
    "LONG",
    "LONGBLOB",
    "LONGTEXT",
    "LOOP",
    "LOW_PRIORITY",
    "MATCH",
    "MAXVALUE",
    "MEDIUMBLOB",
    "MEDIUMINT",
    "MEDIUMTEXT",
    "MINUTE_MICROSECOND",
    "MINUTE_SECOND",
    "MOD",
    "MODIFIES",
    "NATURAL",
    "NOT",
    "NO_WRITE_TO_BINLOG",
    "NTH_VALUE",
    "NTILE",
    "NULL",
    "NUMERIC",
    "OF",
    "ON",
    "OPTIMIZE",
    "OPTION",
    "OPTIONALLY",
    "OR",
    "ORDER",
    "OUT",
    "OUTER",
    "OUTFILE",
    "OVER",
    "PARTITION",
    "PERCENT_RANK",
    "PRECISION",
    "PRIMARY",
    "PROCEDURE",
    "PURGE",
    "RANGE",
    "RANK",
    "READ",
    "READS",
    "READ_WRITE",
    "REAL",
    "RECURSIVE",
    "REFERENCES",
    "REGEXP",
    "RELEASE",
    "RENAME",
    "REPEAT",
    "REPLACE",
    "REQUIRE",
    "RESIGNAL",
    "RESTRICT",
    "RETURN",
    "REVOKE",
    "RIGHT",
    "RLIKE",
    "ROW",
    "ROWS",
    "ROW_NUMBER",
    "SCHEMA",
    "SCHEMAS",
    "SECOND_MICROSECOND",
    "SELECT",
    "SENSITIVE",
    "SEPARATOR",
    "SET",
    "SHOW",
    "SIGNAL",
    "SMALLINT",
    "SPATIAL",
    "SPECIFIC",
    "SQL",
    "SQLEXCEPTION",
    "SQLSTATE",
    "SQLWARNING",
    "SQL_BIG_RESULT",
    "SQL_CALC_FOUND_ROWS",
    "SQL_SMALL_RESULT",
    "SSL",
    "STARTING",
    "STORED",
    "STRAIGHT_JOIN",
    "SYSTEM",
    "TABLE",
    "TERMINATED",
    "THEN",
    "TINYBLOB",
    "TINYINT",
    "TINYTEXT",
    "TO",
    "TRAILING",
    "TRIGGER",
    "TRUE",
    "UNDO",
    "UNION",
    "UNIQUE",
    "UNLOCK",
    "UNSIGNED",
    "UPDATE",
    "USAGE",
    "USE",
    "USING",
    "UTC_DATE",
    "UTC_TIME",
    "UTC_TIMESTAMP",
    "VALUES",
    "VARBINARY",
    "VARCHAR",
    "VARCHARACTER",
    "VARYING",
    "VIRTUAL",
    "WHEN",
    "WHERE",
    "WHILE",
    "WINDOW",
    "WITH",
    "WRITE",
    "XOR",
    "YEAR_MONTH",
    "ZEROFILL",
];

const TYPES: &[&str] = &[
    "BIGINT",
    "BINARY",
    "BIT",
    "BLOB",
    "BOOL",
    "BOOLEAN",
    "CHAR",
    "DATE",
    "DATETIME",
    "DECIMAL",
    "DOUBLE",
    "ENUM",
    "FLOAT",
    "GEOMETRY",
    "INT",
    "INTEGER",
    "JSON",
    "LONGBLOB",
    "LONGTEXT",
    "MEDIUMBLOB",
    "MEDIUMINT",
    "MEDIUMTEXT",
    "NUMERIC",
    "POINT",
    "REAL",
    "SET",
    "SIGNED",
    "SMALLINT",
    "TEXT",
    "TIME",
    "TIMESTAMP",
    "TINYBLOB",
    "TINYINT",
    "TINYTEXT",
    "UNSIGNED",
    "VARBINARY",
    "VARCHAR",
    "YEAR",
];

const SETTINGS: &[&str] = &[
    "autocommit",
    "character_set_client",
    "character_set_results",
    "collation_connection",
    "foreign_key_checks",
    "group_concat_max_len",
    "interactive_timeout",
    "max_execution_time",
    "names",
    "net_read_timeout",
    "sql_mode",
    "sql_safe_updates",
    "sql_select_limit",
    "time_zone",
    "transaction_isolation",
    "transaction_read_only",
    "unique_checks",
    "wait_timeout",
];

pub struct MysqlGrammar;

impl Grammar for MysqlGrammar {
    fn select_modifier(&self, p: &mut P<'_>) -> bool {
        select_modifier(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        clause(p, site)
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        table_suffix(p)
    }

    fn table(&self, p: &mut P<'_>) -> bool {
        table_list(p)
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        straight_join(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        primary(p)
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        infix_word(word)
    }
}

/// `SQL_CALC_FOUND_ROWS`, `STRAIGHT_JOIN`, `HIGH_PRIORITY`, ... after
/// `SELECT`.
pub fn select_modifier(p: &mut P<'_>) -> bool {
    let modifiers = [
        "DISTINCTROW",
        "HIGH_PRIORITY",
        "STRAIGHT_JOIN",
        "SQL_SMALL_RESULT",
        "SQL_BIG_RESULT",
        "SQL_BUFFER_RESULT",
        "SQL_NO_CACHE",
        "SQL_CACHE",
        "SQL_CALC_FOUND_ROWS",
    ];
    if modifiers.iter().any(|m| p.nth_kw(0, m)) {
        p.bump_kw();
        return true;
    }
    false
}

/// `WITH ROLLUP` after `GROUP BY`; `LOCK IN SHARE MODE` and `INTO ...` at
/// the end of a query.
pub fn clause(p: &mut P<'_>, site: Site) -> bool {
    match site {
        Site::AfterGroupBy if p.at_kws(&["WITH", "ROLLUP"]) => {
            p.bump_kw();
            p.bump_kw();
            true
        }
        Site::QueryEnd if p.at_kws(&["LOCK", "IN", "SHARE", "MODE"]) => {
            let m = p.start();
            for _ in 0..4 {
                p.bump_kw();
            }
            p.done(m, LOCK_CLAUSE);
            true
        }
        Site::QueryEnd if p.nth_kw(0, "INTO") => {
            let m = p.start();
            p.bump_kw();
            while !p.at_end() && !p.at(R_PAREN) && !p.nth_kw(0, "FOR") {
                p.bump_token();
            }
            p.done(m, INTO_CLAUSE);
            true
        }
        _ => false,
    }
}

/// Index hints, `PARTITION (p, ...)`, and the `AS OF` / `FOR SYSTEM_TIME`
/// of TiDB and MariaDB.
pub fn table_suffix(p: &mut P<'_>) -> bool {
    let hint =
        ["USE", "FORCE", "IGNORE"].iter().any(|kw| p.nth_kw(0, kw)) && (p.nth_kw(1, "INDEX") || p.nth_kw(1, "KEY"));
    if hint {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        if p.eat_kw("FOR") {
            if p.at_kws(&["ORDER", "BY"]) || p.at_kws(&["GROUP", "BY"]) {
                p.bump_kw();
                p.bump_kw();
            } else {
                p.eat_kw("JOIN");
            }
        }
        if p.at(L_PAREN) {
            p.bump_balanced();
        }
        p.done(m, OPTIONS);
        return true;
    }
    if p.nth_kw(0, "PARTITION") && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_kw();
        p.bump_balanced();
        p.done(m, OPTIONS);
        return true;
    }
    let as_of = (p.nth_kw(0, "AS") && p.nth_kw(1, "OF")) || (p.nth_kw(0, "FOR") && p.nth_kw(1, "SYSTEM_TIME"));
    if as_of {
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        if p.at_kws(&["AS", "OF"]) {
            p.bump_kw();
            p.bump_kw();
        } else if p.at_kw("ALL") {
            p.bump_kw();
        }
        if p.at_kw("TIMESTAMP") {
            p.bump_kw();
        }
        expr::expr(p);
        p.done(m, OPTIONS);
        return true;
    }
    false
}

/// A bracketed group of tables, which MySQL lets a list be: `JOIN (t2, t3)
/// ON ...` joins the cross join of the two. A bracketed join without a
/// comma reads as the shared grammar reads it.
pub fn table_list(p: &mut P<'_>) -> bool {
    use crate::lsp::sql::grammar::{query, starts_query};
    if !p.at(L_PAREN) || starts_query(p, 1) || !p.enter() {
        return false;
    }
    let group = p.start();
    p.bump();
    query::from_item(p);
    while p.eat(COMMA) {
        query::from_item(p);
    }
    p.expect(R_PAREN, "`)`");
    p.done(group, JOIN_EXPR);
    p.leave();
    true
}

/// `STRAIGHT_JOIN t [ON ...]`
pub fn straight_join(p: &mut P<'_>) -> bool {
    if !p.nth_kw(0, "STRAIGHT_JOIN") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    crate::lsp::sql::grammar::query::table_ref(p);
    crate::lsp::sql::grammar::query::join_condition(p);
    p.done(m, JOIN_CLAUSE);
    true
}

/// `MATCH (columns) AGAINST (text [mode])` and `BINARY x`.
pub fn primary(p: &mut P<'_>) -> Option<CompletedMarker> {
    if p.nth_kw(0, "MATCH") && p.nth(1) == L_PAREN {
        let m = p.start();
        p.bump_kw();
        crate::lsp::sql::grammar::column_list(p, Role::Column);
        if p.expect_kw("AGAINST") && p.expect(L_PAREN, "`(`") {
            expr::expr_bp(p, power::LIKE + 1);
            while !p.at_end() && !p.at(R_PAREN) {
                p.bump_token();
            }
            p.expect(R_PAREN, "`)`");
        }
        return Some(p.done(m, CALL_EXPR));
    }
    if p.nth_kw(0, "BINARY") && !matches!(p.nth(1), L_PAREN | COMMA | R_PAREN | SyntaxKind::EOF) {
        let m = p.start();
        p.bump_kw();
        expr::expr_bp(p, power::UNARY);
        return Some(p.done(m, UNARY_EXPR));
    }
    None
}

/// The operators MySQL writes as words.
pub fn infix_word(word: &str) -> Option<u8> {
    match word.to_ascii_uppercase().as_str() {
        "DIV" | "MOD" => Some(power::MUL),
        "XOR" => Some(power::XOR),
        "REGEXP" | "RLIKE" | "SOUNDS" => Some(power::LIKE),
        "MEMBER" => Some(power::COMPARE),
        _ => None,
    }
}
