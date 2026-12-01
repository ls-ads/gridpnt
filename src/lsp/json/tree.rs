//! Reading a parsed statement: objects and their members, lists and their
//! values, the parts of a shell command, and where the cursor stands.
//!
//! Everything here borrows from the tree and counts offsets from the
//! statement's start.

use std::ops::Range;

use super::lexer::{
    ARGUMENTS, ARRAY, CALL, COLLECTION, COLON, COMMA, CONSTRUCTION, CONSTRUCTOR, DB, DOT, KEY, L_BRACE, L_BRACKET,
    L_PAREN, LITERAL, MEMBER, METHOD, OBJECT, OPERATOR, R_BRACKET, R_PAREN, SHELL,
};
use super::parser::unquote;
use crate::lsp::syntax::{At, Bias, Element, Node, SyntaxKind, Token};

pub type NodeAt<'a> = At<'a, Node>;
pub type TokenAt<'a> = At<'a, Token>;

/// One part of the tree that is not whitespace or a comment: a node (an
/// object, a list, a member, a call, an error) or a token.
#[derive(Debug, Clone, Copy)]
pub enum Value<'a> {
    Node(NodeAt<'a>),
    Token(TokenAt<'a>),
}

impl<'a> Value<'a> {
    pub fn kind(&self) -> SyntaxKind {
        match self {
            Value::Node(node) => node.item.kind,
            Value::Token(token) => token.item.kind,
        }
    }

    pub fn range(&self) -> Range<usize> {
        match self {
            Value::Node(node) => node.range(node.item.len()),
            Value::Token(token) => token.range(token.item.len()),
        }
    }

    pub fn node(&self) -> Option<NodeAt<'a>> {
        match self {
            Value::Node(node) => Some(*node),
            Value::Token(_) => None,
        }
    }

    pub fn token(&self) -> Option<TokenAt<'a>> {
        match self {
            Value::Token(token) => Some(*token),
            Value::Node(_) => None,
        }
    }

    pub fn object(&self) -> Option<NodeAt<'a>> {
        self.node().filter(|node| node.item.kind == OBJECT)
    }

    pub fn list(&self) -> Option<NodeAt<'a>> {
        self.node().filter(|node| node.item.kind == ARRAY)
    }

    pub fn is_string(&self) -> bool {
        matches!(self.kind(), SyntaxKind::STRING | SyntaxKind::UNTERMINATED)
    }

    /// A string value's text, without quotes and with escapes decoded.
    pub fn string(&self) -> Option<String> {
        let token = self.token().filter(|_| self.is_string())?;
        Some(unquote(&token.item.text))
    }

    /// The text of a token value, as written.
    pub fn text(&self) -> Option<&'a str> {
        self.token().map(|token| &*token.item.text)
    }
}

/// The parts of `node` that are not whitespace or comments, in order.
pub fn children(node: NodeAt<'_>) -> Vec<Value<'_>> {
    let mut out = Vec::new();
    let mut offset = node.start;
    for child in node.item.children() {
        match child {
            Element::Node(inner) => out.push(Value::Node(At {
                item: &**inner,
                start: offset,
            })),
            Element::Token(token) if !token.kind.is_trivia() => out.push(Value::Token(At {
                item: token,
                start: offset,
            })),
            Element::Token(_) => {}
        }
        offset += child.len();
    }
    out
}

/// The statement's own value: its object, list, scalar or shell command.
pub fn top(tree: &Node) -> Option<Value<'_>> {
    children(At { item: tree, start: 0 })
        .into_iter()
        .find(|part| part.kind() != SyntaxKind::ERROR)
}

/// One `key: value` of an object.
#[derive(Debug, Clone, Copy)]
pub struct Member<'a> {
    pub node: NodeAt<'a>,
    pub key: Option<TokenAt<'a>>,
    pub value: Option<Value<'a>>,
}

impl Member<'_> {
    /// The key's name, without quotes.
    pub fn name(&self) -> Option<String> {
        self.key.map(|key| unquote(&key.item.text))
    }

    /// Where the key's text is, inside its quotes.
    pub fn name_range(&self) -> Option<Range<usize>> {
        self.key.map(|key| content(key))
    }
}

/// The members of an object, in order.
pub fn members(object: NodeAt<'_>) -> Vec<Member<'_>> {
    children(object)
        .into_iter()
        .filter_map(|part| part.node().filter(|node| node.item.kind == MEMBER))
        .map(member)
        .collect()
}

fn member(node: NodeAt<'_>) -> Member<'_> {
    let parts = children(node);
    let key = parts
        .first()
        .and_then(Value::token)
        .filter(|token| matches!(token.item.kind, KEY | OPERATOR));
    let value = parts
        .iter()
        .skip(usize::from(key.is_some()))
        .find(|part| part.kind() != COLON)
        .copied();
    Member { node, key, value }
}

/// The member of `object` called `name`, if there is one.
pub fn member_named<'a>(object: NodeAt<'a>, name: &str) -> Option<Member<'a>> {
    members(object)
        .into_iter()
        .find(|member| member.name().as_deref() == Some(name))
}

/// The values of a list, or of a call's arguments, in order.
pub fn elements(list: NodeAt<'_>) -> Vec<Value<'_>> {
    children(list)
        .into_iter()
        .filter(|part| !matches!(part.kind(), L_BRACKET | R_BRACKET | L_PAREN | R_PAREN | COMMA))
        .collect()
}

/// A token's text without its quotes: what a key or string says.
pub fn content(token: TokenAt<'_>) -> Range<usize> {
    let text = &*token.item.text;
    let start = token.start;
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''));
    match quote {
        Some(quote) => {
            let closed = text.len() > 1 && text.ends_with(quote) && token.item.kind != SyntaxKind::UNTERMINATED;
            start + 1..start + text.len() - usize::from(closed)
        }
        None => start..start + text.len(),
    }
}

/// A shell command: `db.<collection>.<method>(...)` and its modifiers.
#[derive(Debug, Clone)]
pub struct Shell<'a> {
    pub node: NodeAt<'a>,
    /// The dotted parts of the collection's name.
    pub segments: Vec<TokenAt<'a>>,
    /// The method, then its modifiers.
    pub calls: Vec<Call<'a>>,
}

#[derive(Debug, Clone, Copy)]
pub struct Call<'a> {
    pub node: NodeAt<'a>,
    pub method: TokenAt<'a>,
    pub arguments: Option<NodeAt<'a>>,
}

impl Call<'_> {
    pub fn name(&self) -> &str {
        &self.method.item.text
    }
}

impl Shell<'_> {
    /// The collection's whole name, dots and all.
    pub fn collection(&self) -> Option<String> {
        (!self.segments.is_empty()).then(|| {
            self.segments
                .iter()
                .map(|segment| &*segment.item.text)
                .collect::<Vec<_>>()
                .join(".")
        })
    }

    /// Where the collection's name is written.
    pub fn collection_range(&self) -> Option<Range<usize>> {
        let first = self.segments.first()?;
        let last = self.segments.last()?;
        Some(first.start..last.start + last.item.len())
    }
}

pub fn shell(node: NodeAt<'_>) -> Shell<'_> {
    let mut segments = Vec::new();
    let mut calls = Vec::new();
    for part in children(node) {
        match part {
            Value::Token(token) if token.item.kind == COLLECTION => segments.push(token),
            Value::Node(call) if call.item.kind == CALL => {
                let parts = children(call);
                let method = parts.iter().find_map(|p| p.token().filter(|t| t.item.kind == METHOD));
                let arguments = parts.iter().find_map(|p| p.node().filter(|n| n.item.kind == ARGUMENTS));
                if let Some(method) = method {
                    calls.push(Call {
                        node: call,
                        method,
                        arguments,
                    });
                }
            }
            _ => {}
        }
    }
    Shell { node, segments, calls }
}

/// One step down from a statement's value: into a key of an object, or an
/// item of a list or of a call's arguments.
#[derive(Debug, Clone, Copy)]
pub struct Step<'a> {
    /// The object, list or arguments the step goes into.
    pub within: NodeAt<'a>,
    pub to: To<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To<'a> {
    Key(&'a str),
    Index(usize),
}

/// A shell method whose arguments a place is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InCall {
    pub method: String,
    /// False for the main method, true for a modifier such as `.sort()`.
    pub modifier: bool,
}

/// What the cursor is writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// A key of the object the steps lead to.
    Key { quoted: bool },
    /// The value the steps lead to.
    Value { quoted: bool },
    /// A collection's name after `db.`.
    Collection,
    /// A method after `db.<collection>.`, which may also be more of the
    /// collection's name.
    Method,
    /// A modifier after `find(...)`.
    Modifier,
}

/// Where the cursor stands, for completion and hover.
#[derive(Debug, Clone)]
pub struct Spot<'a> {
    /// The shell method whose arguments the steps start in, if any.
    pub call: Option<InCall>,
    /// From the statement's value (or the call's arguments) down to the
    /// value being written, or to the object whose key is being written.
    pub steps: Vec<Step<'a>>,
    pub place: Place,
    /// What a completion replaces: the word, or the text inside quotes,
    /// around the cursor.
    pub range: Range<usize>,
    /// The token being written, if any.
    pub token: Option<TokenAt<'a>>,
    /// The object a key is being written in.
    pub object: Option<NodeAt<'a>>,
    /// The shell command around the cursor, if any.
    pub shell: Option<NodeAt<'a>>,
}

/// Whether the cursor at `offset` is writing `token`: inside it, or just
/// after a word or an unclosed string.
fn writing(token: TokenAt<'_>, offset: usize) -> bool {
    let range = token.range(token.item.len());
    match token.item.kind {
        SyntaxKind::STRING => range.start < offset && offset < range.end,
        SyntaxKind::UNTERMINATED => range.start < offset && offset <= range.end,
        SyntaxKind::WORD | SyntaxKind::NUMBER | LITERAL | KEY | OPERATOR | DB | COLLECTION | METHOD | CONSTRUCTOR => {
            let quoted = token.item.text.starts_with(['"', '\'']);
            let closed = quoted && token.item.text.len() > 1 && token.item.text.ends_with(&token.item.text[..1]);
            if closed {
                range.start < offset && offset < range.end
            } else {
                range.start < offset && offset <= range.end
            }
        }
        _ => false,
    }
}

/// Where the cursor at `offset` stands in a statement's tree.
pub fn locate(tree: &Node, offset: usize) -> Option<Spot<'_>> {
    let cover = tree.covering(offset, Bias::Left)?;
    let chain: Vec<NodeAt<'_>> = cover.nodes.clone();
    let token = cover.token;
    if writing(token, offset) {
        return spot_in_token(&chain, token, offset);
    }
    // Between tokens: the last token before the cursor says what comes.
    let previous = last_token_before(tree, offset)?;
    let chain = chain_to(tree, previous.start);
    let parent = *chain.last()?;
    let here = offset..offset;
    let quoted = false;
    match (previous.item.kind, parent.item.kind) {
        (L_BRACE | COMMA, OBJECT) => Some(spot(&chain, Place::Key { quoted }, here, None)),
        (COLON, MEMBER) => Some(spot(&chain, Place::Value { quoted }, here, None)),
        (L_BRACKET | COMMA, ARRAY) | (L_PAREN | COMMA, ARGUMENTS) => {
            let index = children(parent)
                .iter()
                .filter(|part| part.kind() == COMMA && part.range().end <= offset)
                .count();
            let mut found = spot(&chain, Place::Value { quoted }, here, None);
            push_index(&mut found, parent, index, &chain);
            Some(found)
        }
        (DOT, SHELL) => {
            let before = children(parent)
                .into_iter()
                .take_while(|part| part.range().end <= previous.start)
                .last()?;
            let place = match before.kind() {
                DB => Place::Collection,
                COLLECTION => Place::Method,
                _ => Place::Modifier,
            };
            Some(Spot {
                call: None,
                steps: Vec::new(),
                place,
                range: here,
                token: None,
                object: None,
                shell: Some(parent),
            })
        }
        _ => None,
    }
}

/// The spot for a cursor inside (or at the end of) `token`.
fn spot_in_token<'a>(chain: &[NodeAt<'a>], token: TokenAt<'a>, offset: usize) -> Option<Spot<'a>> {
    let parent = *chain.last()?;
    let kind = token.item.kind;
    let range = content(token);
    let quoted = token.item.text.starts_with(['"', '\'']);
    // What completion replaces: the word around the cursor.
    let word = range.start.min(offset)..range.end.max(offset);
    match (kind, parent.item.kind) {
        (KEY | OPERATOR, MEMBER) => {
            let owner = &chain[..chain.len() - 1];
            let mut found = spot(owner, Place::Key { quoted }, word, Some(token));
            found.token = Some(token);
            Some(found)
        }
        (DB | COLLECTION, SHELL) => Some(Spot {
            call: None,
            steps: Vec::new(),
            place: if kind == DB {
                Place::Collection
            } else {
                collection_or_method(parent, token)
            },
            range: word,
            token: Some(token),
            object: None,
            shell: Some(parent),
        }),
        (METHOD, CALL) => {
            let shell = chain.iter().rev().find(|node| node.item.kind == SHELL).copied()?;
            let first = shell_first_call(shell).is_some_and(|call| call.start == parent.start);
            Some(Spot {
                call: None,
                steps: Vec::new(),
                place: if first { Place::Method } else { Place::Modifier },
                range: word,
                token: Some(token),
                object: None,
                shell: Some(shell),
            })
        }
        (CONSTRUCTOR, CONSTRUCTION) => {
            // A constructor's name stands where a value does.
            let owner = &chain[..chain.len() - 1];
            value_spot(owner, Value::Node(parent), word, token, false)
        }
        (_, MEMBER | ARRAY | ARGUMENTS | SyntaxKind::STATEMENT) => {
            value_spot(chain, Value::Token(token), word, token, quoted)
        }
        (_, SyntaxKind::ERROR) => {
            let owner = &chain[..chain.len() - 1];
            value_spot(owner, Value::Node(parent), word, token, quoted)
        }
        _ => None,
    }
}

/// The spot for a value being written: `value` sits in the innermost of
/// `chain`.
fn value_spot<'a>(
    chain: &[NodeAt<'a>],
    value: Value<'a>,
    range: Range<usize>,
    token: TokenAt<'a>,
    quoted: bool,
) -> Option<Spot<'a>> {
    let parent = *chain.last()?;
    let mut found = spot(chain, Place::Value { quoted }, range, Some(token));
    if matches!(parent.item.kind, ARRAY | ARGUMENTS) {
        let index = elements(parent)
            .iter()
            .position(|part| part.range().start == value.range().start)?;
        push_index(&mut found, parent, index, chain);
    }
    Some(found)
}

fn push_index<'a>(found: &mut Spot<'a>, list: NodeAt<'a>, index: usize, chain: &[NodeAt<'a>]) {
    if list.item.kind == ARGUMENTS
        && found.call.is_none()
        && let Some(call) = call_of(chain, list)
    {
        found.call = Some(call);
        found.steps.clear();
    }
    found.steps.push(Step {
        within: list,
        to: To::Index(index),
    });
}

/// After a collection's part, the next name may be the method (which the
/// parser takes as a part until it sees `(`).
fn collection_or_method(shell_node: NodeAt<'_>, token: TokenAt<'_>) -> Place {
    let parts = children(shell_node);
    let is_last_part = parts
        .iter()
        .rfind(|part| part.kind() == COLLECTION)
        .is_some_and(|last| last.range().start == token.start);
    let first_part = parts
        .iter()
        .find(|part| part.kind() == COLLECTION)
        .is_some_and(|first| first.range().start == token.start);
    if is_last_part && !first_part {
        Place::Method
    } else {
        Place::Collection
    }
}

fn shell_first_call(shell: NodeAt<'_>) -> Option<NodeAt<'_>> {
    children(shell)
        .into_iter()
        .find_map(|part| part.node().filter(|node| node.item.kind == CALL))
}

/// The shell call whose arguments `list` is, if it is one (rather than a
/// constructor's).
fn call_of<'a>(chain: &[NodeAt<'a>], list: NodeAt<'a>) -> Option<InCall> {
    let at = chain
        .iter()
        .position(|node| node.start == list.start && node.item.kind == ARGUMENTS)?;
    let call = *chain.get(at.checked_sub(1)?)?;
    if call.item.kind != CALL {
        return None;
    }
    let shell = *chain.get(at.checked_sub(2)?)?;
    let method = children(call)
        .into_iter()
        .find_map(|part| part.token().filter(|t| t.item.kind == METHOD))?;
    let first = shell_first_call(shell).is_some_and(|first| first.start == call.start);
    Some(InCall {
        method: method.item.text.to_string(),
        modifier: !first,
    })
}

/// A spot whose steps follow `chain` from the statement down.
fn spot<'a>(chain: &[NodeAt<'a>], place: Place, range: Range<usize>, token: Option<TokenAt<'a>>) -> Spot<'a> {
    let mut call = None;
    let mut steps = Vec::new();
    for pair in chain.windows(2) {
        let (outer, inner) = (pair[0], pair[1]);
        match outer.item.kind {
            OBJECT if inner.item.kind == MEMBER => {
                let name = member(inner).key.map_or("", |key| key_text(key));
                steps.push(Step {
                    within: outer,
                    to: To::Key(name),
                });
            }
            ARRAY | ARGUMENTS => {
                let Some(index) = elements(outer)
                    .iter()
                    .position(|part| part.range().start == inner.start)
                else {
                    continue;
                };
                if outer.item.kind == ARGUMENTS
                    && let Some(found) = call_of(chain, outer)
                {
                    call = Some(found);
                    steps.clear();
                }
                steps.push(Step {
                    within: outer,
                    to: To::Index(index),
                });
            }
            CONSTRUCTION => {
                // Inside a constructor's arguments nothing has a schema.
                steps.clear();
                call = Some(InCall {
                    method: String::new(),
                    modifier: true,
                });
            }
            _ => {}
        }
    }
    // A key being written lives in the last object of the chain.
    let object = match place {
        Place::Key { .. } => chain.last().copied().filter(|last| last.item.kind == OBJECT),
        _ => None,
    };
    let shell = chain.iter().find(|node| node.item.kind == SHELL).copied();
    Spot {
        call,
        steps,
        place,
        object,
        range,
        token,
        shell,
    }
}

/// A key token's text without quotes, as it is written (escapes and all).
pub fn key_text<'a>(key: TokenAt<'a>) -> &'a str {
    let text: &'a str = &key.item.text;
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''));
    match quote {
        Some(quote) => {
            let body = &text[1..];
            body.strip_suffix(quote).unwrap_or(body)
        }
        None => text,
    }
}

/// The nodes holding the token that starts at `start`, outermost first.
fn chain_to(tree: &Node, start: usize) -> Vec<NodeAt<'_>> {
    tree.covering(start, Bias::Right)
        .map(|cover| cover.nodes)
        .unwrap_or_default()
}

/// The last token that is not whitespace or a comment and ends at or
/// before `offset`.
pub fn last_token_before(tree: &Node, offset: usize) -> Option<TokenAt<'_>> {
    last_in(At { item: tree, start: 0 }, offset)
}

fn last_in(node: NodeAt<'_>, offset: usize) -> Option<TokenAt<'_>> {
    let mut starts = Vec::with_capacity(node.item.children().len());
    let mut at = node.start;
    for child in node.item.children() {
        starts.push(at);
        at += child.len();
    }
    for (child, start) in node.item.children().iter().zip(starts).rev() {
        if start >= offset {
            continue;
        }
        match child {
            Element::Token(token) if !token.kind.is_trivia() && start + token.len() <= offset => {
                return Some(At { item: token, start });
            }
            Element::Token(_) => {}
            Element::Node(inner) => {
                if let Some(found) = last_in(At { item: &**inner, start }, offset) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// The tokens of `node` that are not trivia, with where each starts.
pub fn significant_tokens(node: NodeAt<'_>) -> Vec<TokenAt<'_>> {
    node.item
        .tokens(node.start)
        .into_iter()
        .filter(|token| !token.item.kind.is_trivia())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::json::parser::parse;

    fn at(text: &str) -> (String, usize) {
        let offset = text.find('|').unwrap();
        (text.replacen('|', "", 1), offset)
    }

    fn describe(text: &str, shell: bool) -> String {
        let (text, offset) = at(text);
        let (tree, _) = parse(&text, shell);
        let Some(spot) = locate(&tree, offset) else {
            return "none".into();
        };
        let steps: Vec<String> = spot
            .steps
            .iter()
            .map(|step| match step.to {
                To::Key(name) => format!(".{name}"),
                To::Index(i) => format!("[{i}]"),
            })
            .collect();
        let call = spot.call.as_ref().map_or(String::new(), |c| {
            format!("{}{} ", c.method, if c.modifier { "*" } else { "" })
        });
        format!(
            "{call}{:?} {} {:?}",
            spot.place,
            steps.join(""),
            &text[spot.range.clone()]
        )
    }

    #[test]
    fn the_cursor_is_found_in_keys_values_lists_and_calls() {
        assert_eq!(describe(r#"{"sel|"}"#, false), r#"Key { quoted: true }  "sel""#);
        assert_eq!(describe(r#"{"a": 1, |}"#, false), r#"Key { quoted: false }  """#);
        assert_eq!(
            describe(r#"{"selector": {|}}"#, false),
            r#"Key { quoted: false } .selector """#
        );
        assert_eq!(
            describe(r#"{"stale": "o|"}"#, false),
            r#"Value { quoted: true } .stale "o""#
        );
        assert_eq!(
            describe(r#"{"stale": |}"#, false),
            r#"Value { quoted: false } .stale """#
        );
        assert_eq!(
            describe(r#"{"fields": ["a", |]}"#, false),
            r#"Value { quoted: false } .fields[1] """#
        );
        assert_eq!(
            describe(r#"{"fields": ["a", "b|"]}"#, false),
            r#"Value { quoted: true } .fields[1] "b""#
        );
        assert_eq!(
            describe("db.people.find({age: {$g|}})", true),
            r#"find Key { quoted: false } [0].age "$g""#
        );
        assert_eq!(
            describe("db.people.find({}, {|})", true),
            r#"find Key { quoted: false } [1] """#
        );
        assert_eq!(
            describe("db.people.find().limit(|)", true),
            r#"limit* Value { quoted: false } [0] """#
        );
        assert_eq!(describe("db.|", true), r#"Collection  """#);
        assert_eq!(describe("db.peo|", true), r#"Collection  "peo""#);
        assert_eq!(describe("db.people.|", true), r#"Method  """#);
        assert_eq!(describe("db.people.fi|", true), r#"Method  "fi""#);
        assert_eq!(describe("db.people.find().|", true), r#"Modifier  """#);
        assert_eq!(describe("db.people.find().so|", true), r#"Modifier  "so""#);
        assert_eq!(
            describe("db.a.aggregate([{$match: {}}, {$gr|}])", true),
            r#"aggregate Key { quoted: false } [0][1] "$gr""#
        );
    }
}
