//! Apache Druid's SQL, on Calcite's parser (see `calcite`).
//!
//! Beyond Calcite it has `__time`, the time every row carries, and the
//! functions on it (`TIME_FLOOR`, `TIME_PARSE`, ...); the
//! `INFORMATION_SCHEMA`, `sys` and `lookup` schemas; SQL-based ingestion
//! (`INSERT INTO ... SELECT ... PARTITIONED BY DAY CLUSTERED BY x`,
//! `REPLACE INTO t OVERWRITE ALL ...`, `TABLE(EXTERN(...)) EXTEND (...)`),
//! which gridpnt never runs but reads; and `SET name = value` for a
//! query's context.

use std::ops::Range;

use super::tailored::{Hooks, Tailored};
use super::{calcite, forms};
use crate::lsp::service::{CodeAction, Edit, Query};
use crate::lsp::sql::grammar::{self, expr};
use crate::lsp::sql::model;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::service::{SqlService, statement_at};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::CompletedMarker;
use crate::lsp::syntax::{Element, Node};

pub static DRUID: Profile = Profile {
    id: "druid",
    // Druid SQL keeps a name as written and matches it case for case,
    // quoted or not.
    unquoted_case: Case::Preserve,
    lexing: CALCITE_LEXING,
    syntax: CALCITE_SYNTAX,
    reserved: calcite::RESERVED,
    clause_words: &["CLUSTERED", "OVERWRITE", "PARTITIONED"],
    types: calcite::TYPES,
    bare_functions: &["CURRENT_DATE", "CURRENT_TIMESTAMP", "LOCALTIME", "LOCALTIMESTAMP"],
    pseudo_columns: &[],
    system_names: &["information_schema", "sys"],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit],
        quote: ('"', '"'),
    },
    grammar: &DruidGrammar,
};

pub static SERVICE: Tailored = Tailored {
    sql: SqlService { profile: &DRUID },
    hooks: Hooks {
        actions: Some(time_filter),
        ..Hooks::NONE
    },
};

/// How Calcite's parser splits text, as Druid, Pinot and Dremio use it:
/// `"names"`, `'strings'` with `''` inside, `--` and unnested `/* */`
/// comments, `U&'...'` strings, and `?` parameters.
pub const CALCITE_LEXING: Lexing = Lexing {
    hash_comments: false,
    nested_comments: false,
    backtick_names: false,
    bracket_names: false,
    double_quote_strings: false,
    backslash_escapes: false,
    dollar_quotes: false,
    string_prefixes: &["N", "X"],
    params: Params {
        dollar_number: false,
        dollar_name: false,
        question: true,
        colon_name: false,
        at_name: false,
        colon_quoted: false,
        percent: false,
    },
    operators: &["||", "<=", ">=", "<>", "!="],
    free_operators: false,
    digit_words: false,
};

/// The shared grammar Calcite's dialects take: `FETCH FIRST`, and nothing
/// of the other families'.
pub const CALCITE_SYNTAX: Syntax = Syntax {
    limit_comma: false,
    fetch_first: true,
    pipes_are_or: false,
    qualify: false,
    from_first: false,
    trailing_comma: false,
    struct_literals: false,
    list_literals: false,
    multi_table_dml: false,
    file_tables: false,
    empty_select_list: false,
};

/// Druid's query context, which `SET` changes for the query after it.
const SETTINGS: &[&str] = &[
    "enableJoinFilterRewrite",
    "enableTimeBoundaryPlanning",
    "enableWindowing",
    "executionMode",
    "finalizeAggregations",
    "groupByEnableMultiValueUnnesting",
    "lane",
    "maxNumTasks",
    "populateCache",
    "populateResultLevelCache",
    "priority",
    "sqlJoinAlgorithm",
    "sqlQueryId",
    "sqlStringifyArrays",
    "sqlTimeZone",
    "taskAssignment",
    "timeout",
    "useApproximateCountDistinct",
    "useApproximateTopN",
    "useCache",
    "useGroupingSetForExactDistinct",
    "useResultLevelCache",
    "vectorize",
];

pub struct DruidGrammar;

impl Grammar for DruidGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        calcite::explain(p) || replace(p)
    }

    fn clause(&self, p: &mut P<'_>, site: Site) -> bool {
        site == Site::QueryEnd && (partitioned_by(p) || clustered_by(p))
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        extend(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        calcite::primary(p)
    }
}

/// `REPLACE INTO table OVERWRITE {ALL | WHERE condition} query`, Druid's
/// ingestion that replaces what it covers.
fn replace(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["REPLACE", "INTO"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    let target = p.start();
    if !grammar::object_path(p, Role::Table) {
        p.error(format!("expected a datasource, found {}", p.describe()));
    }
    p.done(target, TABLE_REF);
    if p.eat_kw("OVERWRITE") {
        if p.at_kw("WHERE") {
            let w = p.start();
            p.bump_kw();
            expr::expr(p);
            p.done(w, WHERE_CLAUSE);
        } else if !p.eat_kw("ALL") {
            p.error(format!("expected `ALL` or `WHERE`, found {}", p.describe()));
        }
    } else {
        p.error(format!("expected `OVERWRITE`, found {}", p.describe()));
    }
    if grammar::starts_query(p, 0) {
        grammar::query(p);
    } else {
        p.error(format!("expected a query, found {}", p.describe()));
    }
    p.done(m, INSERT_STMT);
    true
}

/// `PARTITIONED BY {DAY | 'P1D' | FLOOR(__time TO DAY) | ALL [TIME]}`
fn partitioned_by(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["PARTITIONED", "BY"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    p.bump_kw();
    if p.eat_kw("ALL") {
        p.eat_kw("TIME");
    } else {
        expr::expr(p);
    }
    p.done(m, DIALECT_CLAUSE);
    true
}

/// `CLUSTERED BY column, ...`
fn clustered_by(p: &mut P<'_>) -> bool {
    if !p.at_kws(&["CLUSTERED", "BY"]) {
        return false;
    }
    let m = p.start();
    p.bump_kw();
    forms::by_list(p);
    p.done(m, DIALECT_CLAUSE);
    true
}

/// The columns of an external table: `TABLE(EXTERN(...)) EXTEND (a
/// VARCHAR, ...)`, or the same list without `EXTEND`.
fn extend(p: &mut P<'_>) -> bool {
    let at_list = p.at(L_PAREN) || (p.nth_kw(0, "EXTEND") && p.nth(1) == L_PAREN);
    if !at_list {
        return false;
    }
    let m = p.start();
    if p.at(IDENT) {
        p.bump_kw();
    }
    p.bump_balanced();
    p.done(m, OPTIONS);
    true
}

/// "Filter on `__time`": a query of a datasource with no condition on
/// its time reads every segment, so it gets one for the last day, which
/// Druid prunes segments by.
fn time_filter(q: &Query<'_>, range: Range<usize>, out: &mut Vec<CodeAction>) {
    let Some(statement) = statement_at(q, range.start) else {
        return;
    };
    let Some((core, at)) = super::tailored::first_select(statement.tree) else {
        return;
    };
    let mentions_time = statement.tree.tokens(0).iter().any(|t| match t.item.kind {
        IDENT => t.item.text.eq_ignore_ascii_case("__time"),
        crate::lsp::syntax::SyntaxKind::QUOTED_NAME => model::unquote(&t.item.text).eq_ignore_ascii_case("__time"),
        _ => false,
    });
    if mentions_time || !reads_datasource(core) {
        return;
    }
    const FILTER: &str = "__time >= CURRENT_TIMESTAMP - INTERVAL '1' DAY";
    let mut edits = Vec::new();
    let mut offset = at;
    let mut after_from = None;
    for child in core.children() {
        if let Element::Node(clause) = child {
            let range = model::trimmed(clause, offset);
            match clause.kind {
                FROM_CLAUSE => after_from = Some(range.end),
                WHERE_CLAUSE => {
                    let condition = super::tailored::condition_range(clause, offset);
                    if super::tailored::has_top_level_or(clause) {
                        edits.push(Edit {
                            range: statement.doc(condition.start..condition.start),
                            new_text: "(".into(),
                        });
                        edits.push(Edit {
                            range: statement.doc(condition.end..condition.end),
                            new_text: format!(") AND {FILTER}"),
                        });
                    } else {
                        edits.push(Edit {
                            range: statement.doc(condition.end..condition.end),
                            new_text: format!(" AND {FILTER}"),
                        });
                    }
                }
                _ => {}
            }
        }
        offset += child.len();
    }
    if edits.is_empty() {
        let Some(end) = after_from else { return };
        edits.push(Edit {
            range: statement.doc(end..end),
            new_text: format!(" WHERE {FILTER}"),
        });
    }
    out.push(CodeAction {
        title: "Filter on `__time` (the last day)".into(),
        kind: "refactor.rewrite",
        edits,
        command: None,
    });
}

/// Whether a `SELECT` reads a datasource: a table in its `FROM` that is
/// not one of Druid's own (`INFORMATION_SCHEMA`, `sys`, `lookup`).
fn reads_datasource(core: &Node) -> bool {
    let Some(from) = child(core, FROM_CLAUSE) else {
        return false;
    };
    let mut found = false;
    let mut pending: Vec<&Node> = vec![from];
    while let Some(node) = pending.pop() {
        for inner in nodes(node) {
            match inner.kind {
                TABLE_REF => {
                    if let Some(name) = child(inner, OBJECT_NAME) {
                        let parts = model::names(name, 0);
                        let own = parts.first().is_some_and(|first| {
                            parts.len() > 1 && ["information_schema", "sys", "lookup"].iter().any(|s| first.is(s))
                        });
                        found |= !own;
                    }
                }
                JOIN_EXPR | JOIN_CLAUSE => pending.push(inner),
                _ => {}
            }
        }
    }
    found
}
