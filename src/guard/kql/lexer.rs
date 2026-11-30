//! Tokens of KQL text. (DB-024)
//!
//! The rules for where a string, comment or name ends follow Kusto's own
//! tokenizer (the open-source `Kusto.Language` parser). Where the Kusto
//! service could read text differently from that parser, or where gridpnt
//! would have to guess, the text is refused instead:
//!
//! - `//` comments end at a line feed. A bare carriage return and the
//!   Unicode separators U+0085, U+2028 and U+2029 are refused everywhere,
//!   since readers disagree on whether they end a line.
//! - `'...'` and `"..."` strings take only the escapes Kusto knows, and may
//!   not hold a raw line break. `@'...'` strings take no escapes; a doubled
//!   quote stands for one. ```` ```...``` ```` strings run to the next
//!   three backticks. The `~~~` form, lone backticks and `@`, `#`
//!   directives and `/*` (a comment in other languages) are refused.
//! - Outside strings and comments only ASCII is accepted, so a name can
//!   never hide behind a look-alike letter or an unusual space.
//! - `datetime(...)`, `guid(...)` and other typed literals keep their text
//!   raw up to the first `)`; that text must be plain (no quotes, brackets
//!   or comments), so it reads the same whether or not a reader treats it
//!   as raw.
//! - Brackets must pair up, so statements can be split at `;` safely.

/// What a token is. The classifier never looks inside strings or numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// A name or keyword: ASCII letters, digits and `_`, maybe after a `$`.
    Word,
    /// Any string literal.
    Str,
    /// A number or a timespan such as `1d`.
    Number,
    /// Punctuation: brackets, `|`, `;`, `.`, `<|` and operators.
    Symbol,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Token<'a> {
    pub kind: Kind,
    pub text: &'a str,
    /// Byte offsets in the text, so the classifier can tell whether two
    /// tokens touch (as in `project-away` or `.show`).
    pub start: usize,
    pub end: usize,
}

impl Token<'_> {
    pub fn is(&self, symbol: &str) -> bool {
        self.kind == Kind::Symbol && self.text == symbol
    }

    /// A word, compared without regard to case.
    pub fn is_word(&self, word: &str) -> bool {
        self.kind == Kind::Word && self.text.eq_ignore_ascii_case(word)
    }

    pub fn touches(&self, next: &Token) -> bool {
        self.end == next.start
    }
}

/// Keywords that, right before `(`, start a typed literal whose text Kusto
/// keeps raw up to the first `)`.
const TYPED_LITERALS: &[&str] = &[
    "bool", "date", "datetime", "decimal", "double", "guid", "int", "int32", "int64", "long", "real", "time",
    "timespan",
];

/// Turn KQL text into tokens, dropping comments and whitespace.
/// An `Err` carries the reason the text is refused outright.
pub(super) fn lex(text: &str) -> Result<Vec<Token<'_>>, String> {
    // A leading byte order mark is common in Windows files and means nothing.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    check_characters(text)?;
    let b = text.as_bytes();
    let mut tokens: Vec<Token> = Vec::new();
    // The closing bracket each open bracket is waiting for.
    let mut open: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let next = b.get(i + 1).copied();
        let kind = match b[i] {
            b' ' | b'\t' | b'\r' | b'\n' => {
                i += 1;
                continue;
            }
            b'/' if next == Some(b'/') => {
                // Runs to the line feed; bare carriage returns are refused above.
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if next == Some(b'*') => {
                return Err("`/*` starts a comment in other languages but not in KQL".into());
            }
            b'\'' | b'"' => {
                i = quoted(b, i)?;
                Kind::Str
            }
            b'@' => {
                i = match next {
                    Some(b'\'' | b'"') => verbatim(b, i + 1)?,
                    Some(b'`') => multi_line(text, i + 1)?,
                    _ => return Err("an `@` that does not start a string".into()),
                };
                Kind::Str
            }
            b'`' => {
                i = multi_line(text, i)?;
                Kind::Str
            }
            b'~' => return Err("`~` outside `=~`, `!~` and `in~` (or a `~~~` string)".into()),
            b'#' => return Err("`#` starts a client directive, which gridpnt does not send".into()),
            b'0'..=b'9' => {
                i = number(b, i);
                Kind::Number
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' => {
                i += 1;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let word = &text[start..i];
                if b.get(i) == Some(&b'(') && TYPED_LITERALS.iter().any(|t| t.eq_ignore_ascii_case(word)) {
                    check_typed_literal(b, i + 1, word)?;
                }
                // `in~` (and `!in~`) is one operator.
                if word.eq_ignore_ascii_case("in") && b.get(i) == Some(&b'~') {
                    i += 1;
                }
                Kind::Word
            }
            c @ (b'(' | b'[' | b'{') => {
                if open.len() >= 64 {
                    return Err("brackets are nested too deeply".into());
                }
                open.push(match c {
                    b'(' => b')',
                    b'[' => b']',
                    _ => b'}',
                });
                i += 1;
                Kind::Symbol
            }
            c @ (b')' | b']' | b'}') => {
                if open.pop() != Some(c) {
                    return Err("brackets do not pair up".into());
                }
                i += 1;
                Kind::Symbol
            }
            b'-' if next == Some(b'-') && tokens.is_empty() => {
                return Err("text that starts with `--` is read as T-SQL; gridpnt sends KQL only".into());
            }
            b'|' | b';' | b',' | b':' | b'.' | b'+' | b'-' | b'*' | b'%' | b'/' => {
                i += 1;
                Kind::Symbol
            }
            b'=' | b'!' | b'<' | b'>' => {
                // Two-character operators: == =~ => != !~ <= <> <| >=
                let pair = [b[i], next.unwrap_or(0)];
                i += match &pair {
                    b"==" | b"=~" | b"=>" | b"!=" | b"!~" | b"<=" | b"<>" | b"<|" | b">=" => 2,
                    _ => 1,
                };
                Kind::Symbol
            }
            c if c >= 0x80 => {
                return Err("text outside a string must be ASCII; quote other names as ['name']".into());
            }
            c => return Err(format!("`{}` is not part of KQL", c as char)),
        };
        tokens.push(Token {
            kind,
            text: &text[start..i],
            start,
            end: i,
        });
    }
    if !open.is_empty() {
        return Err("a bracket is never closed".into());
    }
    Ok(tokens)
}

/// Refuse characters that readers disagree on, wherever they are.
fn check_characters(text: &str) -> Result<(), String> {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() != Some(&'\n') => {
                return Err("a carriage return without a line feed ends a line for some readers only".into());
            }
            '\u{0085}' | '\u{2028}' | '\u{2029}' => {
                return Err("a Unicode line separator ends a line for some readers only".into());
            }
            '\t' | '\n' | '\r' => {}
            c if c.is_control() => return Err("contains a control character".into()),
            _ => {}
        }
    }
    Ok(())
}

/// `'...'` or `"..."` starting at `start`, with Kusto's escapes. Returns the
/// index after the closing quote.
fn quoted(b: &[u8], start: usize) -> Result<usize, String> {
    let quote = b[start];
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            c if c == quote => return Ok(i + 1),
            b'\\' => i += escape_len(b, i).ok_or("an escape Kusto does not accept inside a string")?,
            b'\r' | b'\n' => return Err("a line break inside a string".into()),
            _ => i += 1,
        }
    }
    Err("a string is never closed".into())
}

/// The length of the escape at `i` (which holds `\`), as Kusto reads it.
fn escape_len(b: &[u8], i: usize) -> Option<usize> {
    let hex = |n: usize| (1..=n).all(|k| b.get(i + 1 + k).is_some_and(u8::is_ascii_hexdigit));
    let octal = |k: usize| b.get(i + k).is_some_and(|c| (b'0'..=b'7').contains(c));
    match b.get(i + 1)? {
        b'\\' | b'\'' | b'"' | b'a' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' => Some(2),
        b'u' if hex(4) => Some(6),
        b'U' if hex(8) => Some(10),
        b'x' if hex(2) => Some(4),
        // One to three octal digits; three only when the first is 0 to 3.
        b'0'..=b'7' if octal(2) && octal(3) && b[i + 1] <= b'3' => Some(4),
        b'0'..=b'7' if octal(2) => Some(3),
        b'0'..=b'7' => Some(2),
        _ => None,
    }
}

/// `@'...'` or `@"..."` whose opening quote is at `quote_at`: no escapes,
/// and a doubled quote stands for one.
fn verbatim(b: &[u8], quote_at: usize) -> Result<usize, String> {
    let quote = b[quote_at];
    let mut i = quote_at + 1;
    while i < b.len() {
        match b[i] {
            c if c == quote && b.get(i + 1) == Some(&quote) => i += 2,
            c if c == quote => return Ok(i + 1),
            b'\r' | b'\n' => return Err("a line break inside a string".into()),
            _ => i += 1,
        }
    }
    Err("a string is never closed".into())
}

/// ```` ```...``` ```` starting at `start`; it may span lines.
fn multi_line(text: &str, start: usize) -> Result<usize, String> {
    if !text[start..].starts_with("```") {
        return Err("a backtick outside a ``` string".into());
    }
    let body = start + 3;
    match text[body..].find("```") {
        Some(len) => Ok(body + len + 3),
        None => Err("a ``` string is never closed".into()),
    }
}

/// A number or timespan: `42`, `1.5e10`, `0x1F`, `1d`, `100ms`.
fn number(b: &[u8], start: usize) -> usize {
    let word = |mut i: usize| {
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
            i += 1;
        }
        i
    };
    let mut i = word(start);
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i = word(i + 1);
    }
    i
}

/// The raw text of `datetime(...)` and the like, from `start` to the first
/// `)`, must be plain so it splits the same however it is read.
fn check_typed_literal(b: &[u8], start: usize, keyword: &str) -> Result<(), String> {
    let mut i = start;
    while i < b.len() && b[i] != b')' {
        let plain = b[i].is_ascii_alphanumeric()
            || matches!(b[i], b' ' | b'-' | b'+' | b':' | b'.')
            || (b[i] == b'/' && b.get(i + 1) != Some(&b'/'));
        if !plain {
            return Err(format!(
                "unusual text inside {keyword}(...); write the value plainly, such as datetime(2024-01-31 10:00)"
            ));
        }
        i += 1;
    }
    if i == b.len() {
        return Err(format!("{keyword}(... is never closed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<(Kind, &str)> {
        lex(text).unwrap().iter().map(|t| (t.kind, t.text)).collect()
    }

    #[test]
    fn strings_end_where_kusto_ends_them() {
        assert_eq!(
            kinds(r"print 'a\'b', @'c\', @'d''e', ```f`g```"),
            [
                (Kind::Word, "print"),
                (Kind::Str, r"'a\'b'"),
                (Kind::Symbol, ","),
                (Kind::Str, r"@'c\'"),
                (Kind::Symbol, ","),
                (Kind::Str, "@'d''e'"),
                (Kind::Symbol, ","),
                (Kind::Str, "```f`g```"),
            ]
        );
        // Octal, hex and Unicode escapes have fixed lengths.
        assert!(lex(r"print '\101\x41A\U00000041'").is_ok());
        assert!(lex(r"print '\8'").is_err());
        assert!(lex(r"print '\x4'").is_err());
    }

    #[test]
    fn operators_and_numbers_are_single_tokens() {
        assert_eq!(
            kinds("a =~ b !in~ (1.5e3, 1d) <| c"),
            [
                (Kind::Word, "a"),
                (Kind::Symbol, "=~"),
                (Kind::Word, "b"),
                (Kind::Symbol, "!"),
                (Kind::Word, "in~"),
                (Kind::Symbol, "("),
                (Kind::Number, "1.5e3"),
                (Kind::Symbol, ","),
                (Kind::Number, "1d"),
                (Kind::Symbol, ")"),
                (Kind::Symbol, "<|"),
                (Kind::Word, "c"),
            ]
        );
    }

    #[test]
    fn touching_tokens_are_known() {
        let tokens = lex("project-away x").unwrap();
        assert!(tokens[0].touches(&tokens[1]) && tokens[1].touches(&tokens[2]));
        assert!(!tokens[2].touches(&tokens[3]));
    }

    #[test]
    fn comments_and_a_leading_bom_vanish() {
        assert_eq!(
            kinds("\u{feff}// x\r\nT // y | evaluate python()\n| take 1"),
            [
                (Kind::Word, "T"),
                (Kind::Symbol, "|"),
                (Kind::Word, "take"),
                (Kind::Number, "1"),
            ]
        );
    }
}
