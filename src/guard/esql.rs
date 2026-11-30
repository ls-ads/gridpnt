//! The guard for ES|QL, Elasticsearch's piped query language. (DB-019, D-032)
//!
//! Elasticsearch takes exactly one query per request, and no ES|QL command
//! changes data, so there is no second statement to smuggle. What matters is
//! which commands run. Only commands that read and reshape rows are allowed;
//! anything this guard does not recognise is refused, so a command added in a
//! later Elasticsearch release stays refused until it is looked at.
//!
//! Commands and functions that send rows to an inference endpoint (a model
//! that may cost money and receives the data) are refused by name.
//!
//! The lexer follows ES|QL's own rules for comments, strings and quoted names
//! and refuses anything where Elasticsearch could split the text differently.

use super::{Kind, Verdict};

/// Commands that can start a query.
const SOURCES: &[&str] = &["FROM", "ROW", "SHOW", "TS"];

/// Commands that read and reshape rows. `INLINE` and `LOOKUP` are the first
/// words of `INLINE STATS` and `LOOKUP JOIN`.
const PROCESSING: &[&str] = &[
    "WHERE",
    "EVAL",
    "STATS",
    "INLINESTATS",
    "INLINE",
    "KEEP",
    "DROP",
    "RENAME",
    "SORT",
    "LIMIT",
    "DISSECT",
    "GROK",
    "MV_EXPAND",
    "ENRICH",
    "LOOKUP",
    "SAMPLE",
    "CHANGE_POINT",
];

/// Commands that send rows to an inference endpoint.
const INFERENCE_COMMANDS: &[&str] = &["COMPLETION", "RERANK"];

/// Functions that send values to an inference endpoint.
const INFERENCE_FUNCTIONS: &[&str] = &["TEXT_EMBEDDING"];

#[derive(Debug, PartialEq)]
enum Token {
    /// A bare word (command, keyword or field name), upper-cased.
    Word(String),
    Pipe,
    OpenParen,
    CloseParen,
    /// Strings, quoted names, numbers and operators.
    Other,
}

pub(super) fn classify(text: &str) -> Verdict {
    let tokens = match lex(text) {
        Ok(tokens) => tokens,
        Err(reason) => return Verdict::new(Kind::Unknown, reason),
    };
    if tokens.is_empty() {
        return Verdict::new(Kind::Empty, "nothing to run");
    }
    for (i, token) in tokens.iter().enumerate() {
        if let Token::Word(word) = token
            && tokens.get(i + 1) == Some(&Token::OpenParen)
            && INFERENCE_FUNCTIONS.contains(&word.as_str())
        {
            return Verdict::new(Kind::Session, format!("{word}() sends values to an inference endpoint"));
        }
    }

    let mut commands: Vec<&[Token]> = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, token) in tokens.iter().enumerate() {
        match token {
            Token::OpenParen => depth += 1,
            Token::CloseParen => depth = depth.saturating_sub(1),
            // Only FORK puts a pipeline inside parentheses.
            Token::Pipe if depth > 0 => {
                return Verdict::new(Kind::Unknown, "a `|` inside parentheses (FORK) is not supported");
            }
            Token::Pipe => {
                commands.push(&tokens[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    commands.push(&tokens[start..]);

    for (position, command) in commands.iter().enumerate() {
        let Some(Token::Word(word)) = command.first() else {
            return Verdict::new(
                Kind::Unknown,
                "every ES|QL command between `|` must start with its name",
            );
        };
        if INFERENCE_COMMANDS.contains(&word.as_str()) {
            return Verdict::new(Kind::Session, format!("{word} sends rows to an inference endpoint"));
        }
        let allowed = if position == 0 { SOURCES } else { PROCESSING };
        if !allowed.contains(&word.as_str()) {
            let reason = if position == 0 {
                "an ES|QL query starts with FROM, ROW, SHOW or TS".to_string()
            } else {
                format!("{word} is not an ES|QL command gridpnt allows")
            };
            return Verdict::new(Kind::Unknown, reason);
        }
    }
    Verdict::new(Kind::Read, "read")
}

/// Turn ES|QL text into tokens, dropping comments and whitespace.
/// An `Err` carries the reason the text is refused outright.
fn lex(text: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if matches!(c, ' ' | '\t' | '\r' | '\n') {
            i += 1;
        } else if c.is_whitespace() || c.is_control() {
            // ES|QL accepts only these four as space; anything else is
            // either an error there or something we cannot be sure about.
            return Err("contains a space or control character ES|QL does not accept".into());
        } else if c == '/' && next == Some('/') {
            i = skip_line_comment(&chars, i)?;
        } else if c == '/' && next == Some('*') {
            i = skip_block_comment(&chars, i)?;
        } else if c == '"' {
            i = skip_string(&chars, i)?;
            tokens.push(Token::Other);
        } else if c == '`' {
            i = skip_quoted_name(&chars, i)?;
            tokens.push(Token::Other);
        } else if c == ';' {
            return Err("ES|QL has no `;`; send one query on its own".into());
        } else if c == '|' {
            tokens.push(Token::Pipe);
            i += 1;
        } else if c == '(' {
            tokens.push(Token::OpenParen);
            i += 1;
        } else if c == ')' {
            tokens.push(Token::CloseParen);
            i += 1;
        } else if c.is_alphanumeric() || c == '_' || c == '@' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '@') {
                i += 1;
            }
            tokens.push(Token::Word(chars[start..i].iter().collect::<String>().to_uppercase()));
        } else {
            tokens.push(Token::Other);
            i += 1;
        }
    }
    Ok(tokens)
}

/// `//` runs to `\r` or `\n`. Separators that other languages treat as line
/// ends would hide text from one reader but not the other, so refuse them.
fn skip_line_comment(chars: &[char], start: usize) -> Result<usize, String> {
    let mut i = start + 2;
    while i < chars.len() && !matches!(chars[i], '\r' | '\n') {
        if matches!(chars[i], '\u{0085}' | '\u{2028}' | '\u{2029}') {
            return Err("a line separator inside a `//` comment ends it in some readers and not others".into());
        }
        i += 1;
    }
    Ok(i)
}

/// ES|QL nests `/* */` comments. Refuse nesting rather than follow it, so a
/// reader that does not nest can never see text that this guard skipped.
fn skip_block_comment(chars: &[char], start: usize) -> Result<usize, String> {
    let mut i = start + 2;
    while i < chars.len() {
        match (chars[i], chars.get(i + 1).copied()) {
            ('*', Some('/')) => return Ok(i + 2),
            ('/', Some('*')) => return Err("nested `/*` comments are not accepted".into()),
            _ => i += 1,
        }
    }
    Err("unterminated block comment".into())
}

/// `"..."` with the escapes `\t \n \r \" \\`, or `"""..."""` with none.
/// Neither may hold a raw line break.
fn skip_string(chars: &[char], start: usize) -> Result<usize, String> {
    if chars.get(start + 1) == Some(&'"') && chars.get(start + 2) == Some(&'"') {
        let mut i = start + 3;
        while i < chars.len() {
            if matches!(chars[i], '\r' | '\n') {
                return Err("a line break inside a string".into());
            }
            if chars[i] == '"' && chars.get(i + 1) == Some(&'"') && chars.get(i + 2) == Some(&'"') {
                // As in ES|QL: up to two more quotes still belong to the string.
                let mut end = i + 3;
                for _ in 0..2 {
                    if chars.get(end) == Some(&'"') {
                        end += 1;
                    }
                }
                return Ok(end);
            }
            i += 1;
        }
        return Err("unterminated \"\"\" string".into());
    }
    let mut i = start + 1;
    while i < chars.len() {
        match chars[i] {
            '"' => return Ok(i + 1),
            '\r' | '\n' => return Err("a line break inside a string".into()),
            '\\' => match chars.get(i + 1) {
                Some('t' | 'n' | 'r' | '"' | '\\') => i += 2,
                _ => return Err("an escape ES|QL does not accept inside a string".into()),
            },
            _ => i += 1,
        }
    }
    Err("unterminated string".into())
}

/// `` `name` `` with a doubled backtick as the only escape.
fn skip_quoted_name(chars: &[char], start: usize) -> Result<usize, String> {
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == '`' {
            if chars.get(i + 1) == Some(&'`') {
                i += 2;
                continue;
            }
            return Ok(i + 1);
        }
        i += 1;
    }
    Err("unterminated quoted name".into())
}
