//! Cypher's lexemes. Words are all `NAME` here; the parser decides which
//! are keywords. `<`, `-` and `>` stay single characters, so the parser
//! can read `(a)<-[r]-(b)` and `a < -1` alike; `<=`, `>=`, `<>`, `!=`,
//! `=~`, `+=`, `..` and `::` are one lexeme each.

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Lexeme;
use crate::lsp::text::kinds::{
    COLON, COMMA, DOT, L_BRACE, L_BRACKET, L_PAREN, NAME, OPERATOR, PARAMETER, PIPE, R_BRACE, R_BRACKET, R_PAREN,
};
use crate::lsp::text::lex::{Escape, Scanner, is_name_char, is_name_start, number_len};

pub fn lex(text: &str) -> Vec<Lexeme> {
    let mut s = Scanner::new(text);
    while !s.at_end() {
        if s.whitespace() || s.line_comment("//") || s.block_comment("/*", "*/") {
            continue;
        }
        let Some(c) = s.peek() else { break };
        match c {
            '\'' => s.quoted(0, "'", "'", Escape::Backslash, true, SyntaxKind::STRING),
            '"' => s.quoted(0, "\"", "\"", Escape::Backslash, true, SyntaxKind::STRING),
            '`' => s.quoted(0, "`", "`", Escape::Doubled, true, SyntaxKind::QUOTED_NAME),
            '$' => {
                // `$name`, `$0` or `` $`quoted` ``; a lone `$` is still a
                // parameter, just an unfinished one.
                if s.peek_nth(1) == Some('`') {
                    s.quoted(1, "`", "`", Escape::Doubled, false, PARAMETER);
                } else {
                    let len = s.run_from(1, is_name_char);
                    s.push(PARAMETER, len);
                }
            }
            c if c.is_ascii_digit() || (c == '.' && s.peek_nth(1).is_some_and(|d| d.is_ascii_digit())) => {
                let len = number_len(s.rest()).max(1);
                // `0o17` and a stray letter after digits stay one number.
                let len = s.run_from(len, is_name_char);
                s.push(SyntaxKind::NUMBER, len);
            }
            c if is_name_start(c) => {
                let len = s.run(is_name_char);
                s.push(NAME, len);
            }
            '(' => s.push(L_PAREN, 1),
            ')' => s.push(R_PAREN, 1),
            '[' => s.push(L_BRACKET, 1),
            ']' => s.push(R_BRACKET, 1),
            '{' => s.push(L_BRACE, 1),
            '}' => s.push(R_BRACE, 1),
            ',' => s.push(COMMA, 1),
            ';' => s.push(SyntaxKind::SEPARATOR, 1),
            '|' => s.push(PIPE, if s.starts_with("||") { 2 } else { 1 }),
            '.' if s.starts_with("..") => s.push(OPERATOR, 2),
            '.' => s.push(DOT, 1),
            ':' if s.starts_with("::") => s.push(OPERATOR, 2),
            ':' => s.push(COLON, 1),
            '<' | '>' | '!' | '=' | '+' => {
                let two = ["<=", ">=", "<>", "!=", "=~", "+="].iter().any(|op| s.starts_with(op));
                s.push(OPERATOR, if two { 2 } else { 1 });
            }
            '-' | '*' | '/' | '%' | '^' | '&' => s.push(OPERATOR, 1),
            _ => s.unknown(),
        }
    }
    s.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(text: &str) -> Vec<(SyntaxKind, &str)> {
        let mut at = 0;
        lex(text)
            .into_iter()
            .filter_map(|l| {
                let piece = &text[at..at + l.len];
                at += l.len;
                (l.kind != SyntaxKind::WHITESPACE).then_some((l.kind, piece))
            })
            .collect()
    }

    #[test]
    fn arrows_stay_in_pieces_and_operators_pair() {
        let texts: Vec<&str> = pieces("(a)<-[r*1..3]->(b) WHERE a.x <> $p AND b =~ 'x'")
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(
            texts,
            [
                "(", "a", ")", "<", "-", "[", "r", "*", "1", "..", "3", "]", "-", ">", "(", "b", ")", "WHERE", "a",
                ".", "x", "<>", "$p", "AND", "b", "=~", "'x'"
            ]
        );
    }

    #[test]
    fn strings_names_comments_and_numbers() {
        let found = pieces("`a``b` 'it\\'s' // c\n/* d */ 1.5e3 .5 $`x y`");
        let kinds: Vec<SyntaxKind> = found.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            kinds,
            [
                SyntaxKind::QUOTED_NAME,
                SyntaxKind::STRING,
                SyntaxKind::LINE_COMMENT,
                SyntaxKind::BLOCK_COMMENT,
                SyntaxKind::NUMBER,
                SyntaxKind::NUMBER,
                PARAMETER
            ]
        );
        assert_eq!(pieces("'open")[0].0, SyntaxKind::UNTERMINATED);
    }
}
