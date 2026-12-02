//! Apache Pinot's SQL, on Calcite's parser (see `calcite`).
//!
//! Beyond Calcite it has `LIMIT offset, count`, query options set before
//! the query (`SET timeoutMs = 10000;`) or after it (`OPTION(timeoutMs =
//! 10000)`), and its own functions (`DATETIMECONVERT`, `DISTINCTCOUNTHLL`,
//! `JSON_MATCH`, `TEXT_MATCH`, ...). The multi-stage engine adds joins,
//! subqueries and window functions, which the shared grammar reads; its
//! join hints are comments (`/*+ joinOptions(...) */`).

use super::calcite;
use super::druid::{CALCITE_LEXING, CALCITE_SYNTAX};
use super::forms;
use crate::lsp::sql::parser::P;
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::SqlService;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::CompletedMarker;

pub static PINOT: Profile = Profile {
    id: "pinot",
    // Pinot never folds a name; quotes only let it hold other characters.
    unquoted_case: Case::Preserve,
    // `$docId`, `$hostName` and `$segmentName` are Pinot's own columns.
    lexing: Lexing {
        params: Params {
            dollar_name: true,
            ..CALCITE_LEXING.params
        },
        ..CALCITE_LEXING
    },
    syntax: Syntax {
        limit_comma: true,
        fetch_first: false,
        ..CALCITE_SYNTAX
    },
    reserved: calcite::RESERVED,
    clause_words: &["OPTION"],
    types: &[
        "BIGINT",
        "BIG_DECIMAL",
        "BOOLEAN",
        "BYTES",
        "DOUBLE",
        "FLOAT",
        "INT",
        "INTEGER",
        "JSON",
        "LONG",
        "STRING",
        "TIMESTAMP",
        "VARCHAR",
    ],
    bare_functions: &["CURRENT_TIMESTAMP"],
    pseudo_columns: &[],
    system_names: &[],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &PinotGrammar,
};

pub static SERVICE: SqlService = SqlService { profile: &PINOT };

/// Pinot's query options, for `SET` and `OPTION(...)`.
const SETTINGS: &[&str] = &[
    "enableNullHandling",
    "explainPlanVerbose",
    "groupTrimThreshold",
    "inPredicatePreSorted",
    "maxExecutionThreads",
    "maxQueryResponseSizeBytes",
    "maxRowsInJoin",
    "maxServerResponseSizeBytes",
    "minSegmentGroupTrimSize",
    "minServerGroupTrimSize",
    "numReplicaGroupsToQuery",
    "skipIndexes",
    "skipUpsert",
    "timeoutMs",
    "useFixedReplica",
    "useMultistageEngine",
    "useStarTree",
];

pub struct PinotGrammar;

impl Grammar for PinotGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        calcite::explain(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        if site != Site::QueryEnd || !p.at_kw("OPTION") || p.nth(1) != L_PAREN {
            return false;
        }
        let m = p.start();
        p.bump_kw();
        forms::options(p);
        p.done(m, DIALECT_CLAUSE);
        true
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        calcite::primary(p)
    }
}
