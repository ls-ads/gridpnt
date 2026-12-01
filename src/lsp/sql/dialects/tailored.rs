//! The SQL service fitted to one dialect: the shared `SqlService` for
//! everything, and a few hooks for what the dialect adds to an answer or
//! takes out of it (Cosmos DB's container fields, SOQL's relationships,
//! PartiQL's indexes, ...).
//!
//! Each hook is a plain function, so a dialect's `SERVICE` is a `static`
//! like the shared ones and nothing is built per request.

use std::ops::Range;
use std::sync::Arc;

use crate::guard::QueryLanguage;
use crate::lsp::features::{Fold, KindTable, SemanticToken, Symbol};
use crate::lsp::service::{
    CodeAction, CompletionList, Diagnostic, Edit, Features, Highlight, Hover, InlayHint, LanguageService, Query,
    SignatureHelp,
};
use crate::lsp::sql::model;
use crate::lsp::sql::parser::Expected;
use crate::lsp::sql::profile::Profile;
use crate::lsp::sql::service::SqlService;
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::SyntaxError;
use crate::lsp::syntax::{Element, Node, SyntaxKind};

/// A hook that answers at an offset in place of the shared service,
/// asking it where that helps.
pub type Answer<T> = fn(&SqlService, &Query<'_>, usize) -> T;

/// A hook that adds to the shared service's answers, or takes from them.
pub type Amend<T> = fn(&Query<'_>, &mut Vec<T>);

/// A hook that adds code actions for a range, or takes some away.
pub type Actions = fn(&Query<'_>, Range<usize>, &mut Vec<CodeAction>);

/// A hook that refuses a name the dialect cannot write.
pub type NameCheck = fn(&str) -> Result<(), String>;

/// What a dialect changes about the shared service's answers.
#[derive(Clone, Copy)]
pub struct Hooks {
    /// Answers completion, asking the shared service where it helps.
    pub completion: Option<Answer<CompletionList>>,
    /// What a completion replaces, where the dialect's own completion
    /// replaces more than the shared one (Cosmos DB's `c["a b"]`).
    pub completion_range: Option<Answer<Option<Range<usize>>>>,
    /// Refuses a new name the dialect cannot write (SOQL and Cosmos DB SQL
    /// cannot quote one).
    pub rename: Option<NameCheck>,
    /// Answers hover, asking the shared service where it helps.
    pub hover: Option<Answer<Option<Hover>>>,
    /// Adds code actions to, or takes some from, the shared ones.
    pub actions: Option<Actions>,
    /// Adds diagnostics to, or takes some from, the shared ones.
    pub diagnostics: Option<Amend<Diagnostic>>,
    /// Adds semantic tokens to, or changes, the shared ones.
    pub semantic_tokens: Option<Amend<SemanticToken>>,
}

impl Hooks {
    pub const NONE: Hooks = Hooks {
        completion: None,
        completion_range: None,
        rename: None,
        hover: None,
        actions: None,
        diagnostics: None,
        semantic_tokens: None,
    };
}

pub struct Tailored {
    pub sql: SqlService,
    pub hooks: Hooks,
}

impl LanguageService for Tailored {
    fn features(&self) -> Features {
        self.sql.features()
    }

    fn parse_statement(&self, text: &str, language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        self.sql.parse_statement(text, language)
    }

    fn kinds(&self) -> &'static KindTable {
        self.sql.kinds()
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        match self.hooks.completion {
            Some(hook) => hook(&self.sql, q, at),
            None => self.sql.completion(q, at),
        }
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        match self.hooks.completion_range {
            Some(hook) => hook(&self.sql, q, at),
            None => self.sql.completion_range(q, at),
        }
    }

    fn completion_documentation(&self, q: &Query<'_>, label: &str) -> Option<String> {
        self.sql.completion_documentation(q, label)
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        match self.hooks.hover {
            Some(hook) => hook(&self.sql, q, at),
            None => self.sql.hover(q, at),
        }
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        self.sql.signature_help(q, at)
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        self.sql.definition(q, at)
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        self.sql.references(q, at, include_declaration)
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        self.sql.highlights(q, at)
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        self.sql.prepare_rename(q, at)
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        if let Some(check) = self.hooks.rename {
            check(new_name.trim())?;
        }
        self.sql.rename(q, at, new_name)
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        let mut actions = self.sql.code_actions(q, range.clone());
        if let Some(hook) = self.hooks.actions {
            hook(q, range, &mut actions);
        }
        actions
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        self.sql.format(q, range)
    }

    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        self.sql.inlay_hints(q, range)
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut found = self.sql.diagnostics(q);
        if let Some(hook) = self.hooks.diagnostics {
            hook(q, &mut found);
        }
        found
    }

    fn folding(&self, q: &Query<'_>) -> Vec<Fold> {
        self.sql.folding(q)
    }

    fn selection(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        self.sql.selection(q, at)
    }

    fn semantic_tokens(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<SemanticToken> {
        let mut tokens = self.sql.semantic_tokens(q, range.clone());
        if let Some(hook) = self.hooks.semantic_tokens {
            hook(q, &mut tokens);
            if let Some(range) = range {
                tokens.retain(|t| t.range.end > range.start && t.range.start < range.end);
            }
            tokens.sort_by_key(|t| t.range.start);
        }
        tokens
    }

    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        self.sql.symbols(q)
    }
}

/// What the grammar would accept where a completion at `at` stands (past
/// the word being typed), and that word.
pub fn expected_at(profile: &'static Profile, q: &Query<'_>, at: usize) -> (Vec<Expected>, String) {
    let Some(statement) = crate::lsp::sql::service::statement_before(q, at) else {
        return (Vec::new(), String::new());
    };
    let Some(before) = q.text().get(statement.start..at) else {
        return (Vec::new(), String::new());
    };
    let word: usize = before
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .map(char::len_utf8)
        .sum();
    let typed = &before[before.len() - word..];
    (
        crate::lsp::sql::grammar::expected_at_end(&before[..before.len() - word], profile),
        typed.to_string(),
    )
}

/// Whether `name` is a plain identifier: a letter or `_`, then letters,
/// digits and `_`.
pub fn is_plain(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Diagnostics without the unknown-column warnings: for stores whose
/// fields the catalog only samples (Cosmos DB, Couchbase, DynamoDB), a
/// field missing from the sample may well exist.
pub fn sampled_fields(_q: &Query<'_>, found: &mut Vec<Diagnostic>) {
    found.retain(|d| d.code.as_deref() != Some("unknown-column"));
}

// ---------------------------------------------------------------------------
// Reading a statement's tree, for the dialects' code actions
// ---------------------------------------------------------------------------

/// The statement's own query and where it starts.
pub fn top_query(tree: &Node) -> Option<(&Node, usize)> {
    let mut at = 0;
    for child in tree.children() {
        if let Element::Node(node) = child
            && node.kind == QUERY
        {
            return Some((node, at));
        }
        at += child.len();
    }
    None
}

/// The first `SELECT` of the statement's own query, and where it starts.
pub fn first_select(tree: &Node) -> Option<(&Node, usize)> {
    let (query, start) = top_query(tree)?;
    let mut at = start;
    for child in query.children() {
        if let Element::Node(node) = child
            && node.kind == SELECT_CORE
        {
            return Some((node, at));
        }
        at += child.len();
    }
    None
}

/// The first child of `node` (which starts at `start`) of `kind`, and
/// where it starts.
pub fn child_at(node: &Node, start: usize, kind: SyntaxKind) -> Option<(&Node, usize)> {
    let mut at = start;
    for child in node.children() {
        if let Element::Node(inner) = child
            && inner.kind == kind
        {
            return Some((inner, at));
        }
        at += child.len();
    }
    None
}

/// The condition of a `WHERE` clause starting at `start`: the clause
/// without its keyword.
pub fn condition_range(clause: &Node, start: usize) -> Range<usize> {
    let mut at = start;
    for child in clause.children() {
        if let Element::Node(node) = child {
            let range = model::trimmed(node, at);
            let end = model::trimmed(clause, start).end;
            return range.start..end;
        }
        at += child.len();
    }
    let end = model::trimmed(clause, start).end;
    end..end
}

/// Whether a clause's condition is joined by `OR` at its top, so more
/// added with `AND` would bind to its last part only.
pub fn has_top_level_or(clause: &Node) -> bool {
    clause.children().iter().any(|child| match child {
        Element::Node(node) => {
            node.kind == BINARY_EXPR
                && node
                    .children()
                    .iter()
                    .any(|c| matches!(c, Element::Token(t) if t.kind == KEYWORD && t.text.eq_ignore_ascii_case("OR")))
        }
        Element::Token(_) => false,
    })
}
