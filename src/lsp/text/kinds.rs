//! The token and node kinds the text languages share. Each language says
//! what they mean to the generic features in its own `KindTable`, and
//! numbers kinds of its own from `LANGUAGE_NODES` on.

use crate::lsp::syntax::SyntaxKind;

const fn kind(n: u16) -> SyntaxKind {
    SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND + n)
}

// Tokens. A lexer gives a word as `NAME`; the parser renames it once it
// knows what the word is (a keyword, a function, a label ...).

/// A word with a meaning of its own in the language.
pub const KEYWORD: SyntaxKind = kind(0);
/// A name whose role is not one below, or not yet known.
pub const NAME: SyntaxKind = kind(1);
/// A variable or other name a query binds itself.
pub const VARIABLE: SyntaxKind = kind(2);
pub const FUNCTION: SyntaxKind = kind(3);
/// A catalog object: a table, a metric, a log group.
pub const TABLE: SyntaxKind = kind(4);
/// A column, field, property key or label name.
pub const FIELD: SyntaxKind = kind(5);
/// A node label or relationship type (Cypher).
pub const LABEL: SyntaxKind = kind(6);
pub const PARAMETER: SyntaxKind = kind(7);
pub const OPERATOR: SyntaxKind = kind(8);
/// A time span such as `5m`.
pub const DURATION: SyntaxKind = kind(9);
pub const REGEX: SyntaxKind = kind(10);
pub const PIPE: SyntaxKind = kind(11);
pub const COMMA: SyntaxKind = kind(12);
pub const DOT: SyntaxKind = kind(13);
pub const COLON: SyntaxKind = kind(14);
pub const L_PAREN: SyntaxKind = kind(15);
pub const R_PAREN: SyntaxKind = kind(16);
pub const L_BRACKET: SyntaxKind = kind(17);
pub const R_BRACKET: SyntaxKind = kind(18);
pub const L_BRACE: SyntaxKind = kind(19);
pub const R_BRACE: SyntaxKind = kind(20);
/// A literal word such as `true` or `null`.
pub const CONSTANT: SyntaxKind = kind(21);
/// A type name, such as `long` in KQL.
pub const TYPE: SyntaxKind = kind(22);
/// A character the language has no use for.
pub const UNKNOWN: SyntaxKind = kind(23);
/// A header line gridpnt reads before a query (`# range 1h`, `-- log
/// groups: a`). Kept as a comment kind so parsers skip it.
pub const HEADER: SyntaxKind = SyntaxKind::LINE_COMMENT;

// Nodes every language uses.

/// One clause (Cypher), command (Logs Insights) or pipeline stage.
pub const CLAUSE: SyntaxKind = kind(32);
/// A function call: its name and its `ARGS`.
pub const CALL: SyntaxKind = kind(33);
/// A call's bracketed arguments.
pub const ARGS: SyntaxKind = kind(34);
pub const BINARY: SyntaxKind = kind(35);
pub const UNARY: SyntaxKind = kind(36);
/// An expression in round brackets.
pub const PAREN: SyntaxKind = kind(37);
/// A list in square brackets.
pub const LIST: SyntaxKind = kind(38);
/// A map, record or label set in braces.
pub const MAP: SyntaxKind = kind(39);
/// `name = value`, `name: value`, `value AS name`.
pub const ASSIGNMENT: SyntaxKind = kind(40);
/// A list of names, such as the labels after `by`.
pub const NAMES: SyntaxKind = kind(41);
/// A pipeline of stages.
pub const PIPELINE: SyntaxKind = kind(42);
/// A query nested in another.
pub const SUBQUERY: SyntaxKind = kind(43);
/// Text a parser reads only as balanced tokens.
pub const TOKENS: SyntaxKind = kind(44);

/// Where each language numbers its own node kinds from.
pub const LANGUAGE_NODES: u16 = SyntaxKind::FIRST_LANGUAGE_KIND + 64;

/// A language's own node kind number `n`.
pub const fn language_node(n: u16) -> SyntaxKind {
    SyntaxKind(LANGUAGE_NODES + n)
}

/// Whether `kind` opens a bracket.
pub fn is_open(kind: SyntaxKind) -> bool {
    matches!(kind, L_PAREN | L_BRACKET | L_BRACE)
}

/// Whether `kind` closes a bracket.
pub fn is_close(kind: SyntaxKind) -> bool {
    matches!(kind, R_PAREN | R_BRACKET | R_BRACE)
}

/// The kind that closes what `open` opens.
pub fn closer(open: SyntaxKind) -> SyntaxKind {
    match open {
        L_PAREN => R_PAREN,
        L_BRACKET => R_BRACKET,
        _ => R_BRACE,
    }
}

/// Whether a token of `kind` is a word of some sort: a name, keyword or
/// any of the roles a parser gives a name.
pub fn is_word(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        KEYWORD | NAME | VARIABLE | FUNCTION | TABLE | FIELD | LABEL | CONSTANT | TYPE
    ) || kind == SyntaxKind::QUOTED_NAME
}
