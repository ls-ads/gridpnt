//! A lossless SQL lexer, driven by the dialect's `Lexing`: every byte lands
//! in a token, whitespace and comments included.
//!
//! Every word is an `IDENT`; the parser decides which words are keywords.
//! This lexer only shapes what the editor shows. The guard has its own,
//! stricter lexer, and only the guard decides what may run.

use super::profile::{Grammar, Lexing};
use super::syntax::{COMMA, DOT, IDENT, L_BRACE, L_BRACK, L_PAREN, OPERATOR, PARAMETER, R_BRACE, R_BRACK, R_PAREN};
use crate::lsp::syntax::SyntaxKind;
use crate::lsp::syntax::parser::Lexeme;

/// Characters PostgreSQL builds its own operators from.
const OPERATOR_CHARS: &str = "+-*/<>=~!@#%^&|`?";

/// Every token of `text`, whitespace and comments included.
pub fn lex(text: &str, rules: &Lexing) -> Vec<Lexeme> {
    lex_with(text, rules, &super::profile::Shared)
}

/// Every token of `text`, the dialect's own forms (`Grammar::lex_token`)
/// tried before the shared ones.
pub fn lex_with(text: &str, rules: &Lexing, grammar: &dyn Grammar) -> Vec<Lexeme> {
    let mut out: Vec<Lexeme> = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let before = out.len();
        let prev = out.last().map(|l| l.kind);
        if grammar.lex_token(&text[at..], prev, &mut out) && out.len() > before {
            // The dialect's tokens must cover whole characters and stay
            // within the text, or the tree would not be lossless.
            let mut end = at;
            let mut fits = true;
            for lexeme in &out[before..] {
                end += lexeme.len;
                fits &= lexeme.len > 0 && end <= text.len() && text.is_char_boundary(end);
            }
            if fits {
                at = end;
                continue;
            }
            out.truncate(before);
        }
        let (kind, len) = token(&text[at..], rules);
        // Every token takes at least one whole character.
        let len = len.max(text[at..].chars().next().map_or(1, char::len_utf8));
        out.push(Lexeme { kind, len });
        at += len;
    }
    out
}

/// The token at the start of `rest`, which is not empty.
fn token(rest: &str, rules: &Lexing) -> (SyntaxKind, usize) {
    let bytes = rest.as_bytes();
    let c = rest.chars().next().unwrap_or(' ');
    let next = bytes.get(1).copied().unwrap_or(0);
    match c {
        ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' => (
            SyntaxKind::WHITESPACE,
            rest.find(|c: char| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'))
                .unwrap_or(rest.len()),
        ),
        '-' if next == b'-' => (SyntaxKind::LINE_COMMENT, line_end(rest)),
        '#' if rules.hash_comments => (SyntaxKind::LINE_COMMENT, line_end(rest)),
        '/' if next == b'*' => block_comment(rest, rules.nested_comments),
        '\'' => quoted(rest, 0, b'\'', SyntaxKind::STRING, rules.backslash_escapes),
        '"' if rules.double_quote_strings => quoted(rest, 0, b'"', SyntaxKind::STRING, rules.backslash_escapes),
        '"' => quoted(rest, 0, b'"', SyntaxKind::QUOTED_NAME, false),
        '`' if rules.backtick_names => quoted(rest, 0, b'`', SyntaxKind::QUOTED_NAME, false),
        '[' if rules.bracket_names => match rest.find(']') {
            Some(end) => (SyntaxKind::QUOTED_NAME, end + 1),
            None => (SyntaxKind::UNTERMINATED, rest.len()),
        },
        '(' => (L_PAREN, 1),
        ')' => (R_PAREN, 1),
        '[' => (L_BRACK, 1),
        ']' => (R_BRACK, 1),
        '{' => (L_BRACE, 1),
        '}' => (R_BRACE, 1),
        ',' => (COMMA, 1),
        ';' => (SyntaxKind::SEPARATOR, 1),
        '.' if next.is_ascii_digit() => (SyntaxKind::NUMBER, number(rest)),
        '.' => (DOT, 1),
        '$' => dollar(rest, rules),
        '?' if rules.params.question => (PARAMETER, 1 + digits(&bytes[1..])),
        ':' if rules.params.colon_name && is_word_start(next) => (PARAMETER, 1 + word(&rest[1..], true)),
        // psql's `:'name'` and `:"name"`; an unclosed quote is left to be
        // read as one, as it is being typed.
        ':' if rules.params.colon_quoted && matches!(next, b'\'' | b'"') => {
            match quoted(rest, 1, next, PARAMETER, false) {
                (PARAMETER, len) => (PARAMETER, len),
                _ => (OPERATOR, 1),
            }
        }
        '@' if rules.params.at_name
            && (is_word_start(next) || (next == b'@' && is_word_start(bytes.get(2).copied().unwrap_or(0)))) =>
        {
            (PARAMETER, variable(rest))
        }
        c if c.is_ascii_digit() => {
            let len = number(rest);
            if rules.digit_words && rest[len..].starts_with(|c: char| c.is_alphabetic() || c == '_') {
                (IDENT, len + word(&rest[len..], true))
            } else {
                (SyntaxKind::NUMBER, len)
            }
        }
        c if c.is_alphabetic() || c == '_' => word_or_string(rest, rules),
        c if OPERATOR_CHARS.contains(c) || c == ':' => (OPERATOR, operator(rest, rules)),
        c => (SyntaxKind::PUNCT, c.len_utf8()),
    }
}

fn line_end(rest: &str) -> usize {
    rest.find('\n').unwrap_or(rest.len())
}

fn block_comment(rest: &str, nested: bool) -> (SyntaxKind, usize) {
    let bytes = rest.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'/' && bytes[i + 1] == b'*' && (nested || depth == 0) {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return (SyntaxKind::BLOCK_COMMENT, i);
            }
        } else {
            i += 1;
        }
    }
    (SyntaxKind::UNTERMINATED, rest.len())
}

/// A quoted string or name opening at byte `open` of `rest`; the quote
/// doubled stands for itself, and with `backslash` so does `\'`.
fn quoted(rest: &str, open: usize, quote: u8, kind: SyntaxKind, backslash: bool) -> (SyntaxKind, usize) {
    let bytes = rest.as_bytes();
    let mut i = open + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if backslash && b == b'\\' {
            i += 2;
            continue;
        }
        if b == quote {
            if bytes.get(i + 1) == Some(&quote) {
                i += 2;
                continue;
            }
            return (kind, i + 1);
        }
        i += 1;
    }
    (SyntaxKind::UNTERMINATED, rest.len())
}

/// `$1`, `$name`, `$$...$$` or `$tag$...$tag$`, or a lone `$`.
fn dollar(rest: &str, rules: &Lexing) -> (SyntaxKind, usize) {
    let bytes = rest.as_bytes();
    let next = bytes.get(1).copied().unwrap_or(0);
    if next.is_ascii_digit() && rules.params.dollar_number {
        return (PARAMETER, 1 + digits(&bytes[1..]));
    }
    if rules.dollar_quotes {
        let tag_len = if is_word_start(next) {
            word(&rest[1..], false)
        } else {
            0
        };
        if bytes.get(1 + tag_len) == Some(&b'$') {
            let tag = &rest[..tag_len + 2];
            return match rest[tag.len()..].find(tag) {
                Some(at) => (SyntaxKind::STRING, tag.len() + at + tag.len()),
                None => (SyntaxKind::UNTERMINATED, rest.len()),
            };
        }
    }
    if is_word_start(next) && rules.params.dollar_name {
        return (PARAMETER, 1 + word(&rest[1..], true));
    }
    (OPERATOR, 1)
}

/// `@name`, `@@name` or `@@session.name`.
fn variable(rest: &str) -> usize {
    let system = rest.starts_with("@@");
    let mut len = if system { 2 } else { 1 };
    len += word(&rest[len..], true);
    while system && rest[len..].starts_with('.') && rest[len + 1..].starts_with(|c: char| c.is_alphabetic() || c == '_')
    {
        len += 1 + word(&rest[len + 1..], true);
    }
    len
}

fn word_or_string(rest: &str, rules: &Lexing) -> (SyntaxKind, usize) {
    let len = word(rest, true);
    // `E'...'`, `X'...'`, `N'...'` and the like: one string with its prefix.
    let prefix = &rest[..len];
    let bytes = rest.as_bytes();
    if bytes.get(len) == Some(&b'\'') && rules.string_prefixes.iter().any(|p| p.eq_ignore_ascii_case(prefix)) {
        let escapes = rules.backslash_escapes || prefix.eq_ignore_ascii_case("e");
        return quoted(rest, len, b'\'', SyntaxKind::STRING, escapes);
    }
    // PostgreSQL's `U&'...'` and `U&"..."`.
    if prefix.eq_ignore_ascii_case("u") && rest[len..].starts_with("&'") && !rules.string_prefixes.is_empty() {
        return quoted(rest, len + 1, b'\'', SyntaxKind::STRING, false);
    }
    (IDENT, len)
}

fn is_word_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

/// The length of the word at the start of `text`; `dollar` lets `$` stand
/// inside it, as PostgreSQL and MySQL names may.
fn word(text: &str, dollar: bool) -> usize {
    text.char_indices()
        .find(|&(_, c)| !(c.is_alphanumeric() || c == '_' || (dollar && c == '$')))
        .map_or(text.len(), |(at, _)| at)
}

fn digits(bytes: &[u8]) -> usize {
    bytes.iter().take_while(|b| b.is_ascii_digit()).count()
}

/// A number: `12`, `1_000`, `1.5`, `.5`, `1e-3`, `0x1F`, `0b101`, `0o17`.
fn number(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    if bytes.len() > 2 && bytes[0] == b'0' && matches!(bytes[1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O') {
        let radix_digits = bytes[2..]
            .iter()
            .take_while(|b| b.is_ascii_hexdigit() || **b == b'_')
            .count();
        if radix_digits > 0 {
            return 2 + radix_digits;
        }
    }
    let mut i = bytes.iter().take_while(|b| b.is_ascii_digit() || **b == b'_').count();
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1) != Some(&b'.') {
        i += 1;
        i += bytes[i..]
            .iter()
            .take_while(|b| b.is_ascii_digit() || **b == b'_')
            .count();
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(i + 1), Some(b'+' | b'-')));
        let exponent = digits(&bytes[(i + 1 + sign).min(bytes.len())..]);
        if exponent > 0 {
            i += 1 + sign + exponent;
        }
    }
    i.max(1)
}

fn operator(rest: &str, rules: &Lexing) -> usize {
    if let Some(op) = rules.operators.iter().find(|op| rest.starts_with(**op)) {
        return op.len();
    }
    if !rules.free_operators || rest.starts_with(':') {
        return 1;
    }
    // PostgreSQL: the longest run of operator characters, stopping at a
    // comment; a run ending in `+` or `-` gives those back unless it holds
    // a character only operators of its own use.
    let bytes = rest.as_bytes();
    let mut len = 0;
    while len < bytes.len() && OPERATOR_CHARS.as_bytes().contains(&bytes[len]) {
        if len > 0 && (rest[len..].starts_with("--") || rest[len..].starts_with("/*")) {
            break;
        }
        len += 1;
    }
    // A comparison written against a placeholder, `a=?` or psycopg's
    // `a=%s`: PostgreSQL could name an operator `=?` or `=%`, but none of
    // its own is one, so the placeholder's first character is given back.
    if len > 1 && matches!(&rest[..len - 1], "=" | "<>" | "!=" | "<" | ">" | "<=" | ">=") {
        let placeholder = match bytes[len - 1] {
            b'?' => true,
            b'%' => rules.params.percent && percent_placeholder(&rest[len..]),
            _ => false,
        };
        if placeholder {
            return len - 1;
        }
    }
    let special = rest[..len].bytes().any(|b| b"~!@#%^&|`?".contains(&b));
    while len > 1 && !special && matches!(bytes[len - 1], b'+' | b'-') {
        len -= 1;
    }
    len.max(1)
}

/// Whether `after`, the text after a `%`, finishes psycopg's `%s` or
/// `%(name)s`.
fn percent_placeholder(after: &str) -> bool {
    let named = after
        .strip_prefix('(')
        .and_then(|inside| inside.split_once(')'))
        .filter(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .map_or(after, |(_, rest)| rest);
    named.starts_with('s') && !named[1..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::sql::dialects;

    fn pieces(text: &str, dialect: &str) -> Vec<(SyntaxKind, String)> {
        let rules = &dialects::profile(dialect).lexing;
        let mut at = 0;
        lex(text, rules)
            .into_iter()
            .map(|l| {
                let piece = text[at..at + l.len].to_string();
                at += l.len;
                (l.kind, piece)
            })
            .filter(|(k, _)| *k != SyntaxKind::WHITESPACE)
            .collect()
    }

    fn kinds_of(text: &str, dialect: &str) -> Vec<String> {
        pieces(text, dialect).into_iter().map(|(_, t)| t).collect()
    }

    #[test]
    fn every_byte_lands_in_a_token() {
        for dialect in ["generic", "postgres", "mysql", "sqlite", "duckdb"] {
            let text = "SELECT \"Order\"\"s\", count(*) -- x\n FROM t WHERE a = $1 AND b::int = 'it''s' /* c */ é ;";
            let total: usize = lex(text, &dialects::profile(dialect).lexing)
                .iter()
                .map(|l| l.len)
                .sum();
            assert_eq!(total, text.len(), "{dialect}");
        }
    }

    #[test]
    fn dialects_read_quotes_comments_and_parameters_their_own_way() {
        let pg = pieces(
            "SELECT E'a\\'b', $$x;y$$, $tag$ $$ $tag$, a @> b, j->>'k', x::int, $1",
            "postgres",
        );
        assert!(pg.contains(&(SyntaxKind::STRING, "E'a\\'b'".into())), "{pg:?}");
        assert!(pg.contains(&(SyntaxKind::STRING, "$$x;y$$".into())), "{pg:?}");
        assert!(pg.contains(&(SyntaxKind::STRING, "$tag$ $$ $tag$".into())), "{pg:?}");
        assert!(pg.contains(&(OPERATOR, "@>".into())), "{pg:?}");
        assert!(pg.contains(&(OPERATOR, "->>".into())), "{pg:?}");
        assert!(pg.contains(&(OPERATOR, "::".into())), "{pg:?}");
        assert!(pg.contains(&(PARAMETER, "$1".into())), "{pg:?}");

        let my = pieces(
            "SELECT `a``b`, \"str\", 'it\\'s' # note\n, @v, @@session.sql_mode, 1st",
            "mysql",
        );
        assert!(my.contains(&(SyntaxKind::QUOTED_NAME, "`a``b`".into())), "{my:?}");
        assert!(my.contains(&(SyntaxKind::STRING, "\"str\"".into())), "{my:?}");
        assert!(my.contains(&(SyntaxKind::STRING, "'it\\'s'".into())), "{my:?}");
        assert!(my.contains(&(SyntaxKind::LINE_COMMENT, "# note".into())), "{my:?}");
        assert!(my.contains(&(PARAMETER, "@v".into())), "{my:?}");
        assert!(my.contains(&(PARAMETER, "@@session.sql_mode".into())), "{my:?}");
        assert!(my.contains(&(IDENT, "1st".into())), "{my:?}");

        let lite = pieces("SELECT [my col], ?1, :name, @n, $v, X'00'", "sqlite");
        assert!(lite.contains(&(SyntaxKind::QUOTED_NAME, "[my col]".into())), "{lite:?}");
        for param in ["?1", ":name", "@n", "$v"] {
            assert!(lite.contains(&(PARAMETER, param.into())), "{param} {lite:?}");
        }
        assert!(lite.contains(&(SyntaxKind::STRING, "X'00'".into())), "{lite:?}");

        let duck = pieces("SELECT [1, 2][1], {'a': 1}, 1_000, 0x1F, ?", "duckdb");
        assert_eq!(duck[1], (L_BRACK, "[".into()));
        assert!(duck.contains(&(SyntaxKind::NUMBER, "1_000".into())), "{duck:?}");
        assert!(duck.contains(&(SyntaxKind::NUMBER, "0x1F".into())), "{duck:?}");
        assert!(duck.contains(&(PARAMETER, "?".into())), "{duck:?}");
    }

    #[test]
    fn postgres_operators_end_before_comments_and_give_back_signs() {
        assert_eq!(kinds_of("a+-b", "postgres"), ["a", "+", "-", "b"]);
        assert_eq!(kinds_of("a<->b", "postgres"), ["a", "<->", "b"]);
        assert_eq!(kinds_of("a*--c\n", "postgres"), ["a", "*", "--c"]);
        assert_eq!(kinds_of("a ? b", "postgres"), ["a", "?", "b"]);
        // A placeholder written against its comparison is given back; the
        // operators of pg_trgm and jsonpath are not.
        assert_eq!(kinds_of("a=?", "postgres"), ["a", "=", "?"]);
        assert_eq!(kinds_of("a<>?", "postgres"), ["a", "<>", "?"]);
        assert_eq!(kinds_of("a=%s", "postgres"), ["a", "=", "%", "s"]);
        assert_eq!(kinds_of("a>=%(x)s", "postgres"), ["a", ">=", "%", "(", "x", ")", "s"]);
        assert_eq!(kinds_of("a<%b", "postgres"), ["a", "<%", "b"]);
        assert_eq!(kinds_of("a@?b", "postgres"), ["a", "@?", "b"]);
    }

    #[test]
    fn psql_variables_read_whole() {
        let pg = pieces("SELECT :\"col\" FROM t WHERE a = :'v' AND b = :c", "postgres");
        for param in [":\"col\"", ":'v'", ":c"] {
            assert!(pg.contains(&(PARAMETER, param.into())), "{param} {pg:?}");
        }
        // Being typed: the colon, then the unclosed string.
        let typing = pieces("SELECT :'v", "postgres");
        assert_eq!(typing[1], (OPERATOR, ":".into()));
        assert_eq!(typing[2].0, SyntaxKind::UNTERMINATED);
        // Elsewhere a colon before a quote is no variable.
        assert!(!pieces("SELECT :'v'", "oracle").contains(&(PARAMETER, ":'v'".into())));
    }

    #[test]
    fn unterminated_text_runs_to_the_end() {
        assert_eq!(pieces("SELECT 'abc", "generic")[1].0, SyntaxKind::UNTERMINATED);
        assert_eq!(pieces("SELECT /* a", "generic")[1].0, SyntaxKind::UNTERMINATED);
        assert_eq!(
            pieces("SELECT /* a /* b */ c */ 1", "postgres")[1].0,
            SyntaxKind::BLOCK_COMMENT
        );
        assert_eq!(pieces("SELECT $$ a", "postgres")[1].0, SyntaxKind::UNTERMINATED);
    }

    #[test]
    fn numbers_take_their_fractions_and_exponents() {
        assert_eq!(
            kinds_of("1.5e-3 .5 1. 1..2", "generic"),
            ["1.5e-3", ".5", "1.", "1", ".", ".2"]
        );
    }
}
