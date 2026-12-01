//! Salesforce's SOQL. (DB-049, D-042)
//!
//! SOQL reads, except for a few clauses that act on the records it finds:
//! FOR VIEW and FOR REFERENCE set their last-viewed and last-referenced
//! dates, UPDATE TRACKING and UPDATE VIEWSTAT update Knowledge article
//! statistics, and FOR UPDATE locks them. So a query here is one SELECT
//! (relationship subqueries in its field list and semi-joins in its WHERE
//! are reads), and the words that open those clauses, FOR, UPDATE and SET,
//! are refused anywhere outside a string, as are the DML words. Refusing
//! the opening word rather than listing clauses means a clause added to
//! SOQL later is refused too.
//!
//! The lexer accepts only what SOQL is written with: ASCII words, numbers
//! and date literals, single-quoted strings with backslash escapes, and
//! `( ) , . = < > != : + -`. SOQL has no comments, double quotes or
//! statement separators, so `--`, `/*`, `"`, `;` and every other character
//! outside a string are refused, as is non-ASCII text outside a string,
//! which could only be a look-alike letter. A number may carry only the
//! letters of a date literal (`T`, `Z`), so a keyword can never hide inside
//! one (`LIMIT 5FOR VIEW`).
//!
//! On the server, a user whose profile and permission sets grant only Read
//! on the objects keeps every query read-only whatever it says. (SAFE-004)

use super::{Kind, Verdict};

/// Words that open a clause which acts on the records found.
const CHANGES: &[&str] = &["FOR", "UPDATE"];
/// Apex DML, which is not SOQL at all.
const DML: &[&str] = &["INSERT", "DELETE", "UPSERT", "MERGE", "UNDELETE"];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A word, upper-cased: a keyword, a field or an object.
    Word(String),
    Open,
    Close,
    /// A string, number, date or operator. Never looked inside.
    Other,
}

pub(super) fn classify(text: &str) -> Verdict {
    let tokens = match lex(text) {
        Ok(tokens) => tokens,
        Err(reason) => return Verdict::new(Kind::Unknown, reason),
    };
    let Some(Token::Word(first)) = tokens.first() else {
        if tokens.is_empty() {
            return Verdict::new(Kind::Empty, "nothing to run");
        }
        return Verdict::new(Kind::Unknown, "a SOQL query starts with SELECT");
    };
    match first.as_str() {
        "SELECT" => {}
        "FIND" => return Verdict::new(Kind::Unknown, "SOSL searches are not run; write a SOQL SELECT"),
        word if DML.contains(&word) || word == "UPDATE" => {
            return Verdict::new(Kind::Write, format!("{word} changes records"));
        }
        word => {
            return Verdict::new(
                Kind::Unknown,
                format!("{word} is not a SOQL query (it starts with SELECT)"),
            );
        }
    }
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        match token {
            Token::Open => depth += 1,
            Token::Close => {
                let Some(less) = depth.checked_sub(1) else {
                    return Verdict::new(Kind::Unknown, "a `)` closes nothing");
                };
                depth = less;
            }
            Token::Word(word) if word == "SELECT" && i > 0 && tokens[i - 1] != Token::Open => {
                return Verdict::new(
                    Kind::Multiple,
                    "only one SELECT is run; a subquery is written inside parentheses",
                );
            }
            Token::Word(word) if CHANGES.contains(&word.as_str()) => {
                return Verdict::new(
                    Kind::Write,
                    format!(
                        "{word} is refused: FOR VIEW and FOR REFERENCE set records' viewed dates, UPDATE TRACKING and UPDATE VIEWSTAT update article statistics, and FOR UPDATE locks records"
                    ),
                );
            }
            Token::Word(word) if DML.contains(&word.as_str()) => {
                return Verdict::new(Kind::Write, format!("{word} changes records"));
            }
            Token::Word(word) if word == "SET" => {
                return Verdict::new(Kind::Unknown, "SET is not part of a SOQL read");
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Verdict::new(Kind::Unknown, "a `(` is never closed");
    }
    Verdict::new(Kind::Read, "read")
}

/// Whether a checked query only counts (`SELECT COUNT() FROM ...`), which
/// Salesforce answers with a total and no records.
pub fn counts_only(text: &str) -> bool {
    let Ok(tokens) = lex(text) else { return false };
    matches!(
        tokens.as_slice(),
        [Token::Word(select), Token::Word(count), Token::Open, Token::Close, ..]
            if select == "SELECT" && count == "COUNT"
    )
}

fn lex(text: &str) -> Result<Vec<Token>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ' ' | '\t' | '\n' | '\r' => i += 1,
            '\'' => {
                i = string_end(&chars, i)?;
                tokens.push(Token::Other);
            }
            'A'..='Z' | 'a'..='z' | '_' => {
                let start = i;
                while chars.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                tokens.push(Token::Word(word.to_ascii_uppercase()));
            }
            '0'..='9' => {
                // A number or a date literal such as 2024-01-01T00:00:00+05:00.
                while chars
                    .get(i)
                    .is_some_and(|c| c.is_ascii_digit() || matches!(c, '.' | ':' | '+' | '-' | 'T' | 't' | 'Z' | 'z'))
                {
                    i += 1;
                }
                tokens.push(Token::Other);
            }
            '(' => {
                tokens.push(Token::Open);
                i += 1;
            }
            ')' => {
                tokens.push(Token::Close);
                i += 1;
            }
            '!' if chars.get(i + 1) == Some(&'=') => {
                tokens.push(Token::Other);
                i += 2;
            }
            '-' if chars.get(i + 1) == Some(&'-') => return Err("SOQL has no comments".into()),
            ',' | '.' | '=' | '<' | '>' | ':' | '+' | '-' => {
                tokens.push(Token::Other);
                i += 1;
            }
            ';' => return Err("only one query is run (SOQL has no `;`)".into()),
            '"' | '`' => return Err("SOQL strings use single quotes".into()),
            '/' | '#' => return Err("SOQL has no comments".into()),
            c if !c.is_ascii() => {
                return Err("non-ASCII text outside a string is not SOQL".into());
            }
            c if c.is_ascii_control() => return Err("contains a control character".into()),
            c => return Err(format!("`{c}` is not part of SOQL")),
        }
    }
    Ok(tokens)
}

/// The index just past the string that opens at `start`. A backslash
/// escapes the character after it; a control character or line break
/// inside a string is refused.
fn string_end(chars: &[char], start: usize) -> Result<usize, String> {
    let mut i = start + 1;
    loop {
        match chars.get(i) {
            None => return Err("a string is never closed".into()),
            Some('\'') => return Ok(i + 1),
            Some('\\') => match chars.get(i + 1) {
                Some(c) if !c.is_control() => i += 2,
                _ => return Err("a string is never closed".into()),
            },
            Some(c) if c.is_control() => {
                return Err("a control character or line break inside a string".into());
            }
            Some(_) => i += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_cannot_hide_in_numbers_or_strings() {
        assert_eq!(classify("SELECT Id FROM Account LIMIT 5FOR VIEW").kind, Kind::Write);
        assert_eq!(classify("SELECT Id FROM Account LIMIT 5TFOR VIEW").kind, Kind::Write);
        assert_eq!(
            classify("SELECT Id FROM Account WHERE Name = 'FOR VIEW'").kind,
            Kind::Read
        );
        assert_eq!(
            classify("SELECT Id FROM Account WHERE Name = '\\' FOR VIEW'").kind,
            Kind::Read
        );
        assert_eq!(
            classify("SELECT Id FROM Account WHERE Name = 'x\\\\' FOR VIEW").kind,
            Kind::Write
        );
    }

    #[test]
    fn count_queries_are_recognised() {
        assert!(counts_only("SELECT COUNT() FROM Account WHERE Name = 'x'"));
        assert!(counts_only("select count ( ) from Account"));
        assert!(!counts_only("SELECT COUNT(Id) FROM Account"));
        assert!(!counts_only("SELECT Name, COUNT() FROM Account"));
    }
}
