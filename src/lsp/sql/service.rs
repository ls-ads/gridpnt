//! The SQL language service: one instance per dialect profile, each
//! answering every request from the statement under the cursor, its tree
//! and its semantic model. (EDIT-003, EDIT-005, EDIT-008, D-052)

use std::ops::Range;
use std::sync::Arc;

use super::dialects::{
    self, clickhouse, db2, duckdb, firebird, generic, googlesql, hana, mysql, oracle, postgres, redshift, snowflake,
    spark, sqlite, teradata, trino, tsql,
};
use super::model::{self, Model};
use super::profile::Profile;
use super::syntax::*;
use super::{actions, catalog, check, complete, format, grammar, hints, info, navigate, variables};
use crate::guard::QueryLanguage;
use crate::lsp::dialect::Dialect;
use crate::lsp::features::{self, KindTable, SemanticToken, Symbol, SymbolKind, TokenType};
use crate::lsp::service::{
    CodeAction, CompletionList, Diagnostic, Edit, Features, Highlight, Hover, InlayHint, LanguageService, Query,
    SignatureHelp,
};
use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{Element, Node, SyntaxKind};
use crate::lsp::words;

/// The service for SQL documents read with one profile.
pub struct SqlService {
    pub profile: &'static Profile,
}

static SERVICES: [SqlService; 17] = [
    SqlService {
        profile: &generic::GENERIC,
    },
    SqlService {
        profile: &postgres::POSTGRES,
    },
    SqlService { profile: &mysql::MYSQL },
    SqlService {
        profile: &sqlite::SQLITE,
    },
    SqlService {
        profile: &duckdb::DUCKDB,
    },
    SqlService { profile: &tsql::TSQL },
    SqlService {
        profile: &oracle::ORACLE,
    },
    SqlService { profile: &db2::DB2 },
    SqlService { profile: &hana::HANA },
    SqlService {
        profile: &teradata::TERADATA,
    },
    SqlService {
        profile: &firebird::FIREBIRD,
    },
    SqlService {
        profile: &snowflake::SNOWFLAKE,
    },
    SqlService {
        profile: &googlesql::GOOGLESQL,
    },
    SqlService { profile: &spark::SPARK },
    SqlService { profile: &trino::TRINO },
    SqlService {
        profile: &redshift::REDSHIFT,
    },
    SqlService {
        profile: &clickhouse::CLICKHOUSE,
    },
];

/// The service for documents in `dialect`.
pub fn for_dialect(dialect: &Dialect) -> &'static dyn LanguageService {
    if let Some(service) = dialects::service(dialect.id) {
        return service;
    }
    let profile = dialects::for_dialect(dialect);
    SERVICES
        .iter()
        .find(|service| std::ptr::eq(service.profile, profile))
        .unwrap_or(&SERVICES[0])
}

/// A service, for advertising what SQL answers.
pub fn any() -> &'static dyn LanguageService {
    &SERVICES[0]
}

/// One statement of the document, as the features read it.
#[derive(Clone, Copy)]
pub struct Stmt<'a> {
    /// Where it starts in the document.
    pub start: usize,
    pub text: &'a str,
    pub tree: &'a Node,
    pub errors: &'a [SyntaxError],
}

impl Stmt<'_> {
    pub fn model(&self) -> Model {
        model::build(self.tree)
    }

    /// `range` of the statement as a range of the document.
    pub fn doc(&self, range: Range<usize>) -> Range<usize> {
        self.start + range.start..self.start + range.end
    }

    pub fn end(&self) -> usize {
        self.start + self.text.len()
    }
}

/// The statement holding `at`, counting a cursor right after its last
/// character as in it.
pub fn statement_at<'a>(q: &'a Query<'_>, at: usize) -> Option<Stmt<'a>> {
    let statement = q
        .analysis
        .statements
        .iter()
        .find(|s| s.range.start <= at && at <= s.range.end)?;
    Some(Stmt {
        start: statement.range.start,
        text: &statement.text,
        tree: &statement.tree,
        errors: &statement.errors,
    })
}

/// The statement being typed at `at`: the one holding it, or the one
/// before it with only spaces between (a statement ends at its last
/// token, so the cursor after `FROM ` is past it). `None` when a new
/// statement starts there.
pub fn statement_before<'a>(q: &'a Query<'_>, at: usize) -> Option<Stmt<'a>> {
    let statement = q.analysis.statements.iter().rev().find(|s| s.range.start <= at)?;
    if at > statement.range.end {
        let gap = q.text().get(statement.range.end..at)?;
        if !gap.chars().all(char::is_whitespace) {
            return None;
        }
    }
    Some(Stmt {
        start: statement.range.start,
        text: &statement.text,
        tree: &statement.tree,
        errors: &statement.errors,
    })
}

/// Every statement of the document.
pub fn statements<'a>(q: &'a Query<'_>) -> impl Iterator<Item = Stmt<'a>> {
    q.analysis.statements.iter().map(|s| Stmt {
        start: s.range.start,
        text: &s.text,
        tree: &s.tree,
        errors: &s.errors,
    })
}

impl SqlService {
    /// Whether `@@name` is one of T-SQL's globals here, rather than, say,
    /// a MySQL system variable.
    fn has_globals(&self) -> bool {
        self.profile.id == "tsql"
    }
}

impl LanguageService for SqlService {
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
        grammar::parse(text, self.profile)
    }

    fn kinds(&self) -> &'static KindTable {
        &SQL_KINDS
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        // After `@`, `@@` or `:`: the variables the code declares, and
        // T-SQL's globals.
        if let Some(list) = variables::complete(q, at, self.has_globals()) {
            return list;
        }
        complete::completion(self.profile, q, at)
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        complete::range(q, at).or_else(|| complete::name_range(q, at))
    }

    /// A function's signatures and description, or the card of a table,
    /// view, schema or catalog, from the cache alone.
    fn completion_documentation(&self, q: &Query<'_>, label: &str) -> Option<String> {
        let name = label.split('(').next().unwrap_or(label);
        let functions = info::described(q, name);
        let found = functions.find(name);
        if !found.is_empty() {
            return Some(info::function_card(&found));
        }
        let lookup = catalog::Lookup::cached_or_local(q.catalog);
        // A label may be quoted the dialect's way (`[Order Details]`).
        let written: Vec<String> = label
            .split('.')
            .map(|part| match part.starts_with(['"', '`', '[']) {
                true => model::unquote(part),
                false => part.to_string(),
            })
            .collect();
        catalog::object_card(&lookup, &lookup.table_path(&written))
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        info::hover(self.profile, q, at).or_else(|| variables::hover(q, at, self.has_globals()))
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        info::signature_help(q, at)
    }

    // A variable the document declares answers first: its name is never
    // a CTE or alias.
    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        variables::definition(q, at).unwrap_or_else(|| navigate::definition(q, at))
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        variables::references(q, at, include_declaration)
            .unwrap_or_else(|| navigate::references(q, at, include_declaration))
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        variables::highlights(q, at).unwrap_or_else(|| navigate::highlights(q, at))
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        variables::prepare_rename(q, at).or_else(|| navigate::prepare_rename(q, at))
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        variables::rename(q, at, new_name).unwrap_or_else(|| navigate::rename(self.profile, q, at, new_name))
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        actions::code_actions(self.profile, q, range)
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        format::format(self.profile, q, range)
    }

    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        hints::inlay_hints(q, range)
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        check::diagnostics(self.profile, q)
    }

    fn semantic_tokens(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<SemanticToken> {
        semantic_tokens(&q.analysis.tree, range)
    }

    /// Statements, each with the CTEs it defines and the table or view it
    /// creates, with their columns.
    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        let mut symbols = features::symbols(&q.analysis.tree, q.text(), &SQL_KINDS);
        for statement in statements(q) {
            let Some(symbol) = symbols
                .iter_mut()
                .find(|s| s.range.start <= statement.start && statement.start <= s.range.end)
            else {
                continue;
            };
            let model = statement.model();
            for (id, cte) in model.ctes.iter().enumerate() {
                let listed = cte_column_symbols(&statement, &model, id);
                symbol.children.push(Symbol {
                    detail: words::count(listed.len(), "column", "columns"),
                    name: cte.name.text.clone(),
                    kind: SymbolKind::Class,
                    range: statement.doc(cte.range.clone()),
                    selection: statement.doc(cte.name.range.clone()),
                    children: listed,
                });
            }
            for (name, columns) in &model.created {
                let Some(last) = name.last() else { continue };
                let shown: Vec<String> = name.iter().map(|n| n.text.clone()).collect();
                symbol.children.push(Symbol {
                    detail: words::count(columns.len(), "column", "columns"),
                    name: shown.join("."),
                    kind: SymbolKind::Class,
                    range: statement.doc(last.range.clone()),
                    selection: statement.doc(last.range.clone()),
                    children: columns
                        .iter()
                        .map(|column| Symbol {
                            name: column.text.clone(),
                            detail: String::new(),
                            kind: SymbolKind::Field,
                            range: statement.doc(column.range.clone()),
                            selection: statement.doc(column.range.clone()),
                            children: Vec::new(),
                        })
                        .collect(),
                });
            }
        }
        // The variables procedural code declares, under their statement.
        for declared in variables::declared_in(q) {
            if let Some(symbol) = symbols
                .iter_mut()
                .find(|s| s.range.start <= declared.range.start && declared.range.end <= s.range.end)
            {
                symbol.children.push(Symbol {
                    name: declared.name,
                    detail: declared.detail,
                    kind: SymbolKind::Variable,
                    range: declared.range.clone(),
                    selection: declared.range,
                    children: Vec::new(),
                });
            }
        }
        symbols
    }
}

/// A CTE's columns as outline entries, where the statement names them.
fn cte_column_symbols(statement: &Stmt<'_>, model: &Model, cte: usize) -> Vec<Symbol> {
    model
        .cte_columns(cte, &model::NoCatalog)
        .list
        .into_iter()
        .filter_map(|column| {
            let range = statement.doc(column.def?);
            Some(Symbol {
                name: column.name,
                detail: column.detail,
                kind: SymbolKind::Field,
                selection: range.clone(),
                range,
                children: Vec::new(),
            })
        })
        .collect()
}

/// Semantic tokens: keywords, literals, comments and operators by kind,
/// and names by what they name: a table, a schema, a column, a function, a
/// type, a parameter.
fn semantic_tokens(tree: &Node, within: Option<Range<usize>>) -> Vec<SemanticToken> {
    let mut out = Vec::new();
    walk_tokens(tree, 0, None, &mut out, &within);
    out
}

/// What the names among a node's children are, by the node's kind: the
/// last one's type and the type of those before it.
fn name_types(kind: SyntaxKind) -> Option<(TokenType, TokenType)> {
    match kind {
        OBJECT_NAME => Some((TokenType::Class, TokenType::Namespace)),
        COLUMN_REF => Some((TokenType::Property, TokenType::Variable)),
        ALIAS | WINDOW_DEF | WINDOW_SPEC | OVER_CLAUSE => Some((TokenType::Variable, TokenType::Variable)),
        CTE => Some((TokenType::Class, TokenType::Class)),
        VARIABLE => Some((TokenType::Variable, TokenType::Variable)),
        COLUMN_LIST | COLUMN_DEF | ASSIGNMENT => Some((TokenType::Property, TokenType::Property)),
        _ => None,
    }
}

/// Walk `node`, which starts at `start`. `own` is the type its names take
/// when its parent decided it (a `NAME` inside an `OBJECT_NAME`).
fn walk_tokens(
    node: &Node,
    start: usize,
    own: Option<TokenType>,
    out: &mut Vec<SemanticToken>,
    within: &Option<Range<usize>>,
) {
    let types = name_types(node.kind);
    let is_name = |child: &Element| match child {
        Element::Node(n) => n.kind == NAME,
        Element::Token(t) => matches!(t.kind, IDENT | SyntaxKind::QUOTED_NAME),
    };
    let last_name = node.children().iter().rposition(is_name);
    let mut at = start;
    for (i, child) in node.children().iter().enumerate() {
        let len = child.len();
        let outside = within
            .as_ref()
            .is_some_and(|within| at + len <= within.start || at >= within.end);
        if !outside {
            // The last name of a qualified one differs from those before it.
            let name_type = match (types, own) {
                (_, Some(own)) => Some(own),
                (Some((last, before)), None) => Some(if Some(i) == last_name { last } else { before }),
                (None, None) => None,
            };
            match child {
                Element::Node(inner) => {
                    let inner_type = if inner.kind == NAME { name_type } else { None };
                    walk_tokens(inner, at, inner_type, out, within);
                }
                Element::Token(token) => {
                    let token_type = match token.kind {
                        KEYWORD | SOFT_KEYWORD => Some(TokenType::Keyword),
                        FUNCTION_NAME => Some(TokenType::Function),
                        TYPE_WORD => Some(TokenType::Type),
                        PARAMETER => Some(TokenType::Parameter),
                        OPERATOR => Some(TokenType::Operator),
                        SyntaxKind::STRING | SyntaxKind::UNTERMINATED => Some(TokenType::String),
                        SyntaxKind::NUMBER => Some(TokenType::Number),
                        SyntaxKind::LINE_COMMENT | SyntaxKind::BLOCK_COMMENT | SyntaxKind::DIRECTIVE => {
                            Some(TokenType::Comment)
                        }
                        IDENT | SyntaxKind::QUOTED_NAME => name_type,
                        _ => None,
                    };
                    if let Some(token_type) = token_type {
                        out.push(SemanticToken {
                            range: at..at + len,
                            token_type,
                        });
                    }
                }
            }
        }
        at += len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sql_dialect_is_served_with_its_own_profile() {
        // A dialect whose answers need more than its grammar has a service
        // of its own; every other one must find its profile here, or it
        // would be read as generic SQL without a word.
        for dialect in crate::lsp::dialect::DIALECTS {
            if dialect.engine != crate::lsp::dialect::Engine::Sql || dialects::service(dialect.id).is_some() {
                continue;
            }
            let profile = dialects::for_dialect(dialect);
            assert!(
                SERVICES.iter().any(|service| std::ptr::eq(service.profile, profile)),
                "{} has no service",
                dialect.id
            );
        }
    }
}
