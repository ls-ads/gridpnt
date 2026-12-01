//! What KQL completion offers where: tables, `let` names and the source
//! commands where a query starts; the operators gridpnt allows after `|`;
//! the columns the pipeline has at that stage (with aggregations first in
//! `summarize`), functions and `let` names where a value goes; plugins
//! after `evaluate`, chart types after `render`, join kinds after
//! `kind=`; the tables of a database after `database('...').`; and the
//! words that may follow a value (`by`, `asc`, `has`, `and` ...).

use crate::lsp::complete::{completion_list, match_rank};
use crate::lsp::service::{Completion, CompletionKind, CompletionList, Query};
use crate::lsp::syntax::{At, Node, SyntaxKind};
use crate::lsp::text::docs as shared_docs;
use crate::lsp::text::kinds::{
    ARGS, CLAUSE, COMMA, CONSTANT, DOT, DURATION, FIELD, FUNCTION, KEYWORD, L_PAREN, NAME, OPERATOR, PIPE, PIPELINE,
    R_BRACKET, R_PAREN, TABLE, TYPE, VARIABLE,
};
use crate::lsp::text::support::{self, Typing};

use super::analysis::{self, Flow, Lets};
use super::docs::{AGGREGATES, CHARTS, FUNCTIONS, JOIN_KINDS, OPERATORS, PLUGINS, SOURCES};
use super::parser::{BY, PARAM, SORT_ITEM};

const NAMES: u8 = 0;
const CALLS: u8 = 2;
const WORDS: u8 = 4;

/// What may follow a value in a predicate.
const PREDICATES: &[&str] = &[
    "==",
    "!=",
    "and",
    "or",
    "has",
    "!has",
    "contains",
    "!contains",
    "startswith",
    "endswith",
    "in",
    "!in",
    "has_any",
    "between",
    "matches regex",
];

pub fn is_word(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        NAME | KEYWORD | VARIABLE | FIELD | FUNCTION | TABLE | CONSTANT | TYPE
    )
}

pub fn complete(q: &Query<'_>, at: usize) -> CompletionList {
    let Some((statement, rel)) = support::statement_at(q, at, true) else {
        if support::in_comment_or_string(q, at) {
            return CompletionList::default();
        }
        let (items, more) = start_items(q, "", &Lets::default(), usize::MAX);
        let mut list = completion_list(items);
        list.incomplete |= more;
        return list;
    };
    let tree = &statement.tree;
    let typing = support::typing(tree, rel, is_word);
    if typing.in_literal {
        return CompletionList::default();
    }
    let lets = analysis::lets(tree);
    let c = Completer {
        q,
        tree,
        typing: &typing,
        lets: &lets,
        rel,
        more: std::cell::Cell::new(false),
    };
    let mut list = completion_list(c.items());
    // More tables match than were offered: ask again as the word grows.
    list.incomplete |= c.more.get();
    list
}

struct Completer<'a, 'q> {
    q: &'a Query<'q>,
    /// Whether more tables matched than were offered.
    more: std::cell::Cell<bool>,
    tree: &'a Node,
    typing: &'a Typing<'a>,
    lets: &'a Lets,
    rel: usize,
}

impl Completer<'_, '_> {
    fn prefix(&self) -> &str {
        &self.typing.prefix
    }

    fn items(&self) -> Vec<Completion> {
        let Some(anchor) = self.typing.anchor() else {
            return self.starts();
        };
        let ancestors = support::ancestors_at(self.tree, anchor.start);
        let kind = anchor.item.kind;
        let text: &str = &anchor.item.text;
        if kind == SyntaxKind::SEPARATOR {
            return self.starts();
        }
        if kind == PIPE {
            return shared_docs::completions(OPERATORS, self.prefix(), CompletionKind::Keyword, NAMES);
        }
        let stage = ancestors.iter().find(|a| a.item.kind == CLAUSE);
        let operator = stage.map(|s| analysis::operator_word(s.item)).unwrap_or_default();
        // The operator's own name: what its arguments start with.
        if kind == KEYWORD && stage.is_some_and(|s| first_keyword_start(s) == Some(anchor.start)) {
            return self.after_operator(&operator, stage);
        }
        if kind == KEYWORD && text.eq_ignore_ascii_case("by") {
            let mut out = self.columns(stage);
            if operator == "summarize" {
                out.extend(function_items(
                    &["bin", "bin_at", "startofday", "format_datetime"],
                    self.prefix(),
                ));
            }
            return out;
        }
        if kind == OPERATOR && text == "=" {
            if ancestors.first().is_some_and(|a| a.item.kind == PARAM) {
                return self.parameter_values(&ancestors);
            }
            return self.value(stage, &operator, ancestors.iter().any(|a| a.item.kind == BY));
        }
        if kind == DOT {
            return self.after_dot();
        }
        if kind == COMMA || kind == L_PAREN {
            let in_call = ancestors.first().is_some_and(|a| a.item.kind == ARGS);
            if !in_call
                && matches!(
                    operator.as_str(),
                    "project-away" | "project-keep" | "project-reorder" | "project-rename"
                )
            {
                return self.columns(stage);
            }
            if !in_call && matches!(operator.as_str(), "order" | "sort" | "top") {
                return self.columns(stage);
            }
            return self.value(stage, &operator, ancestors.iter().any(|a| a.item.kind == BY));
        }
        if ends_value(anchor) {
            return self.after_value(&operator, &ancestors);
        }
        self.value(stage, &operator, ancestors.iter().any(|a| a.item.kind == BY))
    }

    /// Right after an operator's name.
    fn after_operator(&self, operator: &str, stage: Option<&At<'_, Node>>) -> Vec<Completion> {
        let prefix = self.prefix();
        match operator {
            "order" | "sort" => shared_docs::keywords(&["by"], prefix, WORDS),
            "take" | "limit" | "sample" | "top" | "as" | "count" | "getschema" | "consume" => Vec::new(),
            "evaluate" => shared_docs::completions(PLUGINS, prefix, CompletionKind::Function, NAMES),
            "render" => shared_docs::keywords(CHARTS, prefix, NAMES),
            "join" | "lookup" | "union" => {
                let mut out = self.table_items(prefix);
                out.extend(shared_docs::keywords(&["kind="], prefix, WORDS));
                if operator == "union" {
                    out.extend(shared_docs::keywords(&["withsource="], prefix, WORDS));
                }
                out
            }
            "project-away" | "project-keep" | "project-reorder" | "project-rename" | "mv-expand" | "parse"
            | "parse-where" => self.columns(stage),
            "invoke" => self.let_items(true),
            _ => self.value(stage, operator, false),
        }
    }

    /// Where a value goes: columns, `let` names and functions; in
    /// `summarize` (outside `by`) the aggregations come first.
    fn value(&self, stage: Option<&At<'_, Node>>, operator: &str, in_by: bool) -> Vec<Completion> {
        let mut out = self.columns(stage);
        out.extend(self.let_items(false));
        let aggregating = matches!(operator, "summarize" | "make-series" | "top-nested") && !in_by;
        if aggregating {
            out.extend(shared_docs::completions(
                AGGREGATES,
                self.prefix(),
                CompletionKind::Function,
                NAMES,
            ));
            out.extend(shared_docs::completions(
                FUNCTIONS,
                self.prefix(),
                CompletionKind::Function,
                CALLS + 2,
            ));
        } else {
            out.extend(shared_docs::completions(
                FUNCTIONS,
                self.prefix(),
                CompletionKind::Function,
                CALLS,
            ));
        }
        out.extend(shared_docs::keywords(&["true", "false"], self.prefix(), WORDS + 2));
        out
    }

    /// After a value: what may join it to the next, by the operator.
    fn after_value(&self, operator: &str, ancestors: &[At<'_, Node>]) -> Vec<Completion> {
        let prefix = self.prefix();
        let in_sort = ancestors.iter().any(|a| a.item.kind == SORT_ITEM);
        let in_by = ancestors.iter().any(|a| a.item.kind == BY);
        let words: Vec<&str> = match operator {
            _ if in_sort => vec!["asc", "desc", "nulls first", "nulls last"],
            "summarize" if !in_by => vec!["by"],
            "top" if !in_by => vec!["by"],
            "join" | "lookup" if !in_by => vec!["on"],
            "where" | "filter" => PREDICATES.to_vec(),
            "extend" | "project" | "print" | "serialize" => vec!["and", "or"],
            "parse" | "parse-where" => vec!["with"],
            "sample-distinct" => vec!["of"],
            "render" => vec!["with"],
            "" => Vec::new(),
            _ => vec!["and", "or"],
        };
        shared_docs::keywords(&words, prefix, WORDS)
    }

    /// The columns the stage receives, from the pipeline before it.
    fn columns(&self, stage: Option<&At<'_, Node>>) -> Vec<Completion> {
        let Some((pipeline, start, index)) = self.pipeline_and_stage(stage) else {
            return Vec::new();
        };
        let mut flow = Flow::new(self.tree, self.q.catalog, self.lets);
        let columns = flow.into_stage(pipeline, start, index);
        columns
            .list
            .iter()
            .filter_map(|c| {
                let detail = match (c.ty.is_empty(), c.origin.is_empty()) {
                    (false, false) => format!("{} ({})", c.ty, c.origin),
                    (false, true) => c.ty.clone(),
                    (true, false) => c.origin.clone(),
                    (true, true) => "column".into(),
                };
                item(&c.name, CompletionKind::Field, detail, self.prefix(), NAMES)
            })
            .collect()
    }

    /// The pipeline holding the cursor, and which of its stages the
    /// cursor is in (counting the source as 0).
    fn pipeline_and_stage(&self, stage: Option<&At<'_, Node>>) -> Option<(&Node, usize, usize)> {
        let anchor_start = self.typing.anchor()?.start;
        let ancestors = support::ancestors_at(self.tree, anchor_start);
        let pipeline = ancestors.iter().find(|a| a.item.kind == PIPELINE)?;
        let index = match stage {
            Some(stage) => analysis::children(pipeline.item, pipeline.start)
                .iter()
                .filter(|c| !c.element.kind().is_trivia())
                .position(|c| c.start == stage.start)
                .unwrap_or(0),
            None => 0,
        };
        // `index` counts the source as 0, so stage i receives what the
        // source and the i - 1 stages before it made.
        Some((pipeline.item, pipeline.start, index.saturating_sub(1)))
    }

    /// The `let` names bound before the cursor (only functions, when
    /// `only_functions`).
    fn let_items(&self, only_functions: bool) -> Vec<Completion> {
        self.lets
            .lets
            .iter()
            .filter(|l| l.range.end <= self.rel && (l.function || !only_functions))
            .filter_map(|l| {
                item(
                    &l.name,
                    if l.function {
                        CompletionKind::Function
                    } else {
                        CompletionKind::Variable
                    },
                    if l.function { "function" } else { "let" }.into(),
                    self.prefix(),
                    NAMES,
                )
            })
            .collect()
    }

    fn table_items(&self, prefix: &str) -> Vec<Completion> {
        let (items, more) = table_items(self.q, prefix);
        self.more.set(self.more.get() || more);
        items
    }

    /// Where a query starts, noting whether more tables matched.
    fn starts(&self) -> Vec<Completion> {
        let (items, more) = start_items(self.q, self.prefix(), self.lets, self.rel);
        self.more.set(self.more.get() || more);
        items
    }

    /// After `kind=` and the other operator parameters.
    fn parameter_values(&self, ancestors: &[At<'_, Node>]) -> Vec<Completion> {
        let parameter = ancestors
            .first()
            .and_then(|a| a.item.tokens(a.start).into_iter().find(|t| t.item.kind == KEYWORD))
            .map(|t| t.item.text.to_ascii_lowercase())
            .unwrap_or_default();
        let stage = ancestors.iter().find(|a| a.item.kind == CLAUSE);
        let operator = stage.map(|s| analysis::operator_word(s.item)).unwrap_or_default();
        let values: &[&str] = match (parameter.as_str(), operator.as_str()) {
            ("kind", "join") => JOIN_KINDS,
            ("kind", "lookup") => &["leftouter", "inner"],
            ("kind", "union") => &["inner", "outer"],
            ("kind", "parse" | "parse-where") => &["simple", "regex", "relaxed"],
            ("isfuzzy", _) => &["true", "false"],
            _ => &[],
        };
        shared_docs::keywords(values, self.prefix(), NAMES)
    }

    /// After `.`: a database's tables after `database('d').`.
    fn after_dot(&self) -> Vec<Completion> {
        let Some(before) = self.typing.before_anchor(1) else {
            return Vec::new();
        };
        if before.item.kind != R_PAREN {
            return Vec::new();
        }
        // `database('name')` just before the dot.
        let tokens = &self.typing.tokens;
        let Some(dot) = self.typing.anchor else {
            return Vec::new();
        };
        if dot < 4 {
            return Vec::new();
        }
        let call: Vec<&str> = tokens[dot - 4..dot].iter().map(|t| &*t.item.text).collect();
        let ["database", "(", name, ")"] = call.as_slice() else {
            return Vec::new();
        };
        let database = analysis::unquote(name);
        let Some(listing) = support::listing(self.q.catalog, &[database.as_str()]) else {
            return Vec::new();
        };
        listing
            .iter()
            .filter_map(|n| item(&n.name, CompletionKind::Class, kind_detail(n), self.prefix(), NAMES))
            .collect()
    }
}

/// Where a query starts: tables, `let` names bound before the cursor, the
/// source commands and `let`; and whether more tables match than are
/// offered.
fn start_items(q: &Query<'_>, prefix: &str, lets: &Lets, before: usize) -> (Vec<Completion>, bool) {
    let (mut out, more) = table_items(q, prefix);
    for l in lets.lets.iter().filter(|l| l.range.end <= before) {
        out.extend(item(
            &l.name,
            if l.function {
                CompletionKind::Function
            } else {
                CompletionKind::Variable
            },
            "let".into(),
            prefix,
            NAMES,
        ));
    }
    out.extend(shared_docs::completions(
        SOURCES,
        prefix,
        CompletionKind::Keyword,
        WORDS,
    ));
    (out, more)
}

/// How many tables completion offers at once; typing narrows them.
const TABLES_OFFERED: usize = 500;

/// The tables and views matching `prefix`, from the catalog's index
/// (listing the top of the catalog first when nothing is cached), and
/// whether more match than are offered.
fn table_items(q: &Query<'_>, prefix: &str) -> (Vec<Completion>, bool) {
    let (mut hits, mut more) = q.catalog.search_relations(prefix, TABLES_OFFERED);
    if hits.is_empty() && !analysis::has_tables(q.catalog) {
        // Nothing cached yet: list the top (databases for Kusto, tables
        // for Azure Monitor) and, for a few databases, their tables.
        if let Some(top) = support::listing(q.catalog, &[]) {
            let databases: Vec<String> = top
                .iter()
                .filter(|n| n.kind == crate::backend::NodeKind::Schema)
                .map(|n| n.name.clone())
                .collect();
            if databases.len() <= 5 {
                for database in &databases {
                    support::listing(q.catalog, &[database.as_str()]);
                }
            }
            if let Some(source) = q.catalog.source() {
                (hits, more) = source.view().search_relations(prefix, TABLES_OFFERED);
            }
        }
    }
    let items = hits
        .iter()
        .filter_map(|hit| {
            let node = &hit.node;
            let mut detail = kind_detail(node);
            if let [.., database, _] = hit.path.as_slice() {
                detail = format!("{detail} in {database}");
            }
            if !node.detail.is_empty() {
                detail = format!("{detail}: {}", shared_docs::first_sentence(&node.detail));
            }
            item(&node.name, CompletionKind::Class, detail, prefix, NAMES)
        })
        .collect();
    (items, more)
}

fn kind_detail(node: &crate::backend::CatalogNode) -> String {
    match node.kind {
        crate::backend::NodeKind::View => "materialized view".into(),
        crate::backend::NodeKind::Column => node.detail.clone(),
        _ => "table".into(),
    }
}

fn function_items(names: &[&str], prefix: &str) -> Vec<Completion> {
    names
        .iter()
        .filter_map(|n| super::docs::function(n))
        .filter_map(|d| {
            match_rank(d.name, prefix).map(|rank| Completion {
                label: d.name.to_string(),
                kind: CompletionKind::Function,
                detail: d.signature(),
                filter_text: None,
                rank: rank + NAMES + 1,
                snippet: None,
            })
        })
        .collect()
}

fn item(name: &str, kind: CompletionKind, detail: String, prefix: &str, rank: u8) -> Option<Completion> {
    match_rank(name, prefix).map(|r| Completion {
        label: name.to_string(),
        kind,
        detail,
        filter_text: None,
        rank: r + rank,
        snippet: None,
    })
}

/// Where the operator's own name (its first keyword) starts in a stage.
fn first_keyword_start(stage: &At<'_, Node>) -> Option<usize> {
    stage
        .item
        .tokens(stage.start)
        .into_iter()
        .find(|t| t.item.kind == KEYWORD)
        .map(|t| t.start)
}

/// Whether the anchor ends a value.
fn ends_value(anchor: &At<'_, crate::lsp::syntax::Token>) -> bool {
    matches!(
        anchor.item.kind,
        FIELD | TABLE | VARIABLE | CONSTANT | SyntaxKind::NUMBER | SyntaxKind::STRING | DURATION | R_PAREN | R_BRACKET
    ) || (anchor.item.kind == KEYWORD
        && ["asc", "desc", "first", "last"]
            .iter()
            .any(|w| anchor.item.text.eq_ignore_ascii_case(w)))
}
