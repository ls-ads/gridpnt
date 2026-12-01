//! The interface each language engine implements. (D-052)
//!
//! The server routes every request to the `LanguageService` of the
//! document's dialect (`for_dialect`), handing it a `Query`: the document,
//! its statements and syntax tree, its context and its catalog. Every
//! method has a default that answers with nothing, so a language answers
//! only what it supports and a request it does not support gets an empty
//! result, never an error. A later wave adds a language by implementing
//! this trait and listing it in `for_dialect`; the server does not change.
//!
//! Services work in byte offsets into `Query::text`. The server converts
//! positions both ways, in whichever encoding the editor negotiated.
//!
//! Folding, selection ranges, semantic tokens and the outline have
//! defaults that read the syntax tree through the language's `KindTable`,
//! so a language that supplies `parse_statement` and `kinds` has them all.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value as Json;

use super::analysis::Analysis;
use super::catalog::View;
use super::context::Context;
use super::dialect::{Dialect, Engine};
use super::document::Document;
use super::features::{self, BASIC_KINDS, Fold, KindTable, SemanticToken, Symbol};
use super::functions::{self, FunctionList};
use super::syntax::Node;
use super::syntax::parser::SyntaxError;
use super::{basic, json, lexical, names, sql, text};
use crate::guard::QueryLanguage;

/// Set when the editor cancels a request; long loops check it.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Everything a service may look at to answer one request.
pub struct Query<'a> {
    pub document: &'a Document,
    pub analysis: &'a Analysis,
    pub context: &'a Context,
    pub catalog: &'a View,
    pub cancel: &'a Cancel,
}

impl Query<'_> {
    pub fn text(&self) -> &str {
        &self.document.text
    }

    /// The document's function list: the connection's own when it can list
    /// them, otherwise the dialect's built-in one. (EDIT-008)
    pub fn functions(&self) -> Arc<FunctionList> {
        // The connection's list only fits a document in its own dialect.
        let same_dialect = self
            .context
            .connection
            .as_ref()
            .is_some_and(|connection| connection.dialect.id == self.context.dialect.id);
        match self.catalog.source() {
            Some(source) if same_dialect => source.functions(),
            _ => functions::built_in_shared(self.context.dialect),
        }
    }
}

/// Which optional LSP features a service answers, so the server advertises
/// only those (folding, selection, semantic tokens and the outline come
/// from the tree and are always there).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Features(u32);

impl Features {
    pub const NONE: Features = Features(0);
    pub const COMPLETION: Features = Features(1);
    pub const HOVER: Features = Features(1 << 1);
    pub const SIGNATURE_HELP: Features = Features(1 << 2);
    pub const DEFINITION: Features = Features(1 << 3);
    pub const REFERENCES: Features = Features(1 << 4);
    pub const HIGHLIGHT: Features = Features(1 << 5);
    pub const RENAME: Features = Features(1 << 6);
    pub const FORMATTING: Features = Features(1 << 7);
    pub const RANGE_FORMATTING: Features = Features(1 << 8);
    pub const INLAY_HINTS: Features = Features(1 << 9);

    pub const fn union(self, other: Features) -> Features {
        Features(self.0 | other.0)
    }

    pub fn contains(self, other: Features) -> bool {
        self.0 & other.0 == other.0
    }
}

/// LSP's completion item kinds that gridpnt uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionKind {
    Function = 3,
    Field = 5,
    Variable = 6,
    Class = 7,
    Interface = 8,
    Module = 9,
    Property = 10,
    Value = 12,
    Keyword = 14,
    Constant = 21,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: String,
    pub filter_text: Option<String>,
    /// Lower sorts first: how well the label matched.
    pub rank: u8,
    /// A snippet to insert instead of the label (`count(${1:expression})`),
    /// for editors that take snippets; others insert the label.
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompletionList {
    pub items: Vec<Completion>,
    /// More matched than were sent; the editor should ask again as the
    /// user types.
    pub incomplete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hover {
    pub markdown: String,
    pub range: Option<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureInfo {
    pub label: String,
    pub documentation: String,
    pub parameters: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureHelp {
    pub signatures: Vec<SignatureInfo>,
    pub active_signature: usize,
    pub active_parameter: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlight {
    pub range: Range<usize>,
    /// Where the name is defined rather than used.
    pub write: bool,
}

/// A command an editor can run: a code lens, or a code action that acts
/// through the server.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub title: String,
    pub command: String,
    pub arguments: Vec<Json>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodeAction {
    pub title: String,
    /// LSP's code action kind, such as `quickfix` or `refactor`.
    pub kind: &'static str,
    pub edits: Vec<Edit>,
    pub command: Option<Command>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlayHint {
    pub offset: usize,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error = 1,
    Warning = 2,
    Information = 3,
    Hint = 4,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub range: Range<usize>,
    pub severity: Severity,
    pub message: String,
    pub code: Option<String>,
}

/// One language engine: what it answers, in byte offsets into the
/// document. Every method but the generic ones defaults to answering
/// nothing.
pub trait LanguageService: Send + Sync {
    /// The optional features this service answers.
    fn features(&self) -> Features {
        Features::NONE
    }

    /// The tree of one statement, offsets counted from its start, and the
    /// syntax errors found in it. The default groups brackets over the
    /// shared scanner's tokens and reports nothing.
    fn parse_statement(&self, text: &str, language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        let tree = basic::statement_tree(text, &lexical::scan(text, lexical::profile(language)));
        (tree, Vec::new())
    }

    /// What the tree's kinds mean to the generic features.
    fn kinds(&self) -> &'static KindTable {
        &BASIC_KINDS
    }

    fn completion(&self, _q: &Query<'_>, _at: usize) -> CompletionList {
        CompletionList::default()
    }

    /// The text a completion at `at` replaces, when that is not simply the
    /// word the editor sees there: a name with `$` or `-` in it, or text
    /// inside quotes. Every item's label then replaces exactly this range.
    fn completion_range(&self, _q: &Query<'_>, _at: usize) -> Option<Range<usize>> {
        None
    }

    /// Documentation for a completion item the editor shows, by label.
    fn completion_documentation(&self, _q: &Query<'_>, _label: &str) -> Option<String> {
        None
    }

    fn hover(&self, _q: &Query<'_>, _at: usize) -> Option<Hover> {
        None
    }

    fn signature_help(&self, _q: &Query<'_>, _at: usize) -> Option<SignatureHelp> {
        None
    }

    fn definition(&self, _q: &Query<'_>, _at: usize) -> Vec<Range<usize>> {
        Vec::new()
    }

    fn references(&self, _q: &Query<'_>, _at: usize, _include_declaration: bool) -> Vec<Range<usize>> {
        Vec::new()
    }

    fn highlights(&self, _q: &Query<'_>, _at: usize) -> Vec<Highlight> {
        Vec::new()
    }

    /// The name that a rename at `at` would change, if any.
    fn prepare_rename(&self, _q: &Query<'_>, _at: usize) -> Option<Range<usize>> {
        None
    }

    fn rename(&self, _q: &Query<'_>, _at: usize, _new_name: &str) -> Result<Vec<Edit>, String> {
        Ok(Vec::new())
    }

    /// The language's own code actions for `range`. The server adds the
    /// ones every language has (switching dialect).
    fn code_actions(&self, _q: &Query<'_>, _range: Range<usize>) -> Vec<CodeAction> {
        Vec::new()
    }

    /// Edits that format the document, or only `range` of it.
    fn format(&self, _q: &Query<'_>, _range: Option<Range<usize>>) -> Vec<Edit> {
        Vec::new()
    }

    fn inlay_hints(&self, _q: &Query<'_>, _range: Range<usize>) -> Vec<InlayHint> {
        Vec::new()
    }

    /// The language's own diagnostics (syntax, unknown names). The guard's
    /// verdicts are added by the server for every language.
    fn diagnostics(&self, _q: &Query<'_>) -> Vec<Diagnostic> {
        Vec::new()
    }

    fn folding(&self, q: &Query<'_>) -> Vec<Fold> {
        features::folds(&q.analysis.tree, q.text(), self.kinds())
    }

    fn selection(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        features::selection(&q.analysis.tree, at)
    }

    fn semantic_tokens(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<SemanticToken> {
        features::semantic_tokens(&q.analysis.tree, self.kinds(), range)
    }

    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        features::symbols(&q.analysis.tree, q.text(), self.kinds())
    }
}

/// The service for documents in `dialect`. The SQL engine reads every SQL
/// dialect and the SQL-like languages (CQL, PartiQL, InfluxQL, SOQL), and
/// Solr's SQL through Solr's own service; the JSON engine reads the JSON
/// languages; every other language completes the names gridpnt knows and
/// gets the generic features. Waves L2 to L8 add engines here.
pub fn for_dialect(dialect: &Dialect) -> &'static dyn LanguageService {
    match (dialect.engine, dialect.language) {
        // Solr takes SQL or a JSON request; its service reads each statement
        // with the engine it is written for.
        (_, QueryLanguage::Solr) => &json::service::SolrService,
        (Engine::Sql, _) => sql::service::for_dialect(dialect),
        (Engine::Json, _) => &json::service::JsonService,
        (Engine::Text, language) => text::service(dialect.id, language).unwrap_or(&names::NamesService),
    }
}

/// Every service, so the server can advertise what any of them answers.
pub fn all() -> Vec<&'static dyn LanguageService> {
    let mut all: Vec<&'static dyn LanguageService> = vec![
        sql::service::any(),
        &names::NamesService,
        &json::service::JsonService,
        &json::service::SolrService,
    ];
    all.extend(text::all());
    all
}
