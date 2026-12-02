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
//! exactly as written. So is procedural code that `;`s cut into pieces:
//! every statement inside an open block, up to its `END`. A whole block (a
//! T-SQL `BEGIN ... END` or `IF` with no `;` inside) is laid out with its
//! statements indented four spaces. Formatting never changes a token other
//! than a keyword's case, and formatting its own output changes nothing.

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
    // The blocks open before each statement. A `;` cuts procedural code
    // into statements read one by one, and one inside a block is left as
    // it is written, indentation and all.
    let mut depth = 0;
    for statement in statements(q) {
        let inside = depth > 0;
        if statement.errors.is_empty() {
            depth = nest(profile, statement.tree, depth);
        }
        if let Some(range) = &range
            && (statement.end() < range.start || statement.start > range.end)
        {
            continue;
        }
        if inside || !statement.errors.is_empty() || !formattable(statement.tree) {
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

/// Whether the statement has a shape the formatter knows: every statement
/// of it, where a dialect (T-SQL) runs several with no `;` between.
fn formattable(tree: &Node) -> bool {
    let statements: Vec<&Node> = super::syntax::nodes(tree).filter(|n| is_statement(n.kind)).collect();
    match statements.as_slice() {
        [] => false,
        [only] => known(only, false),
        several => several.iter().all(|s| known(s, true)),
    }
}

/// Whether the formatter knows `statement`'s shape. Among several, or in a
/// block, the plain statements of procedural code are written out too.
fn known(statement: &Node, among_others: bool) -> bool {
    match statement.kind {
        QUERY | INSERT_STMT | UPDATE_STMT | DELETE_STMT | MERGE_STMT | CREATE_TABLE | CREATE_VIEW | CREATE_INDEX => {
            true
        }
        EXPLAIN_STMT => {
            super::syntax::nodes(statement).any(|n| matches!(n.kind, QUERY | INSERT_STMT | UPDATE_STMT | DELETE_STMT))
        }
        // T-SQL's `DECLARE @n int` stands on its own; elsewhere `DECLARE`
        // begins a block's declarations (PL/SQL), left as written.
        DECLARE_STMT => {
            let mut variables = super::syntax::nodes(statement)
                .filter(|n| n.kind == VARIABLE)
                .peekable();
            variables.peek().is_some() && variables.all(|v| first_word(v).is_some_and(|w| w.starts_with('@')))
        }
        BATCH_SEPARATOR | LABEL => true,
        SET_STMT | CALL_STMT | TRANSACTION_STMT | USE_STMT => among_others,
        // A whole `BEGIN ... END`, and T-SQL's `IF` and `WHILE`; not the
        // parts of a block a `;` cut into several statements.
        BLOCK | CONTROL_STMT => {
            whole(statement)
                && super::syntax::nodes(statement)
                    .filter(|n| is_statement(n.kind))
                    .all(|n| known(n, true))
        }
        _ => false,
    }
}

/// The depth of open blocks after `tree`, from `depth` before it: one
/// deeper for each `BEGIN` it leaves open (and, in the dialects where they
/// run to an `END` of their own, each `IF ... THEN`, `LOOP`, `DO`, `REPEAT`
/// and `CASE` statement), one shallower for each `END` of a block an
/// earlier statement opened. A bracket left open counts the same way: a
/// Teradata macro's statements stand between `AS (` and `)`.
fn nest(profile: &Profile, tree: &Node, depth: usize) -> usize {
    let mut depth = depth;
    let mut after_end = false;
    nest_in(profile.grammar.control_ends(), tree, &mut depth, &mut after_end);
    depth
}

fn nest_in(control: bool, node: &Node, depth: &mut usize, after_end: &mut bool) {
    for child in node.children() {
        match child {
            // A `CASE ... END` expression, and `BEGIN TRANSACTION`.
            Element::Node(inner) if matches!(inner.kind, CASE_EXPR | TRANSACTION_STMT) => *after_end = false,
            Element::Node(inner) => nest_in(control, inner, depth, after_end),
            Element::Token(token) if token.kind == KEYWORD => {
                let block = node.kind == BLOCK;
                let statement = node.kind == CONTROL_STMT;
                let word = token.text.to_ascii_uppercase();
                match word.as_str() {
                    "END" if block || statement => *depth = depth.saturating_sub(1),
                    "BEGIN" if block => *depth += 1,
                    // Not the `IF` of `END IF`.
                    "IF" | "LOOP" | "DO" | "REPEAT" | "CASE" if control && statement && !*after_end => *depth += 1,
                    _ => {}
                }
                *after_end = word == "END";
            }
            Element::Token(token) if token.kind == L_PAREN => *depth += 1,
            Element::Token(token) if token.kind == R_PAREN => *depth = depth.saturating_sub(1),
            _ => {}
        }
    }
}

/// Whether a block is whole: `BEGIN` to `END`, or a control statement
/// without the `THEN`, `LOOP`, `DO` and `END` of the dialects whose
/// blocks a `;` always cuts.
fn whole(node: &Node) -> bool {
    let words: Vec<&str> = node
        .children()
        .iter()
        .filter_map(|child| match child {
            Element::Token(t) if t.kind == KEYWORD => Some(&*t.text),
            _ => None,
        })
        .collect();
    let has = |word: &str| words.iter().any(|w| w.eq_ignore_ascii_case(word));
    match node.kind {
        BLOCK => words.first().is_some_and(|w| w.eq_ignore_ascii_case("BEGIN")) && has("END"),
        _ => !["THEN", "LOOP", "DO", "END"].iter().any(|w| has(w)),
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
    /// The whitespace before the next token held an empty line.
    saw_blank: bool,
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
            saw_blank: false,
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
                self.saw_blank |= token.text.matches('\n').count() >= 2;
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
        self.saw_blank = false;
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
        self.saw_blank = false;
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
        // A range `1 .. 12` keeps its space: `1..12` reads as `1` `.` `.12`.
        if prev_kind == DOT && token.kind == SyntaxKind::NUMBER {
            return !text.starts_with('.');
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
            SyntaxKind::STATEMENT => self.statements(node),
            BLOCK => self.block(node),
            CONTROL_STMT => self.control(node),
            GLUED => self.glued(node),
            _ => self.inline(node),
        }
    }

    /// A value written as tokens side by side (`%(name)s`, `#1`): spaced
    /// from what stands before it as its first token is, and written whole,
    /// as a space inside would make it something else.
    fn glued(&mut self, node: &Node) {
        let mut first = true;
        for child in node.children() {
            if let Element::Token(token) = child {
                if first {
                    self.token(token, node.kind);
                    first = false;
                } else {
                    self.out.push_str(&token.text);
                    self.prev.kind = Some(token.kind);
                    self.prev.text.push_str(&token.text);
                }
            }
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

    /// Start the line of a statement after another, with the empty line
    /// that stood between them, if one did.
    fn statement_line(&mut self) {
        if self.saw_blank && !self.flat && !self.out.is_empty() {
            let trimmed = self.out.trim_end_matches([' ', '\n']).len();
            self.out.truncate(trimmed);
            self.out.push('\n');
        }
        self.newline();
    }

    /// The statements of a statement: each after the first on a line of its
    /// own (T-SQL runs several with no `;` between them).
    fn statements(&mut self, node: &Node) {
        let mut first = true;
        for child in node.children() {
            match child {
                Element::Node(inner) if is_statement(inner.kind) => {
                    if !first {
                        self.statement_line();
                    }
                    first = false;
                    self.node(inner);
                }
                Element::Node(inner) => self.node(inner),
                Element::Token(token) => self.token(token, node.kind),
            }
        }
    }

    /// `BEGIN [TRY]`, its statements indented a line each, `END [TRY]`.
    fn block(&mut self, node: &Node) {
        let mut inside = false;
        for child in node.children() {
            match child {
                Element::Node(inner) if is_statement(inner.kind) => {
                    if !inside {
                        self.indent += 1;
                        inside = true;
                        self.newline();
                    } else {
                        self.statement_line();
                    }
                    self.node(inner);
                }
                Element::Token(token) if token.kind == KEYWORD && token.text.eq_ignore_ascii_case("END") => {
                    if inside {
                        self.indent = self.indent.saturating_sub(1);
                        inside = false;
                    }
                    self.newline();
                    self.token(token, node.kind);
                }
                Element::Node(inner) => self.node(inner),
                Element::Token(token) => self.token(token, node.kind),
            }
        }
        if inside {
            self.indent = self.indent.saturating_sub(1);
        }
    }

    /// T-SQL's `IF condition` or `WHILE condition` with the statement it
    /// runs below: a `BEGIN ... END` at the same indent, a single statement
    /// indented; `ELSE` likewise, and `ELSE IF` on one line.
    fn control(&mut self, node: &Node) {
        let mut after_else = false;
        for child in node.children() {
            match child {
                Element::Node(inner) if is_statement(inner.kind) => {
                    let else_if = after_else
                        && inner.kind == CONTROL_STMT
                        && first_word(inner).is_some_and(|w| w.eq_ignore_ascii_case("IF"));
                    if else_if || inner.kind == BLOCK {
                        if !else_if {
                            self.newline();
                        }
                        self.node(inner);
                    } else {
                        self.indent += 1;
                        self.newline();
                        self.node(inner);
                        self.indent = self.indent.saturating_sub(1);
                    }
                    after_else = false;
                }
                Element::Token(token) if token.kind == KEYWORD && token.text.eq_ignore_ascii_case("ELSE") => {
                    self.newline();
                    self.token(token, node.kind);
                    after_else = true;
                }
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

/// The first word of `node`.
fn first_word(node: &Node) -> Option<&str> {
    node.tokens(0)
        .into_iter()
        .find(|t| !t.item.kind.is_trivia())
        .map(|t| &*t.item.text)
}
