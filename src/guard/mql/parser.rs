//! A literal reader for shell arguments and Extended JSON. Nothing here executes code.

use super::literals;
use super::{Bson, Document, Result};
use crate::backend::mongodb::codec::MAX_DEPTH;
use std::collections::HashSet;

const SYNTAX: &str = "expected an MQL literal";
pub(super) struct Parser<'a> {
    pub rest: &'a str,
    pub shell: bool,
    values: usize,
}

impl<'a> Parser<'a> {
    pub fn new(input: &'a str) -> Result<Self> {
        if input.len() > 16 * 1024 * 1024 {
            return Err("MQL command too large");
        }
        let rest = input.trim_start_matches([' ', '\t', '\n', '\r']);
        Ok(Self {
            rest,
            shell: !rest.starts_with('{'),
            values: 0,
        })
    }
    fn space(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\r']);
    }
    pub fn eat(&mut self, c: char) -> bool {
        self.space();
        if let Some(rest) = self.rest.strip_prefix(c) {
            self.rest = rest;
            true
        } else {
            false
        }
    }
    pub fn expect(&mut self, c: char) -> Result<()> {
        self.eat(c).then_some(()).ok_or("unexpected MQL syntax")
    }
    pub fn ident(&mut self) -> Result<&'a str> {
        self.space();
        let n = self
            .rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
            .count();
        if n == 0 || self.rest.as_bytes()[0].is_ascii_digit() {
            return Err("expected an MQL identifier");
        }
        let (id, rest) = self.rest.split_at(n);
        self.rest = rest;
        Ok(id)
    }
    pub fn args(&mut self, depth: usize) -> Result<Vec<Bson>> {
        self.expect('(')?;
        self.list(')', depth)
    }
    fn list(&mut self, end: char, depth: usize) -> Result<Vec<Bson>> {
        let mut values = Vec::new();
        if self.eat(end) {
            return Ok(values);
        }
        loop {
            values.push(self.value(depth)?);
            if self.eat(end) {
                break;
            }
            self.expect(',')?;
            if self.shell && self.eat(end) {
                break;
            }
        }
        Ok(values)
    }

    fn string(&mut self) -> Result<String> {
        self.space();
        let quote = self.rest.chars().next().ok_or(SYNTAX)?;
        if quote != '"' && !(self.shell && quote == '\'') {
            return Err("expected a quoted string");
        }
        let mut json = String::from("\"");
        let mut chars = self.rest[1..].chars();
        while let Some(c) = chars.next() {
            match c {
                c if c == quote => {
                    self.rest = chars.as_str();
                    json.push('"');
                    return serde_json::from_str(&json).map_err(|_| "invalid string escape");
                }
                '\\' => {
                    let next = chars.next().ok_or(SYNTAX)?;
                    if next == '\'' && quote == '\'' {
                        json.push(next);
                    } else {
                        json.push('\\');
                        json.push(next);
                    }
                }
                '"' => json.push_str("\\\""),
                '\u{85}' | '\u{2028}' | '\u{2029}' => return Err("unexpected line break in string"),
                other => json.push(other),
            }
        }
        Err("unterminated string")
    }

    fn regex(&mut self) -> Result<Bson> {
        self.expect('/')?;
        // Empty patterns and opening '*' overlap with comment delimiters.
        if self.rest.starts_with(['/', '*']) {
            return Err("comments are not accepted in MQL");
        }
        let mut chars = self.rest.chars();
        let mut pattern = String::new();
        let mut in_class = false;
        while let Some(c) = chars.next() {
            match c {
                '/' if !in_class => {
                    let rest = chars.as_str();
                    let n = rest.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
                    self.rest = &rest[n..];
                    return literals::regex(pattern, &rest[..n]);
                }
                '\\' => {
                    let c = chars.next().ok_or(SYNTAX)?;
                    if c != '/' {
                        pattern.push('\\');
                    }
                    pattern.push(c);
                }
                '[' => {
                    in_class = true;
                    pattern.push(c);
                }
                ']' => {
                    in_class = false;
                    pattern.push(c);
                }
                other => pattern.push(other),
            }
        }
        Err("unterminated regular expression")
    }

    pub fn document(&mut self, depth: usize) -> Result<Document> {
        self.expect('{')?;
        let mut doc = Document::default();
        let mut names = HashSet::new();
        if self.eat('}') {
            return Ok(doc);
        }
        loop {
            let key = if self.shell && !self.rest.starts_with(['\'', '"']) {
                self.ident()?.to_owned()
            } else {
                self.string()?
            };
            if key.contains('\0') || !names.insert(key.clone()) {
                return Err("invalid or duplicate BSON key");
            }
            self.expect(':')?;
            doc.0.push((key, self.value(depth)?));
            if self.eat('}') {
                break;
            }
            self.expect(',')?;
            self.space();
            if self.shell && self.eat('}') {
                break;
            }
        }
        Ok(doc)
    }

    fn value(&mut self, depth: usize) -> Result<Bson> {
        if depth > MAX_DEPTH || self.values >= 250_000 {
            return Err("MQL nesting or element limit exceeded");
        }
        self.values += 1;
        self.space();
        match self.rest.as_bytes().first().copied().ok_or(SYNTAX)? {
            b'{' => literals::extended(self.document(depth + 1)?),
            b'[' => {
                self.expect('[')?;
                Ok(Bson::Array(self.list(']', depth + 1)?))
            }
            b'"' | b'\'' => Ok(Bson::String(self.string()?)),
            b'/' if self.shell => self.regex(),
            b'-' | b'0'..=b'9' => {
                let n = self
                    .rest
                    .bytes()
                    .take_while(|b| b.is_ascii_digit() || matches!(b, b'e' | b'E' | b'+' | b'-' | b'.'))
                    .count();
                let (num, rest) = self.rest.split_at(n);
                self.rest = rest;
                let parsed: serde_json::Number = serde_json::from_str(num).map_err(|_| "invalid number")?;
                if num.contains(['.', 'e', 'E']) {
                    return Ok(Bson::Double(parsed.as_f64().ok_or("invalid double")?));
                }
                let int = num.parse::<i64>().map_err(|_| "integer too large")?;
                Ok(i32::try_from(int).map_or(Bson::Long(int), Bson::Int))
            }
            _ => match self.ident()? {
                "true" => Ok(Bson::Bool(true)),
                "false" => Ok(Bson::Bool(false)),
                "null" => Ok(Bson::Null),
                mut helper if self.shell => {
                    if helper == "new" {
                        if self.ident()? != "Date" {
                            return Err("unsupported constructor");
                        }
                        helper = "ISODate";
                    }
                    literals::helper(helper, &self.args(depth + 1)?)
                }
                _ => Err(SYNTAX),
            },
        }
    }
}
