//! What the text language services share: their token and node kinds, the
//! statement under the cursor, completion and hover helpers, tables of
//! functions, names a query binds, the formatter's printer, and syntax
//! diagnostics. (EDIT-005, D-052)
//!
//! Every helper works in byte offsets. A statement's tree counts from the
//! statement's start; helpers that answer for the document add the
//! statement's start back.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use crate::backend::{CatalogNode, NodeKind};
use crate::lsp::analysis::Statement;
use crate::lsp::catalog::{Fetch, View};
use crate::lsp::complete::{best, kind_label, match_rank, node_kind};
use crate::lsp::service::{
    Completion, CompletionKind, Diagnostic, Edit, Highlight, InlayHint, Query, Severity, SignatureHelp, SignatureInfo,
};
use crate::lsp::syntax::{At, Bias, Element, Node, SyntaxKind, Token};

// ---------------------------------------------------------------------------
// Kinds
// ---------------------------------------------------------------------------

const fn kind(n: u16) -> SyntaxKind {
    SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND + n)
}

/// A word the language reserves, such as `FROM` or `by`.
pub const KEYWORD: SyntaxKind = kind(0);
/// The name of a function where it is called.
pub const FUNCTION: SyntaxKind = kind(1);
/// A name the query binds: an AQL or SPARQL variable, a SurrealQL `$name`.
pub const VARIABLE: SyntaxKind = kind(2);
/// A value given from outside, such as AQL's `@name` or ES|QL's `?name`.
pub const PARAMETER: SyntaxKind = kind(3);
/// A field, attribute or column.
pub const FIELD: SyntaxKind = kind(4);
/// What the catalog lists at its top: an index, collection, table, sheet
/// or key.
pub const COLLECTION: SyntaxKind = kind(5);
pub const OPERATOR: SyntaxKind = kind(6);
/// A command of a pipeline, or a Redis command.
pub const COMMAND: SyntaxKind = kind(7);
/// An option's name, such as SPL's `span` or Redis's `WITHSCORES`.
pub const OPTION: SyntaxKind = kind(8);
pub const TYPE: SyntaxKind = kind(9);
/// An IRI in angle brackets.
pub const IRI: SyntaxKind = kind(10);
/// A prefixed name, such as `foaf:name`.
pub const PREFIXED_NAME: SyntaxKind = kind(11);
pub const REGEX: SyntaxKind = kind(12);
/// `true`, `false`, `null` and their kin.
pub const CONSTANT: SyntaxKind = kind(13);
pub const PIPE: SyntaxKind = kind(14);
pub const COMMA: SyntaxKind = kind(15);
/// A name the parser did not place further.
pub const NAME: SyntaxKind = kind(16);
/// A function's namespace, such as SurrealQL's `string` in `string::len`.
pub const NAMESPACE: SyntaxKind = kind(17);
/// A string that holds a query in another language.
pub const EMBEDDED: SyntaxKind = kind(18);
/// The first token kind a language may number its own from.
pub const FIRST_OWN_TOKEN: u16 = 24;

/// `name(arguments)`.
pub const CALL: SyntaxKind = kind(48);
/// A call's bracketed arguments, commas included.
pub const ARGUMENTS: SyntaxKind = kind(49);
/// One command of a pipeline.
pub const STAGE: SyntaxKind = kind(50);
/// A clause of a statement, such as `WHERE ...`.
pub const CLAUSE: SyntaxKind = kind(51);
/// A query inside another one.
pub const SUBQUERY: SyntaxKind = kind(52);
pub const EXPRESSION: SyntaxKind = kind(53);
/// `name = value`.
pub const ASSIGNMENT: SyntaxKind = kind(54);
pub const OBJECT: SyntaxKind = kind(55);
pub const ARRAY: SyntaxKind = kind(56);
/// The first node kind a language may number its own from.
pub const FIRST_OWN_NODE: u16 = 64;

/// A language's own kind, numbered from the first free one.
pub const fn own_token(n: u16) -> SyntaxKind {
    kind(FIRST_OWN_TOKEN + n)
}

pub const fn own_node(n: u16) -> SyntaxKind {
    kind(FIRST_OWN_NODE + n)
}

/// How deep a parser nests brackets and expressions before it reads the
/// rest flat, so no text can exhaust a thread's stack.
pub const MAX_DEPTH: usize = 64;

// ---------------------------------------------------------------------------
// Statements and tokens
// ---------------------------------------------------------------------------

/// The statement the cursor is in (or just after, on the same line), and
/// the cursor's offset from the statement's start. The offset may be past
/// the statement's end, as after a space typed behind it.
pub fn statement_at<'a>(q: &'a Query<'_>, at: usize) -> Option<(&'a Statement, usize)> {
    if at < q.context.body_start {
        return None;
    }
    let statement = q.analysis.statement_at(q.text(), at)?;
    Some((statement, at.saturating_sub(statement.range.start)))
}

/// The tokens of `node` that are not whitespace or comments, with where
/// each starts when `node` starts at `start`.
pub fn significant(node: &Node, start: usize) -> Vec<At<'_, Token>> {
    node.tokens(start)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia())
        .collect()
}

/// The children of `node` with where each starts.
pub fn children(node: &Node, start: usize) -> impl Iterator<Item = (usize, &Element)> {
    node.children().iter().scan(start, |offset, child| {
        let at = *offset;
        *offset += child.len();
        Some((at, child))
    })
}

/// The range of a token found in a walk.
pub fn token_range(token: &At<'_, Token>) -> Range<usize> {
    token.start..token.start + token.item.len()
}

/// The span of the word typed before `at`, where `is_word` says what a
/// word holds: what a completion there replaces.
pub fn typed_range(text: &str, at: usize, is_word: impl Fn(char) -> bool) -> Range<usize> {
    let (start, prefix) = typed_prefix(text, at, is_word);
    start..start + prefix.len()
}

/// The part of a word typed before `at`, where `is_word` says what a word
/// holds: where it starts, and the text.
pub fn typed_prefix(text: &str, at: usize, is_word: impl Fn(char) -> bool) -> (usize, &str) {
    let at = at.min(text.len());
    let before = &text[..at];
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map_or(at, |(i, _)| i);
    (start, &text[start..at])
}

/// The innermost node of `kind` that holds `rel`, with its start, reading
/// the token that ends at `rel` when the cursor is between two.
pub fn enclosing(tree: &Node, rel: usize, kind: SyntaxKind) -> Option<At<'_, Node>> {
    let cover = tree.covering(rel.min(tree.len()), Bias::Left)?;
    cover.ancestor(kind)
}

// ---------------------------------------------------------------------------
// Completion and hover
// ---------------------------------------------------------------------------

/// `word` in the case the user is typing: lower case after a lower-case
/// prefix, upper case after an upper-case one, otherwise as written.
pub fn cased(word: &str, prefix: &str) -> String {
    let lower = prefix.chars().any(char::is_lowercase);
    let upper = prefix.chars().any(char::is_uppercase);
    match (lower, upper) {
        (true, false) => word.to_lowercase(),
        (false, true) => word.to_uppercase(),
        _ => word.to_string(),
    }
}

/// Whether `word` starts with `prefix`, ignoring ASCII case.
pub fn starts_with_ignore_case(word: &str, prefix: &str) -> bool {
    word.len() >= prefix.len()
        && word.is_char_boundary(prefix.len())
        && word[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// Keywords that start with `prefix` (in any case), in the case it is
/// typed in.
pub fn keyword_items(words: &[&str], prefix: &str, detail: &str, rank: u8) -> Vec<Completion> {
    words
        .iter()
        .filter(|word| starts_with_ignore_case(word, prefix))
        .map(|word| Completion {
            label: cased(word, prefix),
            kind: CompletionKind::Keyword,
            detail: detail.to_string(),
            filter_text: None,
            rank,
            snippet: None,
        })
        .collect()
}

/// A completion for a name that matches `prefix` (smartcase, prefix then
/// substring), ranked from `rank` on.
pub fn name_item(label: &str, kind: CompletionKind, detail: &str, prefix: &str, rank: u8) -> Option<Completion> {
    match_rank(label, prefix).map(|r| Completion {
        label: label.to_string(),
        kind,
        detail: detail.to_string(),
        filter_text: None,
        rank: rank + r,
        snippet: None,
    })
}

/// What a catalog node is, for a completion's detail or a hover card.
pub fn node_detail(node: &CatalogNode) -> String {
    if node.detail.is_empty() {
        kind_label(node.kind).to_string()
    } else {
        node.detail.clone()
    }
}

/// Completions for the names listed at `path` that match `prefix`; true
/// when more matched than fit.
pub fn listing_items(
    view: &View,
    path: &[String],
    fetch: Fetch,
    prefix: &str,
    rank: u8,
    out: &mut Vec<Completion>,
) -> bool {
    let Some(listing) = view.listing(path, fetch) else {
        return false;
    };
    let (found, more) = best(listing.iter(), |node: &CatalogNode| &node.name, prefix);
    for (r, node) in found {
        out.push(Completion {
            label: node.name.clone(),
            kind: node_kind(node.kind),
            detail: node_detail(node),
            filter_text: None,
            rank: rank + r,
            snippet: None,
        });
    }
    more
}

/// Cached listings indexed by name. Diagnostics check every name a long
/// document uses, and a connection may cache thousands of indexes or
/// tables, or an index thousands of fields: a binary search per name
/// keeps that quick, where a scan of the listing per name would not.
#[derive(Debug, Default)]
pub struct NameIndex {
    listings: Vec<Arc<Vec<CatalogNode>>>,
    /// `(listing, node)` positions sorted by name, ASCII case folded, then
    /// exactly. Where listings share a name the first listing's node is
    /// the one kept.
    sorted: Vec<(usize, usize)>,
}

impl NameIndex {
    /// The nodes of `listings` that `keep` accepts.
    pub fn new(listings: Vec<Arc<Vec<CatalogNode>>>, keep: impl Fn(&CatalogNode) -> bool) -> NameIndex {
        let mut sorted: Vec<(usize, usize)> = Vec::new();
        for (l, listing) in listings.iter().enumerate() {
            sorted.extend((0..listing.len()).filter(|&n| keep(&listing[n])).map(|n| (l, n)));
        }
        // A stable sort, so of nodes with the same name the first listing's
        // comes first and stays.
        sorted.sort_by(|a, b| by_name(&listings[a.0][a.1].name, &listings[b.0][b.1].name));
        sorted.dedup_by(|b, a| listings[a.0][a.1].name == listings[b.0][b.1].name);
        NameIndex { listings, sorted }
    }

    /// One listing, every node of it.
    pub fn of(listing: Arc<Vec<CatalogNode>>) -> NameIndex {
        NameIndex::new(vec![listing], |_| true)
    }

    fn node(&self, at: (usize, usize)) -> &CatalogNode {
        &self.listings[at.0][at.1]
    }

    /// The node called exactly `name`.
    pub fn get(&self, name: &str) -> Option<&CatalogNode> {
        let at = self
            .sorted
            .binary_search_by(|&at| by_name(&self.node(at).name, name))
            .ok()?;
        Some(self.node(self.sorted[at]))
    }

    /// The node called `name`: exactly, else in any ASCII case.
    pub fn get_ignore_case(&self, name: &str) -> Option<&CatalogNode> {
        self.get(name).or_else(|| {
            let start = self
                .sorted
                .partition_point(|&at| folded(&self.node(at).name, name).is_lt());
            let at = *self.sorted.get(start)?;
            folded(&self.node(at).name, name).is_eq().then(|| self.node(at))
        })
    }

    /// Every node, once, in the order the listings give them.
    pub fn nodes(&self) -> Vec<&CatalogNode> {
        let mut kept: Vec<(usize, usize)> = self.sorted.clone();
        kept.sort_unstable();
        kept.into_iter().map(|at| self.node(at)).collect()
    }
}

/// Names in a `NameIndex`'s order: ASCII case folded, then exactly.
fn by_name(a: &str, b: &str) -> std::cmp::Ordering {
    folded(a, b).then_with(|| a.cmp(b))
}

/// `a` against `b` with ASCII case folded, without copying either.
fn folded(a: &str, b: &str) -> std::cmp::Ordering {
    let lower = |c: u8| c.to_ascii_lowercase();
    a.bytes().map(lower).cmp(b.bytes().map(lower))
}

/// The node called `name` (exactly, else in any case) in the cached
/// listing at `path`.
pub fn cached_node(view: &View, path: &[String], name: &str) -> Option<CatalogNode> {
    let listing = view.cached(path)?;
    listing
        .iter()
        .find(|n| n.name == name)
        .or_else(|| listing.iter().find(|n| n.name.eq_ignore_ascii_case(name)))
        .cloned()
}

/// The node called `name` at the catalog's top: cached, or fetched as a
/// request may (a bounded wait), as hover over a table does.
pub fn top_node(view: &View, name: &str) -> Option<CatalogNode> {
    let listing = view.listing(&[], Fetch::Always)?;
    listing
        .iter()
        .find(|n| n.name == name)
        .or_else(|| listing.iter().find(|n| n.name.eq_ignore_ascii_case(name)))
        .cloned()
}

/// A hover card for a catalog object and, below it, what it holds, which
/// `nouns` name, one and many.
pub fn catalog_card(heading: &str, node: &CatalogNode, children: &[CatalogNode], nouns: (&str, &str)) -> String {
    const MAX: usize = 40;
    let mut md = format!("**{heading}** `{}`", node.name);
    if !node.detail.is_empty() && node.detail != heading {
        md.push_str(&format!(" — {}", node.detail));
    }
    let shown: Vec<&CatalogNode> = children.iter().filter(|c| c.kind != NodeKind::Schema).collect();
    if !shown.is_empty() {
        md.push_str("\n\n");
        for child in shown.iter().take(MAX) {
            if child.detail.is_empty() {
                md.push_str(&format!("- `{}`\n", child.name));
            } else {
                md.push_str(&format!("- `{}`: {}\n", child.name, child.detail));
            }
        }
        if shown.len() > MAX {
            md.push_str(&format!(
                "\n*… and {} more {}*",
                shown.len() - MAX,
                if shown.len() - MAX == 1 { nouns.0 } else { nouns.1 }
            ));
        }
    }
    md.trim_end().to_string()
}

// ---------------------------------------------------------------------------
// Functions
// ---------------------------------------------------------------------------

/// A built-in function: its name, its parameters as the signature shows
/// them, what it returns and what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Function {
    pub name: &'static str,
    /// Comma-separated; `...` marks a parameter that repeats.
    pub parameters: &'static str,
    pub returns: &'static str,
    pub summary: &'static str,
}

/// A table entry, in the order the signature reads.
pub const fn function(
    name: &'static str,
    parameters: &'static str,
    returns: &'static str,
    summary: &'static str,
) -> Function {
    Function {
        name,
        parameters,
        returns,
        summary,
    }
}

impl Function {
    /// The parameters one by one.
    pub fn parameter_list(&self) -> Vec<String> {
        split_parameters(self.parameters)
    }

    /// `name(a, b) → type`.
    pub fn label(&self) -> String {
        let mut label = format!("{}({})", self.name, self.parameters);
        if !self.returns.is_empty() {
            label.push_str(" → ");
            label.push_str(self.returns);
        }
        label
    }

    /// The hover card: the signature in a code block, then the summary.
    pub fn card(&self, fence: &str) -> String {
        format!("```{fence}\n{}\n```\n\n{}", self.label(), self.summary)
    }

    /// Signature help with the cursor in argument `active` (counted from
    /// 0); a parameter that repeats takes every argument from its place on.
    pub fn signature_help(&self, active: usize) -> SignatureHelp {
        let parameters = self.parameter_list();
        let repeating = parameters.iter().position(|p| p.contains("..."));
        let active_parameter = match repeating {
            Some(at) if active >= at => at,
            _ => active,
        };
        SignatureHelp {
            signatures: vec![SignatureInfo {
                label: self.label(),
                documentation: self.summary.to_string(),
                parameters,
            }],
            active_signature: 0,
            active_parameter,
        }
    }
}

/// Split a parameter list on commas outside brackets.
pub fn split_parameters(list: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in list.chars() {
        match c {
            '(' | '[' | '<' | '{' => depth += 1,
            ')' | ']' | '>' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(current.trim().to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

/// The function called `name`, in any case.
pub fn find_function<'a>(table: &'a [Function], name: &str) -> Option<&'a Function> {
    table.iter().find(|f| f.name.eq_ignore_ascii_case(name))
}

/// Completions for the functions matching `prefix`, case-insensitively,
/// written as the table writes them, each with its call as a snippet
/// unless a bracket follows already (`next_is_paren`).
pub fn function_items(table: &[Function], prefix: &str, rank: u8, next_is_paren: bool, out: &mut Vec<Completion>) {
    let lower = prefix.to_lowercase();
    for f in table {
        let name = f.name.to_lowercase();
        let r = if name.starts_with(&lower) {
            0
        } else if lower.len() >= 2 && name.contains(&lower) {
            1
        } else {
            continue;
        };
        out.push(Completion {
            label: f.name.to_string(),
            kind: CompletionKind::Function,
            detail: f.label(),
            filter_text: None,
            rank: rank + r,
            snippet: if next_is_paren { None } else { call_snippet(f) },
        });
    }
}

/// Whether a bracket follows the word at `at`, as in `rou‸(x)`: a
/// function completed there keeps the call that is written.
pub fn paren_follows(text: &str, at: usize) -> bool {
    text.get(at..)
        .unwrap_or("")
        .trim_start_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | ':'))
        .starts_with('(')
}

/// A call of `f` as a snippet, for editors that take them: the required
/// parameters as placeholders, `round(${1:number}, ${2:digits})`;
/// `name($1)` when a parameter repeats, and `name()` when it takes none.
/// A function whose parameters are all optional, such as SPL's `count`,
/// is as often written without brackets, so it gets no snippet.
pub fn call_snippet(f: &Function) -> Option<String> {
    let parameters = split_parameters(f.parameters);
    if parameters.is_empty() {
        return Some(format!("{}()", f.name));
    }
    if parameters.iter().any(|p| p.contains("...")) {
        return Some(format!("{}($1)", f.name));
    }
    // `[x]` is optional; `[DISTINCT] expression` still wants an expression.
    let required: Vec<&str> = parameters
        .iter()
        .filter_map(|p| match p.strip_prefix('[') {
            Some(rest) => rest
                .split_once(']')
                .map(|(_, after)| after.trim())
                .filter(|after| !after.is_empty()),
            None => Some(p.as_str()),
        })
        .collect();
    if required.is_empty() {
        return None;
    }
    let escape = |text: &str| text.replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}");
    let placeholders: Vec<String> = required
        .iter()
        .enumerate()
        .map(|(i, p)| format!("${{{}:{}}}", i + 1, escape(p)))
        .collect();
    Some(format!("{}({})", f.name, placeholders.join(", ")))
}

/// The text naming a call's function: every token before its arguments.
fn called_name(call: &Node) -> String {
    let mut name = String::new();
    for child in call.children() {
        match child {
            Element::Node(node) if node.kind == ARGUMENTS => break,
            Element::Node(node) => name.push_str(node.text().trim()),
            Element::Token(token) if !token.kind.is_trivia() => name.push_str(&token.text),
            Element::Token(_) => {}
        }
    }
    name
}

/// The call whose argument list holds `rel`: the text naming the function,
/// which argument the cursor is in (from 0), and where the call starts.
/// The innermost call wins.
pub fn call_at(tree: &Node, rel: usize) -> Option<(String, usize, usize)> {
    // Read from the last token before the cursor: whitespace typed after
    // `f(a, ` belongs to no call in the tree.
    let anchor = tree
        .tokens(0)
        .into_iter()
        .rev()
        .find(|t| !t.item.kind.is_trivia() && t.start < rel)?;
    let cover = tree.covering(anchor.start, Bias::Right)?;
    for (i, at) in cover.nodes.iter().enumerate().rev() {
        if at.item.kind != ARGUMENTS {
            continue;
        }
        let Some(parent) = i.checked_sub(1).map(|p| cover.nodes[p]) else {
            continue;
        };
        if parent.item.kind != CALL {
            continue;
        }
        let tokens = significant(at.item, at.start);
        let Some(open) = tokens.first() else { continue };
        if rel <= open.start {
            continue;
        }
        if tokens.len() > 1
            && let Some(close) = tokens.last().filter(|t| t.item.kind == SyntaxKind::CLOSE_BRACKET)
            && rel > close.start
        {
            continue;
        }
        // Commas directly in the argument list, before the cursor.
        let mut argument = 0;
        for (start, child) in children(at.item, at.start) {
            if start >= rel {
                break;
            }
            if let Element::Token(token) = child
                && &*token.text == ","
            {
                argument += 1;
            }
        }
        return Some((called_name(parent.item), argument, parent.start));
    }
    None
}

/// Parameter names before the literal arguments of calls in `range`, for
/// functions with more than one parameter. `lookup` gives a function's
/// parameters by the text naming it.
pub fn parameter_hints(
    q: &Query<'_>,
    range: Range<usize>,
    lookup: impl Fn(&str) -> Option<Vec<String>>,
) -> Vec<InlayHint> {
    let mut out = Vec::new();
    for statement in &q.analysis.statements {
        if statement.range.end < range.start || statement.range.start > range.end {
            continue;
        }
        for call in statement.tree.nodes(statement.range.start) {
            if call.item.kind != CALL {
                continue;
            }
            let Some(parameters) = lookup(&called_name(call.item)) else {
                continue;
            };
            let Some((arguments_start, arguments)) =
                children(call.item, call.start).find_map(|(start, child)| match child {
                    Element::Node(node) if node.kind == ARGUMENTS => Some((start, node)),
                    _ => None,
                })
            else {
                continue;
            };
            if parameters.len() < 2 {
                continue;
            }
            // Each argument's elements, split at the commas.
            let mut index = 0;
            let mut parts: Vec<(usize, &Element)> = Vec::new();
            let flush = |index: usize, parts: &mut Vec<(usize, &Element)>, out: &mut Vec<InlayHint>| {
                // The argument's tokens, through any node around them.
                let tokens: Vec<(usize, SyntaxKind)> = parts
                    .iter()
                    .flat_map(|(start, element)| match element {
                        Element::Token(token) => vec![(*start, token.kind)],
                        Element::Node(node) => significant(node, *start)
                            .into_iter()
                            .map(|t| (t.start, t.item.kind))
                            .collect(),
                    })
                    .collect();
                if let [(start, kind)] = tokens.as_slice()
                    && matches!(*kind, SyntaxKind::STRING | SyntaxKind::NUMBER | CONSTANT)
                    && let Some(parameter) = parameters.get(index)
                    && !parameter.contains("...")
                    && range.contains(start)
                {
                    let label = parameter
                        .trim_start_matches('[')
                        .split([' ', ':', '=', ']'])
                        .next()
                        .unwrap_or(parameter);
                    out.push(InlayHint {
                        offset: *start,
                        label: format!("{label}:"),
                    });
                }
                parts.clear();
            };
            for (start, child) in children(arguments, arguments_start) {
                match child {
                    Element::Token(token) if &*token.text == "," => {
                        flush(index, &mut parts, &mut out);
                        index += 1;
                    }
                    Element::Token(token)
                        if token.kind.is_trivia()
                            || matches!(token.kind, SyntaxKind::OPEN_BRACKET | SyntaxKind::CLOSE_BRACKET) => {}
                    other => parts.push((start, other)),
                }
            }
            flush(index, &mut parts, &mut out);
        }
    }
    out.sort_by_key(|hint| hint.offset);
    out
}

// ---------------------------------------------------------------------------
// Names a query binds
// ---------------------------------------------------------------------------

/// Where one name is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    /// In the document, sigil (`?`, `$`, `@`) included.
    pub range: Range<usize>,
    /// Whether the name is bound here rather than used.
    pub definition: bool,
}

/// Every occurrence of one name in one scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// Which scope binds it: a number the language gives each scope.
    pub scope: usize,
    /// The name without its sigil.
    pub name: String,
    pub occurrences: Vec<Occurrence>,
    /// Whether rename may change it: not for names bound outside the
    /// document, such as SurrealDB's `$this`.
    pub renamable: bool,
}

/// The names bound in a document or statement.
#[derive(Debug, Clone, Default)]
pub struct Bindings {
    pub list: Vec<Binding>,
    index: HashMap<(usize, String), usize>,
}

impl Bindings {
    /// Add an occurrence of `name` in `scope`, making its binding when it
    /// is new.
    pub fn add(&mut self, scope: usize, name: &str, range: Range<usize>, definition: bool) {
        let occurrence = Occurrence { range, definition };
        match self.index.get(&(scope, name.to_string())) {
            Some(&at) => self.list[at].occurrences.push(occurrence),
            None => {
                self.index.insert((scope, name.to_string()), self.list.len());
                self.list.push(Binding {
                    scope,
                    name: name.to_string(),
                    occurrences: vec![occurrence],
                    renamable: true,
                });
            }
        }
    }

    /// Whether `name` has been added in `scope`.
    pub fn has(&self, scope: usize, name: &str) -> bool {
        self.index.contains_key(&(scope, name.to_string()))
    }

    /// The binding and occurrence at `offset`: one the cursor is inside,
    /// else one that ends at the cursor.
    pub fn at(&self, offset: usize) -> Option<(&Binding, &Occurrence)> {
        let hit = |inside: bool| {
            self.list.iter().find_map(|binding| {
                binding
                    .occurrences
                    .iter()
                    .find(|o| {
                        if inside {
                            o.range.start <= offset && offset < o.range.end
                        } else {
                            o.range.end == offset
                        }
                    })
                    .map(|o| (binding, o))
            })
        };
        hit(true).or_else(|| hit(false))
    }

    /// Where the name at `offset` is bound; its first occurrence when
    /// nothing binds it in the text.
    pub fn definition(&self, offset: usize) -> Vec<Range<usize>> {
        let Some((binding, _)) = self.at(offset) else {
            return Vec::new();
        };
        let defined: Vec<Range<usize>> = binding
            .occurrences
            .iter()
            .filter(|o| o.definition)
            .map(|o| o.range.clone())
            .collect();
        if defined.is_empty() {
            binding.occurrences.iter().map(|o| o.range.clone()).take(1).collect()
        } else {
            defined
        }
    }

    pub fn references(&self, offset: usize, include_declaration: bool) -> Vec<Range<usize>> {
        let Some((binding, _)) = self.at(offset) else {
            return Vec::new();
        };
        binding
            .occurrences
            .iter()
            .filter(|o| include_declaration || !o.definition)
            .map(|o| o.range.clone())
            .collect()
    }

    pub fn highlights(&self, offset: usize) -> Vec<Highlight> {
        let Some((binding, _)) = self.at(offset) else {
            return Vec::new();
        };
        binding
            .occurrences
            .iter()
            .map(|o| Highlight {
                range: o.range.clone(),
                write: o.definition,
            })
            .collect()
    }

    pub fn prepare_rename(&self, offset: usize) -> Option<Range<usize>> {
        let (binding, occurrence) = self.at(offset)?;
        binding.renamable.then(|| occurrence.range.clone())
    }

    /// Edits renaming the name at `offset`: `respell` gives the new text of
    /// one occurrence from its old text, or says why the new name cannot be.
    pub fn rename(
        &self,
        offset: usize,
        text: &str,
        respell: impl Fn(&str) -> Result<String, String>,
    ) -> Result<Vec<Edit>, String> {
        let Some((binding, _)) = self.at(offset) else {
            return Ok(Vec::new());
        };
        if !binding.renamable {
            return Err("this name is bound outside the document, so it cannot be renamed here".into());
        }
        let mut edits = Vec::new();
        for occurrence in &binding.occurrences {
            let old = &text[occurrence.range.clone()];
            edits.push(Edit {
                range: occurrence.range.clone(),
                new_text: respell(old)?,
            });
        }
        edits.sort_by_key(|e| e.range.start);
        edits.dedup_by_key(|e| e.range.start);
        Ok(edits)
    }

    /// Mark every binding whose name satisfies `fixed` as not renamable.
    pub fn fix(&mut self, fixed: impl Fn(&str) -> bool) {
        for binding in &mut self.list {
            if fixed(&binding.name) {
                binding.renamable = false;
            }
        }
    }
}

/// Refuse to rename the name at `offset` when it is not the query's own
/// but the data's (an index's field or column), saying so: for the
/// languages whose fixed names all come from the data.
pub fn refuse_data_names(bindings: &Bindings, offset: usize) -> Result<(), String> {
    match bindings.at(offset) {
        Some((binding, _)) if !binding.renamable => Err(from_the_data(&binding.name)),
        _ => Ok(()),
    }
}

/// Why a name from the data cannot be renamed, in every language.
pub fn from_the_data(name: &str) -> String {
    format!(
        "{} comes from the data, not from this query, so it cannot be renamed here",
        crate::lsp::words::code(name)
    )
}

/// Whether `name` is a plain identifier: a letter or `_`, then letters,
/// digits and `_`.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

/// Edits that replace each statement that `range` touches (every statement
/// when there is no range) with `format` of it, where that changes it.
/// `format` gives the statement's text without trailing whitespace; the
/// whitespace a statement ends with (the line break after a trailing line
/// comment) is kept as it was, so statements stay apart as they were. A
/// statement with a syntax error is left as written, as in every engine:
/// its tree is only the parser's guess.
pub fn format_statements(
    q: &Query<'_>,
    range: Option<Range<usize>>,
    format: impl Fn(&Statement) -> Option<String>,
) -> Vec<Edit> {
    let mut edits = Vec::new();
    for statement in &q.analysis.statements {
        if q.cancel.is_cancelled() {
            break;
        }
        if let Some(range) = &range
            && (statement.range.end < range.start || statement.range.start > range.end)
        {
            continue;
        }
        if !statement.errors.is_empty() {
            continue;
        }
        let Some(mut formatted) = format(statement) else {
            continue;
        };
        let text = &*statement.text;
        let body = text.trim_end_matches([' ', '\t', '\r', '\n']);
        formatted.push_str(&text[body.len()..]);
        if formatted != text {
            edits.push(Edit {
                range: statement.range.clone(),
                new_text: formatted,
            });
        }
    }
    edits
}

/// One token as the formatter sees it: comments included, whitespace left
/// out but remembered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece<'a> {
    pub kind: SyntaxKind,
    pub text: &'a str,
    /// Whitespace stood before it.
    pub spaced: bool,
    /// A line break stood before it.
    pub broken: bool,
}

/// The tokens of a statement's tree, for a formatter.
pub fn pieces(tree: &Node) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let (mut spaced, mut broken) = (false, false);
    for at in tree.tokens(0) {
        let token = at.item;
        if token.kind == SyntaxKind::WHITESPACE {
            spaced = true;
            broken |= token.text.contains('\n');
            continue;
        }
        out.push(Piece {
            kind: token.kind,
            text: &token.text,
            spaced,
            broken,
        });
        (spaced, broken) = (false, false);
    }
    out
}

/// The most levels a formatted line is indented.
const MAX_INDENT: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    None,
    Space,
    Line,
}

/// Writes formatted text: tokens, with the gaps asked for between them
/// (the widest asked for wins, a space when none was) and lines indented
/// by two spaces a level.
#[derive(Debug, Default)]
pub struct Printer {
    out: String,
    indent: usize,
    gap: Option<Gap>,
    /// The last token written was a line comment.
    after_line_comment: bool,
}

impl Printer {
    pub fn new() -> Self {
        Printer::default()
    }

    fn ask(&mut self, gap: Gap) {
        self.gap = Some(self.gap.map_or(gap, |g| g.max(gap)));
    }

    /// A space before the next token.
    pub fn space(&mut self) {
        self.ask(Gap::Space);
    }

    /// A line break before the next token.
    pub fn line(&mut self) {
        self.ask(Gap::Line);
    }

    /// Nothing before the next token, unless a space or line was asked for.
    pub fn glue(&mut self) {
        self.ask(Gap::None);
    }

    /// Keep the next token on this line, as a comment that trailed its
    /// line: a space where a line break was asked for, unless a line
    /// comment ends the line.
    pub fn stay(&mut self) {
        if self.gap == Some(Gap::Line) && !self.after_line_comment {
            self.gap = Some(Gap::Space);
        }
    }

    pub fn indent(&mut self) {
        self.indent += 1;
    }

    pub fn dedent(&mut self) {
        self.indent = self.indent.saturating_sub(1);
    }

    pub fn set_indent(&mut self, level: usize) {
        self.indent = level;
    }

    pub fn level(&self) -> usize {
        self.indent
    }

    /// Write a token after its gap; a line comment ends its line.
    pub fn token(&mut self, kind: SyntaxKind, text: &str) {
        self.write(text);
        self.after_line_comment = kind == SyntaxKind::LINE_COMMENT;
        if self.after_line_comment {
            self.line();
        }
    }

    /// Write `text` after the gap asked for.
    pub fn write(&mut self, text: &str) {
        if !self.out.is_empty() {
            match self.gap.unwrap_or(Gap::Space) {
                Gap::None => {}
                Gap::Space => self.out.push(' '),
                Gap::Line => {
                    self.out.push('\n');
                    // Deeper than this, lines stop moving right, so no
                    // nesting can make the text grow without bound.
                    for _ in 0..self.indent.min(MAX_INDENT) {
                        self.out.push_str("  ");
                    }
                }
            }
        }
        self.gap = None;
        self.out.push_str(text);
    }

    /// Whether nothing is written yet.
    pub fn is_empty(&self) -> bool {
        self.out.is_empty()
    }

    pub fn finish(self) -> String {
        self.out
    }
}

/// The text of every token that is not whitespace or a comment, in order:
/// what formatting must leave as it is.
pub fn words(tree: &Node) -> Vec<String> {
    tree.tokens(0)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| t.item.text.to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// Diagnostics and code actions
// ---------------------------------------------------------------------------

/// The syntax errors the parser found in each statement.
pub fn syntax_errors(q: &Query<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for statement in &q.analysis.statements {
        for error in statement.errors.iter() {
            let start = (statement.range.start + error.range.start).min(statement.range.end);
            let end = (statement.range.start + error.range.end)
                .min(statement.range.end)
                .max(start);
            out.push(Diagnostic {
                range: start..end,
                severity: Severity::Error,
                message: error.message.clone(),
                code: Some("syntax".into()),
            });
        }
    }
    out
}

/// A warning about a name the cached catalog does not hold.
pub fn unknown(range: Range<usize>, message: String) -> Diagnostic {
    Diagnostic {
        range,
        severity: Severity::Warning,
        message,
        code: Some("unknown-name".into()),
    }
}

/// The candidate closest to `word` in spelling (ignoring case), if one is
/// close enough to be a typo of it.
pub fn closest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let word = word.to_lowercase();
    let limit = if word.chars().count() <= 4 { 1 } else { 2 };
    let mut best: Option<(usize, &str)> = None;
    for candidate in candidates {
        let lower = candidate.to_lowercase();
        if lower == word {
            continue;
        }
        let distance = edit_distance(&word, &lower);
        if distance <= limit && best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, candidate));
        }
    }
    best.map(|(_, c)| c)
}

/// Edits between two words, a swap of neighbours counting as one.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > 2 {
        return 3;
    }
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

// ---------------------------------------------------------------------------
// Test fixtures
// ---------------------------------------------------------------------------

/// Documents with a cursor and a catalog, for the services' own tests.
#[cfg(test)]
pub mod fixture {
    use std::sync::Arc;

    use crate::backend::{CatalogNode, NodeKind};
    use crate::cache::CatalogCache;
    use crate::lsp::analysis::{self, Analysis};
    use crate::lsp::catalog::{Source, View};
    use crate::lsp::context::{ConnectionInfo, Context};
    use crate::lsp::dialect;
    use crate::lsp::document::Document;
    use crate::lsp::service::{Cancel, CodeAction, Diagnostic, LanguageService, Query, for_dialect};
    use crate::lsp::timing;

    /// Marks the cursor in a fixture's text.
    pub const CURSOR: char = '‸';

    /// One cached listing: its path and its `(name, kind, detail)` nodes.
    pub type Listing<'a> = (&'a [&'a str], &'a [(&'a str, NodeKind, &'a str)]);

    pub struct Fixture {
        pub document: Document,
        pub context: Context,
        pub analysis: Analysis,
        pub view: View,
        pub cancel: Cancel,
        /// Where `‸` was, else the end of the text.
        pub cursor: usize,
    }

    impl Fixture {
        /// `text` in the dialect `dialect`, with no connection.
        pub fn new(dialect: &str, text: &str) -> Fixture {
            Fixture::with(dialect, text, None)
        }

        /// `text` on a connection whose cached catalog holds `listings`.
        pub fn with_catalog(dialect: &str, text: &str, listings: &[Listing<'_>]) -> Fixture {
            Fixture::with(dialect, text, Some(listings))
        }

        fn with(dialect_id: &str, text: &str, listings: Option<&[Listing<'_>]>) -> Fixture {
            let dialect = dialect::by_name(dialect_id).expect("a dialect");
            let cursor = text.find(CURSOR).unwrap_or(text.len());
            let text = text.replacen(CURSOR, "", 1);
            let (connection, view) = match listings {
                Some(listings) => {
                    let mut cache = CatalogCache::default();
                    for (path, nodes) in listings {
                        let path: Vec<String> = path.iter().map(|p| p.to_string()).collect();
                        let nodes: Vec<CatalogNode> = nodes
                            .iter()
                            .map(|(name, kind, detail)| CatalogNode {
                                name: name.to_string(),
                                kind: *kind,
                                detail: detail.to_string(),
                                has_children: *kind != NodeKind::Column,
                            })
                            .collect();
                        cache.put(&path, &nodes);
                    }
                    let source: Arc<Source> = Source::new("test", dialect, cache, None, false);
                    let info = ConnectionInfo {
                        name: "test".into(),
                        dialect,
                        write: false,
                        store: None,
                    };
                    (Some(info), source.view())
                }
                None => (None, View::empty()),
            };
            let context = Context {
                connection,
                dialect,
                directive: None,
                body_start: 0,
                chosen_by: "test",
                notes: Vec::new(),
            };
            let analysis = analysis::analyze(&text, &context, None);
            Fixture {
                document: Document::new("file:///fixture", "", 1, text),
                context,
                analysis,
                view,
                cancel: Cancel::default(),
                cursor,
            }
        }

        pub fn query(&self) -> Query<'_> {
            Query {
                document: &self.document,
                analysis: &self.analysis,
                context: &self.context,
                catalog: &self.view,
                cancel: &self.cancel,
            }
        }

        pub fn service(&self) -> &'static dyn LanguageService {
            for_dialect(self.context.dialect)
        }

        pub fn text(&self) -> &str {
            &self.document.text
        }

        /// The labels completion offers at the cursor.
        pub fn labels(&self) -> Vec<String> {
            self.service()
                .completion(&self.query(), self.cursor)
                .items
                .into_iter()
                .map(|item| item.label)
                .collect()
        }

        /// Whether completion offers `label` at the cursor.
        pub fn offers(&self, label: &str) -> bool {
            self.labels().iter().any(|l| l == label)
        }

        /// The hover card at the cursor, or nothing.
        pub fn hover(&self) -> String {
            self.service()
                .hover(&self.query(), self.cursor)
                .map(|h| h.markdown)
                .unwrap_or_default()
        }

        /// The texts the ranges cover.
        pub fn texts(&self, ranges: &[std::ops::Range<usize>]) -> Vec<String> {
            ranges.iter().map(|r| self.text()[r.clone()].to_string()).collect()
        }

        /// `edits` applied to the document.
        pub fn apply(&self, mut edits: Vec<crate::lsp::service::Edit>) -> String {
            let mut text = self.text().to_string();
            edits.sort_by_key(|e| std::cmp::Reverse(e.range.start));
            for edit in edits {
                text.replace_range(edit.range, &edit.new_text);
            }
            text
        }

        /// The document after formatting it whole.
        pub fn formatted(&self) -> String {
            self.apply(self.service().format(&self.query(), None))
        }

        /// The document after renaming what is at the cursor.
        pub fn renamed(&self, new_name: &str) -> Result<String, String> {
            Ok(self.apply(self.service().rename(&self.query(), self.cursor, new_name)?))
        }

        /// The language's own diagnostics.
        pub fn diagnostics(&self) -> Vec<Diagnostic> {
            self.service().diagnostics(&self.query())
        }

        /// The diagnostics' messages.
        pub fn messages(&self) -> Vec<String> {
            self.diagnostics().into_iter().map(|d| d.message).collect()
        }

        /// The code actions for the cursor.
        pub fn actions(&self) -> Vec<CodeAction> {
            self.service().code_actions(&self.query(), self.cursor..self.cursor)
        }
    }

    /// What every language's corpus of valid queries must pass: each
    /// parses with no error and no `ERROR` node and prints back to itself;
    /// formatting keeps its words (every token but whitespace and
    /// comments) and formatting again changes nothing; and every prefix,
    /// as an editor shows it being typed, parses back to itself and
    /// answers completion, hover and signature help at its end, about as
    /// quickly as whole queries do (`timing::read_every_prefix`).
    pub fn corpus(dialect_id: &str, corpus: &[&str]) {
        use crate::lsp::syntax::SyntaxKind;
        use crate::lsp::text::toolkit::words;
        let dialect = dialect::by_name(dialect_id).expect("a dialect");
        let service = for_dialect(dialect);
        for text in corpus {
            let (tree, errors) = service.parse_statement(text, dialect.language);
            assert!(errors.is_empty(), "{dialect_id}: {text:?}: {errors:?}");
            assert_eq!(tree.text(), *text);
            assert!(
                tree.nodes(0).iter().all(|n| n.item.kind != SyntaxKind::ERROR),
                "{dialect_id}: an ERROR node in {text:?}"
            );
            // Formatting keeps the words and is stable.
            let formatted = Fixture::new(dialect_id, text).formatted();
            let (again, _) = service.parse_statement(&formatted, dialect.language);
            assert_eq!(
                words(&tree),
                words(&again),
                "{dialect_id}: formatting {text:?} gave {formatted:?}"
            );
            assert_eq!(
                Fixture::new(dialect_id, &formatted).formatted(),
                formatted,
                "{dialect_id}: formatting is not stable for {text:?}"
            );
        }
        timing::read_every_prefix(dialect_id, corpus, |prefix| {
            let (tree, _) = service.parse_statement(prefix, dialect.language);
            assert_eq!(tree.text(), prefix);
            let f = Fixture::new(dialect_id, prefix);
            let q = f.query();
            let _ = service.completion(&q, prefix.len());
            let _ = service.hover(&q, prefix.len());
            let _ = service.signature_help(&q, prefix.len());
        });
    }

    /// How deep the nesting is that `robustness` reads.
    const DEPTH: usize = 20_000;

    /// Text that would exhaust a naive reader: `deep` makes brackets
    /// nested as deep as it is asked, `DEPTH` at most, and `big` a
    /// statement at least as long as it is asked, 2 MiB at most (a quarter
    /// of that in a debug build, see `timing::HUGE`). Every feature answers
    /// on both, and the work grows linearly with the depth and with the
    /// length: a sixteenth of either, sixteen times over, takes about as
    /// long (`timing::assert_linear`).
    pub fn robustness(dialect_id: &str, deep: impl Fn(usize) -> String, big: impl Fn(usize) -> String) {
        let every_feature = |text: &str| {
            let f = Fixture::new(dialect_id, text);
            assert_eq!(f.analysis.tree.text(), text);
            let q = f.query();
            let service = f.service();
            let _ = service.diagnostics(&q);
            let _ = service.symbols(&q);
            let _ = service.folding(&q);
            let _ = service.semantic_tokens(&q, None);
            let _ = service.inlay_hints(&q, 0..text.len());
            let _ = service.completion(&q, text.len() / 2);
            let _ = service.hover(&q, text.len() / 2);
            let _ = service.signature_help(&q, text.len() / 2);
            let _ = service.highlights(&q, text.len() / 2);
            let _ = service.code_actions(&q, text.len() / 2..text.len() / 2);
            let formatted = f.formatted();
            assert!(!formatted.is_empty() || text.is_empty());
        };
        let (small, large) = (deep(DEPTH / 16), deep(DEPTH));
        let what = format!("{dialect_id}, nested {DEPTH} deep");
        timing::assert_linear(&what, 16, || every_feature(&small), || every_feature(&large));
        let (small, large) = (big(timing::HUGE / 16), big(timing::HUGE));
        assert!(
            large.len() >= timing::HUGE,
            "the big statement is {} bytes",
            large.len()
        );
        let what = format!("{dialect_id}, a statement of {} bytes", large.len());
        timing::assert_linear(&what, 16, || every_feature(&small), || every_feature(&large));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_follow_the_case_being_typed() {
        let items = keyword_items(&["WHERE", "WITH"], "wh", "", 0);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "where");
        assert_eq!(keyword_items(&["WHERE"], "WH", "", 0)[0].label, "WHERE");
        assert_eq!(keyword_items(&["stats"], "", "", 0)[0].label, "stats");
    }

    #[test]
    fn typos_are_close_and_other_words_are_not() {
        assert_eq!(closest("stast", ["stats", "sort", "table"]), Some("stats"));
        assert_eq!(closest("hgetal", ["HGETALL", "HGET"]), Some("HGETALL"));
        assert_eq!(closest("zzz", ["stats"]), None);
        assert_eq!(closest("stats", ["stats"]), None);
    }

    #[test]
    fn parameters_split_outside_brackets() {
        assert_eq!(split_parameters("a, f(b, c), d..."), ["a", "f(b, c)", "d..."]);
        let f = function("round", "number, digits", "number", "Rounds.");
        assert_eq!(f.label(), "round(number, digits) → number");
        assert_eq!(f.signature_help(1).active_parameter, 1);
        let v = function("coalesce", "value, ...", "", "");
        assert_eq!(v.signature_help(5).active_parameter, 1);
    }

    #[test]
    fn snippets_hold_the_required_parameters() {
        let snippet = |parameters: &'static str| call_snippet(&function("f", parameters, "", ""));
        assert_eq!(
            snippet("number, digits").as_deref(),
            Some("f(${1:number}, ${2:digits})")
        );
        assert_eq!(snippet("string, [base]").as_deref(), Some("f(${1:string})"));
        assert_eq!(snippet("[DISTINCT] expression").as_deref(), Some("f(${1:expression})"));
        assert_eq!(snippet("value, ...").as_deref(), Some("f($1)"));
        assert_eq!(snippet("").as_deref(), Some("f()"));
        assert_eq!(snippet("[field]"), None);
        assert!(paren_follows("rou(x)", 3) && paren_follows("rou(x)", 2));
        assert!(!paren_follows("rou x", 3));
    }

    #[test]
    fn the_printer_keeps_line_comments_on_their_own_line() {
        let mut p = Printer::new();
        p.write("a");
        p.token(SyntaxKind::LINE_COMMENT, "# note");
        p.space();
        p.write("b");
        p.line();
        p.indent();
        p.write("c");
        assert_eq!(p.finish(), "a # note\nb\n  c");
    }

    #[test]
    fn bindings_answer_by_scope_and_name() {
        let mut b = Bindings::default();
        b.add(0, "x", 0..2, true);
        b.add(0, "x", 10..12, false);
        b.add(1, "x", 20..22, true);
        let (definition, use_) = (0..2, 10..12);
        assert_eq!(b.definition(11), [definition]);
        assert_eq!(b.references(11, false), [use_]);
        assert_eq!(b.highlights(21).len(), 1);
        let edits = b.rename(12, "?x        ?x        ?x", |_| Ok("?y".into())).unwrap();
        assert_eq!(edits.len(), 2);
    }

    #[test]
    fn name_index_finds_names_exactly_or_in_any_case() {
        let node = |name: &str, detail: &str| CatalogNode {
            name: name.into(),
            kind: NodeKind::Table,
            detail: detail.into(),
            has_children: false,
        };
        let first = Arc::new(vec![
            node("orders", "first"),
            node("Users", ""),
            node("users", ""),
            node("b", ""),
        ]);
        let second = Arc::new(vec![node("orders", "second"), node("a", "")]);
        let index = NameIndex::new(vec![first, second], |_| true);
        let name = |found: Option<&CatalogNode>| found.map(|n| n.name.clone());
        assert_eq!(name(index.get("users")), Some("users".into()));
        assert_eq!(name(index.get("USERS")), None);
        assert_eq!(name(index.get_ignore_case("USERS")), Some("Users".into()));
        assert_eq!(name(index.get_ignore_case("B")), Some("b".into()));
        assert_eq!(name(index.get_ignore_case("c")), None);
        // Where listings share a name, the first listing's node stays.
        assert_eq!(index.get("orders").map(|n| n.detail.as_str()), Some("first"));
        let order: Vec<&str> = index.nodes().iter().map(|n| n.name.as_str()).collect();
        assert_eq!(order, ["orders", "Users", "users", "b", "a"]);
    }
}
