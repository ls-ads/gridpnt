//! A document's statements, the guard's verdict on each, and its syntax
//! tree, worked out once per version and shared by every request.
//! (EDIT-007, EDIT-009)
//!
//! Only statements whose text changed are checked and parsed again. The
//! document is split anew on every edit (a quick scan), but a statement
//! whose text is the same as one in the previous version keeps that one's
//! verdict and subtree; subtrees know only their length, so they stay valid
//! wherever the statement moved.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use super::context::Context;
use super::lexical;
use super::service;
use super::statements;
use super::syntax::parser::SyntaxError;
use super::syntax::{Builder, Node, SyntaxKind};
use crate::guard::{self, QueryLanguage, Verdict};

#[derive(Debug, Clone)]
pub struct Statement {
    pub range: Range<usize>,
    pub text: Arc<str>,
    /// The guard's verdict on exactly `text`, which is what Run sends.
    pub verdict: Arc<Verdict>,
    pub tree: Arc<Node>,
    /// The syntax errors the language's parser found, offsets counted from
    /// the statement's start.
    pub errors: Arc<[SyntaxError]>,
}

#[derive(Debug)]
pub struct Analysis {
    pub statements: Vec<Statement>,
    /// The whole document: its statements' subtrees, and the comments,
    /// separators and directive between them.
    pub tree: Arc<Node>,
    guard_language: QueryLanguage,
    dialect: &'static str,
}

impl Analysis {
    /// The statement at `offset`: the one around it, or else the one that
    /// ends earlier on the same line (a cursor just past its `;`).
    pub fn statement_at(&self, text: &str, offset: usize) -> Option<&Statement> {
        let inside = self
            .statements
            .iter()
            .find(|s| s.range.start <= offset && offset <= s.range.end);
        inside.or_else(|| {
            self.statements
                .iter()
                .rev()
                .find(|s| s.range.end <= offset && !text[s.range.end..offset.min(text.len())].contains('\n'))
        })
    }
}

/// Analyse `text` in `context`, reusing what `previous` worked out for
/// statements that did not change.
pub fn analyze(text: &str, context: &Context, previous: Option<&Analysis>) -> Analysis {
    let dialect = context.dialect;
    let language = dialect.language;
    let guard_language = context.guard_language();
    let service = service::for_dialect(dialect);
    let reusable: HashMap<&str, &Statement> = previous
        .filter(|p| p.guard_language == guard_language && p.dialect == dialect.id)
        .map(|p| p.statements.iter().map(|s| (&*s.text, s)).collect())
        .unwrap_or_default();
    let statements: Vec<Statement> = statements::split(text, language, context.body_start)
        .into_iter()
        .map(|range| {
            let piece = &text[range.clone()];
            match reusable.get(piece) {
                Some(old) => Statement {
                    range,
                    text: Arc::clone(&old.text),
                    verdict: Arc::clone(&old.verdict),
                    tree: Arc::clone(&old.tree),
                    errors: Arc::clone(&old.errors),
                },
                None => {
                    let (tree, errors) = service.parse_statement(piece, language);
                    Statement {
                        range,
                        text: piece.into(),
                        verdict: Arc::new(guard::classify_in(guard_language, piece)),
                        tree,
                        errors: errors.into(),
                    }
                }
            }
        })
        .collect();
    let tree = document_tree(text, &statements, context);
    Analysis {
        statements,
        tree,
        guard_language,
        dialect: dialect.id,
    }
}

/// Read `text` as a document in `language` and nothing else (no
/// connection, no directive), as the guard corpus does with every prefix
/// of every case to show half-typed text never trips the reader.
pub fn analyze_as(language: QueryLanguage, text: &str) -> Analysis {
    let dialect = super::dialect::DIALECTS
        .iter()
        .find(|d| d.language == language)
        .unwrap_or_else(super::dialect::generic);
    let context = Context {
        connection: None,
        dialect,
        directive: None,
        body_start: 0,
        chosen_by: "test",
        notes: Vec::new(),
    };
    analyze(text, &context, None)
}

fn document_tree(text: &str, statements: &[Statement], context: &Context) -> Arc<Node> {
    let profile = lexical::profile(context.dialect.language);
    let mut builder = Builder::new();
    builder.start_node(SyntaxKind::DOCUMENT);
    let mut at = 0;
    if let Some(line) = &context.directive {
        let body = text[line.clone()].trim_end_matches(['\n', '\r']);
        builder.token(SyntaxKind::DIRECTIVE, body);
        if body.len() < line.len() {
            builder.token(SyntaxKind::WHITESPACE, &text[line.start + body.len()..line.end]);
        }
        at = line.end;
    }
    let gap = |builder: &mut Builder, range: Range<usize>| {
        let mut offset = range.start;
        for lexeme in lexical::scan(&text[range], profile) {
            builder.token(lexeme.kind, &text[offset..offset + lexeme.len]);
            offset += lexeme.len;
        }
    };
    for statement in statements {
        gap(&mut builder, at..statement.range.start);
        builder.node(Arc::clone(&statement.tree));
        at = statement.range.end;
    }
    gap(&mut builder, at..text.len());
    builder.finish_node();
    builder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Kind;
    use crate::lsp::context::{Inputs, resolve};

    fn context(text: &str, uri: &str) -> Context {
        resolve(&Inputs {
            text,
            uri,
            language_id: "",
            session: None,
            launch: None,
            connections: &[],
        })
    }

    #[test]
    fn the_tree_covers_the_document_and_verdicts_come_from_the_guard() {
        let text = "-- gridpnt: dialect=postgres\nSELECT 1;\nDELETE FROM t; -- bye\n";
        let analysis = analyze(text, &context(text, "file:///q.sql"), None);
        assert_eq!(analysis.tree.text(), text);
        let kinds: Vec<Kind> = analysis.statements.iter().map(|s| s.verdict.kind).collect();
        assert_eq!(kinds, [Kind::Read, Kind::Write]);
        let first = analysis.tree.tokens(0)[0];
        assert_eq!(first.item.kind, SyntaxKind::DIRECTIVE);
    }

    #[test]
    fn unchanged_statements_keep_their_trees() {
        let before = "SELECT 1;\nSELECT 2;";
        let first = analyze(before, &context(before, "file:///q.sql"), None);
        let after = "SELECT 10;\nSELECT 2;";
        let second = analyze(after, &context(after, "file:///q.sql"), Some(&first));
        assert!(!Arc::ptr_eq(&first.statements[0].tree, &second.statements[0].tree));
        assert!(Arc::ptr_eq(&first.statements[1].tree, &second.statements[1].tree));
        assert_eq!(second.statements[1].range, 11..19);
    }

    #[test]
    fn the_statement_at_a_cursor_past_its_semicolon_is_found() {
        let text = "SELECT 1;  \nSELECT 2";
        let analysis = analyze(text, &context(text, "file:///q.sql"), None);
        assert_eq!(&*analysis.statement_at(text, 10).unwrap().text, "SELECT 1");
        assert_eq!(&*analysis.statement_at(text, 15).unwrap().text, "SELECT 2");
    }
}
