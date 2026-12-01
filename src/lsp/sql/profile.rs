//! A SQL dialect as data plus a few grammar hooks. (D-052)
//!
//! The parser, the semantic model and every feature are shared by the SQL
//! family. What tells one dialect from another lives here: how its text is
//! lexed (`Lexing`), which words it reserves, its types and settings, how
//! the formatter and code actions write it (`Style`), and the handful of
//! places where its grammar goes beyond the shared one (`Grammar`). A
//! dialect is one file under `dialects/` that fills in a `Profile` and,
//! where it needs to, implements `Grammar`; `dialects::for_dialect` lists
//! them.

use crate::lsp::service::{CodeAction, Query};
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};

use super::parser::P;
use super::service::Stmt;

pub struct Profile {
    /// The `dialect::DIALECTS` id this profile was written for.
    pub id: &'static str,
    /// Whether the dialect's own grammar reads it. A dialect without a
    /// profile of its own yet is read with the generic one, for completion
    /// and hover only: its syntax errors, unknown names and formatting
    /// would be guesses, so they are not offered.
    pub checked: bool,
    pub lexing: Lexing,
    pub syntax: Syntax,
    /// Words that are never bare names, upper case and sorted.
    pub reserved: &'static [&'static str],
    /// Words that may be names but not an alias written without `AS`,
    /// because a clause starts with them; upper case and sorted.
    pub clause_words: &'static [&'static str],
    /// Type names offered after `::`, `AS` in `CAST` and in column
    /// definitions.
    pub types: &'static [&'static str],
    /// Words that stand for a value without brackets (`CURRENT_DATE`).
    pub bare_functions: &'static [&'static str],
    /// Columns every table has without listing them (`rowid`, `ctid`),
    /// lower case.
    pub pseudo_columns: &'static [&'static str],
    /// Prefixes of the engine's own tables and schemas, lower case: names
    /// starting so are never reported unknown.
    pub system_names: &'static [&'static str],
    /// Settings offered after `SET`, `SHOW` or `PRAGMA`.
    pub settings: &'static [&'static str],
    pub style: Style,
    pub grammar: &'static dyn Grammar,
}

/// How the dialect's text splits into tokens.
#[derive(Debug, Clone, Copy)]
pub struct Lexing {
    /// `#` starts a comment (MySQL).
    pub hash_comments: bool,
    /// `/* /* */ */` nests (PostgreSQL, DuckDB).
    pub nested_comments: bool,
    /// `` `name` `` is a quoted name.
    pub backtick_names: bool,
    /// `[name]` is a quoted name (SQLite, Access).
    pub bracket_names: bool,
    /// `"text"` is a string, not a name (MySQL without `ANSI_QUOTES`).
    pub double_quote_strings: bool,
    /// A backslash escapes the next character in `'...'` (MySQL).
    pub backslash_escapes: bool,
    /// `$$...$$` and `$tag$...$tag$` strings.
    pub dollar_quotes: bool,
    /// Letters that may stand right before a quote to make a string of
    /// another kind (`E'\n'`, `X'00'`, `N'é'`), upper case.
    pub string_prefixes: &'static [&'static str],
    pub params: Params,
    /// Operators longer than one character, longest first.
    pub operators: &'static [&'static str],
    /// Any run of operator characters is one operator (PostgreSQL's own
    /// operators, such as `@>` or `<->`).
    pub free_operators: bool,
    /// A word may start with digits, as `1st_place` (MySQL).
    pub digit_words: bool,
}

/// Which forms of bind parameter or variable the dialect has.
#[derive(Debug, Clone, Copy)]
pub struct Params {
    /// `$1`
    pub dollar_number: bool,
    /// `$name`
    pub dollar_name: bool,
    /// `?` and `?1`
    pub question: bool,
    /// `:name`
    pub colon_name: bool,
    /// `@name` (and `@@name`, MySQL's system variables)
    pub at_name: bool,
}

/// Grammar the shared parser reads only for dialects that have it.
#[derive(Debug, Clone, Copy)]
pub struct Syntax {
    /// `LIMIT offset, count`
    pub limit_comma: bool,
    /// `FETCH FIRST n ROWS ONLY`
    pub fetch_first: bool,
    /// `||` is OR rather than concatenation (MySQL's default).
    pub pipes_are_or: bool,
    /// `QUALIFY` filters window results.
    pub qualify: bool,
    /// `FROM t SELECT ...` and a bare `FROM t` (DuckDB).
    pub from_first: bool,
    /// A comma may end a select list (DuckDB).
    pub trailing_comma: bool,
    /// `{'a': 1}` struct literals (DuckDB).
    pub struct_literals: bool,
    /// `[1, 2]` list literals (DuckDB).
    pub list_literals: bool,
    /// `UPDATE a, b SET ...` and `DELETE a, b FROM ...` (MySQL).
    pub multi_table_dml: bool,
    /// `SELECT ... FROM 'file.csv'` (DuckDB).
    pub file_tables: bool,
    /// A select list may be empty: `SELECT FROM t`, `SELECT;`
    /// (PostgreSQL).
    pub empty_select_list: bool,
}

/// How the formatter and code actions write the dialect.
#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub keyword_case: Case,
    /// How a query is cut to a number of rows.
    pub row_limit: RowLimit,
    /// Every way of cutting rows the dialect accepts; a query's limit can
    /// be rewritten from one to another of these.
    pub limit_forms: &'static [RowLimit],
    /// The quotes around a name that needs them.
    pub quote: (char, char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    Upper,
    Lower,
    /// Keywords are left as written.
    Preserve,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowLimit {
    /// `LIMIT n`
    Limit,
    /// `FETCH FIRST n ROWS ONLY`
    Fetch,
    /// `SELECT TOP n`
    Top,
}

/// The places where a dialect's grammar goes beyond the shared one. Each
/// hook looks at the parser where it stands and either parses what it
/// knows, returning that it did, or leaves the parser untouched.
pub trait Grammar: Sync {
    /// A statement the shared grammar does not know, at its first word
    /// (`PRAGMA`, `SUMMARIZE`, `ATTACH`, ...).
    fn statement(&self, _p: &mut P<'_>) -> bool {
        false
    }

    /// A word right after `SELECT` (and `DISTINCT`), such as MySQL's
    /// `SQL_CALC_FOUND_ROWS`.
    fn select_modifier(&self, _p: &mut P<'_>) -> bool {
        false
    }

    /// A clause of a query the shared grammar does not know, where one may
    /// stand (after the `WHERE`, after the `ORDER BY`, ...).
    fn clause(&self, _p: &mut P<'_>, _site: Site) -> bool {
        false
    }

    /// What may follow a table in `FROM`: index hints, sampling.
    fn table_suffix(&self, _p: &mut P<'_>) -> bool {
        false
    }

    /// A join the shared grammar does not know (`ASOF JOIN`).
    fn join(&self, _p: &mut P<'_>) -> bool {
        false
    }

    /// An expression the shared grammar does not know.
    fn primary(&self, _p: &mut P<'_>) -> Option<CompletedMarker> {
        None
    }

    /// An operator word the shared grammar does not know (`DIV`, `GLOB`),
    /// with how tightly it binds (see `expr::Power`).
    fn infix_word(&self, _word: &str) -> Option<u8> {
        None
    }

    /// An operator of one or more tokens where the parser stands, which
    /// the shared grammar does not know or reads otherwise (`CONTAINS
    /// KEY`, `=~`, `??`): how many tokens it takes and how tightly it
    /// binds. Asked before the shared operators.
    fn infix(&self, _p: &P<'_>) -> Option<(usize, u8)> {
        None
    }

    /// The tokens of `text`, for a dialect whose text the shared lexer
    /// cannot split alone (InfluxQL's `/regex/`, CQL's `//` comments).
    /// `None` leaves it to the shared lexer.
    fn lex(&self, _text: &str, _rules: &Lexing) -> Option<Vec<Lexeme>> {
        None
    }

    /// Whether `name` may be written bare, where the dialect's rule is not
    /// the shared one (letters, digits and `_`, not reserved): CQL folds a
    /// bare name to lower case, and SOQL cannot quote a name at all.
    fn bare_name(&self, _name: &str) -> Option<bool> {
        None
    }

    /// Tokens only this dialect has, at the start of `rest`, tried before
    /// the shared lexer's at each place: pushed to `out`, returning true,
    /// or nothing. `prev` is the kind of the token just before, whitespace
    /// included, for forms that depend on what they touch (`raw:path`
    /// against `= :param`).
    fn lex_token(&self, _rest: &str, _prev: Option<SyntaxKind>, _out: &mut Vec<Lexeme>) -> bool {
        false
    }

    /// What may stand in `FROM` beyond the shared forms (Spark's `VALUES`
    /// without brackets).
    fn table(&self, _p: &mut P<'_>) -> bool {
        false
    }

    /// Whether a suffix only this dialect has follows an expression
    /// (`raw:path`, ClickHouse's `t.1`). Checked before the shared ones.
    fn at_postfix(&self, _p: &P<'_>) -> bool {
        false
    }

    /// Read the suffix `at_postfix` found.
    fn postfix(&self, _p: &mut P<'_>) {}

    /// A modifier of `*` beyond `EXCLUDE`, `EXCEPT`, `REPLACE` and `RENAME`
    /// (Snowflake's `ILIKE`, ClickHouse's `APPLY`).
    fn star_modifier(&self, _p: &mut P<'_>) -> bool {
        false
    }

    /// What may follow the first word of a type, given in upper case
    /// (`ARRAY<INT64>`).
    fn type_suffix(&self, _p: &mut P<'_>, _first: &str) -> bool {
        false
    }

    /// A word or group between `EXPLAIN` and its statement.
    fn explain_option(&self, _p: &mut P<'_>) -> bool {
        false
    }

    /// One item of a `WITH` clause the shared grammar does not know
    /// (ClickHouse's `WITH expr AS name`).
    fn with_item(&self, _p: &mut P<'_>) -> bool {
        false
    }

    /// Tables and views the engine itself provides, with a line about
    /// each, offered where a table goes and shown on hover.
    fn system_relations(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// Code actions only this dialect offers, for the statement at `rel`.
    fn code_actions(&self, _q: &Query<'_>, _statement: &Stmt<'_>, _rel: usize, _out: &mut Vec<CodeAction>) {}
}

/// Where in a query a dialect clause may stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Site {
    /// After the `FROM` clause, before `WHERE`.
    AfterFrom,
    /// After the `WHERE` clause (or `FROM`, without one), before `GROUP
    /// BY` (QuestDB's `SAMPLE BY`, TDengine's windows, Snowflake's
    /// `CONNECT BY`).
    AfterWhere,
    /// After the `GROUP BY` items (`WITH ROLLUP`).
    AfterGroupBy,
    /// After everything else in a query (`FOR UPDATE`, `LOCK IN SHARE
    /// MODE`, `USING SAMPLE`).
    QueryEnd,
}

/// The grammar of a dialect with nothing to add.
pub struct Shared;

impl Grammar for Shared {}

impl Profile {
    pub fn is_reserved(&self, word: &str) -> bool {
        contains(self.reserved, word)
    }

    /// Whether `word` may not be an alias written without `AS`.
    pub fn ends_alias(&self, word: &str) -> bool {
        self.is_reserved(word) || contains(self.clause_words, word)
    }

    pub fn is_bare_function(&self, word: &str) -> bool {
        self.bare_functions.iter().any(|f| f.eq_ignore_ascii_case(word))
    }
}

/// Whether the sorted upper-case `list` holds `word`, in any case.
pub fn contains(list: &[&str], word: &str) -> bool {
    list.binary_search_by(|probe| probe.bytes().cmp(word.bytes().map(|b| b.to_ascii_uppercase())))
        .is_ok()
}
