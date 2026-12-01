//! A Meilisearch filter, inside the `filter` string: conditions on
//! filterable attributes, joined by `AND`, `OR`, `NOT` and parentheses.
//! (EDIT-005)
//!
//! The guard takes any string here (Meilisearch reads it), so a problem
//! found here is a filter Meilisearch would refuse, not a guard refusal.
//! Keywords are read in any case, as Meilisearch reads them.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Open,
    Close,
    OpenList,
    CloseList,
    Comma,
    /// `=`, `!=`, `>`, `>=`, `<` or `<=`.
    Compare,
    /// A bare word: an attribute, a keyword, a number or a value.
    Word,
    /// A quoted value.
    Quoted,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub range: Range<usize>,
}

/// The words Meilisearch reads as its own, upper case.
pub const KEYWORDS: &[&str] = &[
    "AND", "OR", "NOT", "TO", "EXISTS", "IS", "NULL", "EMPTY", "IN", "CONTAINS", "STARTS", "WITH",
];

/// Its geographic filters.
pub const GEO: &[(&str, &str)] = &[
    (
        "_geoRadius",
        "`_geoRadius(lat, lng, meters)`: documents within a distance of a point.",
    ),
    (
        "_geoBoundingBox",
        "`_geoBoundingBox([lat, lng], [lat, lng])`: documents within a box, top-left then bottom-right.",
    ),
    (
        "_geoPolygon",
        "`_geoPolygon([lat, lng], [lat, lng], ...)`: documents within a polygon.",
    ),
];

pub fn lex(filter: &str) -> Vec<Token> {
    let bytes = filter.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let kind = match bytes[i] {
            b' ' | b'\t' | b'\n' | b'\r' => {
                i += 1;
                continue;
            }
            b'(' => {
                i += 1;
                TokenKind::Open
            }
            b')' => {
                i += 1;
                TokenKind::Close
            }
            b'[' => {
                i += 1;
                TokenKind::OpenList
            }
            b']' => {
                i += 1;
                TokenKind::CloseList
            }
            b',' => {
                i += 1;
                TokenKind::Comma
            }
            b'=' => {
                i += 1;
                TokenKind::Compare
            }
            b'!' | b'<' | b'>' => {
                i += 1;
                if bytes.get(i) == Some(&b'=') {
                    i += 1;
                }
                if &filter[start..i] == "!" {
                    TokenKind::Bad
                } else {
                    TokenKind::Compare
                }
            }
            quote @ (b'\'' | b'"') => {
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
                TokenKind::Quoted
            }
            _ => {
                while i < bytes.len() && !b" \t\n\r()[],=!<>'\"".contains(&bytes[i]) {
                    i += filter[i..].chars().next().map_or(1, char::len_utf8);
                }
                TokenKind::Word
            }
        };
        out.push(Token { kind, range: start..i });
    }
    out
}

/// What may come at the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// An attribute, `NOT`, `(` or a geographic filter.
    Condition,
    /// What follows an attribute: a comparison or a keyword.
    Operator,
    /// A value.
    Value,
    /// `AND`, `OR` or `)`; after a value also `TO`.
    Joiner,
}

fn keyword(filter: &str, token: &Token, word: &str) -> bool {
    token.kind == TokenKind::Word && filter[token.range.clone()].eq_ignore_ascii_case(word)
}

/// What is expected at `cursor`, and the word being written there.
pub fn expect(filter: &str, cursor: usize) -> (Expect, Range<usize>) {
    let word_start = filter[..cursor]
        .rfind(|c: char| c.is_whitespace() || "()[],=!<>'\"".contains(c))
        .map_or(0, |at| at + 1);
    let tokens = lex(filter);
    let mut expect = Expect::Condition;
    for token in tokens.iter().filter(|t| t.range.end <= word_start) {
        expect = match token.kind {
            TokenKind::Open => Expect::Condition,
            TokenKind::Close | TokenKind::CloseList => Expect::Joiner,
            TokenKind::Compare => Expect::Value,
            TokenKind::OpenList | TokenKind::Comma => Expect::Value,
            TokenKind::Quoted => Expect::Joiner,
            TokenKind::Bad => expect,
            TokenKind::Word => {
                let text = filter[token.range.clone()].to_ascii_uppercase();
                match (text.as_str(), expect) {
                    ("AND" | "OR", _) => Expect::Condition,
                    ("NOT", Expect::Condition) => Expect::Condition,
                    ("NOT" | "IS", _) => Expect::Operator,
                    ("TO" | "CONTAINS" | "WITH", _) => Expect::Value,
                    ("EXISTS" | "NULL" | "EMPTY", _) => Expect::Joiner,
                    ("IN" | "STARTS", _) => Expect::Operator,
                    (_, Expect::Condition) => Expect::Operator,
                    (_, Expect::Operator | Expect::Value) => Expect::Joiner,
                    (_, Expect::Joiner) => Expect::Joiner,
                }
            }
        };
    }
    (expect, word_start..cursor)
}

/// The first problem in a filter, with where it is.
pub fn problem(filter: &str) -> Option<(Range<usize>, String)> {
    let tokens = lex(filter);
    let mut reader = Reader {
        filter,
        tokens: &tokens,
        pos: 0,
        depth: 0,
    };
    if tokens.is_empty() {
        return None;
    }
    let found = reader.or();
    match found {
        Err(problem) => Some(problem),
        Ok(()) => reader
            .tokens
            .get(reader.pos)
            .map(|t| (t.range.clone(), "expected AND or OR between conditions".to_string())),
    }
}

/// Deeper nesting than this is reported rather than read.
const MAX_DEPTH: usize = 64;

struct Reader<'a> {
    filter: &'a str,
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
}

type Found = Result<(), (Range<usize>, String)>;

impl Reader<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn at_word(&self, word: &str) -> bool {
        self.peek().is_some_and(|t| keyword(self.filter, t, word))
    }

    fn fail(&self, message: &str) -> Found {
        let range = self
            .peek()
            .map_or(self.filter.len()..self.filter.len(), |t| t.range.clone());
        Err((range, message.to_string()))
    }

    fn or(&mut self) -> Found {
        self.and()?;
        while self.at_word("OR") {
            self.pos += 1;
            self.and()?;
        }
        Ok(())
    }

    fn and(&mut self) -> Found {
        self.not()?;
        while self.at_word("AND") {
            self.pos += 1;
            self.not()?;
        }
        Ok(())
    }

    fn not(&mut self) -> Found {
        if self.at_word("NOT") {
            self.pos += 1;
            return self.not();
        }
        self.primary()
    }

    fn primary(&mut self) -> Found {
        let Some(token) = self.peek().cloned() else {
            return self.fail("expected a condition");
        };
        match token.kind {
            TokenKind::Open => {
                if self.depth >= MAX_DEPTH {
                    return self.fail("the filter is nested too deeply");
                }
                self.depth += 1;
                self.pos += 1;
                self.or()?;
                if self.peek().is_some_and(|t| t.kind == TokenKind::Close) {
                    self.pos += 1;
                    self.depth -= 1;
                    Ok(())
                } else {
                    self.fail("expected `)`")
                }
            }
            TokenKind::Word if GEO.iter().any(|(name, _)| self.filter[token.range.clone()] == **name) => {
                self.pos += 1;
                self.call()
            }
            TokenKind::Word | TokenKind::Quoted if !KEYWORDS.iter().any(|k| keyword(self.filter, &token, k)) => {
                self.pos += 1;
                self.condition()
            }
            _ => self.fail("expected an attribute, `NOT` or `(`"),
        }
    }

    /// A geographic filter's arguments.
    fn call(&mut self) -> Found {
        if !self.peek().is_some_and(|t| t.kind == TokenKind::Open) {
            return self.fail("expected `(`");
        }
        let mut depth = 0usize;
        while let Some(token) = self.peek() {
            match token.kind {
                TokenKind::Open | TokenKind::OpenList => depth += 1,
                TokenKind::Close | TokenKind::CloseList => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        self.pos += 1;
                        return Ok(());
                    }
                }
                _ => {}
            }
            self.pos += 1;
        }
        self.fail("expected `)`")
    }

    fn value(&mut self) -> Found {
        match self.peek() {
            Some(t) if matches!(t.kind, TokenKind::Word | TokenKind::Quoted) => {
                self.pos += 1;
                Ok(())
            }
            _ => self.fail("expected a value"),
        }
    }

    /// What follows an attribute.
    fn condition(&mut self) -> Found {
        let Some(token) = self.peek().cloned() else {
            return self.fail("expected `=`, `!=`, `>`, `<`, `TO`, `EXISTS`, `IS`, `IN`, `CONTAINS` or `STARTS WITH`");
        };
        if token.kind == TokenKind::Compare {
            self.pos += 1;
            return self.value();
        }
        let negated = self.at_word("NOT");
        if negated {
            self.pos += 1;
        }
        if self.at_word("EXISTS") {
            self.pos += 1;
            return Ok(());
        }
        if self.at_word("IN") {
            self.pos += 1;
            return self.list();
        }
        if self.at_word("CONTAINS") {
            self.pos += 1;
            return self.value();
        }
        if self.at_word("STARTS") {
            self.pos += 1;
            if !self.at_word("WITH") {
                return self.fail("expected `WITH` after `STARTS`");
            }
            self.pos += 1;
            return self.value();
        }
        if !negated && self.at_word("IS") {
            self.pos += 1;
            if self.at_word("NOT") {
                self.pos += 1;
            }
            if self.at_word("NULL") || self.at_word("EMPTY") {
                self.pos += 1;
                return Ok(());
            }
            return self.fail("expected `NULL` or `EMPTY`");
        }
        if !negated && matches!(token.kind, TokenKind::Word | TokenKind::Quoted) && !self.at_word("TO") {
            // `attribute low TO high`
            self.pos += 1;
            if !self.at_word("TO") {
                return self.fail("expected `TO` in a range");
            }
            self.pos += 1;
            return self.value();
        }
        self.fail("expected `=`, `!=`, `>`, `<`, `TO`, `EXISTS`, `IS`, `IN`, `CONTAINS` or `STARTS WITH`")
    }

    fn list(&mut self) -> Found {
        if !self.peek().is_some_and(|t| t.kind == TokenKind::OpenList) {
            return self.fail("expected `[` after `IN`");
        }
        self.pos += 1;
        loop {
            if self.peek().is_some_and(|t| t.kind == TokenKind::CloseList) {
                self.pos += 1;
                return Ok(());
            }
            self.value()?;
            match self.peek().map(|t| t.kind) {
                Some(TokenKind::Comma) => self.pos += 1,
                Some(TokenKind::CloseList) => {}
                _ => return self.fail("expected `,` or `]`"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_filters_have_no_problem() {
        for filter in [
            "genres = horror AND year > 2000",
            "(genres = horror OR genres = comedy) AND NOT director = 'Jordan Peele'",
            "rating 3 TO 5",
            "release_date EXISTS AND poster IS NOT NULL AND tags IS EMPTY",
            "genres IN [horror, comedy] AND id NOT IN [1, 2]",
            "title CONTAINS 'kings' OR title NOT STARTS WITH \"the\"",
            "_geoRadius(48.8, 2.3, 2000) AND year >= 1999",
            "genres = horror and year > 2000",
        ] {
            assert_eq!(problem(filter), None, "{filter}");
        }
    }

    #[test]
    fn problems_say_what_was_expected_where() {
        for (filter, at, message) in [
            ("genres = ", 9, "expected a value"),
            ("genres horror", 13, "expected `TO` in a range"),
            ("(year > 1", 9, "expected `)`"),
            ("year > 1 year < 2", 9, "expected AND or OR between conditions"),
            ("AND year > 1", 0, "expected an attribute, `NOT` or `(`"),
            ("id IN [1, 2", 11, "expected `,` or `]`"),
        ] {
            let (range, found) = problem(filter).unwrap_or_else(|| panic!("{filter}"));
            assert_eq!((range.start, found.as_str()), (at, message), "{filter}");
        }
    }

    #[test]
    fn what_comes_next_follows_the_condition_in_progress() {
        for (text, expected) in [
            ("", Expect::Condition),
            ("gen", Expect::Condition),
            ("genres ", Expect::Operator),
            ("genres = ", Expect::Value),
            ("genres = horror ", Expect::Joiner),
            ("genres = horror AND ", Expect::Condition),
            ("genres IS ", Expect::Operator),
            ("NOT ", Expect::Condition),
        ] {
            assert_eq!(expect(text, text.len()).0, expected, "{text:?}");
        }
    }
}
