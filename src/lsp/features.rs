//! Features every language gets from its syntax tree, written once:
//! folding, selection ranges, semantic tokens and the document outline.
//! (EDIT-005, D-052)
//!
//! A language says what its node and token kinds mean in a `KindTable`;
//! nothing here knows any language. Results are in byte offsets; the
//! server turns them into lines and characters.

use std::ops::Range;

use super::syntax::{Bias, Node, SyntaxKind};

/// The semantic token types gridpnt reports, in the order of the legend
/// sent to the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenType {
    Keyword,
    Variable,
    String,
    Number,
    Comment,
    Operator,
    Function,
    Type,
    Parameter,
    Property,
    Namespace,
    Class,
    Regexp,
}

impl TokenType {
    /// The legend, by LSP's standard names.
    pub const LEGEND: [&'static str; 13] = [
        "keyword",
        "variable",
        "string",
        "number",
        "comment",
        "operator",
        "function",
        "type",
        "parameter",
        "property",
        "namespace",
        "class",
        "regexp",
    ];

    pub fn index(self) -> u32 {
        self as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldKind {
    Region,
    Comment,
}

/// LSP's symbol kinds that the outline uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Module = 2,
    Namespace = 3,
    Class = 5,
    Field = 8,
    Interface = 11,
    Function = 12,
    Variable = 13,
    Object = 19,
    Event = 24,
}

/// What a language's kinds mean to the generic features.
#[derive(Debug)]
pub struct KindTable {
    /// The semantic token type of each token kind. Kinds left out are left
    /// to the editor's own highlighting.
    pub tokens: &'static [(SyntaxKind, TokenType)],
    /// Node kinds that fold when they cover more than one line.
    pub folds: &'static [SyntaxKind],
    /// Node kinds listed in the outline.
    pub symbols: &'static [(SyntaxKind, SymbolKind)],
}

impl KindTable {
    fn token_type(&self, kind: SyntaxKind) -> Option<TokenType> {
        self.tokens.iter().find(|(k, _)| *k == kind).map(|(_, t)| *t)
    }

    fn symbol_kind(&self, kind: SyntaxKind) -> Option<SymbolKind> {
        self.symbols.iter().find(|(k, _)| *k == kind).map(|(_, s)| *s)
    }
}

/// What every language's first tree, from the shared scanner, is made of.
pub static BASIC_KINDS: KindTable = KindTable {
    tokens: &[
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::BLOCK_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
    ],
    folds: &[SyntaxKind::STATEMENT, SyntaxKind::GROUP],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fold {
    pub range: Range<usize>,
    pub kind: FoldKind,
}

/// Folds for nodes the table names, block comments, and runs of line
/// comments. Ranges that stay on one line are the server's to drop.
pub fn folds(root: &Node, text: &str, table: &KindTable) -> Vec<Fold> {
    let mut out = Vec::new();
    for at in root.nodes(0) {
        if table.folds.contains(&at.item.kind) {
            out.push(Fold {
                range: trimmed(at.item, at.start),
                kind: FoldKind::Region,
            });
        }
    }
    let mut run: Option<Range<usize>> = None;
    for at in root.tokens(0) {
        let token = at.item;
        let range = at.range(token.len());
        match token.kind {
            SyntaxKind::BLOCK_COMMENT => out.push(Fold {
                range,
                kind: FoldKind::Comment,
            }),
            SyntaxKind::LINE_COMMENT => {
                run = Some(match run.take() {
                    Some(earlier) => earlier.start..range.end,
                    None => range,
                });
            }
            // A single line break keeps a run of line comments going.
            SyntaxKind::WHITESPACE if text[range.clone()].matches('\n').count() <= 1 => {}
            _ => {
                if let Some(done) = run.take() {
                    out.push(Fold {
                        range: done,
                        kind: FoldKind::Comment,
                    });
                }
            }
        }
    }
    if let Some(done) = run {
        out.push(Fold {
            range: done,
            kind: FoldKind::Comment,
        });
    }
    out.sort_by_key(|fold| (fold.range.start, std::cmp::Reverse(fold.range.end)));
    out
}

/// A node's range without the whitespace and comments at its edges.
fn trimmed(node: &Node, start: usize) -> Range<usize> {
    let tokens = node.tokens(start);
    let first = tokens.iter().find(|t| !t.item.kind.is_trivia());
    let last = tokens.iter().rev().find(|t| !t.item.kind.is_trivia());
    match (first, last) {
        (Some(first), Some(last)) => first.start..last.start + last.item.len(),
        _ => start..start + node.len(),
    }
}

/// The ranges a selection grows through from `offset`: the token, then
/// each node around it, ending with the whole document.
pub fn selection(root: &Node, offset: usize) -> Vec<Range<usize>> {
    let Some(cover) = root.covering(offset, Bias::Right) else {
        return std::iter::once(0..root.len()).collect();
    };
    let mut ranges: Vec<Range<usize>> = Vec::new();
    if !cover.token.item.kind.is_trivia() {
        ranges.push(cover.token_range());
    }
    for at in cover.ancestors() {
        let range = if at.item.kind == SyntaxKind::DOCUMENT {
            at.range(at.item.len())
        } else {
            trimmed(at.item, at.start)
        };
        let grows = ranges
            .last()
            .is_none_or(|last| range.start <= last.start && range.end >= last.end && range != *last);
        if grows {
            ranges.push(range);
        }
    }
    ranges
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticToken {
    pub range: Range<usize>,
    pub token_type: TokenType,
}

/// One semantic token for each token whose kind the table maps.
pub fn semantic_tokens(root: &Node, table: &KindTable, within: Option<Range<usize>>) -> Vec<SemanticToken> {
    root.tokens(0)
        .into_iter()
        .filter_map(|at| {
            let range = at.range(at.item.len());
            if let Some(within) = &within
                && (range.end <= within.start || range.start >= within.end)
            {
                return None;
            }
            table
                .token_type(at.item.kind)
                .map(|token_type| SemanticToken { range, token_type })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub detail: String,
    pub kind: SymbolKind,
    pub range: Range<usize>,
    /// The part to highlight when the symbol is picked.
    pub selection: Range<usize>,
    pub children: Vec<Symbol>,
}

/// The outline: every node the table lists, named by its first line.
pub fn symbols(root: &Node, text: &str, table: &KindTable) -> Vec<Symbol> {
    let mut out = Vec::new();
    for at in root.nodes(0) {
        let Some(kind) = table.symbol_kind(at.item.kind) else {
            continue;
        };
        let range = trimmed(at.item, at.start);
        out.push(Symbol {
            name: first_line(&text[range.clone()]),
            detail: String::new(),
            kind,
            selection: range.start..range.start + text[range.clone()].find('\n').unwrap_or(range.len()),
            range,
            children: Vec::new(),
        });
    }
    out
}

/// The first line of `text` that is not a comment, with its spaces
/// collapsed and cut to a readable length.
pub fn first_line(text: &str) -> String {
    const MAX: usize = 60;
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !["--", "//", "#"].iter().any(|c| line.starts_with(c)))
        .or_else(|| text.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or("");
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > MAX {
        let cut: String = collapsed.chars().take(MAX - 1).collect();
        format!("{cut}…")
    } else {
        collapsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::syntax::Builder;

    /// `-- a\n-- b\nSELECT (1,\n2)` as a document with one statement.
    fn sample() -> (std::sync::Arc<Node>, &'static str) {
        let text = "-- a\n-- b\nSELECT (1,\n2)";
        let mut b = Builder::new();
        b.start_node(SyntaxKind::DOCUMENT);
        b.token(SyntaxKind::LINE_COMMENT, "-- a");
        b.token(SyntaxKind::WHITESPACE, "\n");
        b.token(SyntaxKind::LINE_COMMENT, "-- b");
        b.token(SyntaxKind::WHITESPACE, "\n");
        b.start_node(SyntaxKind::STATEMENT);
        b.token(SyntaxKind::WORD, "SELECT");
        b.token(SyntaxKind::WHITESPACE, " ");
        b.start_node(SyntaxKind::GROUP);
        b.token(SyntaxKind::OPEN_BRACKET, "(");
        b.token(SyntaxKind::NUMBER, "1");
        b.token(SyntaxKind::PUNCT, ",");
        b.token(SyntaxKind::WHITESPACE, "\n");
        b.token(SyntaxKind::NUMBER, "2");
        b.token(SyntaxKind::CLOSE_BRACKET, ")");
        b.finish_node();
        b.finish_node();
        b.finish_node();
        (b.finish(), text)
    }

    #[test]
    fn statements_groups_and_comment_runs_fold() {
        let (tree, text) = sample();
        let folds = folds(&tree, text, &BASIC_KINDS);
        let found: Vec<(&str, FoldKind)> = folds.iter().map(|f| (&text[f.range.clone()], f.kind)).collect();
        assert_eq!(
            found,
            [
                ("-- a\n-- b", FoldKind::Comment),
                ("SELECT (1,\n2)", FoldKind::Region),
                ("(1,\n2)", FoldKind::Region),
            ]
        );
    }

    #[test]
    fn selection_grows_from_the_token_to_the_document() {
        let (tree, text) = sample();
        let ranges: Vec<&str> = selection(&tree, text.find('1').unwrap())
            .into_iter()
            .map(|r| &text[r])
            .collect();
        assert_eq!(ranges, ["1", "(1,\n2)", "SELECT (1,\n2)", text]);
    }

    #[test]
    fn semantic_tokens_follow_the_table() {
        let (tree, text) = sample();
        let tokens = semantic_tokens(&tree, &BASIC_KINDS, None);
        let found: Vec<(&str, TokenType)> = tokens.iter().map(|t| (&text[t.range.clone()], t.token_type)).collect();
        assert_eq!(
            found,
            [
                ("-- a", TokenType::Comment),
                ("-- b", TokenType::Comment),
                ("1", TokenType::Number),
                ("2", TokenType::Number),
            ]
        );
        assert_eq!(semantic_tokens(&tree, &BASIC_KINDS, Some(0..4)).len(), 1);
    }

    #[test]
    fn the_outline_names_statements_by_their_first_line() {
        let (tree, text) = sample();
        let symbols = symbols(&tree, text, &BASIC_KINDS);
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].name, "SELECT (1,");
        assert_eq!(&text[symbols[0].selection.clone()], "SELECT (1,");
        assert_eq!(first_line(&"x".repeat(70)).chars().count(), 60);
    }
}
