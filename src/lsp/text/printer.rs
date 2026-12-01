//! The formatting engine the text languages share. (EDIT-005)
//!
//! A statement's tree is flattened into its significant tokens, each with
//! the node it sits in and the comments that came before it. A language's
//! `Style` decides only the gap before each token (nothing, a space, or a
//! new line at some indent) and may change the case of keywords; the
//! printer puts the comments back where they were (on their own line, or at
//! the end of the line they followed) and writes the result.
//!
//! So formatting never adds, drops or reorders a token, never changes a
//! token's text but for keyword case, and keeps every comment. A style
//! decides from tokens and nodes alone, never from the old layout (but for
//! where it chooses to keep the author's glue), so formatting twice gives
//! what formatting once gave.
//!
//! Statements the parser could not read are left as they are: a layout
//! read from a broken tree could only be a guess.

use std::borrow::Cow;
use std::ops::Range;

use crate::lsp::service::{Edit, Query};
use crate::lsp::syntax::{Element, Node, SyntaxKind};

/// What comes before a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    Glue,
    Space,
    /// A new line, indented this many spaces past the statement's own
    /// indent.
    Line(usize),
}

/// A comment, and where it stood.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Comment<'a> {
    pub text: &'a str,
    /// A comment to the end of the line, after which a new line must come.
    pub to_line_end: bool,
    /// Whether it began a line of its own.
    pub own_line: bool,
    /// Whether an empty line stood before it.
    pub blank_before: bool,
}

/// A significant token, for layout.
#[derive(Debug, Clone)]
pub struct Tok<'a> {
    pub kind: SyntaxKind,
    pub text: &'a str,
    /// The innermost node holding it, as an index into `Flat::nodes`.
    pub node: usize,
    /// The comments between the token before and this one.
    pub comments: Vec<Comment<'a>>,
    /// Whether whitespace or a comment stood right before it.
    pub spaced: bool,
    /// Whether an empty line stood right before it (after its comments).
    pub blank_before: bool,
}

/// A node, for layout: its kind, the node holding it, and its significant
/// tokens, as indexes into `Flat::tokens`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    pub kind: SyntaxKind,
    pub parent: Option<usize>,
    pub tokens: Range<usize>,
}

impl NodeInfo {
    pub fn first(&self) -> Option<usize> {
        (!self.tokens.is_empty()).then_some(self.tokens.start)
    }

    pub fn last(&self) -> Option<usize> {
        (!self.tokens.is_empty()).then(|| self.tokens.end - 1)
    }
}

/// A statement flattened for layout.
#[derive(Debug, Clone, Default)]
pub struct Flat<'a> {
    pub tokens: Vec<Tok<'a>>,
    pub nodes: Vec<NodeInfo>,
    /// Comments after the last token.
    pub trailing: Vec<Comment<'a>>,
}

impl<'a> Flat<'a> {
    pub fn new(tree: &'a Node) -> Flat<'a> {
        let mut flat = Flat::default();
        let mut pending = Pending::default();
        flat.walk(tree, None, &mut pending);
        flat.trailing = pending.comments;
        flat
    }

    fn walk(&mut self, node: &'a Node, parent: Option<usize>, pending: &mut Pending<'a>) {
        let index = self.nodes.len();
        let first = self.tokens.len();
        self.nodes.push(NodeInfo {
            kind: node.kind,
            parent,
            tokens: first..first,
        });
        for child in node.children() {
            match child {
                Element::Node(inner) => self.walk(inner, Some(index), pending),
                Element::Token(token) => {
                    let text: &'a str = &token.text;
                    if token.kind == SyntaxKind::WHITESPACE {
                        pending.breaks += text.matches('\n').count();
                        pending.spaced = true;
                    } else if token.kind.is_comment() {
                        pending.comments.push(Comment {
                            text,
                            to_line_end: token.kind == SyntaxKind::LINE_COMMENT,
                            own_line: pending.breaks > 0 || self.tokens.is_empty(),
                            blank_before: pending.breaks >= 2,
                        });
                        pending.breaks = 0;
                        pending.spaced = true;
                    } else {
                        self.tokens.push(Tok {
                            kind: token.kind,
                            text,
                            node: index,
                            comments: std::mem::take(&mut pending.comments),
                            spaced: pending.spaced,
                            blank_before: pending.breaks >= 2,
                        });
                        *pending = Pending::default();
                    }
                }
            }
        }
        self.nodes[index].tokens.end = self.tokens.len();
    }

    /// The nodes holding token `i`, innermost first.
    pub fn ancestors(&self, i: usize) -> impl Iterator<Item = &NodeInfo> {
        let mut next = self.tokens.get(i).map(|t| t.node);
        std::iter::from_fn(move || {
            let at = next?;
            let node = &self.nodes[at];
            next = node.parent;
            Some(node)
        })
    }

    /// The innermost node of `kind` holding token `i`.
    pub fn enclosing(&self, i: usize, kind: SyntaxKind) -> Option<&NodeInfo> {
        self.ancestors(i).find(|n| n.kind == kind)
    }

    /// Whether token `i` is the first token of a node of `kind`.
    pub fn starts(&self, i: usize, kind: SyntaxKind) -> bool {
        self.ancestors(i).any(|n| n.kind == kind && n.first() == Some(i))
    }

    /// Whether token `i` is the last token of a node of `kind`.
    pub fn ends(&self, i: usize, kind: SyntaxKind) -> bool {
        self.ancestors(i).any(|n| n.kind == kind && n.last() == Some(i))
    }

    /// How many nodes of `kind` hold token `i`.
    pub fn depth(&self, i: usize, kind: SyntaxKind) -> usize {
        self.ancestors(i).filter(|n| n.kind == kind).count()
    }

    pub fn kind(&self, i: usize) -> SyntaxKind {
        self.tokens.get(i).map_or(SyntaxKind::EOF, |t| t.kind)
    }

    pub fn text(&self, i: usize) -> &'a str {
        self.tokens.get(i).map_or("", |t| t.text)
    }

    /// The width token `from..=to` take written on one line by `style`.
    pub fn width(&self, style: &dyn Style, from: usize, to: usize) -> usize {
        let mut width = 0;
        for i in from..=to.min(self.tokens.len().saturating_sub(1)) {
            if i > from && style.gap(self, i) != Gap::Glue {
                width += 1;
            }
            width += self.tokens[i].text.chars().count();
            if !self.tokens[i].comments.is_empty() {
                // A comment never fits on one line with the rest.
                width += 1000;
            }
        }
        width
    }
}

#[derive(Default)]
struct Pending<'a> {
    comments: Vec<Comment<'a>>,
    breaks: usize,
    spaced: bool,
}

/// How a language lays out its statements.
pub trait Style {
    /// Called once per statement before its gaps are asked for, so a
    /// style can make decisions about the whole (such as whether it fits
    /// on a line).
    fn prepare(&self, _flat: &Flat<'_>) {}

    /// The gap before token `i` (never asked for the first token).
    fn gap(&self, flat: &Flat<'_>, i: usize) -> Gap;

    /// How token `i` is written; a language whose keywords ignore case may
    /// write them in its usual case.
    fn text<'a>(&self, flat: &Flat<'a>, i: usize) -> Cow<'a, str> {
        Cow::Borrowed(flat.tokens[i].text)
    }

    /// Whether an empty line the author left before a token that starts a
    /// new line is kept.
    fn keeps_blank_lines(&self) -> bool {
        false
    }
}

/// How far a line that a comment forced is indented past its unit.
const CONTINUATION: usize = 2;

/// The statement `tree`, laid out by `style`. `base` is the column the
/// statement starts at, which every new line keeps; `newline` is the
/// document's line break.
pub fn print(tree: &Node, style: &dyn Style, base: usize, newline: &str) -> String {
    let flat = Flat::new(tree);
    style.prepare(&flat);
    let mut out = Out {
        text: String::with_capacity(tree.len() + tree.len() / 4),
        base,
        newline,
        keeps_blank_lines: style.keeps_blank_lines(),
        unit: 0,
        must_break: false,
        started: false,
    };
    for (i, token) in flat.tokens.iter().enumerate() {
        let gap = match i {
            // The first token starts the statement's first line, or the
            // line after the comments that open it.
            0 if token.comments.is_empty() => Gap::Glue,
            0 => Gap::Line(0),
            _ => style.gap(&flat, i),
        };
        for comment in &token.comments {
            out.comment(comment, gap);
        }
        match gap {
            Gap::Line(indent) => {
                if out.started {
                    if token.blank_before && out.keeps_blank_lines {
                        out.text.push_str(newline);
                    }
                    out.line(indent);
                }
                out.unit = indent;
            }
            Gap::Space if out.must_break => out.line(out.unit + CONTINUATION),
            Gap::Space if out.started => out.text.push(' '),
            Gap::Glue if out.must_break => out.line(out.unit + CONTINUATION),
            _ => {}
        }
        out.must_break = false;
        out.started = true;
        out.text.push_str(&style.text(&flat, i));
    }
    for comment in &flat.trailing {
        out.comment(comment, Gap::Space);
    }
    out.text
}

struct Out<'n> {
    text: String,
    base: usize,
    newline: &'n str,
    keeps_blank_lines: bool,
    /// The indent of the line the style last started.
    unit: usize,
    /// A comment to the end of the line was just written.
    must_break: bool,
    /// Something has been written.
    started: bool,
}

impl Out<'_> {
    fn line(&mut self, indent: usize) {
        self.text.push_str(self.newline);
        for _ in 0..self.base + indent {
            self.text.push(' ');
        }
        self.must_break = false;
    }

    fn comment(&mut self, comment: &Comment<'_>, next: Gap) {
        if self.started {
            if comment.own_line || self.must_break {
                let indent = match next {
                    Gap::Line(indent) => indent,
                    _ => self.unit + CONTINUATION,
                };
                if comment.blank_before && self.keeps_blank_lines {
                    self.text.push_str(self.newline);
                }
                self.line(indent);
            } else {
                self.text.push(' ');
            }
        }
        self.text.push_str(comment.text);
        self.started = true;
        self.must_break = comment.to_line_end;
    }
}

/// Edits that format each statement of the document (or those that meet
/// `range`) by `layout`, leaving what lies between statements, and any
/// statement the parser could not read, as it is.
pub fn format_document(q: &Query<'_>, range: Option<Range<usize>>, style: &dyn Style) -> Vec<Edit> {
    let text = q.text();
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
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
        if !statement.errors.is_empty() || has_error_node(&statement.tree) {
            continue;
        }
        let line_start = text[..statement.range.start].rfind('\n').map_or(0, |at| at + 1);
        let before = &text[line_start..statement.range.start];
        let base = if before.chars().all(|c| c == ' ' || c == '\t') {
            before.chars().count()
        } else {
            0
        };
        let mut formatted = print(&statement.tree, style, base, newline);
        // A statement that ends in a line comment keeps its line break.
        if statement.text.ends_with('\n') && !formatted.ends_with('\n') {
            formatted.push_str(newline);
        }
        if formatted != *statement.text {
            edits.push(Edit {
                range: statement.range.clone(),
                new_text: formatted,
            });
        }
    }
    edits
}

fn has_error_node(tree: &Node) -> bool {
    tree.nodes(0).iter().any(|at| at.item.kind == SyntaxKind::ERROR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::syntax::Builder;
    use crate::lsp::text::kinds::{CLAUSE, KEYWORD, NAME};

    /// `MATCH a  // c\n  RETURN b` as two clauses.
    fn sample() -> std::sync::Arc<Node> {
        let mut b = Builder::new();
        b.start_node(SyntaxKind::STATEMENT);
        b.start_node(CLAUSE);
        b.token(KEYWORD, "match");
        b.token(SyntaxKind::WHITESPACE, " ");
        b.token(NAME, "a");
        b.token(SyntaxKind::WHITESPACE, "  ");
        b.token(SyntaxKind::LINE_COMMENT, "// c");
        b.finish_node();
        b.token(SyntaxKind::WHITESPACE, "\n  ");
        b.start_node(CLAUSE);
        b.token(KEYWORD, "RETURN");
        b.token(SyntaxKind::WHITESPACE, " ");
        b.token(NAME, "b");
        b.finish_node();
        b.finish_node();
        b.finish()
    }

    struct ClausePerLine;

    impl Style for ClausePerLine {
        fn gap(&self, flat: &Flat<'_>, i: usize) -> Gap {
            if flat.starts(i, CLAUSE) {
                Gap::Line(0)
            } else {
                Gap::Space
            }
        }

        fn text<'a>(&self, flat: &Flat<'a>, i: usize) -> Cow<'a, str> {
            match flat.kind(i) {
                KEYWORD => Cow::Owned(flat.text(i).to_uppercase()),
                _ => Cow::Borrowed(flat.text(i)),
            }
        }
    }

    #[test]
    fn comments_stay_where_they_were_and_keywords_change_case() {
        let tree = sample();
        let printed = print(&tree, &ClausePerLine, 0, "\n");
        assert_eq!(printed, "MATCH a // c\nRETURN b");
        // Formatting what was formatted changes nothing.
        let flat = Flat::new(&tree);
        assert_eq!(flat.tokens.len(), 4);
        assert!(flat.starts(2, CLAUSE));
        assert_eq!(flat.depth(1, CLAUSE), 1);
    }

    struct AllSpaces;

    impl Style for AllSpaces {
        fn gap(&self, _: &Flat<'_>, _: usize) -> Gap {
            Gap::Space
        }
    }

    #[test]
    fn a_line_comment_forces_the_next_token_onto_a_new_line() {
        let tree = sample();
        assert_eq!(print(&tree, &AllSpaces, 4, "\r\n"), "match a // c\r\n      RETURN b");
    }
}
