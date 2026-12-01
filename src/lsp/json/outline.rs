//! The outline and semantic tokens of the JSON languages. (EDIT-005)
//!
//! Each statement is a symbol named by what it reads; its children are its
//! keys, or a pipeline's stages (with the stages of `$facet` and `$lookup`
//! pipelines inside them). Semantic tokens come from the tree's kinds, and
//! the filters inside Azure Table and Meilisearch strings, and MongoDB's
//! `$field` and `$$variable` strings, are highlighted word by word.

use std::ops::Range;

use super::lang::mql;
use super::lexer::{
    ARGUMENTS, ARRAY, COLLECTION, CONSTRUCTOR, DB, KEY, LITERAL, METHOD, OBJECT, OPERATOR, REGEX, SHELL,
};
use super::stmt::{self, Stmt};
use super::tree::{self, Member, NodeAt, Value};
use super::{meili, odata};
use crate::guard::QueryLanguage;
use crate::lsp::features::{self, KindTable, SemanticToken, Symbol, SymbolKind, TokenType};
use crate::lsp::service::Query;
use crate::lsp::syntax::SyntaxKind;

/// What the JSON tree's kinds mean to the generic features.
pub static JSON_KINDS: KindTable = KindTable {
    tokens: &[
        (KEY, TokenType::Property),
        (OPERATOR, TokenType::Keyword),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (LITERAL, TokenType::Keyword),
        (REGEX, TokenType::Regexp),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::BLOCK_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
        (DB, TokenType::Namespace),
        (COLLECTION, TokenType::Class),
        (METHOD, TokenType::Function),
        (CONSTRUCTOR, TokenType::Function),
    ],
    folds: &[SyntaxKind::STATEMENT, OBJECT, ARRAY, ARGUMENTS],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

/// The outline of one JSON statement.
pub fn statement_symbol(stmt: &Stmt<'_>) -> Option<Symbol> {
    let top = tree::top(stmt.tree())?;
    let local = trimmed(stmt);
    let first_line_end = stmt.text()[local.clone()]
        .find('\n')
        .map_or(local.end, |at| local.start + at);
    let mut symbol = Symbol {
        name: features::first_line(stmt.text()),
        detail: stmt.language.name.to_string(),
        kind: SymbolKind::Event,
        selection: stmt.absolute(local.start..first_line_end),
        range: stmt.absolute(local),
        children: Vec::new(),
    };
    match top {
        Value::Node(node) if node.item.kind == SHELL => {
            let shell = tree::shell(node);
            if let (Some(first), Some(collection)) = (shell.calls.first(), shell.collection()) {
                symbol.name = format!("db.{collection}.{}", first.name());
            }
            for (index, call) in shell.calls.iter().enumerate() {
                let Some(arguments) = call.arguments else { continue };
                if index == 0 && call.name() == "aggregate" {
                    if let Some(list) = tree::elements(arguments).first().and_then(Value::list) {
                        symbol.children.extend(stages(stmt, list));
                    }
                } else if index > 0 {
                    symbol.children.push(Symbol {
                        name: format!(".{}", call.name()),
                        detail: preview(stmt, arguments.range(arguments.item.len())),
                        kind: SymbolKind::Function,
                        range: stmt.absolute(call.node.range(call.node.item.len())),
                        selection: stmt.absolute(call.method.range(call.method.item.len())),
                        children: Vec::new(),
                    });
                }
            }
        }
        value => {
            let object = value.object()?;
            let members = tree::members(object);
            if stmt.language.shell
                && let Some(first) = members.first()
                && let Some(command) = first.name()
                && mql::COMMANDS.iter().any(|c| c.name == command)
            {
                let target = first
                    .value
                    .and_then(|v| v.string().or_else(|| v.text().map(str::to_string)));
                symbol.name = match target {
                    Some(target) => format!("{command} {target}"),
                    None => command,
                };
                symbol.children = members[1..].iter().map(|m| member_symbol(stmt, m)).collect();
            } else {
                symbol.children = members.iter().map(|m| member_symbol(stmt, m)).collect();
            }
        }
    }
    Some(symbol)
}

/// A statement's range without whitespace at its ends, in statement
/// offsets.
fn trimmed(stmt: &Stmt<'_>) -> Range<usize> {
    let text = stmt.text();
    let start = text.len() - text.trim_start().len();
    let end = text.trim_end().len();
    start..end.max(start)
}

fn preview(stmt: &Stmt<'_>, range: Range<usize>) -> String {
    features::first_line(&stmt.text()[range])
}

fn member_symbol(stmt: &Stmt<'_>, member: &Member<'_>) -> Symbol {
    let name = member.name().unwrap_or_default();
    let range = member.node.range(member.node.item.len());
    let selection = member.key.map_or(range.clone(), |k| k.range(k.item.len()));
    let mut children = Vec::new();
    if name == "pipeline"
        && let Some(list) = member.value.and_then(|v| v.list())
    {
        children = stages(stmt, list);
    }
    Symbol {
        detail: member.value.map_or(String::new(), |v| preview(stmt, v.range())),
        kind: if name.starts_with('$') {
            SymbolKind::Object
        } else {
            SymbolKind::Field
        },
        name,
        range: stmt.absolute(range),
        selection: stmt.absolute(selection),
        children,
    }
}

/// A pipeline's stages, with the pipelines inside `$facet`, `$lookup` and
/// `$unionWith`.
fn stages(stmt: &Stmt<'_>, list: NodeAt<'_>) -> Vec<Symbol> {
    let mut out = Vec::new();
    for stage in tree::elements(list) {
        let Some(object) = stage.object() else { continue };
        let Some(member) = tree::members(object).into_iter().next() else {
            continue;
        };
        let mut symbol = member_symbol(stmt, &member);
        symbol.range = stmt.absolute(stage.range());
        symbol.kind = SymbolKind::Object;
        if let Some(spec) = member.value.and_then(|v| v.object()) {
            match member.name().as_deref() {
                Some("$facet") => {
                    for facet in tree::members(spec) {
                        let mut child = member_symbol(stmt, &facet);
                        if let Some(list) = facet.value.and_then(|v| v.list()) {
                            child.children = stages(stmt, list);
                        }
                        symbol.children.push(child);
                    }
                }
                Some("$lookup" | "$unionWith") => {
                    if let Some(list) = tree::member_named(spec, "pipeline").and_then(|m| m.value?.list()) {
                        symbol.children = stages(stmt, list);
                    }
                }
                _ => {}
            }
        }
        out.push(symbol);
    }
    out
}

/// The document's outline.
pub fn symbols(q: &Query<'_>) -> Vec<Symbol> {
    stmt::all(q).iter().filter_map(statement_symbol).collect()
}

/// Semantic tokens: the tree's, with filters and MongoDB paths inside
/// strings read word by word.
pub fn semantic_tokens(q: &Query<'_>, within: Option<Range<usize>>) -> Vec<SemanticToken> {
    let base = features::semantic_tokens(&q.analysis.tree, &JSON_KINDS, within.clone());
    refine(q, base, within)
}

/// Replace the tokens of strings that hold a language of their own.
pub fn refine(q: &Query<'_>, base: Vec<SemanticToken>, within: Option<Range<usize>>) -> Vec<SemanticToken> {
    let language = q.context.dialect.language;
    let mut inner: Vec<(Range<usize>, Vec<SemanticToken>)> = Vec::new();
    for stmt in stmt::all(q) {
        let span = stmt.statement.range.clone();
        if let Some(within) = &within
            && (span.end <= within.start || span.start >= within.end)
        {
            continue;
        }
        for token in tree::significant_tokens(stmt.root()) {
            if token.item.kind != SyntaxKind::STRING {
                continue;
            }
            let content = tree::content(token);
            let text = &stmt.text()[content.clone()];
            let offset = stmt.start() + content.start;
            let words = match language {
                QueryLanguage::Mql => path_tokens(text, offset),
                QueryLanguage::AzureTable if is_filter(&stmt, token.start) => odata_tokens(text, offset),
                QueryLanguage::Meilisearch if is_filter(&stmt, token.start) => meili_tokens(text, offset),
                _ => continue,
            };
            if words.is_empty() {
                continue;
            }
            let whole = stmt.absolute(token.range(token.item.len()));
            inner.push((whole, fill(words, stmt.absolute(token.range(token.item.len())))));
        }
    }
    if inner.is_empty() {
        return base;
    }
    let mut out = Vec::with_capacity(base.len());
    for token in base {
        match inner.iter().position(|(range, _)| *range == token.range) {
            Some(at) => out.extend(inner.swap_remove(at).1),
            None => out.push(token),
        }
    }
    out
}

/// Whether the string starting at `at` is a filter: a value of the
/// top-level `filter` key, or an item of it.
fn is_filter(stmt: &Stmt<'_>, at: usize) -> bool {
    let Some(object) = tree::top(stmt.tree()).and_then(|v| v.object()) else {
        return false;
    };
    let Some(filter) = tree::member_named(object, "filter").and_then(|m| m.value) else {
        return false;
    };
    filter.range().contains(&at)
}

/// The string's pieces between `words`, as plain string tokens, so the
/// tokens still cover the string.
fn fill(words: Vec<SemanticToken>, whole: Range<usize>) -> Vec<SemanticToken> {
    let mut out = Vec::new();
    let mut at = whole.start;
    for word in words {
        if word.range.start > at {
            out.push(SemanticToken {
                range: at..word.range.start,
                token_type: TokenType::String,
            });
        }
        at = word.range.end;
        out.push(word);
    }
    if at < whole.end {
        out.push(SemanticToken {
            range: at..whole.end,
            token_type: TokenType::String,
        });
    }
    out
}

/// `$field` and `$$variable` in MongoDB strings.
fn path_tokens(text: &str, offset: usize) -> Vec<SemanticToken> {
    let is_name = |rest: &str| rest.starts_with(|c: char| c.is_alphabetic() || c == '_');
    let token_type = if let Some(rest) = text.strip_prefix("$$") {
        if !is_name(rest) {
            return Vec::new();
        }
        TokenType::Variable
    } else if let Some(rest) = text.strip_prefix('$') {
        if !is_name(rest) {
            return Vec::new();
        }
        TokenType::Property
    } else {
        return Vec::new();
    };
    vec![SemanticToken {
        range: offset..offset + text.len(),
        token_type,
    }]
}

fn odata_tokens(text: &str, offset: usize) -> Vec<SemanticToken> {
    odata::lex(text)
        .into_iter()
        .filter_map(|token| {
            let token_type = match token.kind {
                odata::TokenKind::Joiner | odata::TokenKind::Operator => TokenType::Keyword,
                odata::TokenKind::Property => TokenType::Property,
                odata::TokenKind::Literal
                    if text[token.range.clone()].starts_with(|c: char| c.is_ascii_digit() || c == '-') =>
                {
                    TokenType::Number
                }
                odata::TokenKind::Literal => TokenType::String,
                _ => return None,
            };
            Some(SemanticToken {
                range: offset + token.range.start..offset + token.range.end,
                token_type,
            })
        })
        .collect()
}

fn meili_tokens(text: &str, offset: usize) -> Vec<SemanticToken> {
    use meili::TokenKind as K;
    let mut out = Vec::new();
    // After a comparison, `TO`, `CONTAINS`, `WITH`, `[` or `,`, a word is
    // a value; elsewhere it is an attribute.
    let mut value_next = false;
    for token in meili::lex(text) {
        let piece = &text[token.range.clone()];
        let token_type = match token.kind {
            K::Compare => {
                value_next = true;
                TokenType::Operator
            }
            K::OpenList | K::Comma => {
                value_next = true;
                continue;
            }
            K::CloseList | K::Open | K::Close | K::Bad => {
                value_next = false;
                continue;
            }
            K::Quoted => {
                value_next = false;
                TokenType::String
            }
            K::Word if meili::KEYWORDS.iter().any(|k| piece.eq_ignore_ascii_case(k)) => {
                value_next = ["TO", "CONTAINS", "WITH"].iter().any(|k| piece.eq_ignore_ascii_case(k));
                TokenType::Keyword
            }
            K::Word if meili::GEO.iter().any(|(name, _)| *name == piece) => TokenType::Function,
            K::Word if piece.parse::<f64>().is_ok() => {
                value_next = false;
                TokenType::Number
            }
            K::Word if value_next => {
                value_next = false;
                TokenType::String
            }
            K::Word => TokenType::Property,
        };
        out.push(SemanticToken {
            range: offset + token.range.start..offset + token.range.end,
            token_type,
        });
    }
    out
}
