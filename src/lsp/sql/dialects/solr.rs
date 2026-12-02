//! The SQL of Solr's SQL handler, on Calcite's parser with MySQL's lexical
//! rules (see `calcite`): names in backticks, strings in single quotes.
//!
//! A Solr document holds JSON requests and SQL statements side by side;
//! Solr's service (`json::service::SolrService`) sends each SQL statement
//! here. The handler reads one collection per query: no joins, no `FETCH`,
//! and a `WHERE` that compares fields to values or to Solr query text in a
//! string (`text = 'power OR cord'`, `price = '[0 TO 100]'`).

use super::calcite;
use super::druid::{CALCITE_LEXING, CALCITE_SYNTAX};
use crate::lsp::sql::parser::P;
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Profile, RowLimit, Style, Syntax};
use crate::lsp::sql::service::SqlService;
use crate::lsp::syntax::parser::CompletedMarker;

pub static SOLR: Profile = Profile {
    id: "solr",
    // Solr never folds a field's name; backticks only let it hold other
    // characters.
    unquoted_case: Case::Preserve,
    lexing: Lexing {
        backtick_names: true,
        ..CALCITE_LEXING
    },
    syntax: Syntax {
        fetch_first: false,
        ..CALCITE_SYNTAX
    },
    reserved: calcite::RESERVED,
    clause_words: &[],
    types: calcite::TYPES,
    bare_functions: &["CURRENT_DATE", "CURRENT_TIMESTAMP"],
    // The relevance of a document to the query, which any query may read.
    pseudo_columns: &["score"],
    system_names: &[],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('`', '`'),
    },
    grammar: &SolrGrammar,
};

pub static SERVICE: SqlService = SqlService { profile: &SOLR };

pub struct SolrGrammar;

impl Grammar for SolrGrammar {
    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        calcite::primary(p)
    }
}
