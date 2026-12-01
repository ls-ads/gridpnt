//! What each query language's text is made of, as far as finding its
//! statements needs: comments, strings and quoted names (inside which a
//! `;` or a blank line means nothing), brackets, and what separates one
//! statement from the next. The guard of each language decides what a
//! statement means; this only finds where statements are. (EDIT-007)
//!
//! The scanner here also gives every language a first syntax tree
//! (comments, strings, numbers, brackets) until its own parser arrives.
//!
//! Whitespace is only space, tab, `\n` and `\r\n`. Everything else, such as
//! a lone `\r` or a no-break space, is text, because some guards refuse it
//! and a statement must keep whatever its guard would see.

use super::syntax::SyntaxKind;
use super::syntax::parser::Lexeme;
use crate::guard::QueryLanguage;

/// How a language separates statements in a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Separator {
    /// The SQL family's `;`, read by the guard's own lexer.
    SqlSemicolon,
    /// A `;` outside strings and comments, which the language's guard also
    /// splits on (CQL, Cypher).
    Semicolon,
    /// A blank line. These languages run one query per request and have no
    /// `;` between queries (most of their guards refuse one, and in KQL it
    /// joins the `let` statements of one query), so documents keep queries
    /// apart with blank lines, as Kusto's own editors do.
    BlankLine,
    /// A blank line outside braces; a run of `PREFIX` and `BASE` lines
    /// belongs to the query after it (SPARQL).
    BlankLineOutsideBraces,
    /// A blank line, or a new line starting `db.` or `{` once every bracket
    /// is closed (MongoDB's shell syntax).
    BlankLineOrNewCommand,
    /// One JSON value, with whatever follows it on its last line.
    JsonValue,
    /// A JSON value when the statement starts with `{`, SQL otherwise
    /// (Solr).
    JsonOrSql,
    /// Every line (Redis commands, A1 ranges).
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escape {
    None,
    /// The quote written twice stands for itself.
    Doubled,
    /// A backslash takes the next character.
    Backslash,
}

/// A quoted form: a string, or a quoted name.
#[derive(Debug, Clone, Copy)]
pub struct Quote {
    pub open: &'static str,
    pub close: &'static str,
    pub escape: Escape,
    pub kind: SyntaxKind,
    /// Whether it may run over a line break.
    pub multiline: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Profile {
    pub line_comments: &'static [&'static str],
    pub block_comments: &'static [(&'static str, &'static str)],
    /// Checked in order, so longer openers (`"""`) come first.
    pub quotes: &'static [Quote],
    pub separator: Separator,
}

const fn quote(open: &'static str, escape: Escape, kind: SyntaxKind) -> Quote {
    Quote {
        open,
        close: open,
        escape,
        kind,
        multiline: false,
    }
}

const fn multiline(quote: Quote) -> Quote {
    Quote {
        multiline: true,
        ..quote
    }
}

const STRING: SyntaxKind = SyntaxKind::STRING;
const NAME: SyntaxKind = SyntaxKind::QUOTED_NAME;

const SQL: Profile = Profile {
    line_comments: &["--"],
    block_comments: &[("/*", "*/")],
    quotes: &[
        multiline(quote("'", Escape::Doubled, STRING)),
        multiline(quote("\"", Escape::Doubled, NAME)),
        multiline(quote("`", Escape::Doubled, NAME)),
    ],
    separator: Separator::SqlSemicolon,
};

const JSON: Profile = Profile {
    line_comments: &[],
    block_comments: &[],
    quotes: &[quote("\"", Escape::Backslash, STRING)],
    separator: Separator::JsonValue,
};

const SOLR: Profile = Profile {
    separator: Separator::JsonOrSql,
    ..SQL
};

const CQL: Profile = Profile {
    line_comments: &["--", "//"],
    block_comments: &[("/*", "*/")],
    quotes: &[
        multiline(quote("$$", Escape::None, STRING)),
        multiline(quote("'", Escape::Doubled, STRING)),
        multiline(quote("\"", Escape::Doubled, NAME)),
    ],
    separator: Separator::Semicolon,
};

const CYPHER: Profile = Profile {
    line_comments: &["//"],
    block_comments: &[("/*", "*/")],
    quotes: &[
        multiline(quote("'", Escape::Backslash, STRING)),
        multiline(quote("\"", Escape::Backslash, STRING)),
        multiline(quote("`", Escape::Doubled, NAME)),
    ],
    separator: Separator::Semicolon,
};

const ESQL: Profile = Profile {
    line_comments: &["//"],
    block_comments: &[("/*", "*/")],
    quotes: &[
        multiline(quote("\"\"\"", Escape::None, STRING)),
        quote("\"", Escape::Backslash, STRING),
        quote("`", Escape::Doubled, NAME),
    ],
    separator: Separator::BlankLine,
};

const KQL: Profile = Profile {
    line_comments: &["//"],
    block_comments: &[],
    quotes: &[
        multiline(quote("```", Escape::None, STRING)),
        quote("@'", Escape::Doubled, STRING),
        quote("@\"", Escape::Doubled, STRING),
        quote("'", Escape::Backslash, STRING),
        quote("\"", Escape::Backslash, STRING),
    ],
    separator: Separator::BlankLine,
};

const PROMQL: Profile = Profile {
    line_comments: &["#"],
    block_comments: &[],
    quotes: &[
        quote("'", Escape::Backslash, STRING),
        quote("\"", Escape::Backslash, STRING),
        quote("`", Escape::None, STRING),
    ],
    separator: Separator::BlankLine,
};

const LOGQL: Profile = Profile {
    line_comments: &["#"],
    block_comments: &[],
    quotes: &[
        quote("\"", Escape::Backslash, STRING),
        quote("'", Escape::Backslash, STRING),
        quote("`", Escape::None, STRING),
    ],
    separator: Separator::BlankLine,
};

const LOGS_INSIGHTS: Profile = Profile {
    line_comments: &["#", "--"],
    block_comments: &[],
    quotes: &[
        quote("\"", Escape::Backslash, STRING),
        quote("'", Escape::Backslash, STRING),
        quote("`", Escape::None, NAME),
    ],
    separator: Separator::BlankLine,
};

const SPL: Profile = Profile {
    line_comments: &["#"],
    block_comments: &[("```", "```")],
    quotes: &[
        quote("\"", Escape::Backslash, STRING),
        quote("'", Escape::Doubled, NAME),
    ],
    separator: Separator::BlankLine,
};

const SPARQL: Profile = Profile {
    line_comments: &["#"],
    block_comments: &[],
    quotes: &[
        multiline(quote("\"\"\"", Escape::Backslash, STRING)),
        multiline(quote("'''", Escape::Backslash, STRING)),
        quote("\"", Escape::Backslash, STRING),
        quote("'", Escape::Backslash, STRING),
    ],
    separator: Separator::BlankLineOutsideBraces,
};

const AQL: Profile = Profile {
    line_comments: &["//"],
    block_comments: &[("/*", "*/")],
    quotes: &[
        multiline(quote("'", Escape::Backslash, STRING)),
        multiline(quote("\"", Escape::Backslash, STRING)),
        quote("`", Escape::None, NAME),
        quote("´", Escape::None, NAME),
    ],
    separator: Separator::BlankLine,
};

const SURREALQL: Profile = Profile {
    line_comments: &["--", "//", "#"],
    block_comments: &[("/*", "*/")],
    quotes: &[
        multiline(quote("'", Escape::Backslash, STRING)),
        multiline(quote("\"", Escape::Backslash, STRING)),
        quote("`", Escape::None, NAME),
        Quote {
            open: "⟨",
            close: "⟩",
            escape: Escape::None,
            kind: NAME,
            multiline: false,
        },
    ],
    separator: Separator::BlankLine,
};

const PARTIQL: Profile = Profile {
    line_comments: &["--"],
    block_comments: &[("/*", "*/")],
    quotes: &[
        multiline(quote("'", Escape::Doubled, STRING)),
        multiline(quote("\"", Escape::Doubled, NAME)),
        multiline(quote("`", Escape::None, STRING)),
    ],
    separator: Separator::BlankLine,
};

const INFLUXQL: Profile = Profile {
    line_comments: &["--"],
    block_comments: &[],
    quotes: &[
        quote("'", Escape::Backslash, STRING),
        quote("\"", Escape::Backslash, NAME),
    ],
    separator: Separator::BlankLine,
};

const SOQL: Profile = Profile {
    line_comments: &[],
    block_comments: &[],
    quotes: &[quote("'", Escape::Backslash, STRING)],
    separator: Separator::BlankLine,
};

const MQL: Profile = Profile {
    line_comments: &["//"],
    block_comments: &[("/*", "*/")],
    quotes: &[
        quote("\"", Escape::Backslash, STRING),
        quote("'", Escape::Backslash, STRING),
    ],
    separator: Separator::BlankLineOrNewCommand,
};

const REDIS: Profile = Profile {
    line_comments: &[],
    block_comments: &[],
    quotes: &[
        quote("\"", Escape::Backslash, STRING),
        quote("'", Escape::Backslash, STRING),
    ],
    separator: Separator::Line,
};

const A1: Profile = Profile {
    line_comments: &[],
    block_comments: &[],
    quotes: &[quote("'", Escape::Doubled, NAME)],
    separator: Separator::Line,
};

/// The profile of `language`.
pub fn profile(language: QueryLanguage) -> &'static Profile {
    use QueryLanguage as L;
    match language {
        L::Sql => &SQL,
        L::Solr => &SOLR,
        L::Cql => &CQL,
        L::Cypher => &CYPHER,
        L::EsQl => &ESQL,
        L::Kql => &KQL,
        L::PromQl => &PROMQL,
        L::LogQl | L::LogsQl => &LOGQL,
        L::LogsInsights => &LOGS_INSIGHTS,
        L::Spl => &SPL,
        L::Sparql => &SPARQL,
        L::Aql => &AQL,
        L::SurrealQl => &SURREALQL,
        L::PartiQl => &PARTIQL,
        L::InfluxQl => &INFLUXQL,
        L::Soql => &SOQL,
        L::Mql => &MQL,
        L::Redis => &REDIS,
        L::A1 => &A1,
        L::Firestore | L::Mango | L::Vector | L::Etcd | L::AzureTable | L::Meilisearch | L::Rtdb => &JSON,
    }
}

/// Split `text` into lexemes by `profile`. Lexemes cover the text end to
/// end; a string or comment that never ends is one `UNTERMINATED` lexeme.
pub fn scan(text: &str, profile: &Profile) -> Vec<Lexeme> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let next = lexeme(&text[i..], profile);
        i += next.len;
        out.push(next);
    }
    out
}

/// The one lexeme at the start of `text` (which must not be empty), for
/// readers that stop early.
pub fn lexeme(text: &str, profile: &Profile) -> Lexeme {
    let (kind, len) = if let Some(len) = whitespace(text) {
        (SyntaxKind::WHITESPACE, len)
    } else if profile.line_comments.iter().any(|open| text.starts_with(open)) {
        (SyntaxKind::LINE_COMMENT, text.find('\n').unwrap_or(text.len()))
    } else if let Some((open, close)) = profile.block_comments.iter().find(|(open, _)| text.starts_with(open)) {
        match text[open.len()..].find(close) {
            Some(at) => (SyntaxKind::BLOCK_COMMENT, open.len() + at + close.len()),
            None => (SyntaxKind::UNTERMINATED, text.len()),
        }
    } else if profile.separator == Separator::SqlSemicolon
        && let Some(found) = alternative_quoted(text)
    {
        found
    } else if let Some(quote) = profile.quotes.iter().find(|q| text.starts_with(q.open)) {
        quoted(text, quote)
    } else {
        let c = text.chars().next().unwrap_or(' ');
        match c {
            '(' | '[' | '{' => (SyntaxKind::OPEN_BRACKET, 1),
            ')' | ']' | '}' => (SyntaxKind::CLOSE_BRACKET, 1),
            ';' => (SyntaxKind::SEPARATOR, 1),
            c if c.is_alphabetic() || c == '_' => (SyntaxKind::WORD, word_len(text, false)),
            c if c.is_ascii_digit() => (SyntaxKind::NUMBER, word_len(text, true)),
            c => (SyntaxKind::PUNCT, c.len_utf8()),
        }
    };
    Lexeme { kind, len }
}

/// Oracle's and Firebird's `q'[...]'` (and `nq'...'`): a string that a
/// lone quote inside does not end, closed by its delimiter and a quote.
/// The guard refuses such text, so this only decides where the refused
/// statement ends: at the `;` those databases would end it, rather than
/// wherever the quotes inside it happen to pair up.
fn alternative_quoted(text: &str) -> Option<(SyntaxKind, usize)> {
    let bytes = text.as_bytes();
    let prefix = if bytes.len() > 2 && bytes[..2].eq_ignore_ascii_case(b"nq") {
        2
    } else if bytes.first().is_some_and(|b| b.eq_ignore_ascii_case(&b'q')) {
        1
    } else {
        return None;
    };
    if bytes.get(prefix) != Some(&b'\'') {
        return None;
    }
    let open = text[prefix + 1..].chars().next()?;
    if open.is_whitespace() || open == '\'' {
        return None;
    }
    let close = match open {
        '[' => ']',
        '{' => '}',
        '(' => ')',
        '<' => '>',
        c => c,
    };
    let mut search = prefix + 1 + open.len_utf8();
    while let Some(at) = text[search..].find(close) {
        let end = search + at + close.len_utf8();
        if text[end..].starts_with('\'') {
            return Some((SyntaxKind::STRING, end + 1));
        }
        search = end;
    }
    Some((SyntaxKind::UNTERMINATED, text.len()))
}

/// The length of the whitespace at the start of `text`, if any.
fn whitespace(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\n' => i += 1,
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => i += 2,
            _ => break,
        }
    }
    (i > 0).then_some(i)
}

/// The length of the word (or, with `number`, the number) at the start of
/// `text`.
fn word_len(text: &str, number: bool) -> usize {
    text.char_indices()
        .find(|&(_, c)| !(c.is_alphanumeric() || c == '_' || (number && c == '.')))
        .map_or(text.len(), |(at, _)| at)
}

fn quoted(text: &str, quote: &Quote) -> (SyntaxKind, usize) {
    let mut i = quote.open.len();
    while i < text.len() {
        let rest = &text[i..];
        if quote.escape == Escape::Backslash && rest.starts_with('\\') {
            i += 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
            continue;
        }
        if let Some(after) = rest.strip_prefix(quote.close) {
            if quote.escape == Escape::Doubled && after.starts_with(quote.close) {
                i += 2 * quote.close.len();
                continue;
            }
            return (quote.kind, i + quote.close.len());
        }
        if !quote.multiline && rest.starts_with('\n') {
            return (SyntaxKind::UNTERMINATED, i);
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    (SyntaxKind::UNTERMINATED, text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str, language: QueryLanguage) -> Vec<(SyntaxKind, String)> {
        let mut at = 0;
        scan(text, profile(language))
            .into_iter()
            .map(|lexeme| {
                let piece = text[at..at + lexeme.len].to_string();
                at += lexeme.len;
                (lexeme.kind, piece)
            })
            .collect()
    }

    #[test]
    fn strings_comments_and_brackets_are_single_lexemes() {
        let got = kinds("MATCH (n) // a; b\nRETURN 'it\\'s;' ;", QueryLanguage::Cypher);
        let texts: Vec<&str> = got.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(
            texts,
            [
                "MATCH",
                " ",
                "(",
                "n",
                ")",
                " ",
                "// a; b",
                "\n",
                "RETURN",
                " ",
                "'it\\'s;'",
                " ",
                ";"
            ]
        );
        assert_eq!(got[6].0, SyntaxKind::LINE_COMMENT);
        assert_eq!(got[10].0, SyntaxKind::STRING);
        assert_eq!(got[12].0, SyntaxKind::SEPARATOR);
    }

    #[test]
    fn alternative_quoting_holds_its_quotes_and_semicolons() {
        let got = kinds("SELECT q'[it's; ok]' x; SELECT nq'{a}' FROM dual", QueryLanguage::Sql);
        assert_eq!(got[2], (SyntaxKind::STRING, "q'[it's; ok]'".into()));
        assert_eq!(got[5].0, SyntaxKind::SEPARATOR);
        assert!(got.contains(&(SyntaxKind::STRING, "nq'{a}'".into())), "{got:?}");
        // A word ending in `q` and a `q` alone are names as before.
        let plain = kinds("SELECT iq'x', q FROM t", QueryLanguage::Sql);
        assert_eq!(plain[2], (SyntaxKind::WORD, "iq".into()));
    }

    #[test]
    fn a_lone_carriage_return_is_text_but_crlf_is_whitespace() {
        let got = kinds("up\r\n\r", QueryLanguage::PromQl);
        assert_eq!(got[1], (SyntaxKind::WHITESPACE, "\r\n".into()));
        assert_eq!(got[2], (SyntaxKind::PUNCT, "\r".into()));
    }

    #[test]
    fn unterminated_strings_stop_at_the_line_end_unless_multiline() {
        let json = kinds("{\"a\nb", QueryLanguage::Mango);
        assert_eq!(json[1], (SyntaxKind::UNTERMINATED, "\"a".into()));
        let kql = kinds("print ```a\n\nb", QueryLanguage::Kql);
        assert_eq!(kql[2], (SyntaxKind::UNTERMINATED, "```a\n\nb".into()));
    }
}
