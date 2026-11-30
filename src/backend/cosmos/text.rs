//! The text of a Cosmos DB query, as gridpnt reads it before sending it.
//!
//! A query runs in one container, and Cosmos DB SQL cannot name one (the
//! `c` of `FROM c` is only an alias), so gridpnt reads the container from a
//! first line of its own:
//!
//! ```text
//! -- container: shop/orders
//! SELECT * FROM c WHERE c.status = 'open'
//! ```
//!
//! `/* container: shop/orders */ SELECT ...` does the same on one line, for
//! the `:` prompt. A line that names only a container uses the connection's
//! `database`, and a query with no such line runs in the connection's
//! `container`. The line is a comment to the guard, which checks the whole
//! text; gridpnt then removes the line and checks the rest again, because
//! the rest is exactly what Cosmos DB is sent. Cosmos DB SQL has no comments
//! at all, so any other comment is refused rather than sent: the server
//! would read `--` as two minus signs. (SAFE-002, D-013)

use crate::backend::Result;
use crate::config::check_cosmos_name;

/// A query with no container line, on a connection with no `container`.
pub const NEEDS_CONTAINER: &str = "Cosmos DB runs a query in one container: start the query with a line \
     `-- container: <database>/<container>`, or set `database` and `container` in connections.ini";
/// A container line that names no database, on a connection with no `database`.
pub const NEEDS_DATABASE: &str = "the container line names no database: write \
     `-- container: <database>/<container>`, or set `database` in connections.ini";
/// A container line gridpnt cannot read.
pub const BAD_CONTAINER_LINE: &str = "a container line reads `-- container: <database>/<container>` (or \
     `<container>` with `database` set in connections.ini); Cosmos DB names have no `/`, `\\`, `?`, `#` or \
     control characters and do not end with a space";
/// A container line with no query after it.
pub const NOTHING_TO_RUN: &str = "nothing to run after the container line";
/// A comment other than the container line.
pub const NO_COMMENTS: &str = "refused: Cosmos DB SQL has no comments (it would read `--` as two minus signs), \
     so remove `--` and `/* */` from the query; gridpnt reads and removes only a first `-- container:` line";

/// gridpnt's own messages about query text. They hold no database text, so
/// privacy mode passes them on as they are. (D-024)
pub const GUIDANCE: [&str; 5] = [
    NEEDS_CONTAINER,
    NEEDS_DATABASE,
    BAD_CONTAINER_LINE,
    NOTHING_TO_RUN,
    NO_COMMENTS,
];

/// The container a query's first line names. `database` is `None` when
/// the line names only a container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Named {
    pub database: Option<String>,
    pub container: String,
}

/// Split `text` into the container its first line names, if it starts with
/// one, and the query after it, which is what Cosmos DB is sent (without the
/// blank space around it).
pub(super) fn split(text: &str) -> Result<(Option<Named>, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text).trim();
    let start = text.trim_start();
    let (inside, query) = if let Some(after) = start.strip_prefix("--") {
        match after.split_once('\n') {
            Some((line, rest)) => (line.strip_suffix('\r').unwrap_or(line), rest),
            None => (after, ""),
        }
    } else if let Some(after) = start.strip_prefix("/*") {
        match after.split_once("*/") {
            Some(parts) => parts,
            None => return Ok((None, text)),
        }
    } else {
        return Ok((None, text));
    };
    let inside = inside.trim();
    let Some(target) = inside
        .get(..10)
        .filter(|word| word.eq_ignore_ascii_case("container:"))
        .map(|_| &inside[10..])
    else {
        // Another comment, which `has_comment` refuses.
        return Ok((None, text));
    };
    let parts: Vec<&str> = target.split('/').map(str::trim).collect();
    let (database, container) = match parts.as_slice() {
        [container] => (None, *container),
        [database, container] => (Some(*database), *container),
        _ => return Err(BAD_CONTAINER_LINE.into()),
    };
    if database
        .into_iter()
        .chain([container])
        .any(|name| check_cosmos_name(name).is_err())
    {
        return Err(BAD_CONTAINER_LINE.into());
    }
    let query = query.trim();
    if query.is_empty() {
        return Err(NOTHING_TO_RUN.into());
    }
    let named = Named {
        database: database.map(str::to_string),
        container: container.to_string(),
    };
    Ok((Some(named), query))
}

/// Whether `query` holds `--` or `/*` outside its strings. Cosmos DB strings
/// are in single or double quotes with JSON's backslash escapes; the guard
/// has already refused a backslash before a closing quote, so both read the
/// same strings.
pub(super) fn has_comment(query: &str) -> bool {
    let mut chars = query.chars().peekable();
    let mut quote = None;
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == '\\' {
                    chars.next();
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                '-' if chars.peek() == Some(&'-') => return true,
                '/' if chars.peek() == Some(&'*') => return true,
                _ => {}
            },
        }
    }
    false
}

/// Whether the column names of a result of `query` may have been copied
/// from stored values, so privacy mode must replace them. (D-024)
///
/// Names are safe when the query writes them (a projection list such as
/// `SELECT c.a, c.b AS x`), and are the container's own top-level field
/// names for `SELECT *` or `SELECT VALUE c` of the container itself, which
/// the catalog shows anyway. Any other `*` or `VALUE` can return a nested
/// object whose keys are data (`SELECT VALUE c.emailsByUser`, or
/// `StringToObject` of a string built from a value). One column named
/// `value` is gridpnt's own name for plain values. Anything not recognised
/// counts as unsafe.
pub(super) fn names_from_values(query: &str, columns: &[String]) -> bool {
    if columns.len() == 1 && columns[0] == "value" {
        return false;
    }
    !names_are_safe(&tokens(query))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A word, upper-cased.
    Word(String),
    Star,
    Dot,
    /// `(` or `[`.
    Open,
    /// Anything else: strings, numbers, parameters, operators.
    Other,
}

fn tokens(query: &str) -> Vec<Token> {
    let chars: Vec<char> = query.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let word_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if c.is_whitespace() {
            i += 1;
        } else if c == '\'' || c == '"' {
            i += 1;
            while i < chars.len() && chars[i] != c {
                i += if chars[i] == '\\' { 2 } else { 1 };
            }
            i += 1;
            out.push(Token::Other);
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && word_char(chars[i]) {
                i += 1;
            }
            out.push(Token::Word(chars[start..i].iter().collect::<String>().to_uppercase()));
        } else if c == '@' || c.is_ascii_digit() {
            // A parameter or a number, as one token.
            i += 1;
            while i < chars.len() && (word_char(chars[i]) || chars[i] == '.') {
                i += 1;
            }
            out.push(Token::Other);
        } else {
            out.push(match c {
                '*' => Token::Star,
                '.' => Token::Dot,
                '(' | '[' => Token::Open,
                _ => Token::Other,
            });
            i += 1;
        }
    }
    out
}

/// True for a projection list, or for `SELECT *` / `SELECT VALUE <alias>`
/// of the container itself: `FROM c`, `FROM root r` or `FROM c AS x`,
/// followed by nothing but a clause.
fn names_are_safe(t: &[Token]) -> bool {
    let word = |i: usize, w: &str| matches!(t.get(i), Some(Token::Word(x)) if x == w);
    if !word(0, "SELECT") {
        return false;
    }
    let mut i = 1;
    if word(i, "DISTINCT") {
        i += 1;
    }
    if word(i, "TOP") {
        i += 2;
    }
    let (value_of, from) = match t.get(i) {
        Some(Token::Star) => (None, i + 1),
        Some(Token::Word(w)) if w == "VALUE" => match t.get(i + 1) {
            Some(Token::Word(alias)) if word(i + 2, "FROM") => (Some(alias.clone()), i + 2),
            _ => return false,
        },
        // A projection list names each column itself.
        _ => return true,
    };
    if !word(from, "FROM") {
        return false;
    }
    let Some(Token::Word(source)) = t.get(from + 1) else {
        return false;
    };
    let not_alias = ["WHERE", "ORDER", "GROUP", "OFFSET", "JOIN", "IN"];
    let (alias, next) = match t.get(from + 2) {
        Some(Token::Word(w)) if w == "AS" => match t.get(from + 3) {
            Some(Token::Word(alias)) => (alias.clone(), from + 4),
            _ => return false,
        },
        Some(Token::Word(w)) if !not_alias.contains(&w.as_str()) => (w.clone(), from + 3),
        _ => (source.clone(), from + 2),
    };
    // `FROM c.items`, `FROM t IN c.tags` and a JOIN read nested values.
    let only_a_clause = match t.get(next) {
        None => true,
        Some(Token::Word(w)) => matches!(w.as_str(), "WHERE" | "ORDER" | "GROUP" | "OFFSET"),
        _ => false,
    };
    only_a_clause && value_of.is_none_or(|v| v == alias)
}

/// Cosmos DB's reserved words, which a skeleton never writes after `c.`.
const KEYWORDS: &[&str] = &[
    "ALL",
    "AND",
    "ARRAY",
    "AS",
    "ASC",
    "BETWEEN",
    "BY",
    "DESC",
    "DISTINCT",
    "ESCAPE",
    "EXISTS",
    "FALSE",
    "FROM",
    "GROUP",
    "IN",
    "JOIN",
    "LET",
    "LIKE",
    "LIMIT",
    "NOT",
    "NULL",
    "OFFSET",
    "OR",
    "ORDER",
    "RANK",
    "SELECT",
    "TOP",
    "TRUE",
    "UDF",
    "UNDEFINED",
    "VALUE",
    "WHERE",
];

/// Whether `name` can follow `c.` as it is: an ASCII identifier that is not
/// a reserved word.
pub(super) fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&name.to_ascii_uppercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(database: Option<&str>, container: &str) -> Option<Named> {
        Some(Named {
            database: database.map(str::to_string),
            container: container.into(),
        })
    }

    #[test]
    fn the_first_line_names_the_container() {
        assert_eq!(
            split("-- container: shop/orders\nSELECT * FROM c").unwrap(),
            (named(Some("shop"), "orders"), "SELECT * FROM c")
        );
        assert_eq!(
            split("\u{feff}\n  -- Container:  shop / we \"ird \r\nSELECT 1").unwrap(),
            (named(Some("shop"), "we \"ird"), "SELECT 1")
        );
        assert_eq!(
            split("/* container: orders */ SELECT * FROM c \n").unwrap(),
            (named(None, "orders"), "SELECT * FROM c")
        );
        assert_eq!(split("SELECT * FROM c").unwrap(), (None, "SELECT * FROM c"));
        // Another comment is not a container line; it is refused later.
        assert_eq!(split("-- note\nSELECT 1").unwrap(), (None, "-- note\nSELECT 1"));
        assert_eq!(split("-- containers: x\nSELECT 1").unwrap().0, None);
        for bad in [
            "-- container:\nSELECT 1",
            "-- container: a/b/c\nSELECT 1",
            "-- container: shop/\nSELECT 1",
            "-- container: sh#op/x\nSELECT 1",
        ] {
            assert_eq!(split(bad).unwrap_err(), BAD_CONTAINER_LINE, "{bad}");
        }
        assert_eq!(split("-- container: shop/orders\n  ").unwrap_err(), NOTHING_TO_RUN);
        assert_eq!(split("-- container: shop/orders").unwrap_err(), NOTHING_TO_RUN);
    }

    #[test]
    fn comments_are_found_outside_strings_only() {
        for text in [
            "SELECT * FROM c -- note",
            "SELECT * FROM c /* note */",
            "SELECT c.a-- c.b FROM c",
            "SELECT 'it''s' -- x",
        ] {
            assert!(has_comment(text), "{text}");
        }
        for text in [
            "SELECT * FROM c WHERE c.s = '--' AND c.t = \"/*\"",
            "SELECT * FROM c WHERE c.s = 'a\\'-- still a string'",
            "SELECT 1 - -1, 4 / 2",
        ] {
            assert!(!has_comment(text), "{text}");
        }
    }

    #[test]
    fn column_names_from_values_are_spotted() {
        let cols = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let safe = cols(&["id", "name"]);
        for query in [
            "SELECT * FROM c",
            "SELECT TOP 10 * FROM c WHERE c.x = 1 ORDER BY c._ts",
            "SELECT DISTINCT VALUE c FROM c",
            "SELECT VALUE r FROM root r",
            "SELECT VALUE f FROM Families AS f WHERE f.id = 'x'",
            "SELECT c.id, c.name FROM c",
            "SELECT c.a, StringToObject(c.s) AS o FROM c",
            "SELECT * FROM c OFFSET 0 LIMIT 5",
        ] {
            assert!(!names_from_values(query, &safe), "{query}");
        }
        for query in [
            "SELECT VALUE c.emailsByUser FROM c",
            "SELECT VALUE StringToObject(CONCAT('{\"', c.ssn, '\":1}')) FROM c",
            "SELECT * FROM c.address",
            "SELECT * FROM t IN c.tags",
            "SELECT VALUE c FROM c JOIN t IN c.tags",
            "SELECT VALUE x FROM c",
            "SELECT VALUE {\"a\": c.x} FROM c",
            "select value c['a'] from c",
            "WITH x AS (SELECT 1) SELECT * FROM x",
            "",
        ] {
            assert!(names_from_values(query, &safe), "{query}");
        }
        // Plain values sit in gridpnt's own `value` column.
        assert!(!names_from_values("SELECT VALUE COUNT(1) FROM c", &cols(&["value"])));
    }

    #[test]
    fn identifiers_are_plain_words_that_are_not_keywords() {
        assert!(is_identifier("status") && is_identifier("_ts") && is_identifier("a1"));
        for name in ["first-name", "1st", "", "value", "Select", "naïve", "a b"] {
            assert!(!is_identifier(name), "{name}");
        }
    }
}
