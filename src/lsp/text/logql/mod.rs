//! The LogQL language service, for Grafana Loki (and Grafana Cloud Logs).
//! (EDIT-005, D-052)
//!
//! - `lexer`, `parser`: log queries (a selector and its pipeline) and
//!   metric queries (range functions, aggregations, operators).
//! - `check`: what Loki would refuse in a query that parses.
//! - `complete`, `format`, `docs`: completion, layout, and the stages,
//!   line filters and functions.
//! - `template`: the labels a `line_format` or `label_format` template
//!   reads.
//!
//! A Loki connection's catalog lists its stream labels, under each label
//! its values (each a stream selector), and under each of those the labels
//! of the streams it selects.

pub mod check;
mod complete;
pub mod docs;
mod format;
pub mod lexer;
pub mod parser;
mod template;
#[cfg(test)]
mod tests;

use std::ops::Range;
use std::sync::Arc;

use crate::guard::QueryLanguage;
use crate::lsp::features::{KindTable, Symbol, SymbolKind, TokenType};
use crate::lsp::service::{
    CodeAction, CompletionList, Diagnostic, Edit, Features, Highlight, Hover, InlayHint, LanguageService, Query,
    SignatureHelp,
};
use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{At, Bias, Element, Node, SyntaxKind, Token};
use crate::lsp::text::binding::{self, Bindings};
use crate::lsp::text::docs as shared_docs;
use crate::lsp::text::header;
use crate::lsp::text::kinds::{
    ARGS, ASSIGNMENT, CALL, CLAUSE, COMMA, DURATION, FIELD, FUNCTION, KEYWORD, OPERATOR, PAREN, VARIABLE,
};
use crate::lsp::text::printer;
use crate::lsp::text::promql;
use crate::lsp::text::support::{self, Problem, code};

use check::Checker;
use parser::{LOG, SELECTOR};

pub static LOGQL_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (FUNCTION, TokenType::Function),
        (FIELD, TokenType::Property),
        (VARIABLE, TokenType::Variable),
        (OPERATOR, TokenType::Operator),
        (lexer::FLAG, TokenType::Parameter),
        (DURATION, TokenType::Number),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, ARGS, PAREN, LOG],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

pub struct LogQlService;

impl LogQlService {
    fn problems(&self, q: &Query<'_>) -> Vec<Problem> {
        let mut labels = super::promql::names::RootNames::complete(q.catalog);
        let connection = q.context.connection_name().unwrap_or("this connection");
        let mut out = Vec::new();
        for statement in &q.analysis.statements {
            if q.cancel.is_cancelled() {
                break;
            }
            let mut checker = Checker {
                start: statement.range.start,
                connection,
                labels: labels.as_mut(),
                out: Vec::new(),
            };
            checker.statement(&statement.tree);
            out.extend(checker.out);
        }
        out
    }
}

/// A label as LogQL writes it: a label name is letters, digits and `_`,
/// and never starts with a digit.
fn spell(name: &str) -> Result<String, String> {
    if crate::guard::logql::is_label_name(name) {
        Ok(name.to_string())
    } else {
        Err(format!(
            "{} is not a label name: letters, digits and `_`, not starting with a digit",
            code(name)
        ))
    }
}

/// The labels of the statement at `at`, in document offsets.
fn fields_at(q: &Query<'_>, at: usize) -> Option<Bindings> {
    let (statement, _) = support::statement_at(q, at, true)?;
    Some(fields(&statement.tree, statement.range.start))
}

/// The labels a statement names and reads, as `binding::pipeline_fields`
/// reads a pipeline, and the labels its templates read: `{{.code}}` in a
/// `line_format` or `label_format` is a use of `code` like any other. A
/// `label_format` template reads the labels as they were before its stage,
/// so `label_format a="{{.a}}-x"` reads the `a` from before it.
fn fields(tree: &Node, start: usize) -> Bindings {
    // Each name, with where it counts in the pipeline's order (a
    // `label_format` template's before the label its own item sets).
    struct Name {
        order: (usize, u8),
        defines: bool,
        name: String,
        range: Range<usize>,
    }
    let mut names = Vec::new();
    for token in tree.tokens(start) {
        let defines = match token.item.kind {
            VARIABLE => true,
            FIELD => false,
            _ => continue,
        };
        names.push(Name {
            order: (token.start, 1),
            defines,
            name: token.item.text.to_string(),
            range: token.start..token.start + token.item.len(),
        });
    }
    for stage in tree.nodes(start).into_iter().filter(|n| n.item.kind == CLAUSE) {
        // The stage's own word, after its `|`.
        let keyword = stage.item.children().iter().find_map(|c| match c {
            Element::Token(t) if t.kind == KEYWORD => Some(t.text.to_ascii_lowercase()),
            _ => None,
        });
        let Some(keyword) = keyword else {
            continue;
        };
        if keyword != "line_format" && keyword != "label_format" {
            continue;
        }
        for string in stage
            .item
            .tokens(stage.start)
            .into_iter()
            .filter(|t| t.item.kind == SyntaxKind::STRING)
        {
            let read_at = if keyword == "label_format" {
                // The item, `name="template"`, the string is in.
                let item = stage
                    .item
                    .nodes(stage.start)
                    .into_iter()
                    .rfind(|n| n.item.kind == ASSIGNMENT && n.start <= string.start);
                (item.map_or(string.start, |n| n.start), 0)
            } else {
                (string.start, 1)
            };
            for (name, range) in template::references(&string.item.text) {
                names.push(Name {
                    order: read_at,
                    defines: false,
                    name,
                    range: string.start + range.start..string.start + range.end,
                });
            }
        }
    }
    names.sort_by_key(|n| (n.order, n.range.start));
    let mut out = Bindings::default();
    let mut latest: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for Name {
        defines, name, range, ..
    } in names
    {
        let symbol = if defines {
            let symbol = out.bind(&name, "named by the query");
            latest.insert(name, symbol);
            symbol
        } else {
            match latest.get(&name) {
                Some(symbol) => *symbol,
                None => {
                    let symbol = out.bind(&name, binding::FROM_DATA);
                    latest.insert(name, symbol);
                    symbol
                }
            }
        };
        out.add(range, symbol, defines);
    }
    out
}

impl LanguageService for LogQlService {
    fn features(&self) -> Features {
        Features::COMPLETION
            .union(Features::HOVER)
            .union(Features::SIGNATURE_HELP)
            .union(Features::DEFINITION)
            .union(Features::REFERENCES)
            .union(Features::HIGHLIGHT)
            .union(Features::RENAME)
            .union(Features::FORMATTING)
            .union(Features::RANGE_FORMATTING)
            .union(Features::INLAY_HINTS)
    }

    fn parse_statement(&self, text: &str, _language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        parser::parse(text)
    }

    fn kinds(&self) -> &'static KindTable {
        &LOGQL_KINDS
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        complete::complete(q, at)
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        let name = label.trim_start_matches("| ");
        if let Some(doc) = docs::function(name) {
            return Some(doc.card("logql"));
        }
        docs::STAGES
            .iter()
            .chain(docs::LINE_FILTERS)
            .chain(docs::FLAGS)
            .find(|d| d.name == name)
            .map(|d| d.syntax_card("logql"))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        if let Some(line) = header::header_at(q, at, false, false) {
            return Some(Hover {
                markdown: header::describe_range(&q.text()[line.range.clone()]),
                range: Some(line.range),
            });
        }
        let (statement, rel) = support::statement_at(q, at, true)?;
        let tree = &statement.tree;
        let token = word_at(tree, rel)?;
        let start = statement.range.start;
        let range = Some(start + token.start..start + token.start + token.item.len());
        let text: &str = &token.item.text;
        let markdown = match token.item.kind {
            FUNCTION => docs::function(text)?.card("logql"),
            KEYWORD => {
                let lower = text.to_ascii_lowercase();
                match docs::STAGES.iter().find(|d| d.name == lower) {
                    Some(stage) => stage.syntax_card("logql"),
                    None => shared_docs::find(promql::docs::KEYWORDS, &lower, true)?.syntax_card("logql"),
                }
            }
            OPERATOR => shared_docs::find(docs::LINE_FILTERS, text, false)?.syntax_card("logql"),
            lexer::FLAG => shared_docs::find(docs::FLAGS, text, false)?.syntax_card("logql"),
            DURATION => format!("{text}: {}", promql::lexer::describe_duration(text)?),
            FIELD | VARIABLE => label_card(q, tree, start, &token)?,
            _ => return None,
        };
        Some(Hover { markdown, range })
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        let (statement, rel) = support::statement_at(q, at, true)?;
        let tree = &statement.tree;
        let cover = tree.covering(rel.min(tree.len()), Bias::Left)?;
        let mut ancestors = cover.ancestors().peekable();
        while let Some(ancestor) = ancestors.next() {
            if ancestor.item.kind != ARGS {
                continue;
            }
            let end = ancestor.start + ancestor.item.len();
            let closed = ancestor
                .item
                .children()
                .last()
                .is_some_and(|c| c.kind() == crate::lsp::text::kinds::R_PAREN);
            if !(rel > ancestor.start && (rel < end || !closed)) {
                continue;
            }
            let call = ancestors.peek().filter(|a| a.item.kind == CALL)?;
            let name = call.item.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION)?;
            let doc = docs::function(&name.item.text)?;
            let mut offset = ancestor.start;
            let mut argument = 0;
            for child in ancestor.item.children() {
                if offset >= rel {
                    break;
                }
                if child.kind() == COMMA {
                    argument += 1;
                }
                offset += child.len();
            }
            return Some(shared_docs::signature_help(doc, argument));
        }
        None
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        fields_at(q, at).map_or_else(Vec::new, |b| b.definition(at))
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        fields_at(q, at).map_or_else(Vec::new, |b| b.references(at, include_declaration))
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        fields_at(q, at).map_or_else(Vec::new, |b| b.highlights(at))
    }

    /// Only a label the query names itself can be renamed.
    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        let bindings = fields_at(q, at)?;
        let occurrence = bindings.at(at)?;
        bindings.defines(occurrence.symbol).then(|| occurrence.range.clone())
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        match fields_at(q, at) {
            Some(bindings) => binding::rename_pipeline_field(&bindings, at, new_name, spell),
            None => Ok(Vec::new()),
        }
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        self.problems(q).iter().flat_map(|p| p.fixes(&range)).collect()
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        printer::format_document(q, range, &format::LogQlStyle::new())
    }

    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        let mut out = Vec::new();
        for statement in &q.analysis.statements {
            if statement.range.end < range.start || statement.range.start > range.end {
                continue;
            }
            out.extend(support::parameter_hints(
                &statement.tree,
                statement.range.start,
                q.text(),
                &range,
                docs::function,
            ));
        }
        out
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = support::syntax_diagnostics(q);
        out.extend(self.problems(q).iter().map(|p| p.unknown.diagnostic()));
        out
    }

    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        support::outline_with_bound_names(q, &LOGQL_KINDS, "label named by the query", str::to_string)
    }
}

fn word_at(tree: &Node, at: usize) -> Option<At<'_, Token>> {
    let wanted = |kind: SyntaxKind| complete::is_word(kind) || matches!(kind, OPERATOR | DURATION | lexer::FLAG);
    [Bias::Right, Bias::Left]
        .into_iter()
        .filter_map(|bias| tree.covering(at.min(tree.len()), bias))
        .map(|cover| cover.token)
        .find(|t| wanted(t.item.kind))
}

/// A label's card: a stream label's values as the catalog cache has them,
/// or the stage that names a label of the query's own.
fn label_card(q: &Query<'_>, tree: &Node, start: usize, token: &At<'_, Token>) -> Option<String> {
    let name: &str = &token.item.text;
    let bindings = fields(tree, start);
    let at = start + token.start;
    let named = bindings.at(at).is_some_and(|o| bindings.defines(o.symbol));
    if named {
        let definition = bindings.definition(at).into_iter().next()?;
        let stage = tree
            .nodes(start)
            .into_iter()
            .filter(|n| n.item.kind == crate::lsp::text::kinds::CLAUSE)
            .find(|n| n.start <= definition.start && definition.end <= n.start + n.item.len())
            .and_then(|n| n.item.tokens(0).into_iter().find(|t| t.item.kind == KEYWORD))
            .map(|t| t.item.text.to_string());
        return Some(match stage {
            Some(stage) => format!("label {}, named by `{stage}` in this query", code(name)),
            None => format!("label {}, named by this query", code(name)),
        });
    }
    let in_selector = support::ancestors_at(tree, token.start)
        .iter()
        .any(|a| a.item.kind == SELECTOR);
    let mut md = if in_selector {
        format!("stream label {}", code(name))
    } else {
        format!("label {}", code(name))
    };
    if let Some(values) = support::cached(q.catalog, &[name]) {
        let shown: Vec<String> = values.iter().take(10).map(|v| format!("`{}`", v.name)).collect();
        if !shown.is_empty() {
            md.push_str(&format!("\n\nValues: {}", shown.join(", ")));
            if values.len() > shown.len() {
                md.push_str(&format!(" and {} more", values.len() - shown.len()));
            }
        }
    }
    Some(md)
}
