//! Just enough of a PartiQL `SELECT` to know which table (or index) it reads
//! and whether its filter names the partition key. The guard has already
//! checked the text; this only decides whether to warn about a scan. Text
//! naming no table it can read gets no warning (DynamoDB refuses it), and a
//! filter on a table whose keys cannot be looked up counts as a possible scan.

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// An unquoted word, as written.
    Word(String),
    /// A double-quoted name, unescaped.
    Name(String),
    /// A string, number or symbol.
    Other(String),
}

impl Token {
    fn is_word(&self, word: &str) -> bool {
        matches!(self, Token::Word(w) if w.eq_ignore_ascii_case(word))
    }

    /// The attribute or table name this token spells, if it is one.
    fn name(&self) -> Option<&str> {
        match self {
            Token::Word(w) | Token::Name(w) => Some(w),
            Token::Other(_) => None,
        }
    }
}

#[derive(Debug)]
pub(super) struct Shape {
    pub table: String,
    pub index: Option<String>,
    /// True when the statement has a `WHERE` clause.
    pub filters: bool,
    /// The `WHERE` clause split at its top-level `AND`s; `None` when it has a
    /// top-level `OR` (then no single condition limits the read).
    conditions: Option<Vec<Vec<Token>>>,
}

impl Shape {
    /// Whether a top-level condition is `key = ...`, `... = key` or
    /// `key IN ...`, which lets DynamoDB read one partition only.
    pub fn key_equality(&self, key: &str) -> bool {
        let Some(conditions) = &self.conditions else {
            return false;
        };
        conditions.iter().any(|c| {
            let starts =
                c.len() >= 2 && c[0].name() == Some(key) && (c[1] == Token::Other("=".into()) || c[1].is_word("IN"));
            let ends = c.len() >= 2 && c[c.len() - 1].name() == Some(key) && c[c.len() - 2] == Token::Other("=".into());
            starts || ends
        })
    }
}

/// The table, index and filter of a `SELECT`, or `None` if it cannot be read.
pub(super) fn shape(text: &str) -> Option<Shape> {
    let tokens = tokens(text)?;
    // Positions at depth zero only: nested parentheses belong to functions.
    let mut depth = 0i32;
    let mut top = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        match token {
            Token::Other(s) if matches!(s.as_str(), "(" | "[" | "{" | "<<") => depth += 1,
            Token::Other(s) if matches!(s.as_str(), ")" | "]" | "}" | ">>") => depth -= 1,
            _ if depth == 0 => top.push(i),
            _ => {}
        }
    }
    let from = *top.iter().find(|&&i| tokens[i].is_word("FROM"))?;
    let table = tokens.get(from + 1)?.name()?.to_string();
    let index = match (tokens.get(from + 2), tokens.get(from + 3)) {
        (Some(Token::Other(dot)), Some(name)) if dot == "." => Some(name.name()?.to_string()),
        _ => None,
    };
    let Some(&start) = top.iter().find(|&&i| i > from && tokens[i].is_word("WHERE")) else {
        return Some(Shape {
            table,
            index,
            filters: false,
            conditions: Some(Vec::new()),
        });
    };
    let end = top
        .iter()
        .copied()
        .find(|&i| i > start && tokens[i].is_word("ORDER"))
        .unwrap_or(tokens.len());
    let mut conditions = vec![Vec::new()];
    let mut between = false;
    let mut has_or = false;
    let mut depth = 0i32;
    for token in &tokens[start + 1..end] {
        match token {
            Token::Other(s) if matches!(s.as_str(), "(" | "[" | "{" | "<<") => depth += 1,
            Token::Other(s) if matches!(s.as_str(), ")" | "]" | "}" | ">>") => depth -= 1,
            _ => {}
        }
        if depth == 0 && token.is_word("BETWEEN") {
            between = true;
        } else if depth == 0 && token.is_word("AND") {
            if between {
                // The AND of `x BETWEEN a AND b` is part of one condition.
                between = false;
            } else {
                conditions.push(Vec::new());
                continue;
            }
        } else if depth == 0 && token.is_word("OR") {
            has_or = true;
        }
        conditions.last_mut().expect("never empty").push(token.clone());
    }
    Some(Shape {
        table,
        index,
        filters: true,
        conditions: (!has_or).then_some(conditions),
    })
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '"' || c == '\'' {
            let mut value = String::new();
            i += 1;
            loop {
                let ch = *chars.get(i)?;
                i += 1;
                if ch == c {
                    if chars.get(i) == Some(&c) {
                        value.push(c);
                        i += 1;
                    } else {
                        break;
                    }
                } else {
                    value.push(ch);
                }
            }
            out.push(if c == '"' {
                Token::Name(value)
            } else {
                Token::Other(format!("'{value}'"))
            });
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Token::Word(chars[start..i].iter().collect()));
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '.') {
                i += 1;
            }
            out.push(Token::Other(chars[start..i].iter().collect()));
        } else if (c == '<' && chars.get(i + 1) == Some(&'<')) || (c == '>' && chars.get(i + 1) == Some(&'>')) {
            out.push(Token::Other(chars[i..i + 2].iter().collect()));
            i += 2;
        } else {
            out.push(Token::Other(c.to_string()));
            i += 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scans(text: &str, key: &str) -> bool {
        let shape = shape(text).unwrap();
        shape.filters && !shape.key_equality(key)
    }

    #[test]
    fn the_table_and_index_are_found() {
        let s = shape("SELECT * FROM \"Pe\"\"ople\".\"by_city\" WHERE city = 'x'").unwrap();
        assert_eq!((s.table.as_str(), s.index.as_deref()), ("Pe\"ople", Some("by_city")));
        let s = shape("select a, b from Music").unwrap();
        assert_eq!((s.table.as_str(), s.index, s.filters), ("Music", None, false));
    }

    #[test]
    fn a_filter_without_the_partition_key_scans() {
        assert!(!scans("SELECT * FROM t WHERE id = 'a'", "id"));
        assert!(!scans("SELECT * FROM t WHERE 'a' = \"id\" AND age > 3", "id"));
        assert!(!scans(
            "SELECT * FROM t WHERE age BETWEEN 1 AND 9 AND id IN ['a', 'b']",
            "id"
        ));
        assert!(!scans(
            "SELECT * FROM t WHERE id = 'a' AND (x = 1 OR y = 2) ORDER BY sk",
            "id"
        ));
        assert!(scans("SELECT * FROM t WHERE age > 3", "id"));
        assert!(scans("SELECT * FROM t WHERE id = 'a' OR age > 3", "id"));
        assert!(scans("SELECT * FROM t WHERE NOT id = 'a'", "id"));
        assert!(scans("SELECT * FROM t WHERE id <> 'a'", "id"));
        assert!(scans("SELECT * FROM t WHERE begins_with(id, 'a')", "id"));
        assert!(!scans("SELECT * FROM t", "id"));
    }
}
