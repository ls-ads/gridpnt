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
    /// How the database reads a name written without quotes: as its upper
    /// case (Oracle, Snowflake), as its lower case (PostgreSQL, CQL), or as
    /// written (`Preserve`) where quotes never change what a name names.
    /// A name in other letters than its fold gives must be quoted to keep
    /// them, so "Quote" writes a bare name in its folded letters and
    /// completion quotes a catalog name whose letters differ
    /// (`navigate::catalog_name`). Every dialect says, with its reason.
    pub unquoted_case: Case,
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
    /// psql's `:'name'` and `:"name"`: a variable put in as a string or
    /// as a name.
    pub colon_quoted: bool,
    /// `%s` and `%(name)s`, the placeholders of Python's drivers (psycopg,
    /// PyMySQL), where a value goes; elsewhere `%` stays the remainder.
    pub percent: bool,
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
    /// Left as written: keywords by the formatter, names by the database.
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
    /// bare name to lower case, SOQL cannot quote a name at all, and most
    /// of wave L3's dialects take `$` or `#` in a name (`V$SESSION`,
    /// T-SQL's `#recent`). Where a dialect folds bare names (Oracle, Db2,
    /// HANA, Firebird), the fold need not be this rule's: a name written in
    /// the document is right as written, and one from the catalog is
    /// quoted for its case by `navigate::catalog_name`, from
    /// `Profile::unquoted_case`.
    fn bare_name(&self, _name: &str) -> Option<bool> {
        None
    }

    /// Tokens only this dialect has, at the start of `rest`, tried before
    /// the shared lexer's at each place: pushed to `out`, returning true,
    /// or nothing. `prev` is the kind of the token just before, whitespace
    /// included, for forms that depend on what they touch (`raw:path`
    /// against `= :param`; Oracle's `q'[...]'`, T-SQL's `#temp`).
    fn lex_token(&self, _rest: &str, _prev: Option<SyntaxKind>, _out: &mut Vec<Lexeme>) -> bool {
        false
    }

    /// What may stand in `FROM` beyond the shared forms, before its alias
    /// (Spark's `VALUES` without brackets, Db2's `FINAL TABLE (INSERT
    /// ...)`).
    fn table(&self, _p: &mut P<'_>) -> bool {
        false
    }

    /// Whether a suffix only this dialect has follows an expression
    /// (`raw:path`, ClickHouse's `t.1`, Oracle's `(+)`, Teradata's
    /// `(FORMAT '...')`, Db2's `30 DAYS`). Checked before the shared ones.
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

    /// Code actions only this dialect offers, for the statement at `rel`
    /// (offsets from its start).
    fn code_actions(&self, _q: &Query<'_>, _statement: &Stmt<'_>, _rel: usize, _out: &mut Vec<CodeAction>) {}

    /// The keyword a word stands for, where the dialect abbreviates one
    /// (Teradata's `SEL` for `SELECT`), upper case.
    fn keyword_alias(&self, _word: &str) -> Option<&'static str> {
        None
    }

    /// Whether a new statement starts where the parser stands although no
    /// `;` ended the one before (a T-SQL batch, a SQL*Plus command on a
    /// line of its own). Statements read only as words stop there too.
    fn ends_statement(&self, _p: &P<'_>) -> bool {
        false
    }

    /// The bracketed arguments of a call the dialect reads its own way
    /// (T-SQL's `CONVERT(type, value)`), as an `ARG_LIST`; `name` is the
    /// function's name in upper case.
    fn arguments(&self, _p: &mut P<'_>, _name: &str) -> bool {
        false
    }

    /// Whether the dialect's `IF ... THEN`, `LOOP`, `WHILE ... DO`, `REPEAT`
    /// and `CASE` statements run to an `END` of their own (PL/SQL, SQL PL,
    /// SQLScript, Teradata's SPL), as a `BEGIN` does in every dialect.
    fn control_ends(&self) -> bool {
        false
    }
}

/// Where in a query a dialect clause may stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Site {
    /// Right after the select list, where `INTO` stands: dialects whose
    /// `SELECT ... INTO` names variables rather than a new table read it
    /// here (Oracle's `BULK COLLECT INTO`).
    Into,
    /// After the `FROM` clause, before `WHERE`.
    AfterFrom,
    /// After the `WHERE` clause (or `FROM`, without one), before `GROUP
    /// BY` (QuestDB's `SAMPLE BY`, TDengine's windows, Snowflake's
    /// `CONNECT BY`).
    AfterWhere,
    /// After any clause of a `SELECT` once `FROM` is read, before the
    /// query's `ORDER BY` (Oracle's `CONNECT BY` and `MODEL`, Firebird's
    /// `PLAN`, Teradata's `SAMPLE`).
    InSelect,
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

/// For `Grammar::lex_token`: the one token a dialect found at the start of
/// the text, if it found one, pushed to `out`.
pub fn push_token(found: Option<(SyntaxKind, usize)>, out: &mut Vec<Lexeme>) -> bool {
    match found {
        Some((kind, len)) => {
            out.push(Lexeme { kind, len });
            true
        }
        None => false,
    }
}

/// Whether `name` is an ASCII letter or `_`, then letters, digits, `_` and
/// any of the characters in `extra`.
pub fn plain_name(name: &str, extra: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || extra.contains(c))
}

/// Whether the sorted upper-case `list` holds `word`, in any case.
pub fn contains(list: &[&str], word: &str) -> bool {
    list.binary_search_by(|probe| probe.bytes().cmp(word.bytes().map(|b| b.to_ascii_uppercase())))
        .is_ok()
}
