//! How Cypher is laid out: one clause per line, as Neo4j's style guide
//! writes it.
//!
//! - Each clause starts a line: `MATCH`, `WHERE`, `WITH`, `RETURN`,
//!   `ORDER BY`, `SKIP`, `LIMIT`, `UNION`, and the rest. `YIELD` stays on
//!   its `CALL`'s line; `ON CREATE SET` and `ON MATCH SET` are indented
//!   under their `MERGE`; clauses inside `FOREACH (... | ...)` stay inline.
//! - The clauses of a subquery (`CALL { }`, `EXISTS { }`, `COUNT { }`,
//!   `COLLECT { }`) are indented by two spaces, with the closing brace on
//!   a line of its own.
//! - Keywords are written in upper case and `true`, `false` and `null` in
//!   lower case, as Cypher ignores their case; names keep theirs.
//! - Patterns are written tight, `(a:Person)-[:KNOWS*1..2]->(b)`, maps as
//!   `{name: 'x'}`, operators with a space each side, a space after commas.
//! - An empty line the author left between clauses is kept.

use std::borrow::Cow;

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::text::kinds::{
    ARGS, ASSIGNMENT, CLAUSE, COLON, COMMA, CONSTANT, DOT, FUNCTION, KEYWORD, L_BRACE, L_BRACKET, L_PAREN, MAP,
    OPERATOR, PIPE, R_BRACE, R_BRACKET, R_PAREN, SUBQUERY, UNARY,
};
use crate::lsp::text::printer::{Flat, Gap, Style};

use super::parser::{BLOCK, LABELS, LENGTH, MAP_PROJECTION, NODE, PATH_GROUP, PATTERN, QUANTIFIER, REL};

pub struct CypherStyle;

impl CypherStyle {
    /// How far the line of token `i` is indented: two spaces for each
    /// subquery block around it.
    fn indent(&self, flat: &Flat<'_>, i: usize) -> usize {
        2 * flat.depth(i, BLOCK)
    }

    /// The first word of the clause that starts at token `i`.
    fn clause_word<'a>(&self, flat: &Flat<'a>, i: usize) -> &'a str {
        flat.text(i)
    }

    /// Whether token `i` sits in a clause nested in a `FOREACH`.
    fn in_foreach(&self, flat: &Flat<'_>, i: usize) -> bool {
        flat.ancestors(i)
            .filter(|n| n.kind == CLAUSE)
            .skip(1)
            .any(|n| n.first().is_some_and(|f| flat.text(f).eq_ignore_ascii_case("FOREACH")))
    }

    /// Whether token `i` is part of a pattern's own shape (not a value
    /// inside it, such as a property map or a `WHERE`).
    fn in_pattern_shape(&self, flat: &Flat<'_>, i: usize) -> bool {
        match flat.ancestors(i).next().map(|n| n.kind) {
            Some(kind) => {
                matches!(kind, NODE | REL | LABELS | LENGTH | QUANTIFIER | PATH_GROUP | PATTERN)
                    || (kind == super::parser::BINDER && flat.enclosing(i, PATTERN).is_some())
            }
            None => false,
        }
    }
}

impl Style for CypherStyle {
    fn gap(&self, flat: &Flat<'_>, i: usize) -> Gap {
        let (before, here) = (flat.kind(i - 1), flat.kind(i));
        let (before_text, here_text) = (flat.text(i - 1), flat.text(i));

        // Clauses start lines.
        if flat.starts(i, CLAUSE) {
            let word = self.clause_word(flat, i).to_ascii_uppercase();
            let after_prefix = before == KEYWORD
                && ["EXPLAIN", "PROFILE"]
                    .iter()
                    .any(|w| before_text.eq_ignore_ascii_case(w))
                || flat.ends(i - 1, super::parser::COMMAND) && flat.enclosing(i - 1, CLAUSE).is_none();
            if word == "YIELD" || after_prefix || self.in_foreach(flat, i) {
                return Gap::Space;
            }
            if word == "ON" {
                return Gap::Line(self.indent(flat, i) + 2);
            }
            return Gap::Line(self.indent(flat, i));
        }
        // A block's closing brace has a line of its own.
        if here == R_BRACE && flat.ends(i, BLOCK) {
            return Gap::Line(self.indent(flat, i).saturating_sub(2));
        }

        // Punctuation.
        if matches!(here, COMMA | R_PAREN | R_BRACKET) {
            return Gap::Glue;
        }
        if before == COMMA {
            return Gap::Space;
        }
        if matches!(before, L_PAREN | L_BRACKET) {
            return Gap::Glue;
        }
        if here == DOT || before == DOT {
            return Gap::Glue;
        }
        if here == L_PAREN && (before == FUNCTION || flat.starts(i, ARGS)) {
            return Gap::Glue;
        }
        // Maps: `{name: 'x'}`; inline subqueries: `{ (a)-->(b) }`.
        if before == L_BRACE {
            let inline_subquery = flat
                .enclosing(i - 1, SUBQUERY)
                .is_some_and(|n| n.first() == Some(i - 2));
            return if inline_subquery { Gap::Space } else { Gap::Glue };
        }
        if here == R_BRACE {
            let map = flat
                .ancestors(i)
                .next()
                .is_some_and(|n| matches!(n.kind, MAP | MAP_PROJECTION));
            return if map { Gap::Glue } else { Gap::Space };
        }
        if here == COLON {
            return Gap::Glue;
        }
        if before == COLON {
            // `name: value` in a map, `n:Label` in a label expression.
            let entry = flat.ancestors(i - 1).next().is_some_and(|n| n.kind == ASSIGNMENT);
            return if entry { Gap::Space } else { Gap::Glue };
        }

        // Patterns are tight; the values inside them are not.
        if self.in_pattern_shape(flat, i - 1) && self.in_pattern_shape(flat, i) {
            let spaced = matches!(here, L_BRACE | SyntaxKind::STRING)
                || here == super::super::kinds::PARAMETER
                || here_text.eq_ignore_ascii_case("WHERE")
                || before_text.eq_ignore_ascii_case("WHERE")
                || (here == OPERATOR && here_text == "=" || before == OPERATOR && before_text == "=")
                || here_text.eq_ignore_ascii_case("IS")
                || before_text.eq_ignore_ascii_case("IS")
                || flat.ancestors(i).next().is_some_and(|n| n.kind == PATTERN) && before == KEYWORD;
            return if spaced { Gap::Space } else { Gap::Glue };
        }
        if flat.ancestors(i).next().is_some_and(|n| n.kind == LABELS) {
            return Gap::Glue;
        }

        // Signs stick to their value: `-1`.
        if before == OPERATOR && flat.ancestors(i - 1).next().is_some_and(|n| n.kind == UNARY) {
            return Gap::Glue;
        }
        // Ranges in slices: `list[1..3]`.
        if (here == OPERATOR && here_text == "..") || (before == OPERATOR && before_text == "..") {
            return Gap::Glue;
        }
        // `count(*)`.
        if here == OPERATOR && here_text == "*" && before == L_PAREN {
            return Gap::Glue;
        }
        if here == PIPE || before == PIPE {
            return Gap::Space;
        }
        Gap::Space
    }

    fn text<'a>(&self, flat: &Flat<'a>, i: usize) -> Cow<'a, str> {
        let text = flat.text(i);
        match flat.kind(i) {
            KEYWORD if text.chars().any(|c| c.is_ascii_lowercase()) => Cow::Owned(text.to_ascii_uppercase()),
            CONSTANT if text.chars().any(|c| c.is_ascii_uppercase()) => Cow::Owned(text.to_ascii_lowercase()),
            _ => Cow::Borrowed(text),
        }
    }

    fn keeps_blank_lines(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::lsp::text::testing::{format, significant_tokens};

    fn formatted(text: &str) -> String {
        let once = format("cypher", text);
        assert_eq!(format("cypher", &once), once, "formatting twice changed:\n{once}");
        assert_eq!(significant_tokens("cypher", &once), significant_tokens("cypher", text));
        once
    }

    #[test]
    fn one_clause_per_line_with_keywords_in_upper_case() {
        assert_eq!(
            formatted(
                "match (p:Person)-[:KNOWS]->(f:Person) where p.name='Alice' return f.name as friend order by friend desc limit 20"
            ),
            "MATCH (p:Person)-[:KNOWS]->(f:Person)\nWHERE p.name = 'Alice'\nRETURN f.name AS friend\nORDER BY friend DESC\nLIMIT 20"
        );
    }

    #[test]
    fn subqueries_indent_and_maps_stay_tight() {
        assert_eq!(
            formatted(
                "MATCH (n {name:'x', age:3}) WHERE EXISTS { MATCH (n)-->(m) WHERE m.id=1 } RETURN n {.name, .age}, [x IN n.list WHERE x>0 | x*2]"
            ),
            "MATCH (n {name: 'x', age: 3})\nWHERE EXISTS {\n  MATCH (n)-->(m)\n  WHERE m.id = 1\n}\nRETURN n {.name, .age}, [x IN n.list WHERE x > 0 | x * 2]"
        );
        assert_eq!(
            formatted("CALL db.labels() yield label return label"),
            "CALL db.labels() YIELD label\nRETURN label"
        );
        assert_eq!(
            formatted("RETURN COUNT { (n)-->() }, -1, count(*), TRUE"),
            "RETURN COUNT { (n)-->() }, -1, count(*), true"
        );
    }

    #[test]
    fn comments_and_blank_lines_are_kept() {
        assert_eq!(
            formatted("// people\nMATCH (n) // all of them\n\nRETURN n"),
            "// people\nMATCH (n) // all of them\n\nRETURN n"
        );
        assert_eq!(
            formatted("RETURN 1 AS x\nunion all\nRETURN 2 AS x"),
            "RETURN 1 AS x\nUNION ALL\nRETURN 2 AS x"
        );
    }

    #[test]
    fn statements_keep_their_semicolons_and_broken_ones_stay() {
        assert_eq!(
            formatted("MATCH (n) RETURN n;\nRETURN 1"),
            "MATCH (n)\nRETURN n;\nRETURN 1"
        );
        assert_eq!(formatted("MATCH (n RETURN"), "MATCH (n RETURN");
    }
}
