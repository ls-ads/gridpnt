//! What a KQL statement means beyond its grammar: the names its `let`
//! statements bind, and the columns each stage of a pipeline has.
//!
//! Columns flow down a pipeline from its source: a table's come from the
//! catalog cache, a `let` name's from its value, `print`, `range` and
//! `datatable` make their own. Each operator then changes them as Kusto
//! does: `extend` adds, `project` keeps what it lists, `project-away`
//! drops, `summarize` leaves its groups and aggregates (with Kusto's own
//! names for unnamed ones, such as `count_`), `parse` adds what its
//! pattern names, `join` and `lookup` add the other side's, `count` and
//! `getschema` have columns of their own. After an operator gridpnt does
//! not follow (a plugin, `make-series`, `mv-apply` ...) the columns are
//! only "at least these", and nothing is called unknown.

use std::collections::HashMap;
use std::ops::Range;

use crate::backend::{CatalogNode, NodeKind};
use crate::lsp::catalog::View;
use crate::lsp::syntax::{Element, Node, SyntaxKind, Token};
use crate::lsp::text::binding::Bindings;
use crate::lsp::text::kinds::{
    ARGS, ASSIGNMENT, CALL, CLAUSE, COMMA, DOT, FIELD, FUNCTION, KEYWORD, OPERATOR, PAREN, PIPELINE, TABLE, TYPE,
    VARIABLE,
};
use crate::lsp::text::support;

use super::docs;
use super::parser::{BINDER, BODY, BRACKETED, BY, FUNCTION_DECL, LET, NAME_PATTERN, PARAMS, PARSE_PATTERN};

/// A child of a node, with where it starts.
#[derive(Clone, Copy)]
pub struct Child<'a> {
    pub element: &'a Element,
    pub start: usize,
}

pub fn children(node: &Node, start: usize) -> Vec<Child<'_>> {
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

/// A name as Kusto reads it: `['a b']` is `a b`.
pub fn unquote(text: &str) -> String {
    let inner = text.trim_start_matches(['h', 'H']);
    if let Some(rest) = inner.strip_prefix('@') {
        return rest.get(1..rest.len().saturating_sub(1)).unwrap_or("").to_string();
    }
    match inner.chars().next() {
        Some('\'' | '"') if inner.len() >= 2 => inner[1..inner.len() - 1].replace("\\'", "'").replace("\\\"", "\""),
        _ => text.to_string(),
    }
}

// --- let names --------------------------------------------------------------

/// What a `let` binds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Let {
    pub name: String,
    /// The `let` statement, in statement offsets.
    pub range: Range<usize>,
    /// Where its value starts and ends.
    pub value: Range<usize>,
    pub function: bool,
}

/// The names of one statement's `let`s and function parameters, where
/// each is bound and used.
#[derive(Debug, Default)]
pub struct Lets {
    pub bindings: Bindings,
    pub lets: Vec<Let>,
}

pub fn lets(tree: &Node) -> Lets {
    let mut walker = LetWalker {
        out: Lets::default(),
        scopes: vec![Vec::new()],
    };
    walker.statements(tree, 0);
    walker.out
}

struct LetWalker {
    out: Lets,
    scopes: Vec<Vec<(String, usize)>>,
}

impl LetWalker {
    fn lookup(&self, name: &str) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .find_map(|s| s.iter().rev().find(|(n, _)| n == name).map(|(_, i)| *i))
    }

    fn statements(&mut self, node: &Node, start: usize) {
        for child in children(node, start) {
            if let Element::Node(inner) = child.element {
                if inner.kind == LET {
                    self.let_statement(inner, child.start);
                } else {
                    self.uses(inner, child.start);
                }
            }
        }
    }

    fn let_statement(&mut self, node: &Node, start: usize) {
        let parts = children(node, start);
        let mut binder = None;
        let mut value = None;
        for child in &parts {
            if let Element::Node(inner) = child.element {
                if inner.kind == BINDER {
                    binder = inner
                        .tokens(child.start)
                        .into_iter()
                        .find(|t| t.item.kind == VARIABLE)
                        .map(|t| (t.item.clone(), t.start));
                } else {
                    value = Some(*child);
                }
            }
        }
        // The value first: a let cannot use its own name.
        let mut function = false;
        if let Some(Child {
            element: Element::Node(inner),
            start,
        }) = value
        {
            function = inner.kind == FUNCTION_DECL;
            if function {
                self.function_decl(inner, start);
            } else {
                self.uses(inner, start);
            }
        }
        if let Some((token, at)) = binder {
            let name = unquote_name(&token.text);
            let detail = if function { "function" } else { "let" };
            let symbol = self.out.bindings.bind(&name, detail);
            self.out.bindings.add(at..at + token.len(), symbol, true);
            if let Some(scope) = self.scopes.last_mut() {
                scope.push((name.clone(), symbol));
            }
            let value_range = value.map_or(at..at, |v| v.start..v.start + v.element.len());
            self.out.lets.push(Let {
                name,
                range: start..start + node.len(),
                value: value_range,
                function,
            });
        }
    }

    /// `(params) { body }`: the parameters are names inside the body only.
    fn function_decl(&mut self, node: &Node, start: usize) {
        self.scopes.push(Vec::new());
        for child in children(node, start) {
            let Element::Node(inner) = child.element else { continue };
            match inner.kind {
                PARAMS => {
                    for binder in inner.nodes(child.start).into_iter().filter(|n| n.item.kind == BINDER) {
                        if let Some(token) = binder
                            .item
                            .tokens(binder.start)
                            .into_iter()
                            .find(|t| t.item.kind == VARIABLE)
                        {
                            let name = unquote_name(&token.item.text);
                            let symbol = self.out.bindings.bind(&name, "parameter");
                            self.out
                                .bindings
                                .add(token.start..token.start + token.item.len(), symbol, true);
                            if let Some(scope) = self.scopes.last_mut() {
                                scope.push((name, symbol));
                            }
                        }
                    }
                }
                BODY => self.statements(inner, child.start),
                _ => {}
            }
        }
        self.scopes.pop();
    }

    /// Names used in an expression or pipeline: a table, column or call
    /// named like a `let` in scope is a use of it.
    fn uses(&mut self, node: &Node, start: usize) {
        if node.kind == LET {
            return self.let_statement(node, start);
        }
        if node.kind == FUNCTION_DECL {
            return self.function_decl(node, start);
        }
        let parts = children(node, start);
        for (i, child) in parts.iter().enumerate() {
            match child.element {
                Element::Node(inner) if inner.kind == ASSIGNMENT => {
                    // The left of `name = value` names a column, not a let.
                    let mut seen_equals = false;
                    for part in children(inner, child.start) {
                        match part.element {
                            Element::Token(t) if t.kind == OPERATOR && &*t.text == "=" => seen_equals = true,
                            Element::Node(n) if seen_equals => self.uses(n, part.start),
                            Element::Token(t) if seen_equals => self.token(t, part.start, false),
                            _ => {}
                        }
                    }
                }
                Element::Node(inner) => self.uses(inner, child.start),
                Element::Token(token) => {
                    let after_dot = i > 0 && significant_before(&parts, i).is_some_and(|k| k == DOT);
                    self.token(token, child.start, after_dot);
                }
            }
        }
    }

    fn token(&mut self, token: &Token, at: usize, after_dot: bool) {
        if after_dot || !matches!(token.kind, TABLE | FIELD | FUNCTION) {
            return;
        }
        let name = unquote_name(&token.text);
        if let Some(symbol) = self.lookup(&name) {
            self.out.bindings.add(at..at + token.len(), symbol, false);
        }
    }
}

fn significant_before(parts: &[Child<'_>], i: usize) -> Option<SyntaxKind> {
    parts[..i]
        .iter()
        .rev()
        .map(|c| c.element.kind())
        .find(|k| !k.is_trivia())
}

/// A bound name's text without brackets or quotes.
fn unquote_name(text: &str) -> String {
    unquote(text)
}

// --- columns ------------------------------------------------------------------

/// One column, and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// Its type, when known.
    pub ty: String,
    /// The table it is read from, or the operator that made it.
    pub origin: String,
}

/// A pipeline's columns at some stage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Columns {
    pub list: Vec<Column>,
    /// Whether these are all the columns (false: at least these).
    pub exact: bool,
}

impl Columns {
    fn unknown() -> Columns {
        Columns::default()
    }

    pub fn get(&self, name: &str) -> Option<&Column> {
        self.list.iter().find(|c| c.name == name)
    }

    fn set(&mut self, column: Column) {
        match self.list.iter_mut().find(|c| c.name == column.name) {
            Some(existing) => *existing = column,
            None => self.list.push(column),
        }
    }

    fn inexact(mut self) -> Columns {
        self.exact = false;
        self
    }
}

/// Reads columns: the statement's text, its `let`s, and the catalog.
pub struct Flow<'a> {
    pub tree: &'a Node,
    pub view: &'a View,
    lets: HashMap<String, (usize, Range<usize>)>,
    depth: usize,
    /// For diagnostics: a table's columns come from the cache alone, and
    /// only when complete (`View::complete`); otherwise they are not known.
    judging: bool,
}

impl<'a> Flow<'a> {
    /// For completion and hover, which may ask the connection for a
    /// table's columns it has not cached (waiting a bounded time).
    pub fn new(tree: &'a Node, view: &'a View, lets: &Lets) -> Flow<'a> {
        let mut map = HashMap::new();
        for l in &lets.lets {
            if !l.function {
                map.insert(l.name.clone(), (l.range.start, l.value.clone()));
            }
        }
        Flow {
            tree,
            view,
            lets: map,
            depth: 0,
            judging: false,
        }
    }

    /// For diagnostics, which never ask the database: a table whose
    /// columns are not cached has columns that are not known, and none of
    /// them is called unknown.
    pub fn judging(tree: &'a Node, view: &'a View, lets: &Lets) -> Flow<'a> {
        Flow {
            judging: true,
            ..Flow::new(tree, view, lets)
        }
    }

    /// The columns the stage at `stage` of `pipeline` receives (or, past
    /// the last stage, what the pipeline gives).
    pub fn into_stage(&mut self, pipeline: &Node, start: usize, stage: usize) -> Columns {
        let parts: Vec<Child<'_>> = children(pipeline, start)
            .into_iter()
            .filter(|c| !c.element.kind().is_trivia())
            .collect();
        let mut columns = match parts.first() {
            Some(first) => self.source(first),
            None => Columns::unknown(),
        };
        for child in parts.iter().skip(1).take(stage) {
            if let Element::Node(clause) = child.element
                && clause.kind == CLAUSE
            {
                columns = self.apply(clause, child.start, columns);
            }
        }
        columns
    }

    /// The columns a whole pipeline gives.
    pub fn of_pipeline(&mut self, pipeline: &Node, start: usize) -> Columns {
        self.into_stage(pipeline, start, usize::MAX)
    }

    /// The columns after the source, then after each stage, in one pass:
    /// entry `i` is what the part at `i` (counting the source as 0) gives,
    /// so the stage at `i` receives entry `i - 1`.
    pub fn each_stage(&mut self, pipeline: &Node, start: usize) -> Vec<Columns> {
        let parts: Vec<Child<'_>> = children(pipeline, start)
            .into_iter()
            .filter(|c| !c.element.kind().is_trivia())
            .collect();
        let mut out = Vec::with_capacity(parts.len());
        let mut columns = match parts.first() {
            Some(first) => self.source(first),
            None => Columns::unknown(),
        };
        out.push(columns.clone());
        for child in parts.iter().skip(1) {
            if let Element::Node(clause) = child.element
                && clause.kind == CLAUSE
            {
                columns = self.apply(clause, child.start, columns);
            }
            out.push(columns.clone());
        }
        out
    }

    fn source(&mut self, child: &Child<'_>) -> Columns {
        match child.element {
            Element::Token(token) if token.kind == TABLE => self.named(&unquote(&token.text)),
            Element::Token(_) => Columns::unknown(),
            Element::Node(node) => match node.kind {
                BRACKETED => {
                    let name = node.tokens(0).into_iter().find(|t| t.item.kind == TABLE);
                    name.map_or_else(Columns::unknown, |t| self.named(&unquote(&t.item.text)))
                }
                CLAUSE => self.source_command(node, child.start),
                PAREN => self.paren(node, child.start),
                PIPELINE => self.of_pipeline(node, child.start),
                _ => self.expression_source(node),
            },
        }
    }

    /// A `let` name's columns, or a table's.
    fn named(&mut self, name: &str) -> Columns {
        if let Some((_, value)) = self.lets.get(name).cloned() {
            if self.depth > 8 {
                return Columns::unknown();
            }
            self.depth += 1;
            let found = self.at_range(value);
            self.depth -= 1;
            return found;
        }
        match table_path(self.view, name) {
            Some((path, _)) => self.table(&path),
            None => Columns::unknown(),
        }
    }

    /// The columns of what starts at `range`: a pipeline or a value.
    fn at_range(&mut self, range: Range<usize>) -> Columns {
        let tree = self.tree;
        let found = tree
            .nodes(0)
            .into_iter()
            .find(|n| n.start == range.start && n.item.kind == PIPELINE && n.item.len() == range.len());
        match found {
            Some(at) => self.of_pipeline(at.item, at.start),
            None => Columns::unknown(),
        }
    }

    fn table(&self, path: &[String]) -> Columns {
        let parts: Vec<&str> = path.iter().map(String::as_str).collect();
        let listing = if self.judging {
            self.view.complete(path)
        } else {
            support::listing(self.view, &parts)
        };
        let Some(listing) = listing else {
            return Columns::unknown();
        };
        let origin = path.last().cloned().unwrap_or_default();
        Columns {
            list: listing
                .iter()
                .filter(|n| n.kind == NodeKind::Column)
                .map(|n| Column {
                    name: n.name.clone(),
                    ty: n.detail.clone(),
                    origin: origin.clone(),
                })
                .collect(),
            exact: true,
        }
    }

    /// `database('d').T`, `table('T')`, `materialized_view('V')`.
    fn expression_source(&mut self, node: &Node) -> Columns {
        let tokens: Vec<_> = node
            .tokens(0)
            .into_iter()
            .filter(|t| !t.item.kind.is_trivia())
            .collect();
        let texts: Vec<&str> = tokens.iter().map(|t| &*t.item.text).collect();
        match texts.as_slice() {
            ["database", "(", db, ")", ".", table] => self.table(&[unquote(db), unquote(table)]),
            ["table" | "materialized_view", "(", name, ..] => self.named(&unquote(name)),
            _ => Columns::unknown(),
        }
    }

    fn paren(&mut self, node: &Node, start: usize) -> Columns {
        for child in children(node, start) {
            if let Element::Node(inner) = child.element
                && inner.kind == PIPELINE
            {
                return self.of_pipeline(inner, child.start);
            }
        }
        Columns::unknown()
    }

    fn source_command(&mut self, node: &Node, start: usize) -> Columns {
        let word = first_keyword(node);
        match word.as_str() {
            "print" => Columns {
                list: made(node, start, "print"),
                exact: true,
            },
            "range" => {
                let name = node.tokens(0).into_iter().find(|t| t.item.kind == FIELD);
                Columns {
                    list: name
                        .map(|t| Column {
                            name: unquote(&t.item.text),
                            ty: "long".into(),
                            origin: "range".into(),
                        })
                        .into_iter()
                        .collect(),
                    exact: true,
                }
            }
            "datatable" => {
                let mut list = Vec::new();
                for params in node.nodes(0).into_iter().filter(|n| n.item.kind == PARAMS) {
                    for item in params.item.nodes(0).into_iter().filter(|n| n.item.kind == ASSIGNMENT) {
                        let tokens = item.item.tokens(0);
                        let name = tokens.iter().find(|t| t.item.kind == FIELD);
                        let ty = tokens.iter().find(|t| t.item.kind == TYPE);
                        if let Some(name) = name {
                            list.push(Column {
                                name: unquote(&name.item.text),
                                ty: ty.map(|t| t.item.text.to_string()).unwrap_or_default(),
                                origin: "datatable".into(),
                            });
                        }
                    }
                }
                Columns { list, exact: true }
            }
            "union" => self.union(node, start, Columns::default()),
            _ => Columns::unknown(),
        }
    }

    fn union(&mut self, node: &Node, start: usize, mut columns: Columns) -> Columns {
        let mut exact = true;
        for child in children(node, start) {
            let found = match child.element {
                Element::Node(inner) if inner.kind == NAME_PATTERN => {
                    let wildcard = inner.tokens(0).iter().any(|t| t.item.kind == OPERATOR);
                    let table = inner.tokens(0).into_iter().find(|t| t.item.kind == TABLE);
                    match table {
                        Some(t) if !wildcard => self.named(&unquote(&t.item.text)),
                        _ => Columns::unknown(),
                    }
                }
                Element::Node(inner) if inner.kind == PAREN => self.paren(inner, child.start),
                _ => continue,
            };
            exact &= found.exact;
            for column in found.list {
                if columns.get(&column.name).is_none() {
                    columns.list.push(column);
                }
            }
        }
        columns.exact = exact;
        columns
    }

    /// The columns after the operator `clause` (a `| ...` stage).
    fn apply(&mut self, clause: &Node, start: usize, mut columns: Columns) -> Columns {
        let word = operator_word(clause);
        match word.as_str() {
            "where" | "filter" | "take" | "limit" | "sample" | "order" | "sort" | "top" | "as" | "render"
            | "consume" | "mv-expand" | "mvexpand" => columns,
            "extend" | "serialize" => {
                for column in made(clause, start, &word) {
                    columns.set(column);
                }
                columns
            }
            "project" => {
                let mut kept = Columns {
                    list: Vec::new(),
                    exact: columns.exact,
                };
                for item in items(clause, start) {
                    match item {
                        Item::Assigned(names, ty) => {
                            for name in names {
                                kept.set(Column {
                                    name,
                                    ty: ty.clone(),
                                    origin: "project".into(),
                                });
                            }
                        }
                        Item::Column(name) => {
                            let column = columns.get(&name).cloned().unwrap_or(Column {
                                name,
                                ty: String::new(),
                                origin: String::new(),
                            });
                            kept.set(column);
                        }
                        Item::Other => kept.exact = false,
                    }
                }
                kept
            }
            "project-away" | "project-keep" => {
                let patterns = patterns(clause);
                let keep = word == "project-keep";
                columns
                    .list
                    .retain(|c| patterns.iter().any(|p| matches_pattern(p, &c.name)) == keep);
                columns
            }
            "project-reorder" => columns,
            "project-rename" => {
                for item in clause.nodes(0).into_iter().filter(|n| n.item.kind == ASSIGNMENT) {
                    let fields: Vec<String> = item
                        .item
                        .tokens(0)
                        .into_iter()
                        .filter(|t| t.item.kind == FIELD)
                        .map(|t| unquote(&t.item.text))
                        .collect();
                    if let [new, old] = fields.as_slice()
                        && let Some(column) = columns.list.iter_mut().find(|c| c.name == *old)
                    {
                        column.name = new.clone();
                    }
                }
                columns
            }
            "summarize" => summarize(clause, start, &columns),
            "count" => Columns {
                list: vec![Column {
                    name: "Count".into(),
                    ty: "long".into(),
                    origin: "count".into(),
                }],
                exact: true,
            },
            "getschema" => Columns {
                list: ["ColumnName", "ColumnOrdinal", "DataType", "ColumnType"]
                    .iter()
                    .map(|n| Column {
                        name: (*n).into(),
                        ty: String::new(),
                        origin: "getschema".into(),
                    })
                    .collect(),
                exact: true,
            },
            "distinct" => {
                if clause
                    .tokens(0)
                    .iter()
                    .any(|t| t.item.kind == OPERATOR && &*t.item.text == "*")
                {
                    return columns;
                }
                let mut kept = Columns {
                    list: Vec::new(),
                    exact: columns.exact,
                };
                for item in items(clause, start) {
                    match item {
                        Item::Column(name) => kept.set(columns.get(&name).cloned().unwrap_or(Column {
                            name,
                            ty: String::new(),
                            origin: String::new(),
                        })),
                        Item::Assigned(names, ty) => {
                            for name in names {
                                kept.set(Column {
                                    name,
                                    ty: ty.clone(),
                                    origin: "distinct".into(),
                                });
                            }
                        }
                        Item::Other => kept.exact = false,
                    }
                }
                kept
            }
            "parse" | "parse-where" => {
                for pattern in clause.nodes(0).into_iter().filter(|n| n.item.kind == PARSE_PATTERN) {
                    let tokens = pattern.item.tokens(0);
                    for (i, t) in tokens.iter().enumerate() {
                        if t.item.kind == FIELD {
                            let ty = tokens
                                .get(i + 2)
                                .filter(|n| n.item.kind == TYPE)
                                .map_or("string".to_string(), |n| n.item.text.to_string());
                            columns.set(Column {
                                name: unquote(&t.item.text),
                                ty,
                                origin: word.clone(),
                            });
                        }
                    }
                }
                columns
            }
            "join" | "lookup" => {
                let right = children(clause, start).into_iter().find_map(|c| match c.element {
                    Element::Node(n) if n.kind == PAREN => Some(self.paren(n, c.start)),
                    Element::Token(t) if t.kind == TABLE => Some(self.named(&unquote(&t.text))),
                    _ => None,
                });
                let right = right.unwrap_or_default();
                let exact = columns.exact && right.exact;
                for column in right.list {
                    let name = if columns.get(&column.name).is_some() && word == "join" {
                        format!("{}1", column.name)
                    } else {
                        column.name.clone()
                    };
                    if columns.get(&name).is_none() {
                        columns.list.push(Column { name, ..column });
                    }
                }
                columns.exact = exact;
                columns
            }
            "union" => self.union(clause, start, columns),
            _ => columns.inexact(),
        }
    }
}

fn first_keyword(node: &Node) -> String {
    node.tokens(0)
        .into_iter()
        .find(|t| t.item.kind == KEYWORD)
        .map(|t| t.item.text.to_ascii_lowercase())
        .unwrap_or_default()
}

/// The operator of a `| ...` stage, in lower case.
pub fn operator_word(clause: &Node) -> String {
    first_keyword(clause)
}

/// What one item of `project`, `extend` or `summarize` is.
enum Item {
    /// `name = value` (or `(a, b) = value`), with the value's type if
    /// known.
    Assigned(Vec<String>, String),
    /// A column by itself.
    Column(String),
    /// Anything else.
    Other,
}

/// The items of a stage (outside its `by`), in order.
fn items(clause: &Node, start: usize) -> Vec<Item> {
    split_items(clause, start).iter().map(|parts| item_of(parts)).collect()
}

/// The parts of a stage (or of its `by`) between commas: after the `|`,
/// the operator's name (or `by`) and its parameters, and up to its `by`.
fn split_items(node: &Node, start: usize) -> Vec<Vec<Child<'_>>> {
    let mut out = Vec::new();
    let mut current: Vec<Child<'_>> = Vec::new();
    let mut started = false;
    for child in children(node, start) {
        let kind = child.element.kind();
        if kind.is_trivia() {
            continue;
        }
        if !started {
            match child.element {
                Element::Token(t) if t.kind == KEYWORD || t.kind == crate::lsp::text::kinds::PIPE => continue,
                Element::Node(n) if n.kind == super::parser::PARAM => continue,
                _ => started = true,
            }
        }
        match child.element {
            Element::Node(n) if n.kind == BY => break,
            Element::Token(t) if t.kind == COMMA => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(child),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn item_of(parts: &[Child<'_>]) -> Item {
    if let [only] = parts {
        match only.element {
            Element::Node(n) if n.kind == ASSIGNMENT => {
                let mut names = Vec::new();
                let mut value_type = String::new();
                let mut seen_equals = false;
                for part in children(n, only.start) {
                    match part.element {
                        Element::Token(t) if t.kind == OPERATOR && &*t.text == "=" => seen_equals = true,
                        Element::Token(t) if !seen_equals && t.kind == FIELD => names.push(unquote(&t.text)),
                        Element::Node(inner) if !seen_equals => {
                            names.extend(
                                inner
                                    .tokens(0)
                                    .into_iter()
                                    .filter(|t| t.item.kind == FIELD)
                                    .map(|t| unquote(&t.item.text)),
                            );
                        }
                        Element::Node(inner) if seen_equals => value_type = type_of(inner),
                        _ => {}
                    }
                }
                return Item::Assigned(names, value_type);
            }
            Element::Token(t) if t.kind == FIELD => return Item::Column(unquote(&t.text)),
            Element::Node(n) if n.kind == BRACKETED => {
                if let Some(t) = n.tokens(0).into_iter().find(|t| t.item.kind == FIELD) {
                    return Item::Column(unquote(&t.item.text));
                }
            }
            _ => {}
        }
    }
    Item::Other
}

/// The type a value has, when it is a call of a function gridpnt knows.
fn type_of(node: &Node) -> String {
    if node.kind == CALL
        && let Some(name) = node.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION)
        && let Some(doc) = docs::function(&name.item.text)
    {
        return doc.returns.to_string();
    }
    String::new()
}

/// Columns `name = value` items make, for `extend` and `print`.
fn made(node: &Node, start: usize, by: &str) -> Vec<Column> {
    let mut out = Vec::new();
    for (i, item) in items(node, start).into_iter().enumerate() {
        match item {
            Item::Assigned(names, ty) => {
                for name in names {
                    out.push(Column {
                        name,
                        ty: ty.clone(),
                        origin: by.to_string(),
                    });
                }
            }
            Item::Other if by == "print" => out.push(Column {
                name: format!("print_{i}"),
                ty: String::new(),
                origin: by.to_string(),
            }),
            _ => {}
        }
    }
    out
}

/// After `summarize`: its groups, then its aggregates, named as Kusto
/// names them when the query does not.
fn summarize(clause: &Node, start: usize, input: &Columns) -> Columns {
    let mut out = Columns {
        list: Vec::new(),
        exact: input.exact,
    };
    if let Some(by) = clause.nodes(start).into_iter().find(|n| n.item.kind == BY) {
        for (node, name) in group_names(by.item, by.start) {
            let ty = match node {
                Some(n) => type_of(n),
                None => input.get(&name).map(|c| c.ty.clone()).unwrap_or_default(),
            };
            out.set(Column {
                name,
                ty,
                origin: "summarize".into(),
            });
        }
    }
    for (name, ty) in aggregate_names(clause, start) {
        out.set(Column {
            name,
            ty,
            origin: "summarize".into(),
        });
    }
    out
}

/// The columns `summarize ... by` groups by, and the value each is made
/// from (when it is more than a column): `k`, `bin(t, 1h)` (named `t`, as
/// Kusto names it), `name = expr`, else `Column1` and on.
fn group_names(by: &Node, start: usize) -> Vec<(Option<&Node>, String)> {
    let mut out = Vec::new();
    for (i, parts) in split_items(by, start).iter().enumerate() {
        match item_of(parts) {
            Item::Assigned(names, _) => out.extend(names.into_iter().map(|n| (None, n))),
            Item::Column(name) => out.push((None, name)),
            Item::Other => {
                let call = match parts.as_slice() {
                    [
                        Child {
                            element: Element::Node(n),
                            ..
                        },
                    ] if n.kind == CALL => Some(&**n),
                    _ => None,
                };
                let name = call
                    .and_then(first_argument_column)
                    .unwrap_or_else(|| format!("Column{}", i + 1));
                out.push((call, name));
            }
        }
    }
    out
}

/// The aggregates of a `summarize` (before `by`), each with where it
/// starts and the name Kusto gives it: the name written, else `count_`,
/// `avg_Duration` ...; and whether the query wrote the name.
pub fn aggregate_names(clause: &Node, start: usize) -> Vec<(String, String)> {
    aggregates(clause, start).into_iter().map(|a| (a.name, a.ty)).collect()
}

/// One aggregate of a `summarize`.
pub struct Aggregate {
    pub name: String,
    pub ty: String,
    /// Where it starts.
    pub start: usize,
    /// Whether the query names it (`n = count()`).
    pub named: bool,
}

pub fn aggregates(clause: &Node, start: usize) -> Vec<Aggregate> {
    let mut out = Vec::new();
    for parts in split_items(clause, start) {
        let Some(first) = parts.first() else { continue };
        match item_of(&parts) {
            Item::Assigned(names, ty) => {
                if let Some(name) = names.into_iter().next() {
                    out.push(Aggregate {
                        name,
                        ty,
                        start: first.start,
                        named: true,
                    });
                }
            }
            Item::Column(_) => {}
            Item::Other => {
                let [only] = parts.as_slice() else { continue };
                let Element::Node(call) = only.element else { continue };
                if call.kind != CALL {
                    continue;
                }
                let Some(function) = call.tokens(0).into_iter().find(|t| t.item.kind == FUNCTION) else {
                    continue;
                };
                out.push(Aggregate {
                    name: auto_name(&function.item.text, first_argument_column(call)),
                    ty: type_of(call),
                    start: only.start,
                    named: false,
                });
            }
        }
    }
    out
}

/// The name Kusto gives an unnamed aggregate: `count_`, `avg_Duration`.
pub fn auto_name(function: &str, column: Option<String>) -> String {
    match column {
        Some(column) => format!("{function}_{column}"),
        None => format!("{function}_"),
    }
}

/// The column a call's first argument is, when it is just a column.
fn first_argument_column(call: &Node) -> Option<String> {
    let args = call.children().iter().find_map(|c| match c {
        Element::Node(n) if n.kind == ARGS => Some(n),
        _ => None,
    })?;
    let first = args.children().iter().filter(|c| !c.kind().is_trivia()).nth(1)?;
    match first {
        Element::Token(t) if t.kind == FIELD => {
            let next = args.children().iter().filter(|c| !c.kind().is_trivia()).nth(2);
            next.is_some_and(|n| matches!(n.kind(), COMMA | crate::lsp::text::kinds::R_PAREN))
                .then(|| unquote(&t.text))
        }
        _ => None,
    }
}

/// The name patterns of `project-away` and `project-keep`.
fn patterns(clause: &Node) -> Vec<String> {
    clause
        .nodes(0)
        .into_iter()
        .filter(|n| n.item.kind == NAME_PATTERN)
        .map(|n| {
            n.item
                .tokens(0)
                .into_iter()
                .filter(|t| matches!(t.item.kind, FIELD | OPERATOR))
                .map(|t| {
                    if t.item.kind == FIELD {
                        unquote(&t.item.text)
                    } else {
                        t.item.text.to_string()
                    }
                })
                .collect::<String>()
        })
        .collect()
}

/// Whether `name` matches a pattern in which `*` stands for any text.
pub fn matches_pattern(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let mut rest = name;
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            let Some(after) = rest.strip_prefix(part) else {
                return false;
            };
            rest = after;
        } else if i == parts.len() - 1 {
            return rest.ends_with(part);
        } else {
            let Some(at) = rest.find(part) else { return false };
            rest = &rest[at + part.len()..];
        }
    }
    true
}

/// Where the table called `name` is in the cached catalog: its path and
/// node, a match in the same case first. A Kusto cluster lists tables
/// under each database; Azure Monitor at the top. A lookup in the catalog's
/// sorted index, so a long document stays quick over a large catalog.
pub fn table_path(view: &View, name: &str) -> Option<(Vec<String>, CatalogNode)> {
    let paths = view.relation_paths(name);
    let path = paths
        .iter()
        .find(|p| p.last().is_some_and(|last| last == name))
        .or_else(|| paths.first())?;
    let (last, parent) = path.split_last()?;
    let node = view.cached(parent)?.iter().find(|n| n.name == *last)?.clone();
    Some((path.clone(), node))
}

/// Whether the catalog cache holds any table or view at all, for
/// completion to know whether to list the catalog's top first.
pub fn has_tables(view: &View) -> bool {
    !view.search_relations("", 1).0.is_empty()
}

/// Whether the catalog cache lists every table a query could name, so a
/// name it does not hold can be called unknown: the list at the top
/// (Azure Monitor's tables, or a Kusto cluster's databases) and, for a
/// cluster, the tables of every database, since which one a connection
/// queries is not known here. Each listing must be complete
/// (`View::complete`), and hold some table.
pub fn every_table_listed(view: &View) -> bool {
    let Some(top) = view.complete(&[]) else {
        return false;
    };
    let mut tables = top.iter().any(is_relation);
    for database in top
        .iter()
        .filter(|n| matches!(n.kind, NodeKind::Catalog | NodeKind::Schema))
    {
        match view.complete(std::slice::from_ref(&database.name)) {
            Some(listing) => tables |= listing.iter().any(is_relation),
            None => return false,
        }
    }
    tables
}

fn is_relation(node: &CatalogNode) -> bool {
    matches!(node.kind, NodeKind::Table | NodeKind::View)
}

/// The cached tables and views whose names could be `name` mistyped: those
/// that share its first letters, from the catalog's index.
pub fn near_tables(view: &View, name: &str) -> Vec<String> {
    let start: String = name.chars().take(2).collect::<String>().to_lowercase();
    view.search_relations(&start, 2_000)
        .0
        .into_iter()
        .map(|hit| hit.node.name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::parser::parse;
    use super::*;

    #[test]
    fn lets_bind_and_later_statements_use_them() {
        let text = "let n = 5;\nlet f = (n:long) { T | take n };\nT | take n | invoke f(n)";
        let tree = parse(text).0;
        let found = lets(&tree);
        let names: Vec<&str> = found.lets.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["n", "f"]);
        // The outer `n`: bound once, used twice (not inside f, where the
        // parameter hides it).
        let at = text.find("n = 5").unwrap();
        assert_eq!(found.bindings.references(at, true).len(), 3);
        let param = text.find("n:long").unwrap();
        assert_eq!(found.bindings.references(param, true).len(), 2);
    }

    #[test]
    fn wildcards_match_names() {
        assert!(matches_pattern("raw*", "raw_text"));
        assert!(matches_pattern("*_id", "user_id"));
        assert!(matches_pattern("a*c", "abc"));
        assert!(!matches_pattern("a*c", "abd"));
        assert!(matches_pattern("x", "x"));
    }
}
