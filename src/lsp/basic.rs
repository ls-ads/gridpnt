//! The first syntax tree every language gets until its own parser
//! arrives: one `STATEMENT` node holding its tokens, with each bracketed
//! part in a `GROUP` node. Built with the parser toolkit, so it is also
//! the smallest example of a parser written with it.

use std::sync::Arc;

use super::syntax::parser::{Lexeme, Parser};
use super::syntax::{Node, SyntaxKind};

/// How deep groups nest in the tree. Brackets deeper than this stay plain
/// tokens, so a document of thousands of nested brackets cannot exhaust a
/// thread's stack, here or in anything that walks the tree.
const MAX_DEPTH: usize = 100;

/// The tree of a statement from its lexemes.
pub fn statement_tree(text: &str, lexemes: &[Lexeme]) -> Arc<Node> {
    statement_tree_with(text, lexemes, |_| None)
}

/// As `statement_tree`, but `rename` may give a token another kind from
/// what follows it, such as a name before `(` becoming a function name.
pub fn statement_tree_with(
    text: &str,
    lexemes: &[Lexeme],
    rename: impl Fn(&Parser<'_>) -> Option<SyntaxKind>,
) -> Arc<Node> {
    let mut p = Parser::new(text, lexemes);
    let root = p.start();
    while !p.at_end() {
        item(&mut p, &rename, 0);
    }
    root.complete(&mut p, SyntaxKind::STATEMENT);
    p.finish().0
}

fn item(p: &mut Parser<'_>, rename: &impl Fn(&Parser<'_>) -> Option<SyntaxKind>, depth: usize) {
    match p.current() {
        SyntaxKind::OPEN_BRACKET if depth < MAX_DEPTH => group(p, rename, depth + 1),
        SyntaxKind::CLOSE_BRACKET if depth == 0 => p.err_and_bump("a closing bracket without its opening one"),
        _ => match rename(p) {
            Some(kind) => p.bump_as(kind),
            None => p.bump(),
        },
    }
}

fn group(p: &mut Parser<'_>, rename: &impl Fn(&Parser<'_>) -> Option<SyntaxKind>, depth: usize) {
    let m = p.start();
    p.bump();
    // Brackets opened past the depth cap stay tokens, and so do the ones
    // that close them, so the groups above still pair up.
    let mut uncounted = 0usize;
    while !p.at_end() {
        if p.at(SyntaxKind::CLOSE_BRACKET) {
            if uncounted == 0 {
                break;
            }
            uncounted -= 1;
            p.bump();
        } else if p.at(SyntaxKind::OPEN_BRACKET) && depth >= MAX_DEPTH {
            uncounted += 1;
            p.bump();
        } else {
            item(p, rename, depth);
        }
    }
    p.expect(SyntaxKind::CLOSE_BRACKET, "a closing bracket");
    m.complete(p, SyntaxKind::GROUP);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::QueryLanguage;
    use crate::lsp::lexical;

    #[test]
    fn brackets_group_and_the_text_survives() {
        let text = "rate(http[5m]) by (job) # c";
        let tree = statement_tree(text, &lexical::scan(text, lexical::profile(QueryLanguage::PromQl)));
        assert_eq!(tree.text(), text);
        let groups = tree
            .nodes(0)
            .iter()
            .filter(|at| at.item.kind == SyntaxKind::GROUP)
            .count();
        assert_eq!(groups, 3);
    }

    #[test]
    fn deep_nesting_does_not_exhaust_the_stack() {
        let text = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
        let tree = statement_tree(&text, &lexical::scan(&text, lexical::profile(QueryLanguage::Cypher)));
        assert_eq!(tree.text(), text);
        // The statement and one group per level, down to the cap.
        assert_eq!(tree.nodes(0).len(), MAX_DEPTH + 1);
    }

    #[test]
    fn unbalanced_brackets_still_make_a_tree() {
        for text in ["a ) b", "(( a", "{\"a\": [1, 2}"] {
            let tree = statement_tree(text, &lexical::scan(text, lexical::profile(QueryLanguage::Mango)));
            assert_eq!(tree.text(), text);
        }
    }
}
