//! A strict reader for the JSON that structured queries (Firestore, CouchDB's
//! Mango) are written in.
//!
//! serde_json would read the same text, but it keeps the last of two equal
//! keys and quietly turns a whole number too large for 64 bits into a double.
//! This reader refuses both, so what the guard checks is exactly what the
//! user wrote. Strings are still decoded by serde_json, which knows every
//! JSON escape.

/// One JSON value. Objects keep their keys in the order written.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    /// A number written without a fraction or an exponent.
    Integer(i64),
    /// A number written with a fraction or an exponent.
    Double(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

/// Nesting deeper than this is refused. A query needs at most five levels.
const MAX_DEPTH: usize = 16;

/// Read exactly one JSON value; only whitespace may follow it.
pub(crate) fn parse(text: &str) -> Result<Json, &'static str> {
    let mut reader = Reader { text, pos: 0 };
    let value = reader.value(0)?;
    reader.skip_space();
    if reader.pos != text.len() {
        return Err("unexpected text after the query object");
    }
    Ok(value)
}

/// The value as serde_json holds it, to send on.
pub(crate) fn to_value(value: &Json) -> serde_json::Value {
    match value {
        Json::Null => serde_json::Value::Null,
        Json::Bool(b) => serde_json::Value::Bool(*b),
        Json::Integer(n) => serde_json::Value::Number((*n).into()),
        Json::Double(f) => serde_json::Number::from_f64(*f).map_or(serde_json::Value::Null, serde_json::Value::Number),
        Json::String(s) => serde_json::Value::String(s.clone()),
        Json::Array(items) => serde_json::Value::Array(items.iter().map(to_value).collect()),
        Json::Object(pairs) => serde_json::Value::Object(pairs.iter().map(|(k, v)| (k.clone(), to_value(v))).collect()),
    }
}

struct Reader<'a> {
    text: &'a str,
    /// Byte offset of the next unread character.
    pos: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    /// JSON whitespace only: a non-breaking space or a line separator is
    /// not whitespace here, so it can never hide between two tokens.
    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    /// Skip whitespace, then consume `byte` if it comes next.
    fn eat(&mut self, byte: u8) -> bool {
        self.skip_space();
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, &'static str> {
        if depth > MAX_DEPTH {
            return Err("the query is nested too deeply");
        }
        self.skip_space();
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => self.string().map(Json::String),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b't') => self.word("true", Json::Bool(true)),
            Some(b'f') => self.word("false", Json::Bool(false)),
            Some(b'n') => self.word("null", Json::Null),
            _ => Err("expected a JSON value"),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, &'static str> {
        self.pos += 1; // the opening brace
        let mut pairs: Vec<(String, Json)> = Vec::new();
        if self.eat(b'}') {
            return Ok(Json::Object(pairs));
        }
        loop {
            self.skip_space();
            if self.peek() != Some(b'"') {
                return Err("expected a quoted key");
            }
            let key = self.string()?;
            if pairs.iter().any(|(seen, _)| *seen == key) {
                return Err("a key appears twice in one object");
            }
            if !self.eat(b':') {
                return Err("expected `:` after a key");
            }
            let value = self.value(depth + 1)?;
            pairs.push((key, value));
            if self.eat(b'}') {
                return Ok(Json::Object(pairs));
            }
            if !self.eat(b',') {
                return Err("expected `,` or `}` in an object");
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, &'static str> {
        self.pos += 1; // the opening bracket
        let mut items = Vec::new();
        if self.eat(b']') {
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            if self.eat(b']') {
                return Ok(Json::Array(items));
            }
            if !self.eat(b',') {
                return Err("expected `,` or `]` in a list");
            }
        }
    }

    /// A quoted string, starting at its opening quote. Finds the closing
    /// quote, then lets serde_json decode the escapes in between.
    fn string(&mut self) -> Result<String, &'static str> {
        let bytes = self.text.as_bytes();
        let start = self.pos;
        let mut i = start + 1;
        loop {
            match bytes.get(i) {
                None => return Err("a string is missing its closing quote"),
                Some(b'"') => break,
                // Skip the escaped character, which may be a quote.
                Some(b'\\') => i += 2,
                Some(&b) if b < 0x20 => return Err("a control character inside a string"),
                Some(_) => i += 1,
            }
        }
        // `i` is at the closing quote, an ASCII byte, so this slice is whole
        // characters: UTF-8 never uses ASCII bytes inside a longer character.
        let token = &self.text[start..=i];
        self.pos = i + 1;
        serde_json::from_str(token).map_err(|_| "a string has an invalid escape")
    }

    /// A number exactly as JSON writes it. A whole number must fit in a
    /// signed 64-bit integer; one with a fraction or exponent is a double.
    fn number(&mut self) -> Result<Json, &'static str> {
        const INVALID: &str = "invalid number";
        let bytes = self.text.as_bytes();
        let digits_from = |mut i: usize| {
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            i
        };
        let start = self.pos;
        let mut i = start;
        if bytes.get(i) == Some(&b'-') {
            i += 1;
        }
        match bytes.get(i) {
            Some(b'0') => i += 1,
            Some(b'1'..=b'9') => i = digits_from(i),
            _ => return Err(INVALID),
        }
        let mut whole = true;
        if bytes.get(i) == Some(&b'.') {
            whole = false;
            let end = digits_from(i + 1);
            if end == i + 1 {
                return Err(INVALID);
            }
            i = end;
        }
        if matches!(bytes.get(i), Some(b'e' | b'E')) {
            whole = false;
            i += 1;
            if matches!(bytes.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            let end = digits_from(i);
            if end == i {
                return Err(INVALID);
            }
            i = end;
        }
        let literal = &self.text[start..i];
        self.pos = i;
        if whole {
            return literal
                .parse::<i64>()
                .map(Json::Integer)
                .map_err(|_| "a whole number must fit in a signed 64-bit integer");
        }
        match literal.parse::<f64>() {
            Ok(x) if x.is_finite() => Ok(Json::Double(x)),
            _ => Err("a number is too large for a double"),
        }
    }

    fn word(&mut self, word: &str, value: Json) -> Result<Json, &'static str> {
        if self.text[self.pos..].starts_with(word) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err("expected a JSON value")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_kind_of_value() {
        let value =
            parse(r#" {"a": [null, true, false, -0, 12, -9223372036854775808, 1.5, 2e3, "x\u00e9\n"], "b": {}} "#);
        assert_eq!(
            value.unwrap(),
            Json::Object(vec![
                (
                    "a".into(),
                    Json::Array(vec![
                        Json::Null,
                        Json::Bool(true),
                        Json::Bool(false),
                        Json::Integer(0),
                        Json::Integer(12),
                        Json::Integer(i64::MIN),
                        Json::Double(1.5),
                        Json::Double(2000.0),
                        Json::String("xé\n".into()),
                    ])
                ),
                ("b".into(), Json::Object(vec![])),
            ])
        );
    }

    #[test]
    fn refuses_what_json_or_this_reader_does_not_allow() {
        for text in [
            "",
            "{",
            "{\"a\":1,}",
            "[1,]",
            "{\"a\":1}{}",
            "{\"a\":1,\"a\":2}",
            "{\"a\":1,\"\\u0061\":2}",
            "01",
            "1.",
            ".5",
            "-",
            "1e",
            "+1",
            "NaN",
            "Infinity",
            "9223372036854775808",
            "18446744073709551616",
            "1e400",
            "\"\\x\"",
            "\"\\ud800\"",
            "\"a\u{1}b\"",
            "\"unterminated",
            "\"ends in a backslash\\",
            "tru",
            "nul",
            "'a'",
            "{a:1}",
            "\u{a0}{}",
            "{}\u{2028}",
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
        let deep = format!("{}{}", "[".repeat(100), "]".repeat(100));
        assert!(parse(&deep).is_err());
    }
}
