//! Dremio's SQL, on Calcite's parser (see `calcite`).
//!
//! Datasets live in sources and spaces, in folders to any depth, so a path
//! has as many parts as it needs and any part that is not a plain name is
//! quoted (`marketing."sales-2026".orders`, `"@analyst"."My Folder".t`).
//! A table of a versioned source is read at a branch, tag, commit or
//! snapshot (`AT BRANCH main`), and `FLATTEN` turns a list into rows.

use super::calcite;
use super::druid::{CALCITE_LEXING, CALCITE_SYNTAX};
use crate::lsp::sql::grammar::expr;
use crate::lsp::sql::parser::P;
use crate::lsp::sql::profile::{Case, Grammar, Profile, RowLimit, Style};
use crate::lsp::sql::service::SqlService;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::CompletedMarker;

pub static DREMIO: Profile = Profile {
    id: "dremio",
    // Dremio matches a name in any case, quoted or not.
    unquoted_case: Case::Preserve,
    lexing: CALCITE_LEXING,
    syntax: CALCITE_SYNTAX,
    reserved: calcite::RESERVED,
    clause_words: &[],
    types: &[
        "BIGINT",
        "BOOLEAN",
        "DATE",
        "DECIMAL",
        "DOUBLE",
        "FLOAT",
        "INT",
        "INTEGER",
        "INTERVAL",
        "LIST",
        "MAP",
        "STRUCT",
        "TIME",
        "TIMESTAMP",
        "VARBINARY",
        "VARCHAR",
    ],
    bare_functions: &[
        "CURRENT_DATE",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "LOCALTIME",
        "LOCALTIMESTAMP",
    ],
    pseudo_columns: &[],
    system_names: &["information_schema", "sys"],
    settings: &[],
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit, RowLimit::Fetch],
        quote: ('"', '"'),
    },
    grammar: &DremioGrammar,
};

pub static SERVICE: SqlService = SqlService { profile: &DREMIO };

pub struct DremioGrammar;

impl Grammar for DremioGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        calcite::explain(p)
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        at_version(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        calcite::primary(p)
    }
}

/// What a version may be named by after `AT`.
const VERSIONS: &[&str] = &["BRANCH", "TAG", "COMMIT", "REF", "REFERENCE", "SNAPSHOT", "TIMESTAMP"];

/// `AT {BRANCH | TAG | COMMIT | REF[ERENCE] | SNAPSHOT | TIMESTAMP} value
/// [AS OF timestamp]` after a table.
fn at_version(p: &mut P<'_>) -> bool {
    if !p.at_kw("AT") {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    if p.at_any_kw(VERSIONS) {
        p.bump_kw();
        // A branch or tag is a name of the source's, not a column.
        match p.current() {
            IDENT | SyntaxKind::QUOTED_NAME => p.bump_as(IDENT),
            SyntaxKind::EOF => {}
            _ => {
                expr::expr(p);
            }
        }
    } else {
        p.error(format!(
            "expected `BRANCH`, `TAG`, `COMMIT`, `REF`, `SNAPSHOT` or `TIMESTAMP`, found {}",
            p.describe()
        ));
    }
    if p.at_kws(&["AS", "OF"]) {
        p.bump_kw();
        p.bump_kw();
        expr::expr(p);
    }
    p.done(m, OPTIONS);
    true
}
