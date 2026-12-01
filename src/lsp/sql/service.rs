//! The SQL language service: catalog-aware completion and hover (catalogs,
//! schemas, tables, views, columns, aliases and CTEs, as since EDIT-003),
//! function completion, signature help and hover from the connection's own
//! function list (EDIT-008), and the statement-level syntax tree.
//!
//! Wave L2 replaces the statement-level tree with a full parser; the
//! context analysis in `sql` keeps completion working until then.

use std::sync::Arc;

use super::lexer::{self, FUNCTION_NAME, IDENT, KEYWORD, PARAMETER};
use super::{AliasTarget, CompletionContext, Cte, HoverTarget, StatementScope};
use crate::backend::{CatalogNode, NodeKind};
use crate::guard::QueryLanguage;
use crate::lsp::basic;
use crate::lsp::catalog::{Fetch, Rank, View};
use crate::lsp::complete::{MAX_COMPLETIONS, best, candidate, completion_list, kind_label, match_rank, node_kind};
use crate::lsp::features::{self, KindTable, Symbol, SymbolKind, TokenType};
use crate::lsp::functions::FunctionList;
use crate::lsp::service::{
    Completion, CompletionKind, CompletionList, Features, Hover, LanguageService, Query, SignatureHelp, SignatureInfo,
};
use crate::lsp::syntax::{Node, SyntaxKind};

/// Most columns shown in one table's hover card.
const MAX_HOVER_COLUMNS: usize = 40;

/// What the SQL tree's kinds mean to the generic features.
pub static SQL_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (FUNCTION_NAME, TokenType::Function),
        (PARAMETER, TokenType::Parameter),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::BLOCK_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, SyntaxKind::GROUP],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

/// The service for SQL dialects (and CQL, which reads like SQL).
pub struct SqlService;

/// The document text from where statements may start (past a directive
/// line), and the cursor within it.
fn body<'a>(q: &'a Query<'_>, at: usize) -> Option<(&'a str, usize)> {
    let start = q.context.body_start;
    (at >= start).then(|| (&q.text()[start..], at - start))
}

impl LanguageService for SqlService {
    fn features(&self) -> Features {
        Features::COMPLETION
            .union(Features::HOVER)
            .union(Features::SIGNATURE_HELP)
    }

    fn parse_statement(&self, text: &str, _language: QueryLanguage) -> Arc<Node> {
        basic::statement_tree_with(text, &lexer::lex(text), |p| {
            (p.at(IDENT) && p.nth(1) == SyntaxKind::OPEN_BRACKET).then_some(FUNCTION_NAME)
        })
    }

    fn kinds(&self) -> &'static KindTable {
        &SQL_KINDS
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        let Some((doc, cursor)) = body(q, at) else {
            return CompletionList::default();
        };
        let (stmt, rel_cursor) = super::current_statement(doc, cursor);
        let scope = super::analyse_statement(stmt);
        let catalog = Catalog { view: q.catalog };
        let mut out = Vec::new();
        let mut incomplete = false;
        match super::completion_context(stmt, rel_cursor) {
            CompletionContext::Qualified { chain, prefix } => {
                incomplete = catalog.complete_qualified(&scope, &chain, &prefix, &mut out);
            }
            CompletionContext::Table { prefix } => {
                incomplete = catalog.complete_tables(&scope, &prefix, &mut out);
            }
            CompletionContext::Column { prefix } => {
                catalog.complete_columns(&scope, &prefix, &mut out);
                if !prefix.is_empty() {
                    complete_functions(&q.functions(), &prefix, &mut out);
                }
            }
        }
        let mut list = completion_list(out);
        list.incomplete |= incomplete;
        list
    }

    fn completion_documentation(&self, q: &Query<'_>, label: &str) -> Option<String> {
        let functions = q.functions();
        let found = functions.find(label);
        (!found.is_empty()).then(|| function_card(&found))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        let (doc, cursor) = body(q, at)?;
        let (stmt, rel_cursor) = super::current_statement(doc, cursor);
        let scope = super::analyse_statement(stmt);
        let target = super::hover_target(stmt, rel_cursor)?;
        let catalog = Catalog { view: q.catalog };
        let markdown = catalog.resolve_hover(&scope, &target).or_else(|| {
            let name = super::called_name_at(stmt, rel_cursor)?;
            let functions = q.functions();
            let found = functions.find(&name);
            (!found.is_empty()).then(|| function_card(&found))
        })?;
        Some(Hover { markdown, range: None })
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        let (doc, cursor) = body(q, at)?;
        let (stmt, rel_cursor) = super::current_statement(doc, cursor);
        let (name, argument) = super::call_at(stmt, rel_cursor)?;
        let functions = q.functions();
        let found = functions.find(&name);
        let signatures: Vec<SignatureInfo> = found
            .iter()
            .flat_map(|function| {
                function.signatures.iter().map(|signature| SignatureInfo {
                    label: function.label(signature),
                    documentation: function.description.clone(),
                    parameters: signature.parameters.clone(),
                })
            })
            .collect();
        if signatures.is_empty() {
            return None;
        }
        // The first signature with room for the argument being typed.
        let active_signature = signatures
            .iter()
            .position(|s| s.parameters.len() > argument || s.parameters.iter().any(|p| p.contains("...")))
            .unwrap_or(0);
        Some(SignatureHelp {
            signatures,
            active_signature,
            active_parameter: argument,
        })
    }

    /// Statements, each with the CTEs it defines.
    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        let mut symbols = features::symbols(&q.analysis.tree, q.text(), &SQL_KINDS);
        for symbol in &mut symbols {
            let text = &q.text()[symbol.range.clone()];
            for cte in super::analyse_statement(text).ctes {
                let Some(at) = name_offset(text, &cte.name) else {
                    continue;
                };
                let start = symbol.range.start + at;
                symbol.children.push(Symbol {
                    detail: format!("{} columns", cte.columns.len()),
                    name: cte.name.clone(),
                    kind: SymbolKind::Class,
                    range: start..start + cte.name.len(),
                    selection: start..start + cte.name.len(),
                    children: Vec::new(),
                });
            }
        }
        symbols
    }
}

/// Where the name `name` is first written in `text`, outside strings and
/// comments.
fn name_offset(text: &str, name: &str) -> Option<usize> {
    let mut at = 0;
    for lexeme in lexer::lex(text) {
        let piece = &text[at..at + lexeme.len];
        if lexeme.kind == IDENT && piece.eq_ignore_ascii_case(name) {
            return Some(at);
        }
        at += lexeme.len;
    }
    None
}

fn complete_functions(functions: &FunctionList, prefix: &str, out: &mut Vec<Completion>) {
    for function in &functions.functions {
        if let Some(rank) = match_rank(&function.name, prefix) {
            let detail = function
                .signatures
                .first()
                .map_or_else(|| function.name.clone(), |s| function.label(s));
            out.push(Completion {
                label: function.name.clone(),
                kind: CompletionKind::Function,
                detail,
                filter_text: None,
                // After the columns of the tables in scope.
                rank: rank + 2,
            });
        }
    }
}

/// A function's hover card: every signature, then its description.
fn function_card(found: &[&crate::lsp::functions::Function]) -> String {
    let mut md = String::from("```sql\n");
    for function in found {
        for signature in &function.signatures {
            md.push_str(&function.label(signature));
            md.push('\n');
        }
    }
    md.push_str("```");
    if let Some(described) = found.iter().find(|f| !f.description.is_empty()) {
        md.push_str("\n\n");
        md.push_str(&described.description);
    }
    let schemas: Vec<&str> = found.iter().filter_map(|f| f.schema.as_deref()).collect();
    if !schemas.is_empty() {
        md.push_str(&format!("\n\n*user-defined, in `{}`*", schemas.join("`, `")));
    }
    md
}

/// The catalog questions completion and hover ask.
struct Catalog<'a> {
    view: &'a View,
}

impl Catalog<'_> {
    fn children(&self, path: &[String], fetch: Fetch) -> Vec<CatalogNode> {
        self.view.children(path, fetch)
    }

    fn is_local(&self) -> bool {
        self.view.source().is_some_and(|source| source.is_local())
    }

    /// Columns of an alias or names under a catalog path; true when more
    /// matched than fit.
    fn complete_qualified(
        &self,
        scope: &StatementScope,
        chain: &[String],
        prefix: &str,
        out: &mut Vec<Completion>,
    ) -> bool {
        // A single qualifier may be an alias, CTE or table in scope (`o.`).
        if let [qualifier] = chain
            && let Some(target) = scope.resolve(qualifier)
        {
            match target {
                AliasTarget::Cte(cte) => {
                    for col in &cte.columns {
                        out.extend(candidate(
                            col,
                            CompletionKind::Field,
                            format!("CTE column ({})", cte.name),
                            None,
                            prefix,
                        ));
                    }
                    return false;
                }
                AliasTarget::Table(table_path) => {
                    let resolved = self.view.canonical(table_path);
                    let label = resolved.join(".");
                    for node in self.children(&resolved, Fetch::Always) {
                        if node.kind != NodeKind::Column {
                            continue;
                        }
                        let detail = if node.detail.is_empty() {
                            label.clone()
                        } else {
                            format!("{} ({label})", node.detail)
                        };
                        out.extend(candidate(&node.name, CompletionKind::Field, detail, None, prefix));
                    }
                    if !out.is_empty() {
                        return false;
                    }
                }
            }
        }

        // Otherwise walk the catalog (`catalog.schema.table`). A local file
        // is always listed; a remote one only for a path already shown in
        // its parent, or a table the connection knows.
        let resolved = self.view.canonical(chain);
        let fetch = if self.is_local() || self.view.is_cached_child(&resolved) {
            Fetch::Always
        } else {
            Fetch::IfRelation
        };
        let Some(listing) = self.view.listing(&resolved, fetch) else {
            return false;
        };
        let (found, more) = best(listing.iter(), |node: &CatalogNode| &node.name, prefix);
        for (rank, node) in found {
            let detail = if node.detail.is_empty() {
                kind_label(node.kind).to_string()
            } else {
                node.detail.clone()
            };
            out.push(Completion {
                label: node.name.clone(),
                kind: node_kind(node.kind),
                detail,
                filter_text: None,
                rank,
            });
        }
        more
    }

    /// Tables for a `FROM` or `JOIN`; true when more matched than fit.
    fn complete_tables(&self, scope: &StatementScope, prefix: &str, out: &mut Vec<Completion>) -> bool {
        for cte in &scope.ctes {
            out.extend(candidate(
                &cte.name,
                CompletionKind::Interface,
                "CTE".into(),
                None,
                prefix,
            ));
        }
        // Root items: catalogs on Databricks, tables and views on SQLite.
        for node in self.children(&[], Fetch::Always) {
            let detail = if node.detail.is_empty() {
                kind_label(node.kind).to_string()
            } else {
                node.detail.clone()
            };
            out.extend(candidate(&node.name, node_kind(node.kind), detail, None, prefix));
        }
        // Tables and views anywhere in the catalog, so `FROM ord` offers
        // `main.sales.orders` without typing `main.sales.` first.
        let (hits, more) = self.view.search_relations(prefix, MAX_COMPLETIONS);
        for hit in hits {
            let qualified = hit.path.join(".");
            let detail = if hit.node.detail.is_empty() {
                kind_label(hit.node.kind).to_string()
            } else {
                hit.node.detail.clone()
            };
            let filter_text = (qualified != hit.node.name).then(|| format!("{} {qualified}", hit.node.name));
            out.push(Completion {
                label: qualified,
                kind: node_kind(hit.node.kind),
                detail,
                filter_text,
                rank: match hit.rank {
                    Rank::Exact | Rank::Prefix => 0,
                    Rank::Substring => 1,
                    Rank::Subsequence => 2,
                },
            });
        }
        more
    }

    fn complete_columns(&self, scope: &StatementScope, prefix: &str, out: &mut Vec<Completion>) {
        // Aliases in scope (`o`, `c`, ...) so `SELECT o` offers the alias too.
        for table in &scope.tables {
            if let Some(alias) = &table.alias {
                out.extend(candidate(
                    alias,
                    CompletionKind::Variable,
                    table.path.join("."),
                    None,
                    prefix,
                ));
            }
        }
        // Columns of every table the statement names.
        for table in &scope.tables {
            let tag = table.alias.clone().unwrap_or_else(|| table.path.join("."));
            if let [single] = table.path.as_slice()
                && let Some(cte) = scope.ctes.iter().find(|c| c.name.eq_ignore_ascii_case(single))
            {
                for col in &cte.columns {
                    out.extend(candidate(
                        col,
                        CompletionKind::Field,
                        format!("CTE column ({tag})"),
                        None,
                        prefix,
                    ));
                }
                continue;
            }
            let resolved = self.view.canonical(&table.path);
            for node in self.children(&resolved, Fetch::Always) {
                if node.kind != NodeKind::Column {
                    continue;
                }
                let detail = if node.detail.is_empty() {
                    tag.clone()
                } else {
                    format!("{} ({tag})", node.detail)
                };
                out.extend(candidate(&node.name, CompletionKind::Field, detail, None, prefix));
            }
        }
        // With no table in scope yet, offer the catalog's top level.
        if scope.tables.is_empty() && scope.ctes.is_empty() {
            for node in self.children(&[], Fetch::Always) {
                out.extend(candidate(
                    &node.name,
                    node_kind(node.kind),
                    kind_label(node.kind).to_string(),
                    None,
                    prefix,
                ));
            }
        }
    }

    fn resolve_hover(&self, scope: &StatementScope, target: &HoverTarget) -> Option<String> {
        // Qualified: `alias.col`, `catalog.schema.table` or a column of it.
        if !target.chain.is_empty() {
            if let [qualifier] = target.chain.as_slice()
                && let Some(resolved) = scope.resolve(qualifier)
            {
                match resolved {
                    AliasTarget::Cte(cte) => {
                        if cte.columns.iter().any(|c| c.eq_ignore_ascii_case(&target.word)) {
                            return Some(format!("**CTE column** `{}` — in `{}`", target.word, cte.name));
                        }
                    }
                    AliasTarget::Table(table_path) => {
                        let table = self.view.canonical(table_path);
                        if let Some(card) = self.hover_column_in(&table, &target.word) {
                            return Some(card);
                        }
                    }
                }
            }
            let mut full = target.chain.clone();
            full.push(target.word.clone());
            if let Some(card) = self.hover_catalog_object(&self.view.canonical(&full)) {
                return Some(card);
            }
            // Perhaps the chain is a table (`main.sales.orders`) and the word a column.
            return self.hover_column_in(&self.view.canonical(&target.chain), &target.word);
        }

        // Unqualified: an alias, a CTE, a column of a table in scope, or a
        // catalog object.
        if let Some(resolved) = scope.resolve(&target.word) {
            match resolved {
                AliasTarget::Cte(cte) => return Some(cte_card(cte)),
                AliasTarget::Table(table_path) => {
                    let table = self.view.canonical(table_path);
                    if let Some(card) = self.relation_card(&table, Some(&target.word)) {
                        return Some(card);
                    }
                }
            }
        }
        for table in &scope.tables {
            let table = self.view.canonical(&table.path);
            if let Some(card) = self.hover_column_in(&table, &target.word) {
                return Some(card);
            }
        }
        self.hover_catalog_object(&self.view.canonical(std::slice::from_ref(&target.word)))
    }

    fn hover_column_in(&self, table: &[String], column: &str) -> Option<String> {
        let col = self
            .children(table, Fetch::Always)
            .into_iter()
            .find(|n| n.kind == NodeKind::Column && n.name.eq_ignore_ascii_case(column))?;
        let type_part = if col.detail.is_empty() {
            String::new()
        } else {
            format!(" (`{}`)", col.detail)
        };
        Some(format!(
            "**column** `{}`{type_part} — in `{}`",
            col.name,
            table.join(".")
        ))
    }

    fn hover_catalog_object(&self, path: &[String]) -> Option<String> {
        let (name, parent) = path.split_last()?;
        let fetch = if parent.is_empty() { Fetch::Always } else { Fetch::Never };
        let Some(node) = self
            .children(parent, fetch)
            .into_iter()
            .find(|n| n.name.eq_ignore_ascii_case(name))
        else {
            // A table can be described from its columns even when its
            // schema has not been listed.
            let known = self.view.cached(path).is_some() || !self.children(path, Fetch::IfRelation).is_empty();
            return if known { self.relation_card(path, None) } else { None };
        };
        match node.kind {
            NodeKind::Table | NodeKind::View => self.relation_card(path, None),
            NodeKind::Column => {
                let type_part = if node.detail.is_empty() {
                    String::new()
                } else {
                    format!(" (`{}`)", node.detail)
                };
                Some(format!(
                    "**column** `{}`{type_part} — in `{}`",
                    node.name,
                    parent.join(".")
                ))
            }
            NodeKind::Catalog | NodeKind::Schema => {
                let mut md = format!("**{}** `{}`", kind_label(node.kind), path.join("."));
                if !node.detail.is_empty() {
                    md.push_str(&format!("\n\n{}", node.detail));
                }
                if let Some(children) = self.view.cached(path) {
                    md.push_str(&format!("\n\n*{} cached entries*", children.len()));
                }
                Some(md)
            }
        }
    }

    fn relation_card(&self, path: &[String], alias: Option<&str>) -> Option<String> {
        let cols = self.children(path, Fetch::Always);
        let node_info = path.split_last().and_then(|(name, parent)| {
            self.view
                .cached(parent)
                .and_then(|siblings| siblings.iter().find(|n| n.name.eq_ignore_ascii_case(name)).cloned())
        });
        if cols.is_empty() && node_info.is_none() {
            return None;
        }
        let kind = node_info.as_ref().map_or("table", |n| kind_label(n.kind));
        let mut md = match alias {
            Some(a) if !path.last().is_some_and(|last| last.eq_ignore_ascii_case(a)) => {
                format!("**{kind}** `{}` *(alias `{a}`)*", path.join("."))
            }
            _ => format!("**{kind}** `{}`", path.join(".")),
        };
        if let Some(node) = node_info
            && !node.detail.is_empty()
        {
            md.push_str(&format!("\n\n{}", node.detail));
        }
        let columns: Vec<&CatalogNode> = cols.iter().filter(|n| n.kind == NodeKind::Column).collect();
        if !columns.is_empty() {
            md.push_str("\n\n");
            for col in columns.iter().take(MAX_HOVER_COLUMNS) {
                if col.detail.is_empty() {
                    md.push_str(&format!("- `{}`\n", col.name));
                } else {
                    md.push_str(&format!("- `{}`: `{}`\n", col.name, col.detail));
                }
            }
            if columns.len() > MAX_HOVER_COLUMNS {
                md.push_str(&format!("\n*… and {} more columns*", columns.len() - MAX_HOVER_COLUMNS));
            }
        }
        Some(md.trim_end().to_string())
    }
}

fn cte_card(cte: &Cte) -> String {
    let mut md = format!("**CTE** `{}`", cte.name);
    if !cte.columns.is_empty() {
        md.push_str("\n\n");
        for col in cte.columns.iter().take(MAX_HOVER_COLUMNS) {
            md.push_str(&format!("- `{col}`\n"));
        }
    }
    md.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_become_function_names_in_the_tree() {
        let text = "SELECT count(*), max (x) FROM t WHERE a IN (1)";
        let tree = SqlService.parse_statement(text, QueryLanguage::Sql);
        assert_eq!(tree.text(), text);
        let functions: Vec<String> = tree
            .tokens(0)
            .iter()
            .filter(|t| t.item.kind == FUNCTION_NAME)
            .map(|t| t.item.text.to_string())
            .collect();
        // `IN` is a keyword, not a call.
        assert_eq!(functions, ["count", "max"]);
    }
}
