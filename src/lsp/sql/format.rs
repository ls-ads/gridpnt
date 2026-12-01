//! The SQL formatter. (EDIT-005, D-052)
//!
//! Style, the same for every dialect but for keyword case and quoting:
//!
//! - keywords in the profile's case (upper for every family of this
//!   wave); names, functions, types and literals exactly as written;
//! - one clause per line: `SELECT`, `FROM`, each join, `WHERE`, `GROUP BY`,
//!   `HAVING`, `WINDOW`, `QUALIFY`, `ORDER BY`, `LIMIT`, `OFFSET`, `FETCH`,
//!   each set operator, and the parts of `INSERT`, `UPDATE`, `DELETE` and
//!   `MERGE`;
//! - a list (select items, `GROUP BY`, `ORDER BY`, `SET`, `VALUES`) stays on
//!   its clause's line when it fits in 100 columns, else one item a line,
//!   indented four spaces; a long `WHERE` breaks before its `AND`s and
//!   `OR`s;
//! - a CTE's query is indented under `name AS (`; another subquery stays
//!   inline when it fits, else is indented under its `(`;
//! - a `CREATE TABLE` lists one column or constraint a line;
//! - comments stay where they were: on a line of their own, or after the
//!   code they followed.
//!
//! Only statements that parsed without an error and whose shape the
//! grammar knows are formatted; others (`GRANT`, `VACUUM`, ...) are left
//! exactly as written. Formatting never changes a token other than a
//! keyword's case, and formatting its own output changes nothing.

use std::ops::Range;

use super::profile::{Case, Profile};
use super::service::statements;
use super::syntax::*;
use crate::lsp::service::{Edit, Query};
use crate::lsp::syntax::{Element, Node, SyntaxKind, Token};

/// The column a line should not pass, where a choice is left.
const WIDTH: usize = 100;
const INDENT: &str = "    ";

pub fn format(profile: &'static Profile, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
    let mut edits = Vec::new();
    for statement in statements(q) {
        if let Some(range) = &range
            && (statement.end() < range.start || statement.start > range.end)
        {
            continue;
        }
        if !statement.errors.is_empty() || !formattable(statement.tree) {
            continue;
        }
        let text = format_statement(profile, statement.tree);
        if text != statement.text {
            edits.push(Edit {
                range: statement.start..statement.end(),
                new_text: text,
            });
        }
    }
    edits
}

/// Whether the statement has a shape the formatter knows.
fn formattable(tree: &Node) -> bool {
    let Some(statement) = super::syntax::nodes(tree).find(|n| is_statement(n.kind)) else {
        return false;
    };
    match statement.kind {
        QUERY | INSERT_STMT | UPDATE_STMT | DELETE_STMT | MERGE_STMT | CREATE_TABLE | CREATE_VIEW | CREATE_INDEX => {
            true
        }
        EXPLAIN_STMT => {
            super::syntax::nodes(statement).any(|n| matches!(n.kind, QUERY | INSERT_STMT | UPDATE_STMT | DELETE_STMT))
        }
        _ => false,
    }
}

/// The text of one statement, formatted.
pub fn format_statement(profile: &'static Profile, tree: &Node) -> String {
    let mut f = Fmt::new(profile, false);
    f.node(tree);
    f.finish()
}

#[derive(Debug, Clone, Default)]
struct Prev {
    kind: Option<SyntaxKind>,
    text: String,
    /// A unary operator: nothing goes between it and its operand.
    unary: bool,
    /// Part of a type name (`ARRAY<INT64>`), after which a literal's `[`
    /// or `(` follows without a space.
    in_type: bool,
}

struct Fmt {
    profile: &'static Profile,
    out: String,
    indent: usize,
    /// Everything on one line (measuring, or a subquery that fits).
    flat: bool,
    prev: Prev,
    /// A line comment was written: the next token starts a new line.
    break_pending: bool,
    /// The whitespace before the next token held a line break.
    saw_newline: bool,
}

impl Fmt {
    fn new(profile: &'static Profile, flat: bool) -> Self {
        Fmt {
            profile,
            out: String::new(),
            indent: 0,
            flat,
            prev: Prev::default(),
            break_pending: false,
            saw_newline: false,
        }
    }

    fn finish(mut self) -> String {
        let trimmed = self.out.trim_end_matches([' ', '\n']).len();
        self.out.truncate(trimmed);
        if self.break_pending {
            // A statement ending in a line comment keeps its line break,
            // or whatever follows it would join the comment.
            self.out.push('\n');
        }
        self.out
    }

    fn column(&self) -> usize {
        let start = self.out.rfind('\n').map_or(0, |at| at + 1);
        self.out[start..].chars().count()
    }

    fn at_line_start(&self) -> bool {
        self.out[self.out.rfind('\n').map_or(0, |at| at + 1)..]
            .trim()
            .is_empty()
    }

    /// Start a new line at the current indent (a space in flat mode).
    fn newline(&mut self) {
        if self.flat && !self.break_pending {
            return;
        }
        let trimmed = self.out.trim_end_matches(' ').len();
        self.out.truncate(trimmed);
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
        for _ in 0..self.indent {
            self.out.push_str(INDENT);
        }
        self.break_pending = false;
        self.prev = Prev::default();
    }

    /// How `node` reads on one line, and whether it can (no line comment
    /// forces a break inside it).
    fn measure(&self, node: &Node) -> Option<String> {
        let mut f = Fmt::new(self.profile, true);
        f.prev = self.prev.clone();
        f.node(node);
        let text = f.out;
        (!text.contains('\n') && !f.break_pending).then_some(text)
    }

    fn fits(&self, node: &Node) -> bool {
        self.measure(node)
            .is_some_and(|text| self.column() + text.trim_start().chars().count() <= WIDTH)
    }

    // -- Tokens --------------------------------------------------------------

    fn token(&mut self, token: &Token, parent: SyntaxKind) {
        match token.kind {
            SyntaxKind::WHITESPACE => {
                self.saw_newline |= token.text.contains('\n');
                return;
            }
            SyntaxKind::LINE_COMMENT | SyntaxKind::BLOCK_COMMENT => {
                self.comment(token);
                return;
            }
            _ => {}
        }
        if self.break_pending {
            self.newline();
        }
        if !self.out.is_empty() && !self.out.ends_with(['\n', ' ']) && self.space_before(token, parent) {
            self.out.push(' ');
        }
        if self.out.ends_with(' ') && !self.space_before(token, parent) && !self.at_line_start() {
            self.out.pop();
        }
        let text = match token.kind {
            KEYWORD => match self.profile.style.keyword_case {
                Case::Upper => token.text.to_ascii_uppercase(),
                Case::Lower => token.text.to_ascii_lowercase(),
                Case::Preserve => token.text.to_string(),
            },
            _ => token.text.to_string(),
        };
        self.out.push_str(&text);
        self.saw_newline = false;
        self.prev = Prev {
            kind: Some(token.kind),
            text: token.text.to_string(),
            // A unary expression's own token is its operator; its operand
            // is a node.
            unary: parent == UNARY_EXPR && token.kind == OPERATOR,
            in_type: parent == TYPE,
        };
    }

    fn comment(&mut self, token: &Token) {
        let own_line = self.saw_newline || self.out.is_empty();
        if self.break_pending || (own_line && !self.out.is_empty()) {
            self.newline();
        } else if !self.out.is_empty() && !self.out.ends_with([' ', '\n']) {
            self.out.push(' ');
        }
        self.out.push_str(token.text.trim_end_matches(['\r', '\n']));
        self.saw_newline = false;
        if token.kind == SyntaxKind::LINE_COMMENT {
            self.break_pending = true;
        } else {
            self.prev = Prev {
                kind: Some(token.kind),
                text: String::new(),
                unary: false,
                in_type: false,
            };
        }
    }

    fn space_before(&self, token: &Token, parent: SyntaxKind) -> bool {
        let Some(prev_kind) = self.prev.kind else {
            return false;
        };
        let text = &*token.text;
        let prev = self.prev.text.as_str();
        // A type's own brackets, CQL's `frozen<map<text, int>>`: tight, but
        // `> >` stays apart where `>>` is an operator.
        if parent == TYPE && (matches!(text, "<" | ">") || prev == "<") {
            let shift = text == ">" && prev == ">" && self.profile.lexing.operators.contains(&">>");
            return shift;
        }
        // Two operators always keep a space: joined they could read as
        // another operator (`@` and `-5` as `@-`) or a comment (`- -5` as
        // `--5`).
        if prev_kind == OPERATOR && token.kind == OPERATOR {
            return true;
        }
        if self.prev.unary {
            return false;
        }
        if matches!(
            token.kind,
            COMMA | R_PAREN | R_BRACK | R_BRACE | DOT | SyntaxKind::SEPARATOR
        ) {
            return false;
        }
        if matches!(prev_kind, DOT | L_PAREN | L_BRACK | L_BRACE) {
            return false;
        }
        if text == "::" || prev == "::" {
            return false;
        }
        // A type's angle brackets: `ARRAY<STRUCT<a INT64>>`, `MAP<STRING, INT>`.
        if parent == TYPE && matches!(text, "<" | ">" | ">>") {
            return false;
        }
        if self.prev.in_type && matches!(prev, "<") {
            return false;
        }
        // `ARRAY<INT64>[1, 2]` and `STRUCT<a INT64>(1)`.
        if self.prev.in_type && matches!(prev, ">" | ">>") && matches!(token.kind, L_BRACK | L_PAREN) {
            return false;
        }
        if text == ":" || prev == ":" {
            // `a[1:2]` against `{'a': 1}`.
            return prev == ":" && parent == STRUCT_EXPR;
        }
        if token.kind == L_PAREN {
            return !(parent == ARG_LIST || matches!(prev_kind, FUNCTION_NAME | TYPE_WORD) || parent == TYPE);
        }
        if token.kind == L_BRACK {
            return matches!(prev_kind, OPERATOR | COMMA)
                || (prev_kind == KEYWORD && !prev.eq_ignore_ascii_case("ARRAY"));
        }
        true
    }

    // -- Nodes ---------------------------------------------------------------

    fn node(&mut self, node: &Node) {
        match node.kind {
            QUERY | SELECT_CORE | INSERT_STMT | UPDATE_STMT | DELETE_STMT | MERGE_STMT => self.clauses(node),
            SET_OP => self.set_op(node),
            WITH_CLAUSE => self.with(node),
            SELECT_CLAUSE | GROUP_BY_CLAUSE | ORDER_BY_CLAUSE | RETURNING_CLAUSE | SET_CLAUSE | VALUES_CLAUSE => {
                self.list(node)
            }
            FROM_CLAUSE | USING_CLAUSE => self.from(node),
            JOIN_EXPR => self.joins(node),
            WHERE_CLAUSE | HAVING_CLAUSE | QUALIFY_CLAUSE => self.condition(node),
            SUBQUERY => self.subquery(node, false),
            TABLE_ELEMENTS => self.elements(node),
            CREATE_VIEW => self.create_view(node),
            _ => self.inline(node),
        }
    }

    /// Every child in order on the current line.
    fn inline(&mut self, node: &Node) {
        for child in node.children() {
            match child {
                Element::Node(inner) => self.node(inner),
                Element::Token(token) => self.token(token, node.kind),
            }
        }
    }

    /// A query, a select or a DML statement: each clause on a line of its
    /// own, but the first (which goes where the statement or bracket put
    /// it), and whatever follows a `WITH` on a new line.
    fn clauses(&mut self, node: &Node) {
        let mut first = true;
        let mut after_with = false;
        for child in node.children() {
            let significant = match child {
                Element::Node(_) => true,
                Element::Token(token) => !token.kind.is_trivia(),
            };
            if significant && after_with {
                self.newline();
                after_with = false;
            }
            match child {
                Element::Node(inner) => {
                    if !first && is_line_start(inner.kind) {
                        self.newline();
                    }
                    self.node(inner);
                    after_with = inner.kind == WITH_CLAUSE;
                }
                Element::Token(token) => self.token(token, node.kind),
            }
            if significant {
                first = false;
            }
        }
    }

    /// Bodies with `UNION`, `INTERSECT` or `EXCEPT` on lines between them.
    fn set_op(&mut self, node: &Node) {
        let mut after_operator = false;
        for child in node.children() {
            match child {
                Element::Node(inner) => {
                    if after_operator {
                        self.newline();
                        after_operator = false;
                    }
                    self.node(inner);
                }
                Element::Token(token) if token.kind == KEYWORD => {
                    if !after_operator {
                        self.newline();
                    }
                    self.token(token, node.kind);
                    after_operator = true;
                }
                Element::Token(token) => self.token(token, node.kind),
            }
        }
    }

    /// `WITH name AS (` ... `), name AS (` ... `)`, each query indented.
    fn with(&mut self, node: &Node) {
        let mut first = true;
        for child in node.children() {
            match child {
                Element::Node(cte) if cte.kind == CTE => {
                    if !first {
                        self.newline();
                    }
                    first = false;
                    for part in cte.children() {
                        match part {
                            Element::Node(inner) if inner.kind == SUBQUERY => self.subquery(inner, true),
                            Element::Node(inner) => self.node(inner),
                            Element::Token(token) => self.token(token, cte.kind),
                        }
                    }
                }
                Element::Node(inner) => self.node(inner),
                Element::Token(token) => self.token(token, node.kind),
            }
        }
    }

    /// `( query )`: inline when it fits and `force` is not set, else the
    /// query indented on the lines under the `(`.
    fn subquery(&mut self, node: &Node, force: bool) {
        if !force && !self.flat && self.fits(node) {
            let was = self.flat;
            self.flat = true;
            self.inline(node);
            self.flat = was;
            return;
        }
        for child in node.children() {
            match child {
                Element::Token(token) if token.kind == L_PAREN => {
                    self.token(token, node.kind);
                    self.indent += 1;
                    self.newline();
                }
                Element::Token(token) if token.kind == R_PAREN => {
                    self.indent = self.indent.saturating_sub(1);
                    self.newline();
                    self.token(token, node.kind);
                }
                Element::Node(inner) => self.node(inner),
                Element::Token(token) => self.token(token, node.kind),
            }
        }
    }

    /// A clause of a keyword and comma-separated items: on one line when it
    /// fits, else the keyword and then one item a line.
    fn list(&mut self, node: &Node) {
        if self.flat || self.fits(node) {
            self.inline(node);
            return;
        }
        let mut leading = true;
        self.indent += 1;
        for child in node.children() {
            match child {
                Element::Token(token) if leading && token.kind == KEYWORD => self.token(token, node.kind),
                Element::Token(token) if token.kind == COMMA => self.token(token, node.kind),
                Element::Token(token) => self.token(token, node.kind),
                Element::Node(inner) => {
                    // `DISTINCT ON (...)` belongs with the keyword.
                    if leading && node.kind == SELECT_CLAUSE && inner.kind == PAREN_EXPR {
                        self.node(inner);
                        continue;
                    }
                    leading = false;
                    self.newline();
                    self.node(inner);
                }
            }
        }
        self.indent -= 1;
    }

    /// `FROM a, b` with each join on a line of its own.
    fn from(&mut self, node: &Node) {
        self.inline(node);
    }

    fn joins(&mut self, node: &Node) {
        for child in node.children() {
            match child {
                Element::Node(inner) if inner.kind == JOIN_CLAUSE => {
                    self.newline();
                    self.node(inner);
                }
                Element::Node(inner) => self.node(inner),
                Element::Token(token) => self.token(token, node.kind),
            }
        }
    }

    /// `WHERE condition`, broken before its top-level `AND`s and `OR`s
    /// when it does not fit.
    fn condition(&mut self, node: &Node) {
        if self.flat || self.fits(node) {
            self.inline(node);
            return;
        }
        for child in node.children() {
            match child {
                Element::Node(inner) if inner.kind == BINARY_EXPR && is_boolean_chain(inner) => {
                    self.indent += 1;
                    for part in inner.children() {
                        match part {
                            Element::Token(token) if token.kind == KEYWORD => {
                                self.newline();
                                self.token(token, inner.kind);
                            }
                            Element::Token(token) => self.token(token, inner.kind),
                            Element::Node(operand) => self.node(operand),
                        }
                    }
                    self.indent -= 1;
                }
                Element::Node(inner) => self.node(inner),
                Element::Token(token) => self.token(token, node.kind),
            }
        }
    }

    /// `CREATE TABLE t (` with one column or constraint a line `)`.
    fn elements(&mut self, node: &Node) {
        if self.flat {
            self.inline(node);
            return;
        }
        for child in node.children() {
            match child {
                Element::Token(token) if token.kind == L_PAREN => {
                    self.token(token, node.kind);
                    self.indent += 1;
                    self.newline();
                }
                Element::Token(token) if token.kind == R_PAREN => {
                    self.indent = self.indent.saturating_sub(1);
                    self.newline();
                    self.token(token, node.kind);
                }
                Element::Token(token) if token.kind == COMMA => {
                    self.token(token, node.kind);
                    self.newline();
                }
                Element::Node(inner) => self.node(inner),
                Element::Token(token) => self.token(token, node.kind),
            }
        }
    }

    /// `CREATE VIEW v AS` with its query on the lines below.
    fn create_view(&mut self, node: &Node) {
        for child in node.children() {
            match child {
                Element::Node(inner) if inner.kind == QUERY => {
                    self.newline();
                    self.node(inner);
                }
                Element::Node(inner) => self.node(inner),
                Element::Token(token) => self.token(token, node.kind),
            }
        }
    }
}

/// Clauses that start a line of their own.
fn is_line_start(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SELECT_CORE
            | SET_OP
            | SELECT_CLAUSE
            | FROM_CLAUSE
            | WHERE_CLAUSE
            | GROUP_BY_CLAUSE
            | HAVING_CLAUSE
            | WINDOW_CLAUSE
            | QUALIFY_CLAUSE
            | ORDER_BY_CLAUSE
            | LIMIT_CLAUSE
            | OFFSET_CLAUSE
            | FETCH_CLAUSE
            | LOCK_CLAUSE
            | INTO_CLAUSE
            | DIALECT_CLAUSE
            | SET_CLAUSE
            | USING_CLAUSE
            | RETURNING_CLAUSE
            | ON_CONFLICT
            | MERGE_WHEN
            | VALUES_CLAUSE
            | QUERY
            | JOIN_CONDITION
    )
}

/// Whether a binary expression joins its operands with `AND` or `OR`.
fn is_boolean_chain(node: &Node) -> bool {
    node.children().iter().any(|child| {
        matches!(child, Element::Token(t) if t.kind == KEYWORD && (t.text.eq_ignore_ascii_case("AND") || t.text.eq_ignore_ascii_case("OR")))
    })
}
