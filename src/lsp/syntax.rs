//! The syntax tree every language engine builds. (D-052)
//!
//! The tree is lossless: every byte of the text is in exactly one token,
//! so the tree prints back to the text it came from, comments and
//! whitespace included. Nodes group tokens; an `ERROR` node holds what a
//! parser could not place, so a half-typed statement still has a tree.
//!
//! A node knows its length but not where it starts. A statement's subtree
//! therefore stays valid when text before it changes, and is reused as is
//! (see `analysis`); offsets are added up while walking down from the root.
//!
//! A parser builds a tree through `Builder` (start a node, add tokens,
//! finish the node), usually by way of the event-based toolkit in `parser`.

pub mod parser;

use std::ops::Range;
use std::sync::Arc;

/// What a node or token is. Kinds below `SyntaxKind::FIRST_LANGUAGE_KIND`
/// mean the same in every language; each language numbers its own from
/// there and describes them to the generic features in a `KindTable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SyntaxKind(pub u16);

impl SyntaxKind {
    /// The root of a whole document.
    pub const DOCUMENT: SyntaxKind = SyntaxKind(0);
    /// One statement, as the statement splitter found it.
    pub const STATEMENT: SyntaxKind = SyntaxKind(1);
    /// Text a parser could not place.
    pub const ERROR: SyntaxKind = SyntaxKind(2);
    /// A bracketed group, `(...)`, `[...]` or `{...}`.
    pub const GROUP: SyntaxKind = SyntaxKind(3);
    pub const WHITESPACE: SyntaxKind = SyntaxKind(4);
    pub const LINE_COMMENT: SyntaxKind = SyntaxKind(5);
    pub const BLOCK_COMMENT: SyntaxKind = SyntaxKind(6);
    pub const STRING: SyntaxKind = SyntaxKind(7);
    /// A quoted name, such as `"Order Date"` or `` `people` ``.
    pub const QUOTED_NAME: SyntaxKind = SyntaxKind(8);
    pub const NUMBER: SyntaxKind = SyntaxKind(9);
    /// A bare word: a name or a keyword the lexer does not tell apart.
    pub const WORD: SyntaxKind = SyntaxKind(10);
    pub const OPEN_BRACKET: SyntaxKind = SyntaxKind(11);
    pub const CLOSE_BRACKET: SyntaxKind = SyntaxKind(12);
    /// Any other punctuation or operator.
    pub const PUNCT: SyntaxKind = SyntaxKind(13);
    /// What ends a statement, such as `;`.
    pub const SEPARATOR: SyntaxKind = SyntaxKind(14);
    /// The `gridpnt:` line that picks a document's connection or dialect.
    pub const DIRECTIVE: SyntaxKind = SyntaxKind(15);
    /// Text that never ended, such as an unterminated string.
    pub const UNTERMINATED: SyntaxKind = SyntaxKind(16);
    /// What a parser sees past the last token.
    pub const EOF: SyntaxKind = SyntaxKind(17);

    pub const FIRST_LANGUAGE_KIND: u16 = 64;

    pub fn is_comment(self) -> bool {
        matches!(self, SyntaxKind::LINE_COMMENT | SyntaxKind::BLOCK_COMMENT)
    }

    /// Whitespace and comments: what parsers skip.
    pub fn is_trivia(self) -> bool {
        self == SyntaxKind::WHITESPACE || self.is_comment()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: SyntaxKind,
    pub text: Box<str>,
}

impl Token {
    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub kind: SyntaxKind,
    len: usize,
    children: Vec<Element>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Element {
    Node(Arc<Node>),
    Token(Token),
}

impl Element {
    pub fn len(&self) -> usize {
        match self {
            Element::Node(node) => node.len,
            Element::Token(token) => token.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn kind(&self) -> SyntaxKind {
        match self {
            Element::Node(node) => node.kind,
            Element::Token(token) => token.kind,
        }
    }
}

/// A node or token found in a walk, with where it starts in the text.
#[derive(Debug)]
pub struct At<'a, T> {
    pub item: &'a T,
    pub start: usize,
}

// Written out because deriving them would ask `T` to be `Copy` too.
impl<T> Clone for At<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for At<'_, T> {}

impl<T> At<'_, T> {
    pub fn range(&self, len: usize) -> Range<usize> {
        self.start..self.start + len
    }
}

impl Node {
    pub fn new(kind: SyntaxKind, children: Vec<Element>) -> Self {
        let len = children.iter().map(Element::len).sum();
        Node { kind, len, children }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn children(&self) -> &[Element] {
        &self.children
    }

    /// The text the node covers, rebuilt from its tokens.
    pub fn text(&self) -> String {
        let mut out = String::with_capacity(self.len);
        self.write_text(&mut out);
        out
    }

    fn write_text(&self, out: &mut String) {
        for child in &self.children {
            match child {
                Element::Node(node) => node.write_text(out),
                Element::Token(token) => out.push_str(&token.text),
            }
        }
    }

    /// Every node under this one (itself first), depth first, with where
    /// each starts when this node starts at `start`.
    pub fn nodes(&self, start: usize) -> Vec<At<'_, Node>> {
        let mut out = Vec::new();
        let mut stack = vec![At { item: self, start }];
        while let Some(at) = stack.pop() {
            out.push(at);
            let mut offset = at.start;
            let mut children = Vec::new();
            for child in &at.item.children {
                if let Element::Node(node) = child {
                    children.push(At {
                        item: &**node,
                        start: offset,
                    });
                }
                offset += child.len();
            }
            stack.extend(children.into_iter().rev());
        }
        out
    }

    /// Every token under this node, in text order, with where it starts.
    pub fn tokens(&self, start: usize) -> Vec<At<'_, Token>> {
        let mut out = Vec::new();
        self.collect_tokens(start, &mut out);
        out
    }

    fn collect_tokens<'a>(&'a self, mut offset: usize, out: &mut Vec<At<'a, Token>>) {
        for child in &self.children {
            match child {
                Element::Node(node) => node.collect_tokens(offset, out),
                Element::Token(token) => out.push(At {
                    item: token,
                    start: offset,
                }),
            }
            offset += child.len();
        }
    }

    /// The token at `offset` and the nodes above it. Between two tokens,
    /// `Bias::Left` picks the one that ends there and `Bias::Right` the one
    /// that starts there.
    pub fn covering(&self, offset: usize, bias: Bias) -> Option<Cover<'_>> {
        if offset > self.len {
            return None;
        }
        let mut nodes = vec![At { item: self, start: 0 }];
        loop {
            let at = *nodes.last()?;
            let mut child_start = at.start;
            let mut chosen = None;
            for child in &at.item.children {
                let child_end = child_start + child.len();
                let inside = match bias {
                    Bias::Right => child_start <= offset && offset < child_end,
                    Bias::Left => child_start < offset && offset <= child_end,
                };
                if inside {
                    chosen = Some((child, child_start));
                    break;
                }
                child_start = child_end;
            }
            // At the very end (or start) of a node, the nearest child counts.
            let (child, start) = match chosen {
                Some(found) => found,
                None => {
                    let last = at.item.children.iter().rev().find(|c| !c.is_empty());
                    let first = at.item.children.iter().find(|c| !c.is_empty());
                    let child = match bias {
                        Bias::Left => first.or(last)?,
                        Bias::Right => last.or(first)?,
                    };
                    let start = at.start
                        + at.item
                            .children
                            .iter()
                            .take_while(|c| !std::ptr::eq(*c, child))
                            .map(Element::len)
                            .sum::<usize>();
                    (child, start)
                }
            };
            match child {
                Element::Node(node) => nodes.push(At { item: &**node, start }),
                Element::Token(token) => {
                    return Some(Cover {
                        nodes,
                        token: At { item: token, start },
                    });
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bias {
    Left,
    Right,
}

/// A token and the nodes that hold it, outermost first.
#[derive(Debug, Clone)]
pub struct Cover<'a> {
    pub nodes: Vec<At<'a, Node>>,
    pub token: At<'a, Token>,
}

impl<'a> Cover<'a> {
    /// The nodes holding the token, innermost first.
    pub fn ancestors(&self) -> impl Iterator<Item = &At<'a, Node>> {
        self.nodes.iter().rev()
    }

    /// The innermost node of `kind` holding the token.
    pub fn ancestor(&self, kind: SyntaxKind) -> Option<At<'a, Node>> {
        self.ancestors().find(|at| at.item.kind == kind).copied()
    }

    pub fn token_range(&self) -> Range<usize> {
        self.token.range(self.token.item.len())
    }
}

/// Builds a tree from a flat sequence of calls, the way a parser reads
/// text: open a node, add its tokens and inner nodes, close it.
#[derive(Debug, Default)]
pub struct Builder {
    /// Each open node's kind and where its children start in `children`.
    open: Vec<(SyntaxKind, usize)>,
    children: Vec<Element>,
}

/// A point to come back to and wrap what followed in a node, for when a
/// parser only learns what it has read afterwards (`a + b`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint(usize);

impl Builder {
    pub fn new() -> Self {
        Builder::default()
    }

    pub fn start_node(&mut self, kind: SyntaxKind) {
        self.open.push((kind, self.children.len()));
    }

    pub fn token(&mut self, kind: SyntaxKind, text: &str) {
        self.children.push(Element::Token(Token {
            kind,
            text: text.into(),
        }));
    }

    /// Add a subtree built earlier, such as an unchanged statement.
    pub fn node(&mut self, node: Arc<Node>) {
        self.children.push(Element::Node(node));
    }

    pub fn finish_node(&mut self) {
        let Some((kind, first)) = self.open.pop() else {
            return;
        };
        let children = self.children.split_off(first);
        self.children.push(Element::Node(Arc::new(Node::new(kind, children))));
    }

    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint(self.children.len())
    }

    /// Open a node that starts at `checkpoint`, taking in what was added
    /// since.
    pub fn start_node_at(&mut self, checkpoint: Checkpoint, kind: SyntaxKind) {
        let first = checkpoint.0.min(self.children.len());
        self.open.push((kind, first));
    }

    /// The finished tree. Nodes left open are closed, and several top-level
    /// elements are wrapped in a `DOCUMENT` node, so this never fails.
    pub fn finish(mut self) -> Arc<Node> {
        while !self.open.is_empty() {
            self.finish_node();
        }
        match self.children.as_slice() {
            [Element::Node(node)] => Arc::clone(node),
            _ => Arc::new(Node::new(SyntaxKind::DOCUMENT, self.children)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: SyntaxKind = SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND);

    fn sample() -> Arc<Node> {
        // `SELECT (a)  -- c` as DOCUMENT[STATEMENT[SELECT ws GROUP[( a )]] ws comment]
        let mut b = Builder::new();
        b.start_node(SyntaxKind::DOCUMENT);
        b.start_node(SyntaxKind::STATEMENT);
        b.token(SyntaxKind::WORD, "SELECT");
        b.token(SyntaxKind::WHITESPACE, " ");
        b.start_node(SyntaxKind::GROUP);
        b.token(SyntaxKind::OPEN_BRACKET, "(");
        b.token(NAME, "a");
        b.token(SyntaxKind::CLOSE_BRACKET, ")");
        b.finish_node();
        b.finish_node();
        b.token(SyntaxKind::WHITESPACE, "  ");
        b.token(SyntaxKind::LINE_COMMENT, "-- c");
        b.finish_node();
        b.finish()
    }

    #[test]
    fn the_tree_prints_back_to_its_text() {
        let tree = sample();
        assert_eq!(tree.text(), "SELECT (a)  -- c");
        assert_eq!(tree.len(), 16);
        let kinds: Vec<SyntaxKind> = tree.nodes(0).iter().map(|at| at.item.kind).collect();
        assert_eq!(kinds, [SyntaxKind::DOCUMENT, SyntaxKind::STATEMENT, SyntaxKind::GROUP]);
        let group = tree.nodes(0)[2];
        assert_eq!(group.start, 7);
    }

    #[test]
    fn the_token_at_an_offset_knows_its_ancestors() {
        let tree = sample();
        let cover = tree.covering(8, Bias::Right).unwrap();
        assert_eq!(&*cover.token.item.text, "a");
        assert_eq!(cover.token_range(), 8..9);
        let kinds: Vec<SyntaxKind> = cover.ancestors().map(|at| at.item.kind).collect();
        assert_eq!(kinds, [SyntaxKind::GROUP, SyntaxKind::STATEMENT, SyntaxKind::DOCUMENT]);
        assert_eq!(cover.ancestor(SyntaxKind::STATEMENT).unwrap().start, 0);
        // Between `SELECT` and the space, each bias picks its side.
        assert_eq!(&*tree.covering(6, Bias::Left).unwrap().token.item.text, "SELECT");
        assert_eq!(&*tree.covering(6, Bias::Right).unwrap().token.item.text, " ");
        // The very end belongs to the last token.
        assert_eq!(&*tree.covering(16, Bias::Right).unwrap().token.item.text, "-- c");
        assert!(tree.covering(17, Bias::Right).is_none());
    }

    #[test]
    fn a_checkpoint_wraps_what_came_after_it() {
        let mut b = Builder::new();
        b.start_node(SyntaxKind::STATEMENT);
        let checkpoint = b.checkpoint();
        b.token(NAME, "a");
        b.token(SyntaxKind::PUNCT, "+");
        b.token(NAME, "b");
        b.start_node_at(checkpoint, SyntaxKind::GROUP);
        b.finish_node();
        b.finish_node();
        let tree = b.finish();
        assert_eq!(tree.kind, SyntaxKind::STATEMENT);
        assert_eq!(tree.children().len(), 1);
        assert_eq!(tree.children()[0].kind(), SyntaxKind::GROUP);
        assert_eq!(tree.text(), "a+b");
    }
}
