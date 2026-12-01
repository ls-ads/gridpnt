//! The tolerant parser for the JSON languages. (D-052)
//!
//! It reads one statement: a JSON value, or for MongoDB a shell command
//! (`db.people.find({...}).limit(5)`). It never gives up. A missing comma,
//! colon, quote or closing bracket is reported where it is missing, and
//! parsing carries on as if it were there; text it cannot place goes into
//! an `ERROR` node. So a half-typed query still has a tree for completion,
//! and every byte stays in it.
//!
//! What it accepts follows the guards, so its errors say the same thing
//! the guard would: strict JSON for every JSON language and for MongoDB's
//! command documents, and the looser shell syntax only for MongoDB shell
//! commands (bare keys, single quotes, trailing commas, regular
//! expressions and constructors such as `ObjectId('...')`).

use std::sync::Arc;

use super::lexer::{
    self, ARGUMENTS, ARRAY, CALL, COLLECTION, COLON, COMMA, CONSTRUCTION, CONSTRUCTOR, DB, DOT, KEY, L_BRACE,
    L_BRACKET, L_PAREN, LITERAL, MEMBER, METHOD, OBJECT, OPERATOR, R_BRACE, R_BRACKET, R_PAREN, REGEX, SHELL,
};
use crate::lsp::syntax::parser::{Lexeme, Parser, SyntaxError};
use crate::lsp::syntax::{Node, SyntaxKind};

/// How deep objects, arrays and calls nest in the tree. Deeper brackets
/// are kept flat in an `ERROR` node, so no text can exhaust the stack here
/// or in anything that walks the tree. Queries need a handful of levels;
/// both guards refuse far less than this.
pub const MAX_DEPTH: usize = 100;

/// What syntax a statement may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// Strict JSON: every JSON language, and MongoDB command documents.
    Json,
    /// MongoDB's shell syntax, for a statement that does not start with `{`.
    Shell,
}

/// The syntax a statement in a language that allows the shell form uses:
/// the shell's unless it starts with `{`, as the MongoDB guard decides.
pub fn syntax_of(text: &str, shell_allowed: bool) -> Syntax {
    if shell_allowed && !text.trim_start_matches([' ', '\t', '\n', '\r']).starts_with('{') {
        Syntax::Shell
    } else {
        Syntax::Json
    }
}

/// Parse one statement. Errors are in byte offsets into `text`.
pub fn parse(text: &str, shell_allowed: bool) -> (Arc<Node>, Vec<SyntaxError>) {
    let syntax = syntax_of(text, shell_allowed);
    let lexemes = lexer::lex(text, syntax == Syntax::Shell);
    let mut errors = trivia_errors(text, &lexemes, syntax);
    let mut p = Reader {
        p: Parser::new(text, &lexemes),
        syntax,
        depth: 0,
    };
    let root = p.p.start();
    if !p.p.at_end() {
        if syntax == Syntax::Shell && p.p.at(SyntaxKind::WORD) {
            p.shell();
        } else if !p.value() {
            p.p.err_and_bump("expected a JSON value");
        }
        if !p.p.at_end() {
            let message = match syntax {
                Syntax::Json => "unexpected text after the query; one statement is one JSON value",
                Syntax::Shell => "unexpected text after the command",
            };
            p.p.recover(&[], message);
        }
    }
    root.complete(&mut p.p, SyntaxKind::STATEMENT);
    let (tree, mut found) = p.p.finish();
    found.append(&mut errors);
    found.sort_by_key(|e| (e.range.start, e.range.end));
    (tree, found)
}

/// Comments, and strings and numbers JSON would not read. The parser
/// takes these as they are; they are wrong in a way that does not change
/// the shape of the tree.
fn trivia_errors(text: &str, lexemes: &[Lexeme], syntax: Syntax) -> Vec<SyntaxError> {
    let mut out = Vec::new();
    let mut at = 0;
    for lexeme in lexemes {
        let range = at..at + lexeme.len;
        let piece = &text[range.clone()];
        at += lexeme.len;
        let message = match lexeme.kind {
            SyntaxKind::LINE_COMMENT | SyntaxKind::BLOCK_COMMENT => Some(match syntax {
                Syntax::Json => "JSON has no comments, so the guard refuses this statement",
                Syntax::Shell => "comments are not accepted in MQL",
            }),
            SyntaxKind::UNTERMINATED if piece.starts_with('/') && !piece.starts_with("/*") => {
                Some("this regular expression is never closed")
            }
            SyntaxKind::UNTERMINATED if piece.starts_with("/*") => Some("this comment is never closed"),
            SyntaxKind::UNTERMINATED => Some("this string is missing its closing quote"),
            SyntaxKind::STRING => string_problem(piece, syntax),
            SyntaxKind::NUMBER => number_problem(piece),
            _ => None,
        };
        if let Some(message) = message {
            out.push(SyntaxError {
                range,
                message: message.to_string(),
            });
        }
    }
    out
}

/// The parser's messages about a token written in a way JSON (or the
/// guard) does not take, where the token is still whole and in its place.
/// A statement with no other error can be formatted.
const COSMETIC: &[&str] = &[
    "JSON has no comments, so the guard refuses this statement",
    "comments are not accepted in MQL",
    "JSON strings use double quotes",
    "`\\u` takes four hex digits",
    "JSON knows no such escape",
    "a control character inside a string; write it as an escape",
    "unexpected line break in string",
    "not a number JSON can read",
    "a number needs digits after its `.`",
    "a number's exponent needs digits",
    "a whole number must fit in a signed 64-bit integer",
    "a number is too large for a double",
    "keys are quoted in JSON",
    "a key is a name, not a number",
    "regular expressions are written only in the shell form; use {\"$regex\": \"...\"}",
];

/// Whether a parser error leaves the statement's shape as written.
pub fn is_cosmetic(message: &str) -> bool {
    COSMETIC.contains(&message)
}

/// What JSON (or, in the shell form, MongoDB's reader) would refuse in a
/// closed string.
pub fn string_problem(piece: &str, syntax: Syntax) -> Option<&'static str> {
    if piece.starts_with('\'') && syntax == Syntax::Json {
        return Some("JSON strings use double quotes");
    }
    let body = &piece[1..piece.len() - 1];
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => {}
                Some('\'') if syntax == Syntax::Shell && piece.starts_with('\'') => {}
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if hex.len() != 4 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                        return Some("`\\u` takes four hex digits");
                    }
                }
                _ => return Some("JSON knows no such escape"),
            },
            c if (c as u32) < 0x20 => return Some("a control character inside a string; write it as an escape"),
            '\u{85}' | '\u{2028}' | '\u{2029}' if syntax == Syntax::Shell => {
                return Some("unexpected line break in string");
            }
            _ => {}
        }
    }
    None
}

/// What is wrong with a number as JSON writes them, if anything.
pub fn number_problem(piece: &str) -> Option<&'static str> {
    let bytes = piece.as_bytes();
    let digits = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let mut i = usize::from(bytes.first() == Some(&b'-'));
    match bytes.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => i = digits(i),
        _ => return Some("not a number JSON can read"),
    }
    let mut whole = true;
    if bytes.get(i) == Some(&b'.') {
        let end = digits(i + 1);
        if end == i + 1 {
            return Some("a number needs digits after its `.`");
        }
        whole = false;
        i = end;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let end = digits(i);
        if end == i {
            return Some("a number's exponent needs digits");
        }
        whole = false;
        i = end;
    }
    if i != bytes.len() {
        return Some("not a number JSON can read");
    }
    if whole && piece.parse::<i64>().is_err() {
        return Some("a whole number must fit in a signed 64-bit integer");
    }
    if !whole && !piece.parse::<f64>().is_ok_and(f64::is_finite) {
        return Some("a number is too large for a double");
    }
    None
}

struct Reader<'t> {
    p: Parser<'t>,
    syntax: Syntax,
    depth: usize,
}

/// Tokens a key may be written as. A number or a keyword is not a key, but
/// taking it as one keeps the object's shape while it is reported.
fn starts_key(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::STRING | SyntaxKind::UNTERMINATED | SyntaxKind::WORD | LITERAL
    )
}

fn starts_value(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        L_BRACE
            | L_BRACKET
            | SyntaxKind::STRING
            | SyntaxKind::UNTERMINATED
            | SyntaxKind::NUMBER
            | LITERAL
            | REGEX
            | SyntaxKind::WORD
    )
}

const CLOSERS: [SyntaxKind; 3] = [R_BRACE, R_BRACKET, R_PAREN];

impl Reader<'_> {
    fn in_shell(&self) -> bool {
        self.syntax == Syntax::Shell
    }

    /// One value; false when nothing here can start one (nothing is taken).
    fn value(&mut self) -> bool {
        let kind = self.p.current();
        if matches!(kind, L_BRACE | L_BRACKET) && self.depth >= MAX_DEPTH {
            self.too_deep();
            return true;
        }
        match kind {
            L_BRACE => self.object(),
            L_BRACKET => self.array(),
            SyntaxKind::STRING | SyntaxKind::UNTERMINATED | SyntaxKind::NUMBER | LITERAL => self.p.bump(),
            REGEX => {
                if !self.in_shell() {
                    self.p
                        .error("regular expressions are written only in the shell form; use {\"$regex\": \"...\"}");
                }
                self.p.bump();
            }
            SyntaxKind::WORD if self.in_shell() && (self.p.nth(1) == L_PAREN || self.p.current_text() == "new") => {
                self.construction();
            }
            SyntaxKind::WORD => {
                let message = if self.in_shell() {
                    "expected a value; a name alone is not one (quote a string, or call a constructor such as ObjectId('...'))"
                } else {
                    "expected a JSON value; strings are written in double quotes"
                };
                self.p.err_and_bump(message);
            }
            _ => return false,
        }
        true
    }

    /// Brackets past the depth cap: taken flat, balanced, in one `ERROR`
    /// node, without recursion.
    fn too_deep(&mut self) {
        self.p.error("nested too deeply");
        let m = self.p.start();
        let mut open = 0usize;
        while !self.p.at_end() {
            match self.p.current() {
                L_BRACE | L_BRACKET | L_PAREN => open += 1,
                R_BRACE | R_BRACKET | R_PAREN => {
                    if open == 0 {
                        break;
                    }
                    open -= 1;
                    if open == 0 {
                        self.p.bump();
                        break;
                    }
                }
                _ if open == 0 => break,
                _ => {}
            }
            self.p.bump();
        }
        m.complete(&mut self.p, SyntaxKind::ERROR);
    }

    fn object(&mut self) {
        self.depth += 1;
        let m = self.p.start();
        self.p.bump();
        loop {
            match self.p.current() {
                R_BRACE => {
                    self.p.bump();
                    break;
                }
                SyntaxKind::EOF | R_BRACKET | R_PAREN => {
                    self.p.error("expected `}` to close the object");
                    break;
                }
                COMMA => {
                    self.p.err_and_bump("expected a member before `,`");
                    continue;
                }
                _ => {}
            }
            self.member();
            match self.p.current() {
                COMMA => {
                    if self.p.nth(1) == R_BRACE && !self.in_shell() {
                        self.p.error("JSON allows no comma after the last member");
                    }
                    self.p.bump();
                }
                R_BRACE | R_BRACKET | R_PAREN | SyntaxKind::EOF => {}
                kind if starts_key(kind) => self.p.error("expected `,` between members"),
                _ => self.p.recover(
                    &[COMMA, R_BRACE, R_BRACKET, R_PAREN, SyntaxKind::STRING],
                    "expected `,` or `}`",
                ),
            }
        }
        m.complete(&mut self.p, OBJECT);
        self.depth -= 1;
    }

    fn member(&mut self) {
        let m = self.p.start();
        let kind = self.p.current();
        if starts_key(kind) && !(kind == SyntaxKind::WORD && self.p.nth(1) == L_PAREN) {
            let text = self.p.current_text();
            let unquoted = text.trim_start_matches(['"', '\'']);
            match kind {
                SyntaxKind::WORD | LITERAL if !self.in_shell() => self.p.error("keys are quoted in JSON"),
                _ => {}
            }
            let renamed = if unquoted.starts_with('$') { OPERATOR } else { KEY };
            self.p.bump_as(renamed);
        } else if kind == SyntaxKind::NUMBER {
            self.p.error("a key is a name, not a number");
            self.p.bump_as(KEY);
        } else {
            self.p.error("expected a key");
        }
        if !self.p.eat(COLON) {
            let next = self.p.current();
            let next_is_member = starts_key(next) && self.p.nth(1) == COLON;
            if starts_value(next) && !next_is_member {
                self.p.error("expected `:` after the key");
            } else {
                self.p.error("expected `:` and a value after the key");
                m.complete(&mut self.p, MEMBER);
                return;
            }
        }
        let next = self.p.current();
        if next == COMMA || CLOSERS.contains(&next) || next == SyntaxKind::EOF {
            self.p.error("expected a value");
        } else if !self.value() {
            self.p
                .recover(&[COMMA, R_BRACE, R_BRACKET, R_PAREN], "expected a value");
        }
        m.complete(&mut self.p, MEMBER);
    }

    fn array(&mut self) {
        self.depth += 1;
        let m = self.p.start();
        self.p.bump();
        self.elements(
            R_BRACKET,
            "expected `]` to close the list",
            "expected `,` between values",
        );
        m.complete(&mut self.p, ARRAY);
        self.depth -= 1;
    }

    /// The values of a list or of a call's arguments, and the bracket that
    /// closes them.
    fn elements(&mut self, close: SyntaxKind, unclosed: &str, missing_comma: &str) {
        loop {
            match self.p.current() {
                kind if kind == close => {
                    self.p.bump();
                    return;
                }
                SyntaxKind::EOF => {
                    self.p.error(unclosed);
                    return;
                }
                kind if CLOSERS.contains(&kind) => {
                    self.p.error(unclosed);
                    return;
                }
                COMMA => {
                    self.p.err_and_bump("expected a value before `,`");
                    continue;
                }
                _ => {}
            }
            if !self.value() {
                self.p
                    .recover(&[COMMA, R_BRACE, R_BRACKET, R_PAREN], "expected a value");
                continue;
            }
            match self.p.current() {
                COMMA => {
                    if self.p.nth(1) == close && !self.in_shell() {
                        self.p.error("JSON allows no comma after the last value");
                    }
                    self.p.bump();
                }
                kind if CLOSERS.contains(&kind) || kind == SyntaxKind::EOF => {}
                kind if starts_value(kind) => self.p.error(missing_comma),
                _ => self.p.recover(&[COMMA, R_BRACE, R_BRACKET, R_PAREN], missing_comma),
            }
        }
    }

    /// `ObjectId('...')`, `ISODate('...')` or `new Date('...')`.
    fn construction(&mut self) {
        let m = self.p.start();
        if self.p.current_text() == "new" {
            self.p.bump_as(CONSTRUCTOR);
            if self.p.at(SyntaxKind::WORD) {
                self.p.bump_as(CONSTRUCTOR);
            } else {
                self.p.error("expected `Date` after `new`");
            }
        } else {
            self.p.bump_as(CONSTRUCTOR);
        }
        if self.p.at(L_PAREN) {
            self.arguments();
        } else {
            self.p.error("expected `(`");
        }
        m.complete(&mut self.p, CONSTRUCTION);
    }

    fn arguments(&mut self) {
        if self.depth >= MAX_DEPTH {
            self.too_deep();
            return;
        }
        self.depth += 1;
        let m = self.p.start();
        self.p.bump();
        self.elements(
            R_PAREN,
            "expected `)` to close the call",
            "expected `,` between arguments",
        );
        m.complete(&mut self.p, ARGUMENTS);
        self.depth -= 1;
    }

    /// `db.<collection>.<method>(...)` and its modifiers, or
    /// `db.getCollectionNames()`. The last name before `(` is the method;
    /// the names before it make the collection's name, dots and all.
    fn shell(&mut self) {
        let m = self.p.start();
        if self.p.current_text() == "db" {
            self.p.bump_as(DB);
        } else {
            self.p
                .err_and_bump("a shell command starts with `db.`, or write a command document in `{...}`");
        }
        if self.p.eat(DOT) {
            loop {
                if !matches!(self.p.current(), SyntaxKind::WORD | LITERAL) {
                    self.p.error("expected a collection or a method name");
                    break;
                }
                if self.p.nth(1) == L_PAREN {
                    self.call();
                    break;
                }
                self.p.bump_as(COLLECTION);
                if !self.p.eat(DOT) {
                    self.p.error("expected `.` and a method, such as `.find()`");
                    break;
                }
            }
        } else if !self.p.at_end() {
            self.p.error("expected `.` after `db`");
        }
        // Modifiers: `.sort({...})`, `.limit(5)`, ...
        while self.p.at(DOT) {
            self.p.bump();
            if matches!(self.p.current(), SyntaxKind::WORD | LITERAL) {
                self.call();
            } else {
                self.p.error("expected a method name after `.`");
                break;
            }
        }
        m.complete(&mut self.p, SHELL);
    }

    fn call(&mut self) {
        let m = self.p.start();
        self.p.bump_as(METHOD);
        if self.p.at(L_PAREN) {
            self.arguments();
        } else {
            self.p.error("expected `(` after the method name");
        }
        m.complete(&mut self.p, CALL);
    }
}

/// The text of a key or string token without its quotes, with JSON's
/// escapes decoded where they are well formed.
pub fn unquote(token: &str) -> String {
    let Some(quote) = token.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
        return token.to_string();
    };
    let body = token.strip_prefix(quote).unwrap_or(token);
    let body = body.strip_suffix(quote).unwrap_or(body);
    if !body.contains('\\') {
        return body.to_string();
    }
    let json = format!("\"{}\"", body.replace("\\'", "'"));
    serde_json::from_str::<String>(&json).unwrap_or_else(|_| body.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(node: &Node) -> String {
        use crate::lsp::syntax::Element;
        let inner: Vec<String> = node
            .children()
            .iter()
            .filter_map(|child| match child {
                Element::Node(n) => Some(shape(n)),
                Element::Token(t) if !t.kind.is_trivia() => Some(t.text.to_string()),
                _ => None,
            })
            .collect();
        let name = match node.kind {
            OBJECT => "obj",
            MEMBER => "m",
            ARRAY => "arr",
            SHELL => "shell",
            CALL => "call",
            ARGUMENTS => "args",
            CONSTRUCTION => "new",
            SyntaxKind::ERROR => "ERR",
            _ => "stmt",
        };
        format!("{name}[{}]", inner.join(" "))
    }

    fn messages(errors: &[SyntaxError]) -> Vec<&str> {
        errors.iter().map(|e| e.message.as_str()).collect()
    }

    #[test]
    fn valid_json_has_a_tree_and_no_errors() {
        let text = r#"{"selector": {"age": {"$gt": 30}}, "fields": ["a", "b"], "limit": 10}"#;
        let (tree, errors) = parse(text, false);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(tree.text(), text);
        assert_eq!(
            shape(&tree),
            r#"stmt[obj[{ m["selector" : obj[{ m["age" : obj[{ m["$gt" : 30] }]] }]] , m["fields" : arr[[ "a" , "b" ]]] , m["limit" : 10] }]]"#
        );
    }

    #[test]
    fn missing_commas_colons_quotes_and_brackets_are_reported_and_skipped() {
        for (text, expected) in [
            (r#"{"a": 1 "b": 2}"#, vec!["expected `,` between members"]),
            (r#"{"a" 1}"#, vec!["expected `:` after the key"]),
            (r#"{a: 1}"#, vec!["keys are quoted in JSON"]),
            (r#"{"a": [1, 2}"#, vec!["expected `]` to close the list"]),
            (r#"{"a": {"b": 1}"#, vec!["expected `}` to close the object"]),
            (r#"{"a": }"#, vec!["expected a value"]),
            (r#"{"a": 1,}"#, vec!["JSON allows no comma after the last member"]),
            (
                "{\"a\": \"x}\n",
                vec![
                    "this string is missing its closing quote",
                    "expected `}` to close the object",
                ],
            ),
            (
                r#"{"a": 1} x"#,
                vec!["unexpected text after the query; one statement is one JSON value"],
            ),
            (r#"{"a": 01}"#, vec!["not a number JSON can read"]),
        ] {
            let (tree, errors) = parse(text, false);
            assert_eq!(tree.text(), text);
            assert_eq!(messages(&errors), expected, "{text}");
        }
    }

    #[test]
    fn the_shell_form_reads_calls_constructors_and_regexes() {
        let text = "db.sales.people.find({age: {$gte: 21}, id: ObjectId('00'), d: new Date('x'), n: /a/i,}).sort({a: -1}).limit(4)";
        let (tree, errors) = parse(text, true);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(tree.text(), text);
        let shape = shape(&tree);
        assert!(
            shape.starts_with("stmt[shell[db . sales . people . call[find args[( obj["),
            "{shape}"
        );
        assert!(shape.contains("new[ObjectId args[( '00' )]]"), "{shape}");
        assert!(shape.contains("new[new Date args[( 'x' )]]"), "{shape}");
        assert!(shape.ends_with(". call[limit args[( 4 )]]]]"), "{shape}");
        let kinds: Vec<SyntaxKind> = tree.tokens(0).iter().map(|t| t.item.kind).collect();
        assert!(kinds.contains(&DB) && kinds.contains(&COLLECTION) && kinds.contains(&METHOD));
        assert!(kinds.contains(&OPERATOR));
    }

    #[test]
    fn a_half_typed_shell_command_still_has_its_parts() {
        for text in [
            "db.",
            "db.peo",
            "db.people.",
            "db.people.find(",
            "db.people.find({a: ",
            "db.a.find().li",
        ] {
            let (tree, errors) = parse(text, true);
            assert_eq!(tree.text(), text);
            assert!(!errors.is_empty(), "{text}");
        }
        // A command document reads as strict JSON.
        let (_, errors) = parse("{find: 'people'}", true);
        assert_eq!(
            messages(&errors),
            ["keys are quoted in JSON", "JSON strings use double quotes"]
        );
    }

    #[test]
    fn comments_are_kept_and_reported() {
        let text = "{\"a\": 1 // why\n}";
        let (tree, errors) = parse(text, false);
        assert_eq!(tree.text(), text);
        assert_eq!(
            messages(&errors),
            ["JSON has no comments, so the guard refuses this statement"]
        );
    }

    #[test]
    fn deep_nesting_is_capped_and_lossless() {
        let text = format!("{}1{}", "[".repeat(5_000), "]".repeat(5_000));
        let (tree, errors) = parse(&text, false);
        assert_eq!(tree.text(), text);
        assert!(errors.iter().any(|e| e.message == "nested too deeply"));
        assert!(tree.nodes(0).len() <= MAX_DEPTH + 3);
        let shell = format!("db.a.find({}{})", "{a:".repeat(3_000), "}".repeat(3_000));
        let (tree, _) = parse(&shell, true);
        assert_eq!(tree.text(), shell);
    }

    #[test]
    fn unquoting_decodes_escapes() {
        assert_eq!(unquote(r#""a\"b""#), "a\"b");
        assert_eq!(unquote("'it\\'s'"), "it's");
        assert_eq!(unquote("bare"), "bare");
        assert_eq!(unquote(r#""é""#), "é");
        assert_eq!(unquote("\"open"), "open");
    }
}
