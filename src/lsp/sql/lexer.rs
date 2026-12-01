//! A lossless SQL lexer for the syntax tree: every byte lands in a token,
//! whitespace and comments included. It reads the common ground of the
//! SQL dialects; dialect profiles (wave L2 onwards) refine it.
//!
//! This lexer only shapes what the editor shows. The guard has its own,
//! stricter lexer, and only the guard decides what may run.

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Lexeme;

/// SQL's own token kinds.
pub const KEYWORD: SyntaxKind = SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND);
pub const IDENT: SyntaxKind = SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND + 1);
/// A name followed by `(`; set by the parser, not the lexer.
pub const FUNCTION_NAME: SyntaxKind = SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND + 2);
/// A bind parameter: `$1`, `:name`, `@name` or `?`.
pub const PARAMETER: SyntaxKind = SyntaxKind(SyntaxKind::FIRST_LANGUAGE_KIND + 3);

/// Words read as keywords. Function names such as `count` are left out,
/// so `count(` reads as a call.
const KEYWORDS: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "BEGIN",
    "BETWEEN",
    "BY",
    "CASE",
    "CAST",
    "CHECK",
    "COLUMN",
    "COMMIT",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CURRENT",
    "DATABASE",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DESCRIBE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "END",
    "ESCAPE",
    "EXCEPT",
    "EXISTS",
    "EXPLAIN",
    "FALSE",
    "FETCH",
    "FILTER",
    "FIRST",
    "FOLLOWING",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "GRANT",
    "GROUP",
    "HAVING",
    "ILIKE",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "IS",
    "JOIN",
    "KEY",
    "LAST",
    "LATERAL",
    "LEFT",
    "LIKE",
    "LIMIT",
    "MERGE",
    "NATURAL",
    "NOT",
    "NULL",
    "NULLS",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PARTITION",
    "PIVOT",
    "PRECEDING",
    "PRIMARY",
    "QUALIFY",
    "RANGE",
    "RECURSIVE",
    "REFERENCES",
    "RETURNING",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROW",
    "ROWS",
    "SCHEMA",
    "SELECT",
    "SET",
    "SHOW",
    "SOME",
    "TABLE",
    "THEN",
    "TO",
    "TOP",
    "TRUE",
    "TRUNCATE",
    "UNBOUNDED",
    "UNION",
    "UNIQUE",
    "UNPIVOT",
    "UPDATE",
    "USING",
    "VALUES",
    "VIEW",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
    "WITHIN",
];

/// Whether `word` is one of the keywords the lexer marks.
pub fn is_keyword(word: &str) -> bool {
    word.len() <= 12 && KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(word))
}

/// Every token of `text`, whitespace and comments included.
pub fn lex(text: &str) -> Vec<Lexeme> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let next = rest[c.len_utf8()..].chars().next();
        let (kind, len) = match c {
            c if c.is_ascii_whitespace() => (
                SyntaxKind::WHITESPACE,
                rest.find(|c: char| !c.is_ascii_whitespace()).unwrap_or(rest.len()),
            ),
            '-' if next == Some('-') => (SyntaxKind::LINE_COMMENT, rest.find(['\n', '\r']).unwrap_or(rest.len())),
            '/' if next == Some('*') => match rest[2..].find("*/") {
                Some(at) => (SyntaxKind::BLOCK_COMMENT, at + 4),
                None => (SyntaxKind::UNTERMINATED, rest.len()),
            },
            '\'' => quoted(rest, '\'', SyntaxKind::STRING),
            '"' | '`' => quoted(rest, c, SyntaxKind::QUOTED_NAME),
            '(' => (SyntaxKind::OPEN_BRACKET, 1),
            ')' => (SyntaxKind::CLOSE_BRACKET, 1),
            ';' => (SyntaxKind::SEPARATOR, 1),
            // PostgreSQL's cast, not a parameter.
            ':' if next == Some(':') => (SyntaxKind::PUNCT, 2),
            '$' | ':' | '@' if next.is_some_and(|n| n.is_alphanumeric() || n == '_') => {
                (PARAMETER, 1 + word_len(&rest[1..]))
            }
            '?' => (PARAMETER, 1),
            c if c.is_alphabetic() || c == '_' => {
                let len = word_len(rest);
                let kind = if is_keyword(&rest[..len]) { KEYWORD } else { IDENT };
                (kind, len)
            }
            c if c.is_ascii_digit() => (
                SyntaxKind::NUMBER,
                rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_'))
                    .unwrap_or(rest.len()),
            ),
            c => (SyntaxKind::PUNCT, c.len_utf8()),
        };
        out.push(Lexeme { kind, len });
        i += len;
    }
    out
}

fn word_len(text: &str) -> usize {
    text.find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(text.len())
}

/// A quoted string or name; the quote doubled stands for itself.
fn quoted(text: &str, quote: char, kind: SyntaxKind) -> (SyntaxKind, usize) {
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == quote {
            if chars.peek().is_some_and(|&(_, next)| next == quote) {
                chars.next();
                continue;
            }
            return (kind, at + c.len_utf8());
        }
    }
    (SyntaxKind::UNTERMINATED, text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_lands_in_a_token() {
        let text = "SELECT \"Order\"\"s\", count(*) -- x\n FROM t WHERE a = $1 AND b::int = :name /* c */ 'it''s' é";
        let lexemes = lex(text);
        assert_eq!(lexemes.iter().map(|l| l.len).sum::<usize>(), text.len());
        let mut at = 0;
        let found: Vec<(SyntaxKind, &str)> = lexemes
            .iter()
            .map(|l| {
                let piece = &text[at..at + l.len];
                at += l.len;
                (l.kind, piece)
            })
            .filter(|(k, _)| *k != SyntaxKind::WHITESPACE)
            .collect();
        assert!(found.contains(&(KEYWORD, "SELECT")));
        assert!(found.contains(&(SyntaxKind::QUOTED_NAME, "\"Order\"\"s\"")));
        assert!(found.contains(&(IDENT, "count")));
        assert!(found.contains(&(SyntaxKind::LINE_COMMENT, "-- x")));
        assert!(found.contains(&(PARAMETER, "$1")));
        assert!(found.contains(&(PARAMETER, ":name")));
        assert!(found.contains(&(SyntaxKind::PUNCT, "::")));
        assert!(found.contains(&(IDENT, "int")));
        assert!(found.contains(&(SyntaxKind::BLOCK_COMMENT, "/* c */")));
        assert!(found.contains(&(SyntaxKind::STRING, "'it''s'")));
        assert!(found.contains(&(IDENT, "é")));
    }

    #[test]
    fn unterminated_strings_and_comments_run_to_the_end() {
        let lexemes = lex("SELECT 'abc");
        assert_eq!(lexemes.last().unwrap().kind, SyntaxKind::UNTERMINATED);
        let lexemes = lex("SELECT 1 /* open");
        assert_eq!(lexemes.last().unwrap().kind, SyntaxKind::UNTERMINATED);
    }
}
