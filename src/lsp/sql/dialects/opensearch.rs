//! OpenSearch's SQL, over its indices.
//!
//! Names that SQL does not allow bare (`logs-2024`, `@timestamp`, index
//! patterns) go in backticks, and strings take single or double quotes.
//! Full-text search is written with relevance functions in `WHERE`, whose
//! fields may be a list and whose options are `name = value` arguments
//! (`multi_match(['title', 'body^2'], 'wild', operator = 'AND')`).
//! `SHOW TABLES LIKE 'logs%'` and `DESCRIBE TABLES LIKE 't' COLUMNS LIKE
//! 'c%'` list indices and fields, and `LIMIT offset, count` pages.

use crate::lsp::sql::grammar::expr;
use crate::lsp::sql::parser::P;
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Style, Syntax};
use crate::lsp::sql::service::SqlService;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::CompletedMarker;

pub static OPENSEARCH: Profile = Profile {
    id: "opensearch",
    // OpenSearch never folds an index's or a field's name; backticks only
    // let it hold other characters.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: true,
        bracket_names: false,
        double_quote_strings: true,
        backslash_escapes: false,
        dollar_quotes: false,
        string_prefixes: &[],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: false,
            colon_name: false,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["<=", ">=", "<>", "!=", "||"],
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
        list_literals: true,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    clause_words: &[],
    types: &[
        "BINARY",
        "BOOLEAN",
        "BYTE",
        "DATE",
        "DOUBLE",
        "FLOAT",
        "GEO_POINT",
        "INT",
        "INTEGER",
        "IP",
        "KEYWORD",
        "LONG",
        "NESTED",
        "OBJECT",
        "SHORT",
        "STRING",
        "TEXT",
        "TIME",
        "TIMESTAMP",
    ],
    bare_functions: &["CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP"],
    pseudo_columns: &["_id", "_index", "_routing", "_score"],
    system_names: &[],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('`', '`'),
    },
    grammar: &OpenSearchGrammar,
};

pub static SERVICE: SqlService = SqlService { profile: &OPENSEARCH };

/// The words OpenSearch's SQL never takes as a bare name.
const RESERVED: &[&str] = &[
    "ALL", "AND", "AS", "ASC", "BETWEEN", "BY", "CASE", "CAST", "CROSS", "DESC", "DESCRIBE", "DISTINCT", "ELSE", "END",
    "EXISTS", "FALSE", "FROM", "FULL", "GROUP", "HAVING", "IN", "INNER", "IS", "JOIN", "LEFT", "LIKE", "LIMIT", "NOT",
    "NULL", "ON", "OR", "ORDER", "OUTER", "RIGHT", "SELECT", "SHOW", "THEN", "TRUE", "UNION", "WHEN", "WHERE",
];

/// The relevance functions, whose options are `name = value` arguments.
const RELEVANCE: &[&str] = &[
    "MATCH",
    "MATCHPHRASE",
    "MATCHPHRASEQUERY",
    "MATCHQUERY",
    "MATCH_BOOL_PREFIX",
    "MATCH_PHRASE",
    "MATCH_PHRASE_PREFIX",
    "MATCH_QUERY",
    "MULTIMATCH",
    "MULTIMATCHQUERY",
    "MULTI_MATCH",
    "QUERY",
    "QUERY_STRING",
    "SCORE",
    "SCOREQUERY",
    "SCORE_QUERY",
    "SIMPLE_QUERY_STRING",
    "WILDCARDQUERY",
    "WILDCARD_QUERY",
];

pub struct OpenSearchGrammar;

impl Grammar for OpenSearchGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        describe_tables(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        let relevance =
            p.at(IDENT) && p.nth(1) == L_PAREN && RELEVANCE.iter().any(|f| f.eq_ignore_ascii_case(p.text()));
        relevance.then(|| relevance_call(p))
    }
}

/// `DESCRIBE TABLES LIKE 'pattern' [COLUMNS LIKE 'pattern']`: patterns,
/// not names, so read as words.
fn describe_tables(p: &mut P<'_>) -> bool {
    if !(p.nth_kw(0, "DESCRIBE") && p.nth_kw(1, "TABLES")) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    while !p.at_end() {
        if p.at_any_kw(&["LIKE", "COLUMNS"]) {
            p.bump_kw();
        } else {
            p.bump_token();
        }
    }
    p.done(m, DESCRIBE_STMT);
    true
}

/// A relevance function's call: fields, query text, and `name = value`
/// options, each option's name a word of the function's, not a column.
fn relevance_call(p: &mut P<'_>) -> CompletedMarker {
    let m = p.start();
    expr::callee(p);
    let args = p.start();
    p.bump();
    if p.enter() {
        while !p.at_end() && !p.at(R_PAREN) {
            if matches!(p.current(), IDENT | SyntaxKind::QUOTED_NAME) && p.nth_op(1, "=") {
                let named = p.start();
                let name = p.start();
                p.bump_as(IDENT);
                p.done(name, NAME);
                p.bump();
                expr::expr(p);
                p.done(named, NAMED_ARG);
            } else if expr::expr(p).is_none() {
                p.recover("", |p| p.at(COMMA) || p.at(R_PAREN));
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        p.leave();
    }
    if !p.at(R_PAREN) && !p.at_end() {
        p.recover(format!("expected `,` or `)`, found {}", p.describe()), |p| {
            p.at(R_PAREN)
        });
    }
    p.expect(R_PAREN, "`)`");
    p.done(args, ARG_LIST);
    p.done(m, CALL_EXPR)
}
