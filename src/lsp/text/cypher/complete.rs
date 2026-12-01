//! What Cypher completion offers where. The token before the word being
//! typed, and the nodes around it, say what may come next: labels after
//! `:` in a node, relationship types after `:` in a relationship, a
//! variable's properties after `n.`, procedures after `CALL`, the columns
//! a procedure yields after `YIELD`, variables and functions where a value
//! may stand, and the keywords that may follow a value or a clause.
//!
//! Labels, types and properties come from the catalog cache (the
//! connection's "Node labels" and "Relationship types", and the properties
//! sampled under each), together with those the document itself writes,
//! so a document with no connection still completes its own names.

use std::collections::BTreeSet;

use crate::backend::NodeKind;
use crate::lsp::complete::{completion_list, match_rank};
use crate::lsp::service::{Completion, CompletionKind, CompletionList, Query};
use crate::lsp::syntax::{At, Node, SyntaxKind, Token};
use crate::lsp::text::docs::{self as shared_docs};
use crate::lsp::text::kinds::{
    COLON, COMMA, CONSTANT, DOT, FIELD, FUNCTION, KEYWORD, L_BRACE, LABEL, MAP, NAME, OPERATOR, PARAMETER, PIPE,
    R_BRACE, R_BRACKET, R_PAREN, TYPE, VARIABLE,
};
use crate::lsp::text::support::{self, Typing};

use super::docs::{FUNCTIONS, PROCEDURES};
use super::parser::{COMMAND, LABELS, MAP_PROJECTION, NODE, PROCEDURE, PROJECTION, REL};
use super::scope::{self, Scopes, VarKind, unquote};
use super::{LABELS_GROUP, TYPES_GROUP};

/// Clauses that may follow a clause in a read.
const NEXT_CLAUSES: &[&str] = &["MATCH", "OPTIONAL MATCH", "WITH", "RETURN", "UNWIND", "CALL"];
/// What may start a statement.
const FIRST_CLAUSES: &[&str] = &[
    "MATCH",
    "OPTIONAL MATCH",
    "WITH",
    "UNWIND",
    "RETURN",
    "CALL",
    "SHOW",
    "EXPLAIN",
];
/// What may follow a value in a predicate.
const PREDICATES: &[&str] = &[
    "AND",
    "OR",
    "XOR",
    "IS NULL",
    "IS NOT NULL",
    "IN",
    "STARTS WITH",
    "ENDS WITH",
    "CONTAINS",
];
/// What may start a value besides a variable or a function.
const VALUE_WORDS: &[&str] = &["CASE", "NOT", "EXISTS", "COUNT", "COLLECT", "true", "false", "null"];
/// What `SHOW` lists, and the words that narrow it.
const SHOW_WORDS: &[&str] = &[
    "DATABASES",
    "DATABASE",
    "INDEXES",
    "CONSTRAINTS",
    "PROCEDURES",
    "FUNCTIONS",
    "ALL",
    "BUILTIN",
    "USER DEFINED",
    "RANGE",
    "TEXT",
    "POINT",
    "LOOKUP",
    "FULLTEXT",
    "VECTOR",
    "UNIQUE",
    "EXISTENCE",
    "KEY",
    "DEFAULT",
    "HOME",
    "YIELD",
    "WHERE",
];

/// Ranks: names the query or catalog has first, then functions, then
/// keywords.
const NAMES: u8 = 0;
const CALLS: u8 = 2;
const WORDS: u8 = 4;

pub fn is_word(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        NAME | KEYWORD | VARIABLE | FIELD | LABEL | FUNCTION | CONSTANT | TYPE
    )
}

pub fn complete(q: &Query<'_>, at: usize) -> CompletionList {
    let Some((statement, rel)) = support::statement_at(q, at, false) else {
        if support::in_comment_or_string(q, at) {
            return CompletionList::default();
        }
        return completion_list(shared_docs::keywords(FIRST_CLAUSES, "", WORDS));
    };
    let tree = &statement.tree;
    let typing = support::typing(tree, rel, is_word);
    if typing.in_literal {
        return CompletionList::default();
    }
    let scopes = scope::analyze(tree);
    let typed = typing.word.map(|i| {
        let word = &typing.tokens[i];
        let start = statement.range.start + word.start;
        start..start + word.item.len()
    });
    let c = Completer {
        q,
        tree,
        typing: &typing,
        scopes: &scopes,
        rel,
        typed,
    };
    completion_list(c.items())
}

struct Completer<'a, 'q> {
    q: &'a Query<'q>,
    tree: &'a Node,
    typing: &'a Typing<'a>,
    scopes: &'a Scopes,
    rel: usize,
    /// Where the word being typed is, in document offsets: the document's
    /// own names leave it out.
    typed: Option<std::ops::Range<usize>>,
}

impl Completer<'_, '_> {
    fn prefix(&self) -> &str {
        &self.typing.prefix
    }

    fn items(&self) -> Vec<Completion> {
        let Some(anchor) = self.typing.anchor() else {
            return shared_docs::keywords(FIRST_CLAUSES, self.prefix(), WORDS);
        };
        let ancestors = support::ancestors_at(self.tree, anchor.start);
        let inside = |kind: SyntaxKind| ancestors.iter().any(|a| a.item.kind == kind);
        let kind = anchor.item.kind;
        let text: &str = &anchor.item.text;
        // A label expression: after `:`, `|`, `&` or `!` in one.
        if inside(LABELS)
            && (kind == COLON || (kind == OPERATOR && matches!(text, ":" | "|" | "&" | "!")) || kind == PIPE)
        {
            let relationship = ancestors
                .iter()
                .find(|a| matches!(a.item.kind, NODE | REL))
                .is_some_and(|a| a.item.kind == REL);
            return if relationship { self.types() } else { self.labels() };
        }
        if kind == DOT {
            return self.after_dot(&ancestors);
        }
        if matches!(kind, L_BRACE | COMMA)
            && let Some(element) = self.map_owner(&ancestors)
        {
            return self.element_properties(element);
        }
        if kind == KEYWORD && text.eq_ignore_ascii_case("CALL") {
            return self.procedures("");
        }
        if kind == KEYWORD && text.eq_ignore_ascii_case("AS") {
            return Vec::new();
        }
        if (kind == KEYWORD && text.eq_ignore_ascii_case("YIELD")) || (kind == COMMA && self.in_yield(&ancestors)) {
            return self.yield_columns();
        }
        if inside(COMMAND) || (kind == KEYWORD && text.eq_ignore_ascii_case("SHOW")) {
            return shared_docs::keywords(SHOW_WORDS, self.prefix(), WORDS);
        }
        if kind == KEYWORD && text.eq_ignore_ascii_case("UNION") {
            let mut out = shared_docs::keywords(&["ALL"], self.prefix(), WORDS);
            out.extend(shared_docs::keywords(FIRST_CLAUSES, self.prefix(), WORDS));
            return out;
        }
        if self.ends_value(anchor, &ancestors) {
            return self.after_value(&ancestors);
        }
        self.value()
    }

    /// Whether the anchor ends a value, so an operator or clause comes
    /// next rather than another value.
    fn ends_value(&self, anchor: &At<'_, Token>, ancestors: &[At<'_, Node>]) -> bool {
        let text: &str = &anchor.item.text;
        match anchor.item.kind {
            VARIABLE
            | FIELD
            | SyntaxKind::NUMBER
            | SyntaxKind::STRING
            | CONSTANT
            | PARAMETER
            | R_PAREN
            | R_BRACKET
            | R_BRACE
            | LABEL
            | TYPE
            | SyntaxKind::QUOTED_NAME => true,
            KEYWORD => matches!(
                text.to_ascii_uppercase().as_str(),
                "END" | "NULL" | "ASC" | "DESC" | "ASCENDING" | "DESCENDING" | "NORMALIZED"
            ),
            // `RETURN *`.
            OPERATOR => {
                text == "*"
                    && ancestors
                        .first()
                        .is_some_and(|a| a.item.kind == super::parser::PROJECTION || is_clause(a.item))
            }
            _ => false,
        }
    }

    /// Keywords after a value, by the clause it is in.
    fn after_value(&self, ancestors: &[At<'_, Node>]) -> Vec<Completion> {
        let clause = ancestors
            .iter()
            .find(|a| is_clause(a.item))
            .map(|a| clause_word(a.item))
            .unwrap_or_default();
        let outer = ancestors
            .iter()
            .filter(|a| is_clause(a.item))
            .nth(1)
            .map(|a| clause_word(a.item))
            .unwrap_or_default();
        let mut words: Vec<&str> = Vec::new();
        match clause.as_str() {
            "MATCH" | "OPTIONAL" | "MERGE" | "CREATE" => {
                words.push("WHERE");
                words.extend(NEXT_CLAUSES);
            }
            "WHERE" => {
                words.extend(PREDICATES);
                if outer == "WITH" {
                    words.extend(["ORDER BY", "SKIP", "LIMIT"]);
                }
                words.extend(NEXT_CLAUSES);
            }
            "WITH" => {
                words.push("AS");
                words.extend(PREDICATES);
                words.extend(["ORDER BY", "SKIP", "LIMIT", "WHERE"]);
                words.extend(NEXT_CLAUSES);
            }
            "RETURN" => {
                words.push("AS");
                words.extend(PREDICATES);
                words.extend(["ORDER BY", "SKIP", "LIMIT", "UNION", "UNION ALL"]);
            }
            "ORDER" => {
                words.extend(["ASC", "DESC", "SKIP", "LIMIT"]);
                if outer == "WITH" {
                    words.push("WHERE");
                    words.extend(NEXT_CLAUSES);
                } else {
                    words.extend(["UNION", "UNION ALL"]);
                }
            }
            "SKIP" | "OFFSET" => {
                words.push("LIMIT");
                words.extend(NEXT_CLAUSES);
            }
            "UNWIND" => {
                words.push("AS");
                words.extend(PREDICATES);
            }
            "CALL" => {
                words.push("YIELD");
                words.extend(NEXT_CLAUSES);
            }
            "YIELD" => {
                words.extend(["AS", "WHERE"]);
                words.extend(NEXT_CLAUSES);
            }
            _ => {
                words.extend(PREDICATES);
                words.extend(NEXT_CLAUSES);
            }
        }
        shared_docs::keywords(&words, self.prefix(), WORDS)
    }

    /// Where a value may stand: variables in scope, functions, and the
    /// words that start a value.
    fn value(&self) -> Vec<Completion> {
        let mut out = Vec::new();
        for (name, info) in self.scopes.visible(self.rel) {
            out.extend(name_item(
                name,
                CompletionKind::Variable,
                info.describe(),
                self.prefix(),
                NAMES,
            ));
        }
        out.extend(shared_docs::completions(
            FUNCTIONS,
            self.prefix(),
            CompletionKind::Function,
            CALLS,
        ));
        let mut words = VALUE_WORDS.to_vec();
        if self.typing.anchor().is_some_and(|a| {
            a.item.kind == KEYWORD && ["RETURN", "WITH"].iter().any(|w| a.item.text.eq_ignore_ascii_case(w))
        }) {
            words.push("DISTINCT");
        }
        out.extend(shared_docs::keywords(&words, self.prefix(), WORDS));
        out
    }

    /// After a `.`: a variable's properties, or the next part of a
    /// function or procedure name.
    fn after_dot(&self, ancestors: &[At<'_, Node>]) -> Vec<Completion> {
        let Some(before) = self.typing.before_anchor(1) else {
            return Vec::new();
        };
        // `date.` or `vector.similarity.` read as a variable and its
        // property until the call's `(` comes: a function's namespace,
        // unless a variable by that name is bound.
        let chain = self.chain_before(self.typing.anchor.unwrap_or(0));
        let first_bound = chain.first().is_some_and(|(_, start)| self.scopes.at(*start).is_some());
        let namespace: Vec<&str> = chain.iter().map(|(name, _)| name.as_str()).collect();
        let namespace = namespace.join(".");
        if !first_bound && !ancestors.iter().any(|a| a.item.kind == PROCEDURE) && is_namespace(&namespace) {
            return self.function_parts(&namespace);
        }
        match before.item.kind {
            VARIABLE => {
                let name = unquote(&before.item.text);
                let symbol = self.scopes.at(before.start).map(|(_, info)| info.clone());
                match symbol {
                    Some(info) => self.properties(info.kind, &info.labels),
                    None if ancestors.iter().any(|a| a.item.kind == MAP_PROJECTION) => self.properties_of_name(&name),
                    None => self.properties(VarKind::Node, &BTreeSet::new()),
                }
            }
            FUNCTION => {
                let namespace = self.dotted_before(self.typing.anchor.unwrap_or(0));
                if ancestors.iter().any(|a| a.item.kind == PROCEDURE) {
                    self.procedures(&namespace)
                } else {
                    self.function_parts(&namespace)
                }
            }
            L_BRACE | COMMA if ancestors.iter().any(|a| a.item.kind == MAP_PROJECTION) => {
                // `n {.` — the projected variable's properties.
                let projected = ancestors
                    .iter()
                    .find(|a| a.item.kind == MAP_PROJECTION)
                    .and_then(|a| a.item.tokens(a.start).into_iter().find(|t| t.item.kind == VARIABLE))
                    .and_then(|t| self.scopes.at(t.start).map(|(_, info)| info.clone()));
                match projected {
                    Some(info) => self.properties(info.kind, &info.labels),
                    None => self.properties(VarKind::Node, &BTreeSet::new()),
                }
            }
            _ => Vec::new(),
        }
    }

    fn properties_of_name(&self, name: &str) -> Vec<Completion> {
        let info = self
            .scopes
            .visible(self.rel)
            .into_iter()
            .find(|(n, _)| *n == name)
            .map(|(_, info)| info.clone());
        match info {
            Some(info) => self.properties(info.kind, &info.labels),
            None => self.properties(VarKind::Node, &BTreeSet::new()),
        }
    }

    /// The words of the dotted name before the `.` at `dot`, with where
    /// each starts: `vector.similarity.` gives `vector` and `similarity`.
    fn chain_before(&self, dot: usize) -> Vec<(String, usize)> {
        let mut parts = Vec::new();
        let mut i = dot;
        while i > 0 {
            let token = &self.typing.tokens[i - 1];
            if !matches!(token.item.kind, VARIABLE | FIELD | FUNCTION) {
                break;
            }
            parts.push((token.item.text.to_string(), token.start));
            if i < 2 || self.typing.tokens[i - 2].item.kind != DOT {
                break;
            }
            i -= 2;
        }
        parts.reverse();
        parts
    }

    /// The dotted name ending with the token before the `.` at `dot`.
    fn dotted_before(&self, dot: usize) -> String {
        let mut parts = Vec::new();
        let mut i = dot;
        while i > 0 {
            let token = &self.typing.tokens[i - 1];
            if token.item.kind != FUNCTION {
                break;
            }
            parts.push(token.item.text.to_string());
            if i < 2 || self.typing.tokens[i - 2].item.kind != DOT {
                break;
            }
            i -= 2;
        }
        parts.reverse();
        parts.join(".")
    }

    /// The node or relationship whose property map the anchor is in.
    fn map_owner<'n>(&self, ancestors: &'n [At<'n, Node>]) -> Option<&'n At<'n, Node>> {
        let map = ancestors.first().filter(|a| a.item.kind == MAP)?;
        ancestors
            .iter()
            .skip(1)
            .find(|a| matches!(a.item.kind, NODE | REL))
            .filter(|element| element.start <= map.start)
    }

    fn element_properties(&self, element: &At<'_, Node>) -> Vec<Completion> {
        let mut labels = BTreeSet::new();
        for token in element.item.tokens(element.start) {
            if token.item.kind == LABEL {
                labels.insert(unquote(&token.item.text));
            }
        }
        let kind = if element.item.kind == NODE {
            VarKind::Node
        } else {
            VarKind::Relationship
        };
        self.properties(kind, &labels)
    }

    fn in_yield(&self, ancestors: &[At<'_, Node>]) -> bool {
        ancestors
            .iter()
            .find(|a| is_clause(a.item))
            .is_some_and(|a| clause_word(a.item) == "YIELD")
            || ancestors.first().is_some_and(|a| a.item.kind == PROJECTION)
                && ancestors
                    .iter()
                    .filter(|a| is_clause(a.item))
                    .any(|a| clause_word(a.item) == "YIELD")
    }

    fn labels(&self) -> Vec<Completion> {
        self.catalog_names(LABELS_GROUP, "label", false)
    }

    fn types(&self) -> Vec<Completion> {
        self.catalog_names(TYPES_GROUP, "relationship type", true)
    }

    /// Labels or types: the catalog's, then the document's own.
    fn catalog_names(&self, group: &str, detail: &str, relationship: bool) -> Vec<Completion> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        if let Some(nodes) = support::listing(self.q.catalog, &[group]) {
            for node in nodes.iter() {
                if seen.insert(node.name.clone()) {
                    out.extend(name_item(
                        &node.name,
                        CompletionKind::Class,
                        detail.into(),
                        self.prefix(),
                        NAMES,
                    ));
                }
            }
        }
        for name in document_labels(self.q, relationship, self.typed.as_ref()) {
            if seen.insert(name.clone()) {
                out.extend(name_item(
                    &name,
                    CompletionKind::Class,
                    detail.into(),
                    self.prefix(),
                    NAMES + 1,
                ));
            }
        }
        out
    }

    /// Property keys for a node or relationship with `labels`: from the
    /// catalog under each label (or every label, when none is known), then
    /// the keys the document writes.
    fn properties(&self, kind: VarKind, labels: &BTreeSet<String>) -> Vec<Completion> {
        let group = if kind == VarKind::Relationship {
            TYPES_GROUP
        } else {
            LABELS_GROUP
        };
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut add = |name: &str, detail: String, rank: u8, out: &mut Vec<Completion>| {
            if seen.insert(name.to_string()) {
                out.extend(name_item(name, CompletionKind::Field, detail, self.prefix(), rank));
            }
        };
        if labels.is_empty() {
            for (path, nodes) in self.q.catalog.listings() {
                if path.len() == 2 && path[0] == group {
                    for node in nodes.iter().filter(|n| n.kind == NodeKind::Column) {
                        add(&node.name, format!("{} (:{})", node.detail, path[1]), NAMES, &mut out);
                    }
                }
            }
        } else {
            for label in labels {
                if let Some(nodes) = support::listing(self.q.catalog, &[group, label]) {
                    for node in nodes.iter().filter(|n| n.kind == NodeKind::Column) {
                        add(&node.name, node.detail.clone(), NAMES, &mut out);
                    }
                }
            }
        }
        for name in document_properties(self.q, self.typed.as_ref()) {
            add(&name, "property".into(), NAMES + 1, &mut out);
        }
        out
    }

    fn procedures(&self, namespace: &str) -> Vec<Completion> {
        let docs: Vec<&shared_docs::Doc> = PROCEDURES.iter().map(|p| &p.doc).collect();
        name_parts(docs.into_iter(), namespace, self.prefix(), CompletionKind::Function)
    }

    fn function_parts(&self, namespace: &str) -> Vec<Completion> {
        name_parts(FUNCTIONS.iter(), namespace, self.prefix(), CompletionKind::Function)
    }

    /// The columns the `CALL` this `YIELD` belongs to returns.
    fn yield_columns(&self) -> Vec<Completion> {
        let name: String = self
            .tree
            .nodes(0)
            .into_iter()
            .rfind(|n| n.item.kind == PROCEDURE && n.start < self.rel)
            .map(|n| {
                n.item
                    .tokens(n.start)
                    .into_iter()
                    .take_while(|t| t.item.kind == FUNCTION || t.item.kind == DOT)
                    .map(|t| t.item.text.to_string())
                    .collect()
            })
            .unwrap_or_default();
        scope::procedure_outputs(&name)
            .iter()
            .filter_map(|(column, ty)| {
                name_item(column, CompletionKind::Field, (*ty).to_string(), self.prefix(), NAMES)
            })
            .collect()
    }
}

/// Whether some function's name starts with `namespace.`.
fn is_namespace(namespace: &str) -> bool {
    !namespace.is_empty()
        && FUNCTIONS
            .iter()
            .any(|f| f.name.strip_prefix(namespace).is_some_and(|rest| rest.starts_with('.')))
}

fn is_clause(node: &Node) -> bool {
    node.kind == crate::lsp::text::kinds::CLAUSE
}

/// A clause's first word, in upper case.
pub fn clause_word(node: &Node) -> String {
    node.tokens(0)
        .into_iter()
        .find(|t| t.item.kind == KEYWORD)
        .map(|t| t.item.text.to_ascii_uppercase())
        .unwrap_or_default()
}

fn name_item(name: &str, kind: CompletionKind, detail: String, prefix: &str, rank: u8) -> Option<Completion> {
    match_rank(name, prefix).map(|r| Completion {
        label: name.to_string(),
        kind,
        detail,
        filter_text: None,
        rank: r + rank,
        snippet: None,
    })
}

/// The next part of the dotted names under `namespace` (or the whole
/// names, when there is none), as `truncate` after `date.`.
fn name_parts<'d>(
    docs: impl Iterator<Item = &'d shared_docs::Doc>,
    namespace: &str,
    prefix: &str,
    kind: CompletionKind,
) -> Vec<Completion> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for doc in docs {
        let rest = if namespace.is_empty() {
            Some(doc.name)
        } else {
            doc.name.strip_prefix(namespace).and_then(|r| r.strip_prefix('.'))
        };
        let Some(rest) = rest else { continue };
        let (part, whole) = if namespace.is_empty() {
            (rest, true)
        } else {
            match rest.split_once('.') {
                Some((part, _)) => (part, false),
                None => (rest, true),
            }
        };
        if !seen.insert(part.to_string()) {
            continue;
        }
        let detail = if whole {
            doc.signature()
        } else {
            format!("{namespace}.{part}.…")
        };
        if let Some(rank) = match_rank(part, prefix) {
            out.push(Completion {
                label: part.to_string(),
                kind: if whole { kind } else { CompletionKind::Module },
                detail,
                filter_text: None,
                rank: rank + CALLS,
                snippet: None,
            });
        }
    }
    out
}

/// The labels (or relationship types) the document's patterns write,
/// but for the one at `typed`, which is being written.
fn document_labels(q: &Query<'_>, relationship: bool, typed: Option<&std::ops::Range<usize>>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let wanted = if relationship { REL } else { NODE };
    for statement in &q.analysis.statements {
        let start = statement.range.start;
        for element in statement.tree.nodes(start) {
            if element.item.kind != wanted {
                continue;
            }
            for token in element.item.tokens(element.start) {
                if token.item.kind == LABEL && typed.is_none_or(|t| t.start != token.start) {
                    out.insert(unquote(&token.item.text));
                }
            }
        }
    }
    out
}

/// The property keys the document writes, but for the one at `typed`.
fn document_properties(q: &Query<'_>, typed: Option<&std::ops::Range<usize>>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for statement in &q.analysis.statements {
        for token in statement.tree.tokens(statement.range.start) {
            if token.item.kind == FIELD && typed.is_none_or(|t| t.start != token.start) {
                out.insert(unquote(&token.item.text));
            }
        }
    }
    out
}
