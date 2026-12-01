//! The language services of the JSON engine: one for every JSON language,
//! and Solr's, which reads its JSON requests here and its SQL with the SQL
//! engine, statement by statement. (EDIT-005, D-052)

use std::ops::Range;
use std::sync::Arc;

use super::bind::{self, BindingKind};
use super::outline::{self, JSON_KINDS};
use super::{actions, check, complete, docs, format, parser, shell, stmt};
use crate::guard::QueryLanguage;
use crate::lsp::features::{self, BASIC_KINDS, Fold, KindTable, SemanticToken, Symbol};
use crate::lsp::service::{
    CodeAction, CompletionList, Diagnostic, Edit, Features, Highlight, Hover, InlayHint, LanguageService, Query,
    SignatureHelp,
};
use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{Element, Node};

/// The service for every JSON language.
pub struct JsonService;

const JSON_FEATURES: Features = Features::COMPLETION
    .union(Features::HOVER)
    .union(Features::SIGNATURE_HELP)
    .union(Features::DEFINITION)
    .union(Features::REFERENCES)
    .union(Features::HIGHLIGHT)
    .union(Features::RENAME)
    .union(Features::FORMATTING)
    .union(Features::RANGE_FORMATTING)
    .union(Features::INLAY_HINTS);

impl LanguageService for JsonService {
    fn features(&self) -> Features {
        JSON_FEATURES
    }

    fn parse_statement(&self, text: &str, language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        parser::parse(text, language == QueryLanguage::Mql)
    }

    fn kinds(&self) -> &'static KindTable {
        &JSON_KINDS
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        complete::list(q, at)
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        complete::complete(q, at).map(|found| found.range)
    }

    fn completion_documentation(&self, q: &Query<'_>, label: &str) -> Option<String> {
        complete::documentation(q, label)
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        docs::hover(q, at)
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        shell::signature_help(q, at)
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        binding(q, at)
            .map(|(stmt_start, binding)| vec![shift(&binding.definition, stmt_start)])
            .unwrap_or_default()
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        let Some((start, binding)) = binding(q, at) else {
            return Vec::new();
        };
        let mut out: Vec<Range<usize>> = Vec::new();
        if include_declaration {
            out.push(shift(&binding.definition, start));
        }
        out.extend(binding.uses.iter().map(|range| shift(range, start)));
        out
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        let Some((start, binding)) = binding(q, at) else {
            return Vec::new();
        };
        std::iter::once(Highlight {
            range: shift(&binding.definition, start),
            write: true,
        })
        .chain(binding.uses.iter().map(|range| Highlight {
            range: shift(range, start),
            write: false,
        }))
        .collect()
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        let (start, binding) = binding(q, at)?;
        let rel = at - start;
        binding
            .ranges()
            .find(|range| range.start <= rel && rel <= range.end)
            .map(|range| shift(range, start))
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        let Some((start, binding)) = binding(q, at) else {
            return Ok(Vec::new());
        };
        let valid = match binding.kind {
            BindingKind::Variable => bind::valid_variable(new_name),
            BindingKind::Field => bind::valid_field(new_name),
        };
        if !valid {
            return Err(match binding.kind {
                BindingKind::Variable => format!(
                    "`{new_name}` cannot name a variable: start with a lower-case letter, then letters, digits and `_`"
                ),
                BindingKind::Field => {
                    format!("`{new_name}` cannot name a field here: no `$` at its start, and no `.`")
                }
            });
        }
        if new_name.contains(['"', '\'', '\\']) {
            return Err("a new name cannot hold quotes or backslashes".into());
        }
        let quoted_definition = binding.bare && !super::schema::is_identifier(new_name);
        let mut edits = vec![Edit {
            range: shift(&binding.definition, start),
            new_text: if quoted_definition {
                format!("\"{new_name}\"")
            } else {
                new_name.to_string()
            },
        }];
        edits.extend(binding.uses.iter().map(|range| Edit {
            range: shift(range, start),
            new_text: new_name.to_string(),
        }));
        Ok(edits)
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        actions::code_actions(q, range)
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        format::format(q, range)
    }

    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        shell::inlay_hints(q, range)
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        check::diagnostics(q)
    }

    fn semantic_tokens(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<SemanticToken> {
        outline::semantic_tokens(q, range)
    }

    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        outline::symbols(q)
    }
}

/// The binding at `at`, with where its statement starts.
fn binding(q: &Query<'_>, at: usize) -> Option<(usize, bind::Binding)> {
    let stmt = stmt::at(q, at)?;
    let found = bind::at(&stmt, at.checked_sub(stmt.start())?)?;
    Some((stmt.start(), found))
}

fn shift(range: &Range<usize>, by: usize) -> Range<usize> {
    range.start + by..range.end + by
}

/// Solr's service: JSON requests through the JSON engine, SQL through the
/// SQL one, each statement by the engine it is written for.
pub struct SolrService;

/// The SQL engine's service for Solr's SQL.
fn sql() -> &'static dyn LanguageService {
    let solr = crate::lsp::dialect::by_name("solr").unwrap_or_else(crate::lsp::dialect::generic);
    crate::lsp::sql::service::for_dialect(solr)
}

/// Whether the statement at `at` is a JSON request.
fn json_at(q: &Query<'_>, at: usize) -> bool {
    q.analysis
        .statement_at(q.text(), at)
        .is_some_and(|statement| crate::guard::solr::is_json(&statement.text))
}

/// The ranges of the document's SQL statements.
fn sql_ranges(q: &Query<'_>) -> Vec<Range<usize>> {
    q.analysis
        .statements
        .iter()
        .filter(|s| !crate::guard::solr::is_json(&s.text))
        .map(|s| s.range.clone())
        .collect()
}

fn inside(ranges: &[Range<usize>], range: &Range<usize>) -> bool {
    ranges.iter().any(|r| r.start <= range.start && range.end <= r.end)
}

impl LanguageService for SolrService {
    fn features(&self) -> Features {
        JSON_FEATURES.union(sql().features())
    }

    fn parse_statement(&self, text: &str, language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        if crate::guard::solr::is_json(text) {
            parser::parse(text, false)
        } else {
            sql().parse_statement(text, language)
        }
    }

    fn kinds(&self) -> &'static KindTable {
        &JSON_KINDS
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        if json_at(q, at) {
            JsonService.completion(q, at)
        } else {
            sql().completion(q, at)
        }
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        if json_at(q, at) {
            JsonService.completion_range(q, at)
        } else {
            sql().completion_range(q, at)
        }
    }

    fn completion_documentation(&self, q: &Query<'_>, label: &str) -> Option<String> {
        JsonService
            .completion_documentation(q, label)
            .or_else(|| sql().completion_documentation(q, label))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        if json_at(q, at) {
            JsonService.hover(q, at)
        } else {
            sql().hover(q, at)
        }
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        if json_at(q, at) {
            None
        } else {
            sql().signature_help(q, at)
        }
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        if json_at(q, at) {
            Vec::new()
        } else {
            sql().definition(q, at)
        }
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        if json_at(q, at) {
            Vec::new()
        } else {
            sql().references(q, at, include_declaration)
        }
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        if json_at(q, at) {
            Vec::new()
        } else {
            sql().highlights(q, at)
        }
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        if json_at(q, at) {
            None
        } else {
            sql().prepare_rename(q, at)
        }
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        if json_at(q, at) {
            Ok(Vec::new())
        } else {
            sql().rename(q, at, new_name)
        }
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        let mut out = JsonService.code_actions(q, range.clone());
        if !json_at(q, range.start) {
            out.extend(sql().code_actions(q, range));
        }
        out
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        let sql_only = sql_ranges(q);
        let mut edits = JsonService.format(q, range.clone());
        edits.extend(
            sql()
                .format(q, range)
                .into_iter()
                .filter(|edit| inside(&sql_only, &edit.range)),
        );
        edits
    }

    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        let sql_only = sql_ranges(q);
        sql()
            .inlay_hints(q, range)
            .into_iter()
            .filter(|hint| inside(&sql_only, &(hint.offset..hint.offset)))
            .collect()
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let sql_only = sql_ranges(q);
        let mut out = JsonService.diagnostics(q);
        out.extend(sql().diagnostics(q).into_iter().filter(|d| inside(&sql_only, &d.range)));
        out
    }

    fn folding(&self, q: &Query<'_>) -> Vec<Fold> {
        let mut out = Vec::new();
        for statement in &q.analysis.statements {
            let table = if crate::guard::solr::is_json(&statement.text) {
                &JSON_KINDS
            } else {
                sql().kinds()
            };
            out.extend(
                features::folds(&statement.tree, &statement.text, table)
                    .into_iter()
                    .map(|fold| Fold {
                        range: shift(&fold.range, statement.range.start),
                        kind: fold.kind,
                    }),
            );
        }
        out
    }

    fn semantic_tokens(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<SemanticToken> {
        // Tokens between statements (the directive, comments) by the shared
        // table; each statement by its own engine's.
        let mut out = Vec::new();
        let mut at = 0;
        for child in q.analysis.tree.children() {
            let start = at;
            at += child.len();
            match child {
                Element::Token(_) => {
                    let one = Node::new(crate::lsp::syntax::SyntaxKind::DOCUMENT, vec![child.clone()]);
                    out.extend(
                        features::semantic_tokens(&one, &BASIC_KINDS, None)
                            .into_iter()
                            .map(|t| SemanticToken {
                                range: shift(&t.range, start),
                                token_type: t.token_type,
                            }),
                    );
                }
                // A SQL statement's tokens come from the SQL service below,
                // which tells tables, columns and aliases apart.
                Element::Node(node) if crate::guard::solr::is_json(&node.text()) => {
                    out.extend(
                        features::semantic_tokens(node, &JSON_KINDS, None)
                            .into_iter()
                            .map(|t| SemanticToken {
                                range: shift(&t.range, start),
                                token_type: t.token_type,
                            }),
                    );
                }
                Element::Node(_) => {}
            }
        }
        let sql_only = sql_ranges(q);
        out.extend(
            sql()
                .semantic_tokens(q, range.clone())
                .into_iter()
                .filter(|t| inside(&sql_only, &t.range)),
        );
        out.sort_by_key(|t| t.range.start);
        if let Some(range) = range {
            out.retain(|t| t.range.end > range.start && t.range.start < range.end);
        }
        out
    }

    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        let sql_only = sql_ranges(q);
        let mut out: Vec<Symbol> = sql()
            .symbols(q)
            .into_iter()
            .filter(|s| inside(&sql_only, &s.range))
            .collect();
        out.extend(outline::symbols(q));
        out.sort_by_key(|s| s.range.start);
        out
    }
}
