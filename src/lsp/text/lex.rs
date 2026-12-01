//! What the text languages' lexers share: a scanner that reads text from
//! the front, one lexeme at a time, so each lexer is a list of "if the text
//! starts like this, it is that". Lexemes cover the text end to end, so the
//! tree stays lossless; text a language has no use for becomes an
//! `UNKNOWN` lexeme for the parser to report.

use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Lexeme;

/// How a quoted form treats a backslash or a doubled quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escape {
    None,
    Backslash,
    /// The closing quote written twice stands for itself.
    Doubled,
}

pub struct Scanner<'t> {
    text: &'t str,
    at: usize,
    out: Vec<Lexeme>,
}

impl<'t> Scanner<'t> {
    pub fn new(text: &'t str) -> Self {
        Scanner {
            text,
            at: 0,
            out: Vec::with_capacity(text.len() / 3 + 1),
        }
    }

    pub fn at_end(&self) -> bool {
        self.at >= self.text.len()
    }

    /// The text not read yet.
    pub fn rest(&self) -> &'t str {
        &self.text[self.at..]
    }

    /// Where the scanner is, in bytes.
    pub fn offset(&self) -> usize {
        self.at
    }

    pub fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    /// The character `n` places ahead.
    pub fn peek_nth(&self, n: usize) -> Option<char> {
        self.rest().chars().nth(n)
    }

    pub fn starts_with(&self, prefix: &str) -> bool {
        self.rest().starts_with(prefix)
    }

    /// The kind of the lexeme taken last, skipping whitespace and comments.
    pub fn previous_significant(&self) -> Option<SyntaxKind> {
        self.out.iter().rev().map(|l| l.kind).find(|k| !k.is_trivia())
    }

    /// Whether whitespace or a comment came right before here.
    pub fn after_trivia(&self) -> bool {
        self.out.last().is_none_or(|l| l.kind.is_trivia())
    }

    /// Take `len` bytes as one lexeme of `kind`.
    pub fn push(&mut self, kind: SyntaxKind, len: usize) {
        let len = len.min(self.text.len() - self.at).max(1);
        // Never split a character: round up to the next boundary.
        let mut end = self.at + len;
        while !self.text.is_char_boundary(end) {
            end += 1;
        }
        self.out.push(Lexeme {
            kind,
            len: end - self.at,
        });
        self.at = end;
    }

    /// Take the next character as an `UNKNOWN` lexeme.
    pub fn unknown(&mut self) {
        let len = self.peek().map_or(1, char::len_utf8);
        self.push(super::kinds::UNKNOWN, len);
    }

    /// Spaces, tabs, `\n` and `\r\n`, as one lexeme. A lone `\r` is not
    /// whitespace: some guards refuse it, so it must stay visible.
    pub fn whitespace(&mut self) -> bool {
        let bytes = self.rest().as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b' ' | b'\t' | b'\n' => i += 1,
                b'\r' if bytes.get(i + 1) == Some(&b'\n') => i += 2,
                _ => break,
            }
        }
        if i == 0 {
            return false;
        }
        self.push(SyntaxKind::WHITESPACE, i);
        true
    }

    /// A comment from `opener` to the end of the line (not taking the line
    /// break).
    pub fn line_comment(&mut self, opener: &str) -> bool {
        if !self.starts_with(opener) {
            return false;
        }
        let len = self.rest().find('\n').unwrap_or(self.rest().len());
        // A `\r\n` ends the line too; the `\r` is the line break's.
        let len = if self.rest()[..len].ends_with('\r') && len > opener.len() {
            len - 1
        } else {
            len
        };
        self.push(SyntaxKind::LINE_COMMENT, len);
        true
    }

    /// A comment from `open` to `close`; one never closed runs to the end
    /// as `UNTERMINATED`.
    pub fn block_comment(&mut self, open: &str, close: &str) -> bool {
        if !self.starts_with(open) {
            return false;
        }
        match self.rest()[open.len()..].find(close) {
            Some(at) => self.push(SyntaxKind::BLOCK_COMMENT, open.len() + at + close.len()),
            None => self.push(SyntaxKind::UNTERMINATED, self.rest().len()),
        }
        true
    }

    /// A quoted form opening with `open` (after a `prefix` already counted
    /// in `skip`) and closing with `close`. One that never closes, or meets
    /// a line break when it may not, is `UNTERMINATED` up to there.
    pub fn quoted(&mut self, skip: usize, open: &str, close: &str, escape: Escape, multiline: bool, kind: SyntaxKind) {
        let rest = self.rest();
        let mut i = skip + open.len();
        while i < rest.len() {
            let tail = &rest[i..];
            if escape == Escape::Backslash && tail.starts_with('\\') {
                i += 1 + tail[1..].chars().next().map_or(0, char::len_utf8);
                continue;
            }
            if let Some(after) = tail.strip_prefix(close) {
                if escape == Escape::Doubled && after.starts_with(close) {
                    i += 2 * close.len();
                    continue;
                }
                self.push(kind, i + close.len());
                return;
            }
            if !multiline && (tail.starts_with('\n') || tail.starts_with("\r\n")) {
                self.push(SyntaxKind::UNTERMINATED, i.max(1));
                return;
            }
            i += tail.chars().next().map_or(1, char::len_utf8);
        }
        self.push(SyntaxKind::UNTERMINATED, rest.len());
    }

    /// The length of the run of characters at the front for which `keep`
    /// holds.
    pub fn run(&self, keep: impl Fn(char) -> bool) -> usize {
        self.rest()
            .char_indices()
            .find(|&(_, c)| !keep(c))
            .map_or(self.rest().len(), |(at, _)| at)
    }

    /// The length of the run after the first `skip` bytes.
    pub fn run_from(&self, skip: usize, keep: impl Fn(char) -> bool) -> usize {
        let rest = &self.rest()[skip.min(self.rest().len())..];
        skip + rest
            .char_indices()
            .find(|&(_, c)| !keep(c))
            .map_or(rest.len(), |(at, _)| at)
    }

    pub fn finish(self) -> Vec<Lexeme> {
        self.out
    }
}

/// Whether `c` may start a plain name in most languages.
pub fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

/// Whether `c` may continue a plain name in most languages.
pub fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The length of the number at the front of `text`: digits, one fraction
/// and an exponent (`12`, `1.5`, `.5`, `1e-3`), or a hexadecimal number
/// (`0x1F`). Zero when `text` does not start with one.
pub fn number_len(text: &str) -> usize {
    let b = text.as_bytes();
    if b.len() > 2 && b[0] == b'0' && matches!(b[1], b'x' | b'X') && b[2].is_ascii_hexdigit() {
        return 2 + b[2..]
            .iter()
            .take_while(|c| c.is_ascii_hexdigit() || **c == b'_')
            .count();
    }
    let mut i = 0;
    while i < b.len() && (b[i].is_ascii_digit() || (b[i] == b'_' && i > 0)) {
        i += 1;
    }
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == 0 {
        return 0;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if b.get(j).is_some_and(u8::is_ascii_digit) {
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(text: &str, lex: impl Fn(&mut Scanner)) -> Vec<String> {
        let mut s = Scanner::new(text);
        while !s.at_end() {
            lex(&mut s);
        }
        let mut at = 0;
        s.finish()
            .into_iter()
            .map(|l| {
                let piece = text[at..at + l.len].to_string();
                at += l.len;
                piece
            })
            .collect()
    }

    #[test]
    fn quoted_forms_end_where_their_escapes_say() {
        let lex = |s: &mut Scanner| {
            if s.whitespace() {
                return;
            }
            match s.peek() {
                Some('\'') => s.quoted(0, "'", "'", Escape::Backslash, false, SyntaxKind::STRING),
                Some('`') => s.quoted(0, "`", "`", Escape::Doubled, true, SyntaxKind::QUOTED_NAME),
                _ => s.unknown(),
            }
        };
        assert_eq!(pieces(r"'a\'b' `c``d`", lex), [r"'a\'b'", " ", "`c``d`"]);
        assert_eq!(pieces("'open\nx", lex), ["'open", "\n", "x"]);
    }

    #[test]
    fn numbers_take_fractions_exponents_and_hex() {
        assert_eq!(number_len("12abc"), 2);
        assert_eq!(number_len("1.5e-3)"), 6);
        assert_eq!(number_len("1.x"), 1);
        assert_eq!(number_len("0x1Fg"), 4);
        assert_eq!(number_len("1e"), 1);
        assert_eq!(number_len("x"), 0);
    }

    #[test]
    fn lexemes_never_split_a_character() {
        let lex = |s: &mut Scanner| s.push(SyntaxKind::WORD, 1);
        assert_eq!(pieces("é😀", lex), ["é", "😀"]);
    }
}
