//! QuestDB's SQL, for time series.
//!
//! Beyond the shared grammar it has `SAMPLE BY 1h [FROM a TO b]
//! [FILL(...)] [ALIGN TO CALENDAR [TIME ZONE tz] [WITH OFFSET o] | ALIGN
//! TO FIRST OBSERVATION]`, `LATEST ON ts PARTITION BY column` (and the
//! older `LATEST BY column`), `ASOF`, `LT` and `SPLICE` joins on time,
//! `timestamp(ts)` naming a result's designated timestamp, `DECLARE @x :=
//! value` before a query, intervals written as strings (`ts IN
//! '2024-01-01;1d'`), durations (`5m`, `1d`), `LIMIT -n` for the last
//! rows, and geohash literals (`#u33d`, `##0110`).

use super::forms;
use crate::lsp::sql::grammar::{expr, query};
use crate::lsp::sql::lexer;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::SqlService;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::{CompletedMarker, Lexeme};

pub static QUESTDB: Profile = Profile {
    id: "questdb",
    // QuestDB matches table and column names in any case, quoted or not.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: false,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: false,
        string_prefixes: &[],
        params: Params {
            dollar_number: true,
            dollar_name: false,
            question: false,
            colon_name: false,
            at_name: true,
            colon_quoted: false,
            percent: false,
        },
        operators: &["<<=", ">>=", "::", ":=", "||", "<=", ">=", "<>", "!=", "!~", "<<", ">>"],
        free_operators: false,
        digit_words: true,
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
        file_tables: true,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: &["ALIGN", "ASOF", "FILL", "LATEST", "LT", "SAMPLE", "SPLICE", "TOLERANCE"],
    types: &[
        "ARRAY",
        "BINARY",
        "BOOLEAN",
        "BYTE",
        "CHAR",
        "DATE",
        "DECIMAL",
        "DOUBLE",
        "FLOAT",
        "GEOHASH",
        "INT",
        "INTERVAL",
        "IPV4",
        "LONG",
        "LONG256",
        "SHORT",
        "STRING",
        "SYMBOL",
        "TIMESTAMP",
        "TIMESTAMP_NS",
        "UUID",
        "VARCHAR",
    ],
    bare_functions: &[],
    pseudo_columns: &[],
    system_names: &["information_schema", "pg_", "telemetry"],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &QuestGrammar,
};

pub static SERVICE: SqlService = SqlService { profile: &QUESTDB };

/// The words QuestDB never takes as a bare name; `timestamp`, `symbol`
/// and the like stay names, as its own tables use them.
const RESERVED: &[&str] = &[
    "ALL",
    "AND",
    "AS",
    "ASC",
    "BETWEEN",
    "BY",
    "CASE",
    "CAST",
    "CROSS",
    "DESC",
    "DISTINCT",
    "ELSE",
    "END",
    "EXCEPT",
    "FALSE",
    "FROM",
    "GROUP",
    "HAVING",
    "IN",
    "INNER",
    "INTERSECT",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NOT",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "SELECT",
    "THEN",
    "TRUE",
    "UNION",
    "WHEN",
    "WHERE",
    "WITH",
];

pub struct QuestGrammar;

impl Grammar for QuestGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        declare(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        match site {
            Site::AfterFrom => latest_by(p),
            Site::AfterWhere => latest_on(p) || latest_by(p) || sample_by(p),
            _ => false,
        }
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        // `timestamp(ts)`: which column is the designated timestamp.
        if !p.nth_kw(0, "TIMESTAMP") || p.nth(1) != L_PAREN {
            return false;
        }
        let m = p.start();
        p.bump_kw();
        forms::args(p, &[]);
        p.done(m, OPTIONS);
        true
    }

    fn join(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            for phrase in [&["ASOF", "JOIN"], &["LT", "JOIN"], &["SPLICE", "JOIN"]] {
                p.at_kws(phrase);
            }
        }
        let starts = ["ASOF", "LT", "SPLICE"].iter().any(|kw| p.nth_kw(0, kw)) && p.nth_kw(1, "JOIN");
        if !starts {
            return false;
        }
        let m = p.start();
        p.bump_kw();
        p.bump_kw();
        query::table_ref(p);
        query::join_condition(p);
        if p.at_kw("TOLERANCE") {
            p.bump_kw();
            expr::expr(p);
        }
        p.done(m, JOIN_CLAUSE);
        true
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        forms::duration(p)
    }

    fn infix_word(&self, word: &str) -> Option<u8> {
        // A geohash `WITHIN` a list of geohashes.
        word.eq_ignore_ascii_case("WITHIN").then_some(expr::power::LIKE)
    }

    fn lex(&self, text: &str, rules: &Lexing) -> Option<Vec<Lexeme>> {
        Some(geohashes(text, lexer::lex(text, rules)))
    }
}

/// `DECLARE @a := value, ... query`: the query, with its variables first.
fn declare(p: &mut P<'_>) -> bool {
    if !p.at_kw("DECLARE") {
        return false;
    }
    let m = p.start();
    let variables = p.start();
    p.bump_kw();
    loop {
        if !p.eat(PARAMETER) {
            p.error(format!("expected a variable such as `@limit`, found {}", p.describe()));
            break;
        }
        if !p.eat_op(":=") {
            p.error(format!("expected `:=`, found {}", p.describe()));
            break;
        }
        expr::expr(p);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.done(variables, DIALECT_CLAUSE);
    if !crate::lsp::sql::grammar::starts_query(p, 0) {
        p.error(format!("expected a query, found {}", p.describe()));
    }
    query::query_rest(p, m);
    true
}

/// `LATEST BY column, ...`, QuestDB's older form, after `FROM` or `WHERE`.
fn latest_by(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["LATEST", "BY"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    forms::by_list(p);
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `LATEST ON timestamp PARTITION BY column, ...`
fn latest_on(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["LATEST", "ON"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    if !p.at_name(Role::Column) {
        p.error(format!("expected the timestamp column, found {}", p.describe()));
    } else {
        expr::expr(p);
    }
    if p.at_kw("PARTITION") {
        p.bump_kw();
        forms::by_list(p);
    } else {
        p.error(format!("expected `PARTITION BY`, found {}", p.describe()));
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// What `FILL(...)` takes besides values.
const FILLS: &[&str] = &["NONE", "NULL", "PREV", "LINEAR"];

/// `SAMPLE BY interval [FROM a TO b] [FILL(...)] [ALIGN TO ...]`
fn sample_by(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["SAMPLE", "BY"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    expr::expr(p);
    if p.at_kw("FROM") {
        p.bump_kw();
        expr::expr(p);
        if p.expect_kw("TO") {
            expr::expr(p);
        }
    }
    if p.at_kw("FILL") && p.nth(1) == L_PAREN {
        p.bump_kw();
        forms::args(p, FILLS);
    }
    if p.at_kws(&["ALIGN", "TO"]) {
        p.bump_kw();
        p.bump_kw();
        if p.at_kws(&["FIRST", "OBSERVATION"]) {
            p.bump_kw();
            p.bump_kw();
        } else if p.eat_kw("CALENDAR") {
            if p.at_kws(&["TIME", "ZONE"]) {
                p.bump_kw();
                p.bump_kw();
                expr::expr(p);
            }
            if p.at_kws(&["WITH", "OFFSET"]) {
                p.bump_kw();
                p.bump_kw();
                expr::expr(p);
            }
        } else {
            p.error(format!(
                "expected `CALENDAR` or `FIRST OBSERVATION`, found {}",
                p.describe()
            ));
        }
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// The shared lexer's tokens with each geohash literal (`#u33d`, `##0110`,
/// `#sp052w92p1p8/32`) made one number, as QuestDB reads it.
fn geohashes(text: &str, lexemes: Vec<Lexeme>) -> Vec<Lexeme> {
    let mut out: Vec<Lexeme> = Vec::with_capacity(lexemes.len());
    let mut at = 0;
    let mut i = 0;
    while i < lexemes.len() {
        let lexeme = lexemes[i];
        let piece = &text[at..at + lexeme.len];
        if lexeme.kind == OPERATOR && piece == "#" {
            // `#` or `##`, then the characters right after it.
            let mut j = i + 1;
            let mut len = lexeme.len;
            if j < lexemes.len() && lexemes[j].kind == OPERATOR && &text[at + len..at + len + lexemes[j].len] == "#" {
                len += lexemes[j].len;
                j += 1;
            }
            let digits = j < lexemes.len() && matches!(lexemes[j].kind, IDENT | SyntaxKind::NUMBER);
            if digits {
                len += lexemes[j].len;
                j += 1;
                // `/bits`
                let slash = j + 1 < lexemes.len()
                    && lexemes[j].kind == OPERATOR
                    && &text[at + len..at + len + lexemes[j].len] == "/"
                    && lexemes[j + 1].kind == SyntaxKind::NUMBER;
                if slash {
                    len += lexemes[j].len + lexemes[j + 1].len;
                    j += 2;
                }
                out.push(Lexeme {
                    kind: SyntaxKind::NUMBER,
                    len,
                });
                at += len;
                i = j;
                continue;
            }
        }
        out.push(lexeme);
        at += lexeme.len;
        i += 1;
    }
    out
}
