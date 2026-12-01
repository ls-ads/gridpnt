//! SPARQL 1.1's query operation, and nothing else. (DB-053, D-042)
//!
//! A query is a prologue (BASE and PREFIX) and one query form: SELECT, ASK,
//! CONSTRUCT or DESCRIBE. The text is read as SPARQL reads it: an IRI in
//! angle brackets, a string in single, double or triple quotes, a `#`
//! comment, a variable, a prefixed name or a blank node is one token, so a
//! word inside one is only text. Refused, outside those:
//!
//! - SPARQL Update's words (INSERT, DELETE, LOAD, CLEAR, CREATE, DROP, COPY,
//!   MOVE, ADD, WITH), which no query uses;
//! - SERVICE, which makes the endpoint query another host;
//! - DEFINE, Virtuoso's pragmas, which can fetch remote graphs into the
//!   store;
//! - a `;` outside every bracket, which would start a second operation;
//! - unbalanced brackets, unterminated strings or IRIs, a line break in a
//!   one-line string, control characters and Unicode line separators;
//! - a FROM not followed by an IRI or prefixed name (`FROM people` is SQL).

use super::{Kind, Verdict};

/// The four query forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Select,
    Ask,
    Construct,
    Describe,
}

/// What the backend needs to know about a checked query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub form: Form,
    /// A LIMIT outside every bracket: the query bounds itself.
    pub has_limit: bool,
    /// A VALUES block after the WHERE clause, after which no LIMIT may go.
    pub trailing_values: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Iri,
    Str,
    Var,
    /// A prefixed name (`ex:p`, `:p`, `ex:`) or a blank node (`_:b`).
    Name,
    Word(&'a str),
    Open(u8),
    Close(u8),
    Semi,
    Other,
}

const UPDATE_WORDS: &[&str] = &[
    "INSERT", "DELETE", "LOAD", "CLEAR", "CREATE", "DROP", "COPY", "MOVE", "ADD", "WITH",
];

pub(super) fn classify(text: &str) -> Verdict {
    match check(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

/// Check `text` and describe the query it holds.
pub fn check(text: &str) -> Result<Shape, String> {
    if text
        .chars()
        .any(|c| (c.is_control() && !matches!(c, '\t' | '\n' | '\r')) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("control characters and line separators are not allowed in a SPARQL query".into());
    }
    let tokens = lex(text)?;
    let mut stack = Vec::new();
    for token in &tokens {
        match token {
            Token::Open(b) => stack.push(*b),
            Token::Close(b) => {
                let open = match b {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                if stack.pop() != Some(open) {
                    return Err("a bracket is closed that was never opened".into());
                }
            }
            Token::Semi if stack.is_empty() => {
                return Err("`;` outside every bracket would start a second operation; send one query".into());
            }
            Token::Word(word) => {
                let upper = word.to_ascii_uppercase();
                if UPDATE_WORDS.contains(&upper.as_str()) {
                    return Err(format!("{upper} belongs to SPARQL Update; gridpnt runs only queries"));
                }
                if upper == "SERVICE" {
                    return Err("SERVICE would make the endpoint query another host".into());
                }
                if upper == "DEFINE" {
                    return Err("DEFINE pragmas can fetch remote graphs into the store".into());
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("a bracket is never closed".into());
    }
    // The prologue: BASE <iri> and PREFIX name: <iri>.
    let mut at = 0;
    loop {
        match tokens.get(at..) {
            Some([Token::Word(word), Token::Iri, ..]) if word.eq_ignore_ascii_case("BASE") => at += 2,
            Some([Token::Word(word), Token::Name, Token::Iri, ..]) if word.eq_ignore_ascii_case("PREFIX") => at += 3,
            _ => break,
        }
    }
    let form = match tokens.get(at) {
        Some(Token::Word(word)) => match word.to_ascii_uppercase().as_str() {
            "SELECT" => Form::Select,
            "ASK" => Form::Ask,
            "CONSTRUCT" => Form::Construct,
            "DESCRIBE" => Form::Describe,
            _ => return Err("a SPARQL query starts with SELECT, ASK, CONSTRUCT or DESCRIBE".into()),
        },
        _ => return Err("a SPARQL query starts with SELECT, ASK, CONSTRUCT or DESCRIBE".into()),
    };
    let body = &tokens[at..];
    // FROM and FROM NAMED name a graph by IRI.
    for (i, token) in body.iter().enumerate() {
        if let Token::Word(word) = token
            && word.eq_ignore_ascii_case("FROM")
        {
            let next = match body.get(i + 1) {
                Some(Token::Word(named)) if named.eq_ignore_ascii_case("NAMED") => body.get(i + 2),
                other => other,
            };
            if !matches!(next, Some(Token::Iri | Token::Name)) {
                return Err("FROM names a graph by its IRI, as in FROM <http://example.org/graph>".into());
            }
        }
    }
    if form != Form::Describe && !body.contains(&Token::Open(b'{')) {
        return Err("a SPARQL query has a pattern in braces, as in WHERE { ?s ?p ?o }".into());
    }
    // LIMIT and VALUES outside every bracket.
    let mut depth = 0usize;
    let mut has_limit = false;
    let mut seen_pattern = false;
    let mut trailing_values = false;
    for token in body {
        match token {
            Token::Open(_) => depth += 1,
            Token::Close(b) => {
                depth -= 1;
                if depth == 0 && *b == b'}' {
                    seen_pattern = true;
                }
            }
            Token::Word(word) if depth == 0 && word.eq_ignore_ascii_case("LIMIT") => has_limit = true,
            Token::Word(word) if depth == 0 && seen_pattern && word.eq_ignore_ascii_case("VALUES") => {
                trailing_values = true
            }
            _ => {}
        }
    }
    Ok(Shape {
        form,
        has_limit,
        trailing_values,
    })
}

/// A character of a variable, a word or a name.
fn name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '%') || !c.is_ascii()
}

fn lex(text: &str) -> Result<Vec<Token<'_>>, String> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let at = |i: usize| chars.get(i).map(|&(_, c)| c);
    let offset = |i: usize| chars.get(i).map_or(text.len(), |&(o, _)| o);
    let mut tokens = Vec::new();
    let mut i = 0;
    while let Some(c) = at(i) {
        match c {
            ' ' | '\t' | '\r' | '\n' => i += 1,
            '#' => {
                while at(i).is_some_and(|c| c != '\n' && c != '\r') {
                    i += 1;
                }
            }
            '<' => {
                // An IRI runs to `>` with no space or `<>"{}|^`\` in it;
                // otherwise `<` compares.
                let mut j = i + 1;
                while at(j).is_some_and(|c| !(c <= ' ' || "<>\"{}|^`\\".contains(c))) {
                    j += 1;
                }
                if at(j) == Some('>') {
                    tokens.push(Token::Iri);
                    i = j + 1;
                } else {
                    tokens.push(Token::Other);
                    i += 1;
                }
            }
            '"' | '\'' => {
                let long = at(i + 1) == Some(c) && at(i + 2) == Some(c);
                let mut j = if long { i + 3 } else { i + 1 };
                loop {
                    match at(j) {
                        None => return Err("a quoted string is never closed".into()),
                        Some('\\') => j += 2,
                        Some('\n' | '\r') if !long => {
                            return Err("a line break in a one-line string; use triple quotes".into());
                        }
                        Some(q) if q == c && (!long || (at(j + 1) == Some(c) && at(j + 2) == Some(c))) => {
                            j += if long { 3 } else { 1 };
                            break;
                        }
                        Some(_) => j += 1,
                    }
                }
                tokens.push(Token::Str);
                i = j;
            }
            '?' | '$' if at(i + 1).is_some_and(name_char) => {
                i += 1;
                while at(i).is_some_and(name_char) {
                    i += 1;
                }
                tokens.push(Token::Var);
            }
            '{' | '(' | '[' => {
                tokens.push(Token::Open(c as u8));
                i += 1;
            }
            '}' | ')' | ']' => {
                tokens.push(Token::Close(c as u8));
                i += 1;
            }
            ';' => {
                tokens.push(Token::Semi);
                i += 1;
            }
            c if c == ':' || name_char(c) => {
                let start = i;
                while at(i).is_some_and(|c| name_char(c) || c == ':' || c == '.') {
                    i += 1;
                }
                // A name never ends in `.`, which ends a triple.
                while i > start + 1 && at(i - 1) == Some('.') {
                    i -= 1;
                }
                let word = &text[offset(start)..offset(i)];
                tokens.push(if word.contains(':') {
                    Token::Name
                } else {
                    Token::Word(word)
                });
            }
            _ => {
                tokens.push(Token::Other);
                i += 1;
            }
        }
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_tell_the_backend_whether_it_may_add_a_limit() {
        let shape = check("SELECT * WHERE { ?s ?p ?o }").unwrap();
        assert_eq!(
            (shape.form, shape.has_limit, shape.trailing_values),
            (Form::Select, false, false)
        );
        assert!(check("SELECT * WHERE { { SELECT * WHERE { ?s ?p ?o } LIMIT 3 } }").is_ok_and(|s| !s.has_limit));
        assert!(check("SELECT * WHERE { ?s ?p ?o } limit 3").is_ok_and(|s| s.has_limit));
        assert!(check("SELECT ?s WHERE { ?s ?p ?o } VALUES ?s { <http://a> }").is_ok_and(|s| s.trailing_values));
        assert_eq!(check("ASK { ?s ?p ?o }").unwrap().form, Form::Ask);
        assert_eq!(check("DESCRIBE <http://a>").unwrap().form, Form::Describe);
    }

    #[test]
    fn names_ending_a_triple_keep_their_dot_out() {
        let tokens = lex("?s ex:p ex:o.").unwrap();
        assert_eq!(tokens, [Token::Var, Token::Name, Token::Name, Token::Other]);
    }
}
