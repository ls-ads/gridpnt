//! Formatting for the JSON languages: pretty-printed JSON, and MongoDB
//! shell commands laid out to read. (EDIT-005)
//!
//! Only whitespace changes: every other token, comments included, stays as
//! written and in order. An object, list or argument list stays on one line
//! when it fits in `WIDTH` columns and holds no comment; otherwise each
//! item gets a line of its own, indented two spaces. A comment that ended a
//! line still ends it, and one on a line of its own stays on one. So
//! formatting twice changes nothing more.
//!
//! Statements are formatted one by one; the directive line and the text
//! between statements are left alone, and so is a statement the parser
//! could not read whole. A MongoDB shell command never gets a blank line
//! or a line starting `db.` or `{` outside brackets, which would split it.

use std::ops::Range;

use super::lexer::{ARGUMENTS, ARRAY, CALL, COLON, COMMA, CONSTRUCTION, MEMBER, OBJECT, SHELL};
use super::parser::{self, Syntax};
use super::stmt::{self, Stmt};
use crate::lsp::service::{Edit, Query};
use crate::lsp::syntax::{Element, Node, SyntaxKind};

/// The widest line formatting aims for.
pub const WIDTH: usize = 80;

const INDENT: &str = "  ";

/// Edits that format the document's JSON statements, or those that meet
/// `range`.
pub fn format(q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
    let mut edits = Vec::new();
    for stmt in stmt::all(q) {
        let span = stmt.statement.range.clone();
        if let Some(range) = &range
            && (span.end < range.start || span.start > range.end)
        {
            continue;
        }
        if let Some(text) = statement(&stmt)
            && text != stmt.text()
        {
            edits.push(Edit {
                range: span,
                new_text: text,
            });
        }
    }
    edits
}

/// The formatted text of a statement, or `None` when it cannot be read
/// whole (formatting a broken statement would guess at its shape).
pub fn statement(stmt: &Stmt<'_>) -> Option<String> {
    if stmt.statement.errors.iter().any(|e| !parser::is_cosmetic(&e.message)) {
        return None;
    }
    let mut printer = Printer {
        out: String::new(),
        syntax: stmt.syntax,
    };
    printer.statement(stmt.tree());
    Some(printer.out)
}

/// One part of a container: its leading comments, the item, whether a
/// comma follows it, and a comment ending its line.
#[derive(Default)]
struct Item<'a> {
    leading: Vec<&'a str>,
    element: Option<&'a Element>,
    comma: bool,
    trailing: Option<&'a str>,
}

struct Printer {
    out: String,
    syntax: Syntax,
}

impl Printer {
    fn column(&self) -> usize {
        let line = self.out.rsplit('\n').next().unwrap_or("");
        line.chars().count()
    }

    fn newline(&mut self, indent: usize) {
        // No line ends in spaces.
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        self.out.push('\n');
        for _ in 0..indent {
            self.out.push_str(INDENT);
        }
    }

    fn statement(&mut self, tree: &Node) {
        let mut wrote = false;
        let mut newline_seen = false;
        for child in tree.children() {
            match child {
                Element::Token(token) if token.kind == SyntaxKind::WHITESPACE => {
                    newline_seen |= token.text.contains('\n');
                }
                Element::Token(token) if token.kind.is_comment() => {
                    if wrote {
                        if newline_seen {
                            self.newline(0);
                        } else {
                            self.out.push(' ');
                        }
                    }
                    self.out.push_str(&token.text);
                    wrote = true;
                    newline_seen = false;
                }
                other => {
                    if wrote {
                        // After a comment, a new line: a line comment ends one.
                        self.newline(0);
                    }
                    self.element(other, 0);
                    wrote = true;
                    newline_seen = false;
                }
            }
        }
        // A statement that ends a line comment keeps the line break after
        // it, which the statement's text holds.
        let text = tree.text();
        if text.ends_with("\r\n") {
            self.out.push_str("\r\n");
        } else if text.ends_with('\n') {
            self.out.push('\n');
        }
    }

    fn element(&mut self, element: &Element, indent: usize) {
        match element {
            Element::Token(token) => self.out.push_str(&token.text),
            Element::Node(node) => self.node(node, indent),
        }
    }

    fn node(&mut self, node: &Node, indent: usize) {
        match node.kind {
            OBJECT | ARRAY | ARGUMENTS => self.container(node, indent),
            MEMBER => self.member(node, indent),
            SHELL => self.shell(node, indent),
            CALL | CONSTRUCTION => {
                let mut first = true;
                for child in node.children() {
                    match child {
                        Element::Token(token) if token.kind.is_trivia() => {}
                        Element::Token(token) => {
                            // `new Date`: the two words keep a space.
                            if !first && self.out.ends_with(|c: char| c.is_alphanumeric()) {
                                self.out.push(' ');
                            }
                            self.out.push_str(&token.text);
                        }
                        other => self.element(other, indent),
                    }
                    first = false;
                }
            }
            _ => self.out.push_str(&node.text()),
        }
    }

    /// `key: value`. A member with a comment inside keeps its own text.
    fn member(&mut self, node: &Node, indent: usize) {
        if has_comment(node) {
            self.out.push_str(node.text().trim());
            return;
        }
        for child in node.children() {
            match child {
                Element::Token(token) if token.kind.is_trivia() => {}
                Element::Token(token) if token.kind == COLON => self.out.push_str(": "),
                other => self.element(other, indent),
            }
        }
    }

    /// The text of `node` on one line, if it can be written on one: no
    /// comments, no line breaks inside tokens.
    fn flat(&self, node: &Node) -> Option<String> {
        if has_comment(node) || node.text().contains('\n') && has_multiline_token(node) {
            return None;
        }
        let mut printer = Printer {
            out: String::new(),
            syntax: self.syntax,
        };
        printer.flat_node(node);
        Some(printer.out)
    }

    fn flat_node(&mut self, node: &Node) {
        match node.kind {
            OBJECT | ARRAY | ARGUMENTS => {
                let items = items(node);
                let (open, close) = brackets(node);
                self.out.push_str(open);
                let padded = node.kind == OBJECT && self.syntax == Syntax::Shell && !items.is_empty();
                if padded {
                    self.out.push(' ');
                }
                for (index, item) in items.iter().enumerate() {
                    if let Some(element) = item.element {
                        match element {
                            Element::Node(inner) => self.flat_node(inner),
                            Element::Token(token) => self.out.push_str(&token.text),
                        }
                    }
                    if item.comma {
                        self.out.push(',');
                        if index + 1 < items.len() || padded {
                            self.out.push(' ');
                        }
                    }
                }
                if padded && !self.out.ends_with(' ') {
                    self.out.push(' ');
                }
                self.out.push_str(close);
            }
            MEMBER => {
                for child in node.children() {
                    match child {
                        Element::Token(token) if token.kind.is_trivia() => {}
                        Element::Token(token) if token.kind == COLON => self.out.push_str(": "),
                        Element::Token(token) => self.out.push_str(&token.text),
                        Element::Node(inner) => self.flat_node(inner),
                    }
                }
            }
            SHELL | CALL | CONSTRUCTION => {
                let mut first = true;
                for child in node.children() {
                    match child {
                        Element::Token(token) if token.kind.is_trivia() => {}
                        Element::Token(token) => {
                            if !first
                                && self.out.ends_with(|c: char| c.is_alphanumeric())
                                && token.text.starts_with(|c: char| c.is_alphanumeric())
                            {
                                self.out.push(' ');
                            }
                            self.out.push_str(&token.text);
                        }
                        Element::Node(inner) => self.flat_node(inner),
                    }
                    first = false;
                }
            }
            _ => self.out.push_str(&node.text()),
        }
    }

    /// An object, list or argument list: on one line if it fits, else one
    /// item a line.
    fn container(&mut self, node: &Node, indent: usize) {
        if let Some(flat) = self.flat(node)
            && self.column() + flat.chars().count() <= WIDTH
        {
            self.out.push_str(&flat);
            return;
        }
        self.expanded(node, indent);
    }

    fn expanded(&mut self, node: &Node, indent: usize) {
        let items = items(node);
        let (open, close) = brackets(node);
        self.out.push_str(open);
        if items.is_empty() {
            self.out.push_str(close);
            return;
        }
        for item in &items {
            for comment in &item.leading {
                self.newline(indent + 1);
                self.out.push_str(comment);
            }
            if let Some(element) = item.element {
                self.newline(indent + 1);
                self.element(element, indent + 1);
            }
            if item.comma {
                self.out.push(',');
            }
            if let Some(comment) = item.trailing {
                self.out.push(' ');
                self.out.push_str(comment);
            }
        }
        self.newline(indent);
        self.out.push_str(close);
    }

    /// `db.<collection>.<method>(...)` and its modifiers: one line if it
    /// fits; else the method's arguments laid out and each modifier on a
    /// line of its own.
    fn shell(&mut self, node: &Node, indent: usize) {
        if let Some(flat) = self.flat(node)
            && self.column() + flat.chars().count() <= WIDTH
        {
            self.out.push_str(&flat);
            return;
        }
        let mut calls = 0;
        for child in node.children() {
            match child {
                Element::Token(token) if token.kind.is_trivia() => {}
                Element::Token(token) if token.kind == super::lexer::DOT && calls > 0 => {
                    self.newline(indent + 1);
                    self.out.push_str(&token.text);
                }
                Element::Token(token) => self.out.push_str(&token.text),
                Element::Node(call) if call.kind == CALL => {
                    let depth = if calls == 0 { indent } else { indent + 1 };
                    self.call(call, depth);
                    calls += 1;
                }
                Element::Node(other) => self.node(other, indent),
            }
        }
    }

    /// A method and its arguments; a single object or list argument hugs
    /// the parentheses.
    fn call(&mut self, node: &Node, indent: usize) {
        for child in node.children() {
            match child {
                Element::Token(token) if token.kind.is_trivia() => {}
                Element::Token(token) => self.out.push_str(&token.text),
                Element::Node(arguments) if arguments.kind == ARGUMENTS => {
                    if let Some(flat) = self.flat(arguments)
                        && self.column() + flat.chars().count() <= WIDTH
                    {
                        self.out.push_str(&flat);
                        continue;
                    }
                    let items = items(arguments);
                    let hug = matches!(
                        items.as_slice(),
                        [Item { element: Some(Element::Node(inner)), leading, trailing: None, .. }]
                            if leading.is_empty() && matches!(inner.kind, OBJECT | ARRAY)
                    );
                    if hug && let Some(Element::Node(inner)) = items[0].element {
                        self.out.push('(');
                        self.expanded(inner, indent);
                        if items[0].comma {
                            self.out.push(',');
                        }
                        self.out.push(')');
                    } else {
                        self.expanded(arguments, indent);
                    }
                }
                other => self.element(other, indent),
            }
        }
    }
}

/// The opening and closing text of a container.
fn brackets(node: &Node) -> (&str, &str) {
    let mut tokens = node.children().iter().filter_map(|c| match c {
        Element::Token(t) if !t.kind.is_trivia() => Some(&*t.text),
        _ => None,
    });
    let open = tokens.next().unwrap_or("");
    let close = tokens
        .next_back()
        .filter(|t| matches!(*t, "}" | "]" | ")"))
        .unwrap_or("");
    (open, close)
}

/// A container's items, with the comments around them.
fn items(node: &Node) -> Vec<Item<'_>> {
    let children = node.children();
    let mut out: Vec<Item<'_>> = Vec::new();
    let mut current = Item::default();
    // Whether a line break came since the last token that was not trivia.
    let mut broke = true;
    let last_significant = children
        .iter()
        .rposition(|c| !matches!(c, Element::Token(t) if t.kind.is_trivia()));
    for (index, child) in children.iter().enumerate() {
        let is_open = index == 0;
        let is_close = Some(index) == last_significant
            && matches!(child, Element::Token(t) if matches!(&*t.text, "}" | "]" | ")"));
        match child {
            Element::Token(token) if token.kind == SyntaxKind::WHITESPACE => {
                broke |= token.text.contains('\n');
            }
            Element::Token(token) if token.kind.is_comment() => {
                let ends_previous = !broke && (current.element.is_some() || current.comma);
                let ends_last = !broke
                    && current.element.is_none()
                    && !out.is_empty()
                    && out.last().is_some_and(|i| i.trailing.is_none());
                if ends_previous && current.trailing.is_none() {
                    current.trailing = Some(&token.text);
                } else if ends_last && current.leading.is_empty() {
                    if let Some(last) = out.last_mut() {
                        last.trailing = Some(&token.text);
                    }
                } else {
                    if current.element.is_some() || current.comma {
                        out.push(std::mem::take(&mut current));
                    }
                    current.leading.push(&token.text);
                }
                broke = false;
            }
            _ if is_open => broke = false,
            _ if is_close => {
                broke = false;
            }
            Element::Token(token) if token.kind == COMMA => {
                current.comma = true;
                broke = false;
            }
            element => {
                if current.element.is_some() || current.comma {
                    out.push(std::mem::take(&mut current));
                }
                current.element = Some(element);
                broke = false;
            }
        }
    }
    if current.element.is_some() || current.comma || !current.leading.is_empty() || current.trailing.is_some() {
        out.push(current);
    }
    out
}

fn has_comment(node: &Node) -> bool {
    node.tokens(0).iter().any(|t| t.item.kind.is_comment())
}

fn has_multiline_token(node: &Node) -> bool {
    node.tokens(0)
        .iter()
        .any(|t| !t.item.kind.is_trivia() && t.item.text.contains('\n'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::analysis::Statement;
    use crate::lsp::json::lang::{self, mql};
    use crate::lsp::json::parser::parse;
    use std::sync::Arc;

    fn format_as(text: &str, shell: bool) -> String {
        let (tree, errors) = parse(text, shell);
        let statement = Statement {
            range: 0..text.len(),
            text: text.into(),
            verdict: Arc::new(crate::guard::classify_in(crate::guard::QueryLanguage::Mql, text)),
            tree,
            errors: errors.into(),
        };
        let language = if shell {
            &mql::LANGUAGE
        } else {
            lang::of(crate::guard::QueryLanguage::Mango).unwrap()
        };
        statement_text(&Stmt::new(language, &statement)).unwrap_or_else(|| text.to_string())
    }

    fn statement_text(stmt: &Stmt<'_>) -> Option<String> {
        statement(stmt)
    }

    #[test]
    fn short_json_stays_on_one_line_and_long_json_breaks() {
        assert_eq!(
            format_as(r#"{ "selector" :{"age":{"$gt":30}},"limit":10 }"#, false),
            r#"{"selector": {"age": {"$gt": 30}}, "limit": 10}"#
        );
        let long = r#"{"selector": {"name": "a long name that goes on", "city": "a long city name too"}, "fields": ["name", "city"], "limit": 10}"#;
        assert_eq!(
            format_as(long, false),
            "{\n  \"selector\": {\n    \"name\": \"a long name that goes on\",\n    \"city\": \"a long city name too\"\n  },\n  \"fields\": [\"name\", \"city\"],\n  \"limit\": 10\n}"
        );
    }

    #[test]
    fn comments_keep_their_lines() {
        let text = "{\n// why\n\"a\": 1, // one\n\"b\": [1,\n2] }";
        let formatted = format_as(text, false);
        assert_eq!(formatted, "{\n  // why\n  \"a\": 1, // one\n  \"b\": [1, 2]\n}");
        assert_eq!(format_as(&formatted, false), formatted);
    }

    #[test]
    fn shell_commands_hug_one_argument_and_put_modifiers_on_lines() {
        assert_eq!(
            format_as("db.people.find( {age:{$gte:21}} ).limit( 4 )", true),
            "db.people.find({ age: { $gte: 21 } }).limit(4)"
        );
        let long = "db.orders.aggregate([{$match:{status:'A'}},{$group:{_id:'$cust_id',total:{$sum:'$amount'}}},{$sort:{total:-1}}])";
        assert_eq!(
            format_as(long, true),
            "db.orders.aggregate([\n  { $match: { status: 'A' } },\n  { $group: { _id: '$cust_id', total: { $sum: '$amount' } } },\n  { $sort: { total: -1 } }\n])"
        );
        let chained = "db.people.find({name: 'a long name here', city: 'a long city here'}, {name: 1, city: 1}).sort({name: 1}).limit(10)";
        let formatted = format_as(chained, true);
        assert_eq!(
            formatted,
            "db.people.find(\n  { name: 'a long name here', city: 'a long city here' },\n  { name: 1, city: 1 }\n)\n  .sort({ name: 1 })\n  .limit(10)"
        );
        assert_eq!(format_as(&formatted, true), formatted);
    }

    #[test]
    fn broken_statements_are_left_alone() {
        let text = "{\"a\": 1 \"b\": }";
        assert_eq!(format_as(text, false), text);
    }
}
