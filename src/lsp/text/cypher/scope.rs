//! Cypher's variables: where each is bound and used, what it is bound to,
//! and where it can still be used. This is Cypher's scoping, read from the
//! tree clause by clause:
//!
//! - a pattern binds its new variables and uses the ones already bound;
//! - `WITH` keeps only what it lists (an alias binds a new name, a plain
//!   variable carries on as itself, `*` keeps everything);
//! - `UNWIND ... AS`, `YIELD`, `LOAD CSV ... AS` and `LET` bind;
//! - comprehensions, quantifiers, `reduce` and `FOREACH` bind names only
//!   inside themselves, and `EXISTS`, `COUNT` and `COLLECT` subqueries see
//!   the names around them but keep their own;
//! - `CALL { }` sees the names around it, and what it returns joins them;
//! - `UNION` starts again.

use std::collections::BTreeSet;
use std::ops::Range;

use crate::lsp::syntax::{Element, Node, SyntaxKind, Token};
use crate::lsp::text::binding::Bindings;
use crate::lsp::text::kinds::{ASSIGNMENT, CLAUSE, COMMA, FIELD, KEYWORD, LABEL, OPERATOR, SUBQUERY, TOKENS, VARIABLE};

use super::docs;
use super::parser::{
    BINDER, BLOCK, COMPREHENSION, LABELS, NODE, PATTERN, PATTERN_COMPREHENSION, PROCEDURE, PROJECTION, QUANTIFIED,
    REDUCE, REL,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarKind {
    Node,
    Relationship,
    Path,
    Value,
}

/// What one variable is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarInfo {
    pub kind: VarKind,
    /// Labels (for a node) or types (for a relationship) it was matched
    /// with anywhere in the statement.
    pub labels: BTreeSet<String>,
    /// Where it can be used, in statement offsets.
    pub live: Range<usize>,
}

impl VarInfo {
    pub fn describe(&self) -> String {
        let labels: Vec<&str> = self.labels.iter().map(String::as_str).collect();
        match self.kind {
            VarKind::Node if labels.is_empty() => "node".into(),
            VarKind::Node => format!("node (:{})", labels.join(":")),
            VarKind::Relationship if labels.is_empty() => "relationship".into(),
            VarKind::Relationship => format!("relationship [:{}]", labels.join("|")),
            VarKind::Path => "path".into(),
            VarKind::Value => "value".into(),
        }
    }
}

/// A use of a name no binding in scope gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undefined {
    pub name: String,
    pub range: Range<usize>,
    /// The names in scope there, for a suggestion.
    pub in_scope: Vec<String>,
}

/// One statement's variables, in statement offsets.
#[derive(Debug, Clone, Default)]
pub struct Scopes {
    pub bindings: Bindings,
    /// What each symbol of `bindings` is bound to.
    pub info: Vec<VarInfo>,
    pub undefined: Vec<Undefined>,
}

impl Scopes {
    /// The variables that may be used at `offset`, by name.
    pub fn visible(&self, offset: usize) -> Vec<(&str, &VarInfo)> {
        let mut out: Vec<(&str, &VarInfo)> = Vec::new();
        for (symbol, info) in self.bindings.symbols.iter().zip(&self.info) {
            if info.live.start < offset && offset <= info.live.end && !out.iter().any(|(n, _)| *n == symbol.name) {
                out.push((&symbol.name, info));
            }
        }
        out
    }

    /// The variable used or bound at `offset`.
    pub fn at(&self, offset: usize) -> Option<(&str, &VarInfo)> {
        let found = self.bindings.at(offset)?;
        Some((&self.bindings.symbols[found.symbol].name, &self.info[found.symbol]))
    }
}

/// The variables of one statement's tree.
pub fn analyze(tree: &Node) -> Scopes {
    let mut walker = Walker {
        out: Scopes::default(),
        scopes: vec![Vec::new()],
        open: false,
        last_returned: None,
    };
    walker.clauses(tree, 0);
    walker.close_all(tree.len());
    walker.out
}

/// The text of a name as Cypher reads it: backticks removed.
pub fn unquote(text: &str) -> String {
    match text.strip_prefix('`').and_then(|t| t.strip_suffix('`')) {
        Some(inner) => inner.replace("``", "`"),
        None => text.to_string(),
    }
}

type Scope = Vec<(String, usize)>;

/// What one `WITH` or `RETURN` item gives: the alias token and where it
/// stands, if it has one, and the variable it carries as itself, if any.
type Projected = (Option<(Token, usize)>, Option<(String, usize)>);

struct Walker {
    out: Scopes,
    /// The names in scope, innermost last.
    scopes: Vec<Scope>,
    /// After `YIELD *`: names may come from where gridpnt cannot see, so
    /// none is called undefined.
    open: bool,
    /// What the last `RETURN` returned, for the `CALL { }` around it.
    last_returned: Option<Scope>,
}

/// A child of a node, with where it starts.
struct Child<'a> {
    element: &'a Element,
    start: usize,
}

fn children(node: &Node, start: usize) -> Vec<Child<'_>> {
    let mut at = start;
    node.children()
        .iter()
        .map(|element| {
            let child = Child { element, start: at };
            at += element.len();
            child
        })
        .collect()
}

fn first_keyword(node: &Node) -> String {
    node.children()
        .iter()
        .find_map(|c| match c {
            Element::Token(t) if t.kind == KEYWORD => Some(t.text.to_ascii_uppercase()),
            _ => None,
        })
        .unwrap_or_default()
}

/// The `VARIABLE` token in a `BINDER` node, with its offset.
fn binder_token(node: &Node, start: usize) -> Option<(&Token, usize)> {
    node.tokens(start)
        .into_iter()
        .find(|t| t.item.kind == VARIABLE)
        .map(|t| (t.item, t.start))
}

impl Walker {
    fn lookup(&self, name: &str) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.iter().rev().find(|(n, _)| n == name).map(|(_, s)| *s))
    }

    fn names_in_scope(&self) -> Vec<String> {
        self.scopes.iter().flatten().map(|(n, _)| n.clone()).collect()
    }

    fn bind(&mut self, token: &Token, start: usize, kind: VarKind) -> usize {
        let name = unquote(&token.text);
        let symbol = self.out.bindings.bind(&name, "");
        self.out.info.push(VarInfo {
            kind,
            labels: BTreeSet::new(),
            live: start..start + token.len(),
        });
        self.out.bindings.add(start..start + token.len(), symbol, true);
        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name, symbol));
        }
        symbol
    }

    fn use_name(&mut self, token: &Token, start: usize) -> Option<usize> {
        let name = unquote(&token.text);
        let range = start..start + token.len();
        match self.lookup(&name) {
            Some(symbol) => {
                self.out.bindings.add(range, symbol, false);
                let live = &mut self.out.info[symbol].live;
                live.end = live.end.max(start + token.len());
                Some(symbol)
            }
            None => {
                if !self.open {
                    self.out.undefined.push(Undefined {
                        name,
                        range,
                        in_scope: self.names_in_scope(),
                    });
                }
                None
            }
        }
    }

    /// Every name in scope can be used up to `offset`.
    fn extend_live(&mut self, offset: usize) {
        for scope in &self.scopes {
            for (_, symbol) in scope {
                let live = &mut self.out.info[*symbol].live;
                live.end = live.end.max(offset);
            }
        }
    }

    fn close_all(&mut self, end: usize) {
        // What is in scope at the end stays usable past it, for a cursor
        // typing the next clause.
        self.extend_live(end + usize::MAX / 4);
    }

    /// The clauses under `node` (a statement or a subquery), in order.
    fn clauses(&mut self, node: &Node, start: usize) {
        for child in children(node, start) {
            if let Element::Node(inner) = child.element {
                match inner.kind {
                    CLAUSE => self.clause(inner, child.start),
                    _ => self.expressions(inner, child.start),
                }
            }
        }
    }

    fn clause(&mut self, node: &Node, start: usize) {
        let end = start + node.len();
        match first_keyword(node).as_str() {
            "WITH" => self.with(node, start),
            "RETURN" => self.return_clause(node, start),
            "UNWIND" | "LOAD" => self.bind_after(node, start),
            "CALL" | "OPTIONAL" if node.children().iter().any(is_call_part) => self.call(node, start),
            "UNION" => {
                if let Some(scope) = self.scopes.last_mut() {
                    scope.clear();
                }
                self.open = false;
            }
            "FOREACH" => self.foreach(node, start),
            "YIELD" => self.yield_clause(node, start),
            "LET" => {
                for child in children(node, start) {
                    if let Element::Node(item) = child.element
                        && item.kind == ASSIGNMENT
                    {
                        self.bind_after(item, child.start);
                    }
                }
            }
            keyword => {
                // MATCH, CREATE and MERGE bind their patterns' new names;
                // WHERE, SET, ORDER BY and the rest only use names.
                let binds = matches!(keyword, "MATCH" | "OPTIONAL" | "CREATE" | "MERGE" | "INSERT");
                for child in children(node, start) {
                    if let Element::Node(inner) = child.element {
                        match inner.kind {
                            PATTERN => self.pattern(inner, child.start, binds),
                            CLAUSE => self.clause(inner, child.start),
                            _ => self.expressions(inner, child.start),
                        }
                    }
                }
            }
        }
        self.extend_live(end);
    }

    /// `UNWIND list AS x`, `LOAD CSV FROM url AS row`, `LET x = value`:
    /// the value first, then the name.
    fn bind_after(&mut self, node: &Node, start: usize) {
        let parts = children(node, start);
        for child in &parts {
            if let Element::Node(inner) = child.element
                && inner.kind != BINDER
            {
                self.expressions(inner, child.start);
            }
        }
        for child in &parts {
            if let Element::Node(inner) = child.element
                && inner.kind == BINDER
                && let Some((token, at)) = binder_token(inner, child.start)
            {
                self.bind(token, at, VarKind::Value);
            }
        }
    }

    /// `WITH`: the items use the old scope; the new one holds what they
    /// name. What follows (`WHERE`, `ORDER BY`) sees the new one first.
    fn with(&mut self, node: &Node, start: usize) {
        let parts = children(node, start);
        let star = parts
            .iter()
            .any(|c| matches!(c.element, Element::Token(t) if t.kind == OPERATOR && &*t.text == "*"));
        let mut kept: Scope = if star {
            self.scopes.last().cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut aliases = Vec::new();
        for child in &parts {
            let Element::Node(item) = child.element else { continue };
            if item.kind != PROJECTION {
                continue;
            }
            let (alias, carried) = self.projection(item, child.start);
            match (alias, carried) {
                (Some(alias), carried) => aliases.push((alias, carried)),
                (None, Some((name, symbol))) => kept.push((name, symbol)),
                (None, None) => {}
            }
        }
        // The old names stay visible to the parts after the items, under
        // the new ones, as Neo4j allows for ORDER BY.
        self.scopes.push(kept);
        for ((token, at), carried) in aliases {
            let kind = carried.as_ref().map_or(VarKind::Value, |(_, s)| self.out.info[*s].kind);
            let symbol = self.bind(&token, at, kind);
            if let Some((_, from)) = carried {
                let labels = self.out.info[from].labels.clone();
                self.out.info[symbol].labels = labels;
            }
        }
        for child in &parts {
            if let Element::Node(inner) = child.element
                && inner.kind == CLAUSE
            {
                self.clause(inner, child.start);
            }
        }
        let new = self.scopes.pop().unwrap_or_default();
        self.scopes.pop();
        self.scopes.push(new);
    }

    /// One `WITH` or `RETURN` item: its expression is used; it returns
    /// the alias token (if any) and the variable it carries (if it is just
    /// a variable).
    fn projection(&mut self, item: &Node, start: usize) -> Projected {
        let mut alias = None;
        let mut carried = None;
        let mut expressions = 0;
        for child in children(item, start) {
            match child.element {
                Element::Node(inner) if inner.kind == BINDER => {
                    alias = binder_token(inner, child.start).map(|(t, at)| (t.clone(), at));
                }
                Element::Node(inner) => {
                    expressions += 1;
                    if inner.kind == TOKENS
                        && let Some(token) = inner.tokens(child.start).into_iter().find(|t| t.item.kind == VARIABLE)
                        && inner.children().len() == 1
                    {
                        if let Some(symbol) = self.use_name(token.item, token.start) {
                            carried = Some((unquote(&token.item.text), symbol));
                        }
                    } else {
                        self.expressions(inner, child.start);
                    }
                }
                Element::Token(token) if token.kind == VARIABLE => {
                    expressions += 1;
                    if let Some(symbol) = self.use_name(token, child.start) {
                        carried = Some((unquote(&token.text), symbol));
                    }
                }
                _ => {}
            }
        }
        if expressions != 1 {
            carried = None;
        }
        (alias, carried)
    }

    fn return_clause(&mut self, node: &Node, start: usize) {
        let parts = children(node, start);
        let mut aliases = Vec::new();
        let mut returned: Scope = Vec::new();
        for child in &parts {
            if let Element::Node(item) = child.element
                && item.kind == PROJECTION
            {
                match self.projection(item, child.start) {
                    (Some(alias), carried) => aliases.push((alias, carried)),
                    (None, Some(carried)) => returned.push(carried),
                    (None, None) => {}
                }
            }
        }
        self.scopes.push(Vec::new());
        for ((token, at), carried) in aliases {
            let kind = carried.as_ref().map_or(VarKind::Value, |(_, s)| self.out.info[*s].kind);
            let symbol = self.bind(&token, at, kind);
            returned.push((unquote(&token.text), symbol));
        }
        for child in &parts {
            if let Element::Node(inner) = child.element
                && inner.kind == CLAUSE
            {
                self.clause(inner, child.start);
            }
        }
        // A RETURN's columns are not names later clauses use; they join
        // the scope only of a `CALL { }` around it (see `call`).
        self.scopes.pop();
        self.last_returned = Some(returned);
    }

    fn call(&mut self, node: &Node, start: usize) {
        for child in children(node, start) {
            let Element::Node(inner) = child.element else { continue };
            match inner.kind {
                TOKENS => {
                    // `CALL (x, y)`: the names the subquery uses.
                    for token in inner.tokens(child.start) {
                        if token.item.kind == VARIABLE {
                            self.use_name(token.item, token.start);
                        }
                    }
                }
                SUBQUERY => {
                    let outer_open = self.open;
                    self.scopes.push(Vec::new());
                    self.last_returned = None;
                    for part in children(inner, child.start) {
                        if let Element::Node(block) = part.element
                            && block.kind == BLOCK
                        {
                            self.clauses(block, part.start);
                        }
                    }
                    // The subquery's own names go; what it returns stays.
                    let returned = self.last_returned.take().unwrap_or_default();
                    self.scopes.pop();
                    if let Some(scope) = self.scopes.last_mut() {
                        scope.extend(returned);
                    }
                    self.open = outer_open;
                }
                PROCEDURE => self.expressions(inner, child.start),
                CLAUSE => self.clause(inner, child.start),
                _ => {}
            }
        }
    }

    /// `YIELD a, b AS c`: binds `a` and `c` (`b` is the procedure's own
    /// column). `YIELD *` binds the procedure's columns, if gridpnt knows
    /// them.
    fn yield_clause(&mut self, node: &Node, start: usize) {
        let star = node
            .children()
            .iter()
            .any(|c| matches!(c, Element::Token(t) if t.kind == OPERATOR && &*t.text == "*"));
        if star {
            self.open = true;
        }
        for child in children(node, start) {
            let Element::Node(inner) = child.element else { continue };
            match inner.kind {
                PROJECTION => {
                    for part in children(inner, child.start) {
                        if let Element::Node(binder) = part.element
                            && binder.kind == BINDER
                            && let Some((token, at)) = binder_token(binder, part.start)
                        {
                            self.bind(token, at, VarKind::Value);
                        }
                    }
                }
                CLAUSE => self.clause(inner, child.start),
                _ => self.expressions(inner, child.start),
            }
        }
    }

    fn foreach(&mut self, node: &Node, start: usize) {
        let parts = children(node, start);
        // The list, before the name it binds.
        for child in &parts {
            if let Element::Node(inner) = child.element
                && !matches!(inner.kind, BINDER | CLAUSE)
            {
                self.expressions(inner, child.start);
            }
        }
        self.scopes.push(Vec::new());
        for child in &parts {
            if let Element::Node(inner) = child.element {
                match inner.kind {
                    BINDER => {
                        if let Some((token, at)) = binder_token(inner, child.start) {
                            self.bind(token, at, VarKind::Value);
                        }
                    }
                    CLAUSE => self.clause(inner, child.start),
                    _ => {}
                }
            }
        }
        self.extend_live(start + node.len());
        self.scopes.pop();
    }

    /// A pattern: new names bind when `bind`, known ones are used.
    fn pattern(&mut self, node: &Node, start: usize, bind: bool) {
        for child in children(node, start) {
            match child.element {
                Element::Node(inner) => match inner.kind {
                    BINDER => {
                        if let Some((token, at)) = binder_token(inner, child.start) {
                            self.pattern_name(token, at, VarKind::Path, &BTreeSet::new(), bind);
                        }
                    }
                    NODE | REL => self.element(inner, child.start, bind),
                    _ => self.pattern(inner, child.start, bind),
                },
                Element::Token(_) => {}
            }
        }
    }

    /// A node or relationship pattern: its name, labels, properties and
    /// `WHERE`.
    fn element(&mut self, node: &Node, start: usize, bind: bool) {
        let kind = if node.kind == NODE {
            VarKind::Node
        } else {
            VarKind::Relationship
        };
        let mut labels = BTreeSet::new();
        for child in children(node, start) {
            if let Element::Node(inner) = child.element
                && inner.kind == LABELS
            {
                for token in inner.tokens(child.start) {
                    if token.item.kind == LABEL {
                        labels.insert(unquote(&token.item.text));
                    }
                }
            }
        }
        for child in children(node, start) {
            match child.element {
                Element::Node(inner) if inner.kind == BINDER => {
                    if let Some((token, at)) = binder_token(inner, child.start) {
                        self.pattern_name(token, at, kind, &labels, bind);
                    }
                }
                Element::Node(inner) if inner.kind == LABELS => {}
                Element::Node(inner) => self.expressions(inner, child.start),
                Element::Token(_) => {}
            }
        }
    }

    fn pattern_name(&mut self, token: &Token, at: usize, kind: VarKind, labels: &BTreeSet<String>, bind: bool) {
        let name = unquote(&token.text);
        let symbol = match self.lookup(&name) {
            Some(_) => self.use_name(token, at),
            None if bind => Some(self.bind(token, at, kind)),
            None => self.use_name(token, at),
        };
        if let Some(symbol) = symbol {
            self.out.info[symbol].labels.extend(labels.iter().cloned());
        }
    }

    /// Everything in an expression: names used, and the constructs that
    /// bind names of their own.
    fn expressions(&mut self, node: &Node, start: usize) {
        match node.kind {
            COMPREHENSION | QUANTIFIED => return self.local_list(node, start),
            REDUCE => return self.reduce(node, start),
            PATTERN_COMPREHENSION => {
                self.scopes.push(Vec::new());
                for child in children(node, start) {
                    if let Element::Node(inner) = child.element {
                        match inner.kind {
                            PATTERN => self.pattern(inner, child.start, true),
                            _ => self.expressions(inner, child.start),
                        }
                    }
                }
                self.extend_live(start + node.len());
                self.scopes.pop();
                return;
            }
            PATTERN => return self.pattern(node, start, false),
            SUBQUERY => {
                self.scopes.push(Vec::new());
                let outer_open = self.open;
                let block = children(node, start)
                    .into_iter()
                    .find(|c| matches!(c.element, Element::Node(n) if n.kind == BLOCK));
                if let Some(Child {
                    element: Element::Node(block),
                    start,
                }) = block
                {
                    self.clauses(block, start);
                } else {
                    for child in children(node, start) {
                        if let Element::Node(inner) = child.element {
                            match inner.kind {
                                PATTERN => self.pattern(inner, child.start, true),
                                _ => self.expressions(inner, child.start),
                            }
                        }
                    }
                }
                self.extend_live(start + node.len());
                self.scopes.pop();
                self.open = outer_open;
                self.last_returned = None;
                return;
            }
            CLAUSE => return self.clause(node, start),
            _ => {}
        }
        for child in children(node, start) {
            match child.element {
                Element::Node(inner) => self.expressions(inner, child.start),
                Element::Token(token) if token.kind == VARIABLE => {
                    self.use_name(token, child.start);
                }
                Element::Token(_) => {}
            }
        }
    }

    /// `[x IN list WHERE p | e]` and `all(x IN list WHERE p)`: the list
    /// uses the outer names; `x` is bound inside only.
    fn local_list(&mut self, node: &Node, start: usize) {
        let parts = children(node, start);
        let binder_at = parts
            .iter()
            .position(|c| matches!(c.element, Element::Node(n) if n.kind == BINDER));
        let in_at = parts.iter().position(
            |c| matches!(c.element, Element::Token(t) if t.kind == KEYWORD && t.text.eq_ignore_ascii_case("IN")),
        );
        // The list is the first expression after IN.
        let list_at = in_at.and_then(|i| {
            parts
                .iter()
                .enumerate()
                .skip(i + 1)
                .find(|(_, c)| is_expression(c.element))
                .map(|(i, _)| i)
        });
        if let Some(i) = list_at {
            self.element_expression(&parts[i]);
        }
        self.scopes.push(Vec::new());
        if let Some(i) = binder_at
            && let Element::Node(binder) = parts[i].element
            && let Some((token, at)) = binder_token(binder, parts[i].start)
        {
            self.bind(token, at, VarKind::Value);
        }
        for (i, child) in parts.iter().enumerate() {
            if Some(i) != list_at && Some(i) != binder_at && is_expression(child.element) {
                self.element_expression(child);
            }
        }
        self.extend_live(start + node.len());
        self.scopes.pop();
    }

    /// `reduce(acc = init, x IN list | expr)`.
    fn reduce(&mut self, node: &Node, start: usize) {
        let parts = children(node, start);
        let binders: Vec<usize> = parts
            .iter()
            .enumerate()
            .filter(|(_, c)| matches!(c.element, Element::Node(n) if n.kind == BINDER))
            .map(|(i, _)| i)
            .collect();
        let pipe = parts
            .iter()
            .position(|c| matches!(c.element, Element::Token(t) if t.kind == OPERATOR && &*t.text == "|"));
        // The starting value and the list use the outer names.
        for (i, child) in parts.iter().enumerate() {
            if is_expression(child.element) && pipe.is_none_or(|p| i < p) {
                self.element_expression(child);
            }
        }
        self.scopes.push(Vec::new());
        for i in binders {
            if let Element::Node(binder) = parts[i].element
                && let Some((token, at)) = binder_token(binder, parts[i].start)
            {
                self.bind(token, at, VarKind::Value);
            }
        }
        for (i, child) in parts.iter().enumerate() {
            if is_expression(child.element) && pipe.is_some_and(|p| i > p) {
                self.element_expression(child);
            }
        }
        self.extend_live(start + node.len());
        self.scopes.pop();
    }

    fn element_expression(&mut self, child: &Child<'_>) {
        match child.element {
            Element::Node(inner) => self.expressions(inner, child.start),
            Element::Token(token) if token.kind == VARIABLE => {
                self.use_name(token, child.start);
            }
            Element::Token(_) => {}
        }
    }
}

fn is_call_part(element: &Element) -> bool {
    matches!(element, Element::Node(n) if matches!(n.kind, SUBQUERY | PROCEDURE))
}

/// Whether a child of a comprehension is an expression (rather than a
/// keyword, bracket or the name it binds).
fn is_expression(element: &Element) -> bool {
    match element {
        Element::Node(n) => n.kind != BINDER,
        Element::Token(t) => {
            !matches!(
                t.kind,
                KEYWORD
                    | OPERATOR
                    | COMMA
                    | SyntaxKind::WHITESPACE
                    | SyntaxKind::LINE_COMMENT
                    | SyntaxKind::BLOCK_COMMENT
            ) && !crate::lsp::text::kinds::is_open(t.kind)
                && !crate::lsp::text::kinds::is_close(t.kind)
                && t.kind != crate::lsp::text::kinds::FUNCTION
                && t.kind != FIELD
        }
    }
}

/// The output columns of the procedure called `name`, if gridpnt knows it.
pub fn procedure_outputs(name: &str) -> &'static [(&'static str, &'static str)] {
    docs::procedure(name).map_or(&[], |p| p.outputs)
}

#[cfg(test)]
mod tests {
    use super::super::parser::parse;
    use super::*;

    fn scopes(text: &str) -> Scopes {
        analyze(&parse(text).0)
    }

    fn names_at(text: &str, marker: &str) -> Vec<String> {
        let s = scopes(text);
        let at = text.find(marker).unwrap();
        let mut names: Vec<String> = s.visible(at).into_iter().map(|(n, _)| n.to_string()).collect();
        names.sort();
        names
    }

    #[test]
    fn patterns_bind_and_later_clauses_use() {
        let text = "MATCH (p:Person)-[r:KNOWS]->(f) WHERE p.age > 3 RETURN p, f.name";
        let s = scopes(text);
        let p = text.find("p:").unwrap();
        assert_eq!(s.bindings.references(p, true).len(), 3);
        assert_eq!(s.at(p).unwrap().1.describe(), "node (:Person)");
        let r = text.find("r:").unwrap();
        assert_eq!(s.at(r).unwrap().1.describe(), "relationship [:KNOWS]");
        assert!(s.undefined.is_empty());
    }

    #[test]
    fn with_keeps_only_what_it_lists() {
        let text = "MATCH (a)-->(b) WITH a, b.x AS bx WHERE bx > 1 RETURN a, bx, b";
        let s = scopes(text);
        let undefined: Vec<&str> = s.undefined.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(undefined, ["b"]);
        assert_eq!(names_at(text, "RETURN"), ["a", "bx"]);
        // The `a` carried through WITH is the same variable.
        let a = text.find("(a)").unwrap() + 1;
        assert_eq!(s.bindings.references(a, true).len(), 3);
    }

    #[test]
    fn local_names_stay_local() {
        let text = "MATCH (n) RETURN [x IN n.list WHERE x > 0 | x * 2], all(y IN [1] WHERE y > 0), x";
        let s = scopes(text);
        let undefined: Vec<&str> = s.undefined.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(undefined, ["x"]);
        let text = "MATCH (n) WHERE EXISTS { MATCH (n)-->(m) } RETURN reduce(t = 0, v IN [1] | t + v), m";
        let undefined: Vec<String> = scopes(text).undefined.into_iter().map(|u| u.name).collect();
        assert_eq!(undefined, ["m"]);
    }

    #[test]
    fn subqueries_return_their_columns_and_union_starts_again() {
        let text = "WITH 1 AS x CALL { WITH x RETURN x + 1 AS y } RETURN x, y UNION RETURN 2 AS x, 3 AS y";
        assert!(scopes(text).undefined.is_empty(), "{:?}", scopes(text).undefined);
        let text = "CALL db.labels() YIELD label RETURN label";
        assert!(scopes(text).undefined.is_empty());
        let text = "UNWIND [1] AS a RETURN a UNION RETURN a";
        assert_eq!(scopes(text).undefined.len(), 1);
    }
}
