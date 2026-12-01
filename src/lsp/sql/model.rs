//! What a statement's names mean: its scopes, the tables, CTEs and
//! subqueries each scope reads, the columns each query puts out, and every
//! place a column, table or window is named. (D-052)
//!
//! A scope is one `SELECT` (or the statement of an `UPDATE`, `DELETE`,
//! `MERGE`, `INSERT` or `CREATE INDEX`). A subquery's scope has the scope
//! it stands in as its parent, so a correlated reference resolves outward;
//! a subquery in `FROM` sees only outer scopes unless it is `LATERAL`. A
//! CTE is visible to the CTEs after it, to itself when `RECURSIVE`, and to
//! the query its `WITH` belongs to.
//!
//! The model is built from the tree alone. Columns of catalog tables come
//! from a `Catalog` handed to the questions that need them, so the model
//! never fetches anything itself. Offsets are from the statement's start.

use std::ops::Range;

use super::syntax::*;
use crate::lsp::syntax::{Element, Node, SyntaxKind};

/// A name as written: its text without quotes, and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub text: String,
    pub range: Range<usize>,
    pub quoted: bool,
}

impl Name {
    pub fn is(&self, other: &str) -> bool {
        self.text.eq_ignore_ascii_case(other)
    }
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub kind: SyntaxKind,
    pub range: Range<usize>,
    pub parent: Option<usize>,
    pub relations: Vec<Relation>,
    /// What a `SELECT` puts out (or a `RETURNING` clause).
    pub outputs: Vec<Output>,
    /// Windows the `WINDOW` clause defines.
    pub windows: Vec<Name>,
}

#[derive(Debug, Clone)]
pub struct Relation {
    pub alias: Option<Name>,
    /// The table's name as written, for a table or CTE.
    pub table: Vec<Name>,
    pub source: Source,
    pub range: Range<usize>,
    /// `AS t(a, b)`: new names for the relation's columns.
    pub column_aliases: Vec<Name>,
    /// The table an `INSERT`, `UPDATE`, `DELETE` or `MERGE` writes.
    pub target: bool,
    /// Its rows are reshaped after it is read (`PIVOT`, `UNPIVOT`,
    /// `MATCH_RECOGNIZE`, ClickHouse's `ARRAY JOIN`): its columns are not
    /// the table's alone, so none is reported missing.
    pub reshaped: bool,
}

impl Relation {
    /// What a column of this relation is qualified with.
    pub fn name(&self) -> Option<&str> {
        self.alias.as_ref().or(self.table.last()).map(|name| name.text.as_str())
    }

    /// The path of the catalog table it reads, as written.
    pub fn table_path(&self) -> Option<Vec<String>> {
        match &self.source {
            Source::Table(path) => Some(path.clone()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A catalog table or view, by its path as written.
    Table(Vec<String>),
    Cte(usize),
    /// A subquery, by its query.
    Query(usize),
    /// `VALUES` with this many columns.
    Values(usize),
    /// A table function, a file, a parameter: columns unknown.
    Other,
}

#[derive(Debug, Clone)]
pub struct Output {
    /// The alias, or the column a bare column reference reads.
    pub name: Option<Name>,
    /// Whether `name` is an alias written for it.
    pub aliased: bool,
    pub expr: Range<usize>,
    /// For `*` and `t.*`: the qualifier (empty for `*`).
    pub star: Option<Vec<Name>>,
    /// For a bare column reference: its parts.
    pub column: Option<Vec<Name>>,
    /// For a function call: the function's name.
    pub function: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Query {
    pub range: Range<usize>,
    /// The scope of its first `SELECT`, whose columns the query puts out.
    pub first: Option<usize>,
    /// For a query that is only `VALUES`: how many columns.
    pub values: Option<usize>,
    /// For a query whose first body is a parenthesised query.
    pub inner: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Cte {
    pub name: Name,
    pub columns: Vec<Name>,
    pub query: Option<usize>,
    pub range: Range<usize>,
}

/// Where a column is named in an expression.
#[derive(Debug, Clone)]
pub struct ColumnUse {
    pub parts: Vec<Name>,
    pub scope: Option<usize>,
    pub range: Range<usize>,
    /// A column of the written table only (`INSERT INTO t (a)`, `SET a =`).
    pub target_only: bool,
    /// In `ORDER BY`, `GROUP BY` or `HAVING`, where an output alias may be
    /// named.
    pub after_select: bool,
}

/// Where a table or CTE is named as one (in `FROM`, after `UPDATE`, ...).
#[derive(Debug, Clone)]
pub struct TableUse {
    pub path: Vec<Name>,
    pub cte: Option<usize>,
    pub scope: Option<usize>,
}

/// Where a window is named in `OVER w` or `(w ...)`.
#[derive(Debug, Clone)]
pub struct WindowUse {
    pub name: Name,
    pub scope: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct Model {
    pub scopes: Vec<Scope>,
    pub queries: Vec<Query>,
    pub ctes: Vec<Cte>,
    pub columns: Vec<ColumnUse>,
    pub tables: Vec<TableUse>,
    pub windows: Vec<WindowUse>,
    /// Tables and views the statement creates, with their columns.
    pub created: Vec<(Vec<Name>, Vec<Name>)>,
    /// Names bound inside an expression, with the expression: lambda
    /// parameters (`x -> x + 1`, `lambda x: x`) and the variable of a list
    /// comprehension (`[x FOR x IN l]`). They are not columns there.
    pub bound: Vec<(Range<usize>, Name)>,
}

/// The column of a relation, as completion, hover and diagnostics see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// The type, or whatever the catalog says of it.
    pub detail: String,
    /// Where the statement defines it (a CTE's or subquery's column).
    pub def: Option<Range<usize>>,
}

/// The columns of something, and whether that is all of them.
#[derive(Debug, Clone, Default)]
pub struct Columns {
    pub list: Vec<Column>,
    pub complete: bool,
}

/// Where the columns of catalog tables come from.
pub trait Catalog {
    /// The columns of the table at `path` as written, if known.
    fn columns(&self, path: &[String]) -> Option<Vec<Column>>;
}

/// A catalog that knows nothing.
pub struct NoCatalog;

impl Catalog for NoCatalog {
    fn columns(&self, _path: &[String]) -> Option<Vec<Column>> {
        None
    }
}

/// What a column reference reads.
#[derive(Debug, Clone)]
pub enum Resolved {
    /// A column of the relation `relation` of scope `scope`.
    Column {
        scope: usize,
        relation: usize,
        column: Column,
    },
    /// An output alias of the scope (`ORDER BY total`).
    Alias { scope: usize, output: usize },
    /// Not found; `complete` when every relation it could be in is known
    /// in full, so it is surely not there.
    Unknown { complete: bool },
}

/// How deeply columns are followed through CTEs and subqueries.
const MAX_FOLLOW: usize = 16;

pub fn build(tree: &Node) -> Model {
    let mut builder = Builder::default();
    let cx = Cx::default();
    builder.node(tree, 0, &cx);
    builder.model
}

#[derive(Debug, Clone, Default)]
struct Cx {
    scope: Option<usize>,
    /// CTEs visible here, innermost last.
    ctes: Vec<usize>,
    after_select: bool,
}

#[derive(Default)]
struct Builder {
    model: Model,
}

/// The children of `node` with where each starts.
fn children(node: &Node, start: usize) -> impl Iterator<Item = (&Element, usize)> {
    let mut at = start;
    node.children().iter().map(move |child| {
        let here = at;
        at += child.len();
        (child, here)
    })
}

fn child_nodes(node: &Node, start: usize) -> impl Iterator<Item = (&Node, usize)> {
    children(node, start).filter_map(|(child, at)| match child {
        Element::Node(n) => Some((&**n, at)),
        Element::Token(_) => None,
    })
}

/// The range of `node` without trivia at its edges.
pub fn trimmed(node: &Node, start: usize) -> Range<usize> {
    let tokens = node.tokens(start);
    let first = tokens.iter().find(|t| !t.item.kind.is_trivia());
    let last = tokens.iter().rev().find(|t| !t.item.kind.is_trivia());
    match (first, last) {
        (Some(first), Some(last)) => first.start..last.start + last.item.len(),
        _ => start..start,
    }
}

/// The names of a `NAME`, `OBJECT_NAME` or `COLUMN_REF` node, in order.
pub fn names(node: &Node, start: usize) -> Vec<Name> {
    let mut out = Vec::new();
    let mut after_dot = false;
    for token in node.tokens(start) {
        let kind = token.item.kind;
        if matches!(
            kind,
            IDENT | SyntaxKind::QUOTED_NAME | FUNCTION_NAME | TYPE_WORD | KEYWORD
        ) {
            out.push(name_of(&token.item.text, token.start, kind == SyntaxKind::QUOTED_NAME));
            after_dot = false;
        } else if kind == DOT {
            // T-SQL's `db..t`: the part left out, as an empty name.
            if after_dot {
                out.push(name_of("", token.start, false));
            }
            after_dot = true;
        }
    }
    out
}

pub fn name_of(text: &str, start: usize, quoted: bool) -> Name {
    Name {
        text: if quoted { unquote(text) } else { text.to_string() },
        range: start..start + text.len(),
        quoted,
    }
}

/// A quoted name's text: `"a""b"` is `a"b`, `` `x` `` is `x`, `[x]` is `x`.
pub fn unquote(text: &str) -> String {
    let Some(first) = text.chars().next() else {
        return String::new();
    };
    // A piece of a quoted path may lack its opening or closing quote:
    // BigQuery's `` `project.dataset.table` `` is read as three names.
    let quote = if matches!(first, '"' | '`' | '[') {
        Some(first)
    } else {
        text.chars().last().filter(|c| matches!(c, '"' | '`' | ']'))
    };
    let Some(quote) = quote else {
        return text.to_string();
    };
    let open = if quote == ']' { '[' } else { quote };
    let close = if open == '[' { ']' } else { open };
    let inner = text.strip_prefix(open).unwrap_or(text);
    let inner = inner.strip_suffix(close).unwrap_or(inner);
    let doubled: String = [close, close].iter().collect();
    inner.replace(&doubled, &close.to_string())
}

impl Builder {
    fn node(&mut self, node: &Node, start: usize, cx: &Cx) {
        match node.kind {
            QUERY => {
                self.query(node, start, cx);
            }
            INSERT_STMT | UPDATE_STMT | DELETE_STMT | MERGE_STMT | CREATE_INDEX => self.statement(node, start, cx),
            COLUMN_REF => self.column_use(node, start, cx, false),
            TABLE_REF => {
                // A table named outside `FROM` (`ALTER TABLE t`, `TRUNCATE t`,
                // `REFERENCES t`): no scope reads it.
                let relation = self.relation(node, start, cx, None);
                if let Some(relation) = relation {
                    self.table_use(&relation, None);
                }
            }
            OVER_CLAUSE | WINDOW_SPEC => {
                for (child, at) in child_nodes(node, start) {
                    if child.kind == NAME {
                        self.model.windows.push(WindowUse {
                            name: names(child, at).remove(0),
                            scope: cx.scope,
                        });
                    } else {
                        self.node(child, at, cx);
                    }
                }
            }
            ORDER_BY_CLAUSE | GROUP_BY_CLAUSE | HAVING_CLAUSE | QUALIFY_CLAUSE => {
                let inner = Cx {
                    after_select: true,
                    ..cx.clone()
                };
                for (child, at) in child_nodes(node, start) {
                    self.node(child, at, &inner);
                }
            }
            CREATE_TABLE | CREATE_VIEW => {
                self.created(node, start);
                for (child, at) in child_nodes(node, start) {
                    self.node(child, at, cx);
                }
            }
            INTO_CLAUSE => {
                // `SELECT ... INTO new_table` (PostgreSQL) creates a table.
                for (child, at) in child_nodes(node, start) {
                    if child.kind == OBJECT_NAME {
                        self.model.created.push((names(child, at), Vec::new()));
                    }
                }
            }
            BINARY_EXPR | LAMBDA | ARRAY_EXPR => {
                self.bound_names(node, start);
                for (child, at) in child_nodes(node, start) {
                    self.node(child, at, cx);
                }
            }
            _ => {
                for (child, at) in child_nodes(node, start) {
                    self.node(child, at, cx);
                }
            }
        }
    }

    fn column_use(&mut self, node: &Node, start: usize, cx: &Cx, target_only: bool) {
        let parts = names(node, start);
        if parts.is_empty() {
            return;
        }
        self.model.columns.push(ColumnUse {
            parts,
            scope: cx.scope,
            range: trimmed(node, start),
            target_only,
            after_select: cx.after_select,
        });
    }

    /// A query: its CTEs, its bodies, its `ORDER BY` and `LIMIT`.
    fn query(&mut self, node: &Node, start: usize, cx: &Cx) -> usize {
        let id = self.model.queries.len();
        self.model.queries.push(Query {
            range: trimmed(node, start),
            first: None,
            values: None,
            inner: None,
        });
        let mut cx = Cx {
            after_select: false,
            ..cx.clone()
        };
        for (child, at) in child_nodes(node, start) {
            match child.kind {
                WITH_CLAUSE => {
                    // ClickHouse's `WITH expr AS name` names a value for the
                    // whole query, never a column of a table.
                    let range = self.model.queries[id].range.clone();
                    for name in self.with_clause(child, at, &mut cx) {
                        self.model.bound.push((range.clone(), name));
                    }
                }
                SELECT_CORE | SET_OP | SUBQUERY | VALUES_CLAUSE => self.body(child, at, &cx, id),
                _ => {
                    // `ORDER BY` and `LIMIT` read the first body's columns.
                    let first = self.model.queries[id].first;
                    let tail = Cx {
                        scope: first.or(cx.scope),
                        ..cx.clone()
                    };
                    self.node(child, at, &tail);
                }
            }
        }
        id
    }

    /// The CTEs of a `WITH` clause, and the names its items give values
    /// (ClickHouse's `WITH 1 AS x`), which are returned.
    fn with_clause(&mut self, node: &Node, start: usize, cx: &mut Cx) -> Vec<Name> {
        let mut values = Vec::new();
        let recursive = node
            .children()
            .iter()
            .any(|c| matches!(c, Element::Token(t) if t.text.eq_ignore_ascii_case("RECURSIVE")));
        for (cte, at) in child_nodes(node, start) {
            if cte.kind == WITH_VALUE {
                let inner = Cx {
                    after_select: false,
                    ..cx.clone()
                };
                for (part, part_at) in child_nodes(cte, at) {
                    match part.kind {
                        ALIAS => values.extend(
                            child_nodes(part, part_at)
                                .filter(|(n, _)| n.kind == NAME)
                                .flat_map(|(n, n_at)| names(n, n_at)),
                        ),
                        _ => self.node(part, part_at, &inner),
                    }
                }
                continue;
            }
            if cte.kind != CTE {
                continue;
            }
            let id = self.model.ctes.len();
            let mut name = None;
            let mut columns = Vec::new();
            let mut body = None;
            for (part, part_at) in child_nodes(cte, at) {
                match part.kind {
                    NAME if name.is_none() => name = names(part, part_at).into_iter().next(),
                    COLUMN_LIST => columns = names(part, part_at),
                    SUBQUERY => body = Some((part, part_at)),
                    _ => {}
                }
            }
            let Some(name) = name else { continue };
            self.model.ctes.push(Cte {
                name,
                columns,
                query: None,
                range: trimmed(cte, at),
            });
            if recursive {
                cx.ctes.push(id);
            }
            if let Some((subquery, sub_at)) = body {
                let inner = Cx {
                    scope: None,
                    ctes: cx.ctes.clone(),
                    after_select: false,
                };
                let query = self.subquery(subquery, sub_at, &inner);
                self.model.ctes[id].query = query;
            }
            if !recursive {
                cx.ctes.push(id);
            }
        }
        values
    }

    /// The query inside a `SUBQUERY` node.
    fn subquery(&mut self, node: &Node, start: usize, cx: &Cx) -> Option<usize> {
        let mut found = None;
        for (child, at) in child_nodes(node, start) {
            match child.kind {
                QUERY => found = Some(self.query(child, at, cx)),
                _ => self.node(child, at, cx),
            }
        }
        found
    }

    /// One body of a query; the first one sets the query's columns.
    fn body(&mut self, node: &Node, start: usize, cx: &Cx, query: usize) {
        match node.kind {
            SELECT_CORE => {
                let scope = self.core(node, start, cx);
                if self.model.queries[query].first.is_none() && self.model.queries[query].values.is_none() {
                    self.model.queries[query].first = Some(scope);
                }
            }
            SET_OP => {
                for (child, at) in child_nodes(node, start) {
                    if matches!(child.kind, SELECT_CORE | SET_OP | SUBQUERY | VALUES_CLAUSE) {
                        self.body(child, at, cx, query);
                    } else {
                        self.node(child, at, cx);
                    }
                }
            }
            SUBQUERY => {
                let inner = self.subquery(node, start, cx);
                let q = &mut self.model.queries[query];
                if q.first.is_none() && q.values.is_none() && q.inner.is_none() {
                    q.inner = inner;
                }
            }
            _ => {
                // VALUES: as many columns as its first row.
                let width = child_nodes(node, start)
                    .next()
                    .map(|(row, _)| match row.kind {
                        ROW_EXPR => child_nodes(row, 0).count(),
                        _ => 1,
                    })
                    .unwrap_or(0);
                let q = &mut self.model.queries[query];
                if q.first.is_none() && q.values.is_none() && q.inner.is_none() {
                    q.values = Some(width);
                }
                self.node(node, start, cx);
            }
        }
    }

    /// A `SELECT`: a scope with the relations of its `FROM`.
    fn core(&mut self, node: &Node, start: usize, cx: &Cx) -> usize {
        let id = self.new_scope(node, start, SELECT_CORE, cx.scope);
        let inner = Cx {
            scope: Some(id),
            after_select: false,
            ..cx.clone()
        };
        // Pipe syntax joins in later steps: every `FROM_CLAUSE` adds tables.
        for (from, at) in child_nodes(node, start).filter(|(c, _)| c.kind == FROM_CLAUSE) {
            self.from(from, at, id, cx);
        }
        // `TABLE t` stands for `SELECT * FROM t`.
        if let Some((table, at)) = child_nodes(node, start).find(|(c, _)| c.kind == TABLE_REF) {
            if let Some(relation) = self.relation(table, at, cx, Some(id)) {
                self.add_relation(id, relation);
            }
            self.model.scopes[id].outputs.push(Output {
                name: None,
                aliased: false,
                expr: trimmed(table, at),
                star: Some(Vec::new()),
                column: None,
                function: None,
            });
        }
        for (child, at) in child_nodes(node, start) {
            match child.kind {
                FROM_CLAUSE | TABLE_REF => {}
                SELECT_CLAUSE => self.select_clause(child, at, &inner, id),
                WINDOW_CLAUSE => {
                    for (def, def_at) in child_nodes(child, at) {
                        for (part, part_at) in child_nodes(def, def_at) {
                            if part.kind == NAME {
                                let name = names(part, part_at).remove(0);
                                self.model.scopes[id].windows.push(name);
                            } else {
                                self.node(part, part_at, &inner);
                            }
                        }
                    }
                }
                _ => self.node(child, at, &inner),
            }
        }
        id
    }

    fn new_scope(&mut self, node: &Node, start: usize, kind: SyntaxKind, parent: Option<usize>) -> usize {
        self.model.scopes.push(Scope {
            kind,
            range: trimmed(node, start),
            parent,
            relations: Vec::new(),
            outputs: Vec::new(),
            windows: Vec::new(),
        });
        self.model.scopes.len() - 1
    }

    fn select_clause(&mut self, node: &Node, start: usize, cx: &Cx, scope: usize) {
        for (item, at) in child_nodes(node, start) {
            if item.kind != SELECT_ITEM {
                self.node(item, at, cx);
                continue;
            }
            let output = self.output(item, at, cx);
            self.model.scopes[scope].outputs.push(output);
        }
    }

    /// One select item: what it puts out, and the names it reads.
    fn output(&mut self, item: &Node, start: usize, cx: &Cx) -> Output {
        let mut output = Output {
            name: None,
            aliased: false,
            expr: trimmed(item, start),
            star: None,
            column: None,
            function: None,
        };
        for (child, at) in child_nodes(item, start) {
            match child.kind {
                ALIAS => {
                    if let Some((name, name_at)) = child_nodes(child, at).find(|(n, _)| n.kind == NAME) {
                        output.name = names(name, name_at).into_iter().next();
                        output.aliased = true;
                    }
                }
                STAR => {
                    output.expr = trimmed(child, at);
                    let qualifier = child_nodes(child, at)
                        .find(|(n, _)| n.kind == OBJECT_NAME)
                        .map(|(n, n_at)| names(n, n_at))
                        .unwrap_or_default();
                    output.star = Some(qualifier);
                    self.node(child, at, cx);
                }
                _ => {
                    output.expr = trimmed(child, at);
                    if !output.aliased {
                        output.name = derived_name(child, at);
                    }
                    if child.kind == COLUMN_REF {
                        output.column = Some(names(child, at));
                    }
                    if child.kind == CALL_EXPR {
                        output.function = function_name(child, at);
                    }
                    self.node(child, at, cx);
                }
            }
        }
        output
    }

    /// The relations of a `FROM` clause, added to `scope`. `cx` is the
    /// context the scope stands in; a subquery in `FROM` sees only that,
    /// unless it is `LATERAL`.
    fn from(&mut self, node: &Node, start: usize, scope: usize, cx: &Cx) {
        for (child, at) in child_nodes(node, start) {
            match child.kind {
                TABLE_REF => {
                    if let Some(relation) = self.relation(child, at, cx, Some(scope)) {
                        self.add_relation(scope, relation);
                    }
                }
                JOIN_EXPR => self.from(child, at, scope, cx),
                JOIN_CLAUSE => {
                    for (part, part_at) in child_nodes(child, at) {
                        match part.kind {
                            TABLE_REF => {
                                if let Some(relation) = self.relation(part, part_at, cx, Some(scope)) {
                                    self.add_relation(scope, relation);
                                }
                            }
                            JOIN_CONDITION => {
                                let inner = Cx {
                                    scope: Some(scope),
                                    after_select: false,
                                    ..cx.clone()
                                };
                                // `USING (a)` names a column of both sides.
                                for (cond, cond_at) in child_nodes(part, part_at) {
                                    if cond.kind != COLUMN_LIST {
                                        self.node(cond, cond_at, &inner);
                                    }
                                }
                            }
                            _ => self.from(part, part_at, scope, cx),
                        }
                    }
                }
                _ => {
                    let inner = Cx {
                        scope: Some(scope),
                        ..cx.clone()
                    };
                    self.node(child, at, &inner);
                }
            }
        }
    }

    fn add_relation(&mut self, scope: usize, relation: Relation) {
        self.table_use(&relation, Some(scope));
        self.model.scopes[scope].relations.push(relation);
    }

    fn table_use(&mut self, relation: &Relation, scope: Option<usize>) {
        if relation.table.is_empty() {
            return;
        }
        let cte = match relation.source {
            Source::Cte(id) => Some(id),
            _ => None,
        };
        self.model.tables.push(TableUse {
            path: relation.table.clone(),
            cte,
            scope,
        });
    }

    /// The relation a `TABLE_REF` stands for. `scope` is the scope whose
    /// `FROM` holds it, which a `LATERAL` subquery or table function sees.
    fn relation(&mut self, node: &Node, start: usize, cx: &Cx, scope: Option<usize>) -> Option<Relation> {
        let lateral = node
            .children()
            .iter()
            .any(|c| matches!(c, Element::Token(t) if t.text.eq_ignore_ascii_case("LATERAL")));
        let mut relation = Relation {
            alias: None,
            table: Vec::new(),
            source: Source::Other,
            range: trimmed(node, start),
            column_aliases: Vec::new(),
            target: false,
            reshaped: false,
        };
        let seeing = Cx {
            scope: if lateral { scope } else { cx.scope },
            after_select: false,
            ..cx.clone()
        };
        for (child, at) in child_nodes(node, start) {
            match child.kind {
                OBJECT_NAME => {
                    let path = names(child, at);
                    relation.source = match path.as_slice() {
                        [single] => match self.visible_cte(cx, &single.text) {
                            Some(id) => Source::Cte(id),
                            None => Source::Table(vec![single.text.clone()]),
                        },
                        _ => Source::Table(path.iter().map(|n| n.text.clone()).collect()),
                    };
                    relation.table = path;
                }
                SUBQUERY => {
                    if let Some(query) = self.subquery(child, at, &seeing) {
                        relation.source = Source::Query(query);
                    }
                }
                CALL_EXPR => {
                    // A table function's arguments may name the tables
                    // before it (`LATERAL` or not, as most engines allow).
                    let args = Cx {
                        scope: scope.or(cx.scope),
                        ..cx.clone()
                    };
                    self.node(child, at, &args);
                }
                JOIN_EXPR => {
                    // `(a JOIN b ON ...)`: its tables belong to the scope.
                    if let Some(scope) = scope {
                        self.from(child, at, scope, cx);
                    }
                    return None;
                }
                ALIAS => {
                    for (part, part_at) in child_nodes(child, at) {
                        match part.kind {
                            NAME => relation.alias = names(part, part_at).into_iter().next(),
                            // Several column lists (BigQuery's `AS x WITH
                            // OFFSET AS i`) add up.
                            COLUMN_LIST => relation.column_aliases.extend(names(part, part_at)),
                            _ => {}
                        }
                    }
                }
                DIALECT_CLAUSE => {
                    // A suffix that reshapes the rows (`PIVOT (...)`): its
                    // names read the table's columns, in the scope whose
                    // `FROM` holds it.
                    relation.reshaped = true;
                    let inside = Cx {
                        scope: scope.or(cx.scope),
                        after_select: false,
                        ..cx.clone()
                    };
                    self.node(child, at, &inside);
                }
                _ => self.node(child, at, &seeing),
            }
        }
        Some(relation)
    }

    fn visible_cte(&self, cx: &Cx, name: &str) -> Option<usize> {
        cx.ctes
            .iter()
            .rev()
            .copied()
            .find(|&id| self.model.ctes[id].name.is(name))
    }

    /// `INSERT`, `UPDATE`, `DELETE`, `MERGE` and `CREATE INDEX`: a scope
    /// holding the table written and the tables read.
    fn statement(&mut self, node: &Node, start: usize, cx: &Cx) {
        let mut cx = cx.clone();
        let id = self.new_scope(node, start, node.kind, cx.scope);
        let mut first_table = true;
        for (child, at) in child_nodes(node, start) {
            let inner = Cx {
                scope: Some(id),
                after_select: false,
                ..cx.clone()
            };
            match child.kind {
                WITH_CLAUSE => {
                    let range = trimmed(node, start);
                    for name in self.with_clause(child, at, &mut cx) {
                        self.model.bound.push((range.clone(), name));
                    }
                }
                TABLE_REF | JOIN_EXPR if node.kind != INSERT_STMT || first_table => {
                    let written = first_table;
                    first_table = false;
                    let before = self.model.scopes[id].relations.len();
                    if child.kind == TABLE_REF {
                        if let Some(relation) = self.relation(child, at, &cx, Some(id)) {
                            self.add_relation(id, relation);
                        }
                    } else {
                        self.from(child, at, id, &cx);
                    }
                    if written && let Some(relation) = self.model.scopes[id].relations.get_mut(before) {
                        relation.target = true;
                    }
                }
                FROM_CLAUSE => {
                    // `DELETE FROM t`: its first table is the one written.
                    let before = self.model.scopes[id].relations.len();
                    self.from(child, at, id, &cx);
                    if first_table && let Some(relation) = self.model.scopes[id].relations.get_mut(before) {
                        relation.target = true;
                    }
                    first_table = false;
                }
                USING_CLAUSE => {
                    for (part, part_at) in child_nodes(child, at) {
                        match part.kind {
                            TABLE_REF => {
                                if let Some(relation) = self.relation(part, part_at, &cx, Some(id)) {
                                    self.add_relation(id, relation);
                                }
                            }
                            JOIN_EXPR => self.from(part, part_at, id, &cx),
                            _ => self.node(part, part_at, &inner),
                        }
                    }
                }
                COLUMN_LIST => self.target_columns(child, at, &inner),
                SET_CLAUSE | ON_CONFLICT | MERGE_WHEN => self.assignments(child, at, &inner),
                RETURNING_CLAUSE => {
                    for (item, item_at) in child_nodes(child, at) {
                        if item.kind == SELECT_ITEM {
                            let output = self.output(item, item_at, &inner);
                            self.model.scopes[id].outputs.push(output);
                        }
                    }
                }
                // The query an `INSERT` reads stands apart from the table it
                // writes.
                QUERY => {
                    self.query(child, at, &cx);
                }
                _ => self.node(child, at, &inner),
            }
        }
    }

    /// `(a, b)` naming columns of the table written.
    fn target_columns(&mut self, node: &Node, start: usize, cx: &Cx) {
        for (child, at) in children(node, start) {
            match child {
                Element::Node(n) if n.kind == NAME => self.column_use(n, at, cx, true),
                Element::Node(n) => self.node(n, at, cx),
                Element::Token(_) => {}
            }
        }
    }

    fn assignments(&mut self, node: &Node, start: usize, cx: &Cx) {
        for (child, at) in child_nodes(node, start) {
            match child.kind {
                ASSIGNMENT => {
                    let mut first = true;
                    for (part, part_at) in child_nodes(child, at) {
                        if first && part.kind == COLUMN_REF {
                            self.column_use(part, part_at, cx, true);
                        } else if first && part.kind == COLUMN_LIST {
                            self.target_columns(part, part_at, cx);
                        } else {
                            self.node(part, part_at, cx);
                        }
                        first = false;
                    }
                }
                SET_CLAUSE => self.assignments(child, at, cx),
                COLUMN_LIST => self.target_columns(child, at, cx),
                _ => self.node(child, at, cx),
            }
        }
    }

    /// The parameters a lambda binds (`x -> ...`, `(a, b) -> ...`, `lambda
    /// x: ...`) and the variable of a list comprehension (`[... FOR x IN
    /// l]`), each over the whole expression.
    fn bound_names(&mut self, node: &Node, start: usize) {
        let range = trimmed(node, start);
        let mut bound = Vec::new();
        let elements: Vec<(&Element, usize)> = children(node, start).collect();
        match node.kind {
            BINARY_EXPR => {
                let arrow = elements
                    .iter()
                    .any(|(e, _)| matches!(e, Element::Token(t) if t.kind == OPERATOR && &*t.text == "->"));
                if let Some((Element::Node(first), at)) = elements.first()
                    && arrow
                {
                    match first.kind {
                        COLUMN_REF if names(first, *at).len() == 1 => bound.extend(names(first, *at)),
                        ROW_EXPR | PAREN_EXPR => {
                            for (part, part_at) in child_nodes(first, *at) {
                                if part.kind == COLUMN_REF {
                                    bound.extend(names(part, part_at));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            LAMBDA => {
                for token in node.tokens(start) {
                    if token.item.kind == IDENT && !token.item.text.eq_ignore_ascii_case("lambda") {
                        bound.push(name_of(&token.item.text, token.start, false));
                    }
                    if token.item.kind == OPERATOR && &*token.item.text == ":" {
                        break;
                    }
                }
            }
            _ => {
                // `FOR x IN l`, and SQL++'s `ANY x IN l, y IN m SATISFIES`
                // and `ARRAY ... FOR x IN l, y IN m END`: each name after
                // the opening word or a comma of its list is bound.
                let mut after_for = false;
                let mut in_list = false;
                for (element, at) in &elements {
                    match element {
                        Element::Token(t)
                            if ["FOR", "ANY", "EVERY", "SOME"]
                                .iter()
                                .any(|w| t.text.eq_ignore_ascii_case(w)) =>
                        {
                            after_for = true;
                        }
                        Element::Token(t)
                            if ["WHEN", "SATISFIES", "END", "IF"]
                                .iter()
                                .any(|w| t.text.eq_ignore_ascii_case(w)) =>
                        {
                            in_list = false;
                        }
                        Element::Token(t) if t.kind == COMMA && in_list => after_for = true,
                        Element::Node(n) if after_for && n.kind == COLUMN_REF => {
                            bound.extend(names(n, *at));
                            after_for = false;
                            in_list = true;
                        }
                        _ => {}
                    }
                }
            }
        }
        for name in bound {
            self.model.bound.push((range.clone(), name));
        }
    }

    /// A `CREATE TABLE` or `CREATE VIEW`: the name it makes and its columns.
    fn created(&mut self, node: &Node, start: usize) {
        let mut name = Vec::new();
        let mut columns = Vec::new();
        for (child, at) in child_nodes(node, start) {
            match child.kind {
                OBJECT_NAME if name.is_empty() => name = names(child, at),
                TABLE_ELEMENTS => {
                    for (element, element_at) in child_nodes(child, at) {
                        if element.kind == COLUMN_DEF
                            && let Some((column, column_at)) =
                                child_nodes(element, element_at).find(|(n, _)| n.kind == NAME)
                        {
                            columns.extend(names(column, column_at));
                        }
                    }
                }
                COLUMN_LIST => columns = names(child, at),
                _ => {}
            }
        }
        if !name.is_empty() {
            self.model.created.push((name, columns));
        }
    }
}

/// The name a select item's column gets without an alias: a column's own
/// name, a function's name, or the name of what a cast converts.
fn derived_name(node: &Node, start: usize) -> Option<Name> {
    match node.kind {
        COLUMN_REF => names(node, start).pop(),
        CALL_EXPR => {
            let (callee, at) = child_nodes(node, start).find(|(n, _)| n.kind == OBJECT_NAME)?;
            names(callee, at).pop()
        }
        CAST_EXPR => {
            let (args, at) = child_nodes(node, start).find(|(n, _)| n.kind == ARG_LIST)?;
            let (inner, inner_at) = child_nodes(args, at).next()?;
            derived_name(inner, inner_at)
        }
        POSTFIX_EXPR => {
            let (inner, inner_at) = child_nodes(node, start).next()?;
            derived_name(inner, inner_at)
        }
        _ => None,
    }
}

fn function_name(node: &Node, start: usize) -> Option<String> {
    let (callee, at) = child_nodes(node, start).find(|(n, _)| n.kind == OBJECT_NAME)?;
    names(callee, at).pop().map(|n| n.text)
}

// ---------------------------------------------------------------------------
// Questions
// ---------------------------------------------------------------------------

impl Model {
    /// The innermost scope holding `offset`.
    pub fn scope_at(&self, offset: usize) -> Option<usize> {
        self.scopes
            .iter()
            .enumerate()
            .filter(|(_, s)| s.range.start <= offset && offset <= s.range.end)
            .min_by_key(|(_, s)| s.range.end - s.range.start)
            .map(|(id, _)| id)
    }

    /// The scopes a name at `scope` can see, innermost first.
    pub fn chain(&self, scope: Option<usize>) -> Vec<usize> {
        let mut out = Vec::new();
        let mut at = scope;
        while let Some(id) = at {
            if out.contains(&id) {
                break;
            }
            out.push(id);
            at = self.scopes[id].parent;
        }
        out
    }

    /// The relation called `name` (by alias, or by table name when it has
    /// none) visible from `scope`.
    pub fn relation_named(&self, scope: Option<usize>, name: &str) -> Option<(usize, usize)> {
        for id in self.chain(scope) {
            let relations = &self.scopes[id].relations;
            if let Some(at) = relations
                .iter()
                .position(|r| r.alias.as_ref().is_some_and(|a| a.is(name)))
            {
                return Some((id, at));
            }
            if let Some(at) = relations
                .iter()
                .position(|r| r.alias.is_none() && r.table.last().is_some_and(|t| t.is(name)))
            {
                return Some((id, at));
            }
        }
        None
    }

    /// The columns of relation `relation` of `scope`.
    pub fn relation_columns(&self, scope: usize, relation: usize, catalog: &dyn Catalog) -> Columns {
        self.relation_columns_at(&self.scopes[scope].relations[relation], catalog, 0)
    }

    fn relation_columns_at(&self, relation: &Relation, catalog: &dyn Catalog, depth: usize) -> Columns {
        let mut columns = match &relation.source {
            Source::Table(path) => match catalog.columns(path) {
                Some(list) => Columns {
                    list,
                    complete: !relation.reshaped,
                },
                None => Columns::default(),
            },
            Source::Cte(id) => self.cte_columns_at(*id, catalog, depth + 1),
            Source::Query(id) => self.query_columns_at(*id, catalog, depth + 1),
            Source::Values(width) => Columns {
                list: (1..=*width)
                    .map(|i| Column {
                        name: format!("column{i}"),
                        detail: String::new(),
                        def: None,
                    })
                    .collect(),
                complete: true,
            },
            Source::Other => Columns::default(),
        };
        // `AS t(a, b)` renames the first columns.
        for (i, alias) in relation.column_aliases.iter().enumerate() {
            match columns.list.get_mut(i) {
                Some(column) => {
                    column.name = alias.text.clone();
                    column.def = Some(alias.range.clone());
                }
                None => columns.list.push(Column {
                    name: alias.text.clone(),
                    detail: String::new(),
                    def: Some(alias.range.clone()),
                }),
            }
        }
        columns
    }

    pub fn cte_columns(&self, cte: usize, catalog: &dyn Catalog) -> Columns {
        self.cte_columns_at(cte, catalog, 0)
    }

    fn cte_columns_at(&self, cte: usize, catalog: &dyn Catalog, depth: usize) -> Columns {
        let cte = &self.ctes[cte];
        if !cte.columns.is_empty() {
            return Columns {
                list: cte
                    .columns
                    .iter()
                    .map(|name| Column {
                        name: name.text.clone(),
                        detail: String::new(),
                        def: Some(name.range.clone()),
                    })
                    .collect(),
                complete: true,
            };
        }
        match cte.query {
            Some(query) if depth < MAX_FOLLOW => self.query_columns_at(query, catalog, depth + 1),
            _ => Columns::default(),
        }
    }

    pub fn query_columns(&self, query: usize, catalog: &dyn Catalog) -> Columns {
        self.query_columns_at(query, catalog, 0)
    }

    fn query_columns_at(&self, query: usize, catalog: &dyn Catalog, depth: usize) -> Columns {
        if depth >= MAX_FOLLOW {
            return Columns::default();
        }
        let q = &self.queries[query];
        if let Some(width) = q.values {
            return Columns {
                list: (1..=width)
                    .map(|i| Column {
                        name: format!("column{i}"),
                        detail: String::new(),
                        def: None,
                    })
                    .collect(),
                complete: true,
            };
        }
        if let Some(inner) = q.inner {
            return self.query_columns_at(inner, catalog, depth + 1);
        }
        let Some(scope) = q.first else {
            return Columns::default();
        };
        self.output_columns_at(scope, catalog, depth)
    }

    /// The columns a scope puts out, with `*` expanded where its tables'
    /// columns are known.
    pub fn output_columns(&self, scope: usize, catalog: &dyn Catalog) -> Columns {
        self.output_columns_at(scope, catalog, 0)
    }

    fn output_columns_at(&self, scope: usize, catalog: &dyn Catalog, depth: usize) -> Columns {
        let mut out = Columns {
            list: Vec::new(),
            complete: true,
        };
        for output in &self.scopes[scope].outputs {
            match &output.star {
                Some(qualifier) => {
                    let expanded = self.star_columns_at(scope, qualifier, catalog, depth + 1);
                    out.complete &= expanded.complete;
                    out.list.extend(expanded.list);
                }
                None => match &output.name {
                    Some(name) => {
                        let detail = output
                            .column
                            .as_ref()
                            .and_then(|parts| self.column_detail(scope, parts, catalog, depth + 1))
                            .unwrap_or_default();
                        out.list.push(Column {
                            name: name.text.clone(),
                            detail,
                            def: Some(name.range.clone()),
                        });
                    }
                    None => out.complete = false,
                },
            }
        }
        out
    }

    /// What `*` (empty `qualifier`) or `t.*` stands for in `scope`.
    pub fn star_columns(&self, scope: usize, qualifier: &[Name], catalog: &dyn Catalog) -> Columns {
        self.star_columns_at(scope, qualifier, catalog, 0)
    }

    fn star_columns_at(&self, scope: usize, qualifier: &[Name], catalog: &dyn Catalog, depth: usize) -> Columns {
        let mut out = Columns {
            list: Vec::new(),
            complete: true,
        };
        if depth >= MAX_FOLLOW {
            out.complete = false;
            return out;
        }
        let relations = &self.scopes[scope].relations;
        let chosen: Vec<&Relation> = match qualifier.last() {
            None => relations.iter().collect(),
            Some(name) => relations
                .iter()
                .filter(|r| r.name().is_some_and(|n| name.is(n)))
                .collect(),
        };
        if chosen.is_empty() {
            out.complete = false;
        }
        for relation in chosen {
            let columns = self.relation_columns_at(relation, catalog, depth + 1);
            out.complete &= columns.complete;
            out.list.extend(columns.list);
        }
        out
    }

    /// The type of the column `parts` names from `scope`, if known.
    fn column_detail(&self, scope: usize, parts: &[Name], catalog: &dyn Catalog, depth: usize) -> Option<String> {
        if depth >= MAX_FOLLOW {
            return None;
        }
        match self.resolve_at(Some(scope), parts, catalog, depth + 1) {
            Resolved::Column { column, .. } if !column.detail.is_empty() => Some(column.detail),
            _ => None,
        }
    }

    /// What the column reference `parts` at `scope` reads.
    pub fn resolve(&self, scope: Option<usize>, parts: &[Name], catalog: &dyn Catalog) -> Resolved {
        self.resolve_at(scope, parts, catalog, 0)
    }

    fn resolve_at(&self, scope: Option<usize>, parts: &[Name], catalog: &dyn Catalog, depth: usize) -> Resolved {
        let Some((column, qualifier)) = parts.split_last() else {
            return Resolved::Unknown { complete: false };
        };
        if !qualifier.is_empty() {
            let Some((at_scope, relation)) = self.relation_for(scope, qualifier) else {
                return Resolved::Unknown { complete: false };
            };
            let columns = self.relation_columns_at(&self.scopes[at_scope].relations[relation], catalog, depth);
            return match columns.list.into_iter().find(|c| column.is(&c.name)) {
                Some(found) => Resolved::Column {
                    scope: at_scope,
                    relation,
                    column: found,
                },
                None => Resolved::Unknown {
                    complete: columns.complete,
                },
            };
        }
        let mut complete = true;
        for id in self.chain(scope) {
            for (index, relation) in self.scopes[id].relations.iter().enumerate() {
                let columns = self.relation_columns_at(relation, catalog, depth);
                complete &= columns.complete;
                if let Some(found) = columns.list.into_iter().find(|c| column.is(&c.name)) {
                    return Resolved::Column {
                        scope: id,
                        relation: index,
                        column: found,
                    };
                }
            }
            // Output aliases: in `ORDER BY` and its kin, and in `WHERE` for
            // the dialects that allow it (SQLite, DuckDB), so never unknown.
            if let Some(output) = self.scopes[id]
                .outputs
                .iter()
                .position(|o| o.aliased && o.name.as_ref().is_some_and(|n| n.is(&column.text)))
            {
                return Resolved::Alias { scope: id, output };
            }
        }
        Resolved::Unknown { complete }
    }

    /// The relation a qualifier (`o`, `sales.orders`) names.
    pub fn relation_for(&self, scope: Option<usize>, qualifier: &[Name]) -> Option<(usize, usize)> {
        match qualifier {
            [single] => self.relation_named(scope, &single.text),
            _ => {
                // `schema.table.column`: a relation whose table path ends so.
                for id in self.chain(scope) {
                    if let Some(at) = self.scopes[id].relations.iter().position(|r| {
                        r.alias.is_none()
                            && r.table.len() >= qualifier.len()
                            && r.table[r.table.len() - qualifier.len()..]
                                .iter()
                                .zip(qualifier)
                                .all(|(a, b)| a.is(&b.text))
                    }) {
                        return Some((id, at));
                    }
                }
                None
            }
        }
    }

    /// The CTE whose name is defined at, or used as a table at, `offset`.
    pub fn cte_at(&self, offset: usize) -> Option<usize> {
        if let Some(id) = self.ctes.iter().position(|c| contains(&c.name.range, offset)) {
            return Some(id);
        }
        self.tables
            .iter()
            .find(|t| t.cte.is_some() && t.path.last().is_some_and(|n| contains(&n.range, offset)))
            .and_then(|t| t.cte)
    }
}

/// Whether `offset` is in `range` or right at its end (a cursor just past
/// a name is on it).
pub fn contains(range: &Range<usize>, offset: usize) -> bool {
    range.start <= offset && offset <= range.end
}
