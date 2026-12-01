//! SPARQL 1.1 queries, for every SPARQL endpoint gridpnt connects to (the
//! presets and Neptune's SPARQL alike). (EDIT-005, D-052)
//!
//! The parser reads the query operation as the specification writes it: a
//! prologue of `PREFIX` and `BASE`, then `SELECT`, `ASK`, `CONSTRUCT` or
//! `DESCRIBE` with their dataset, `WHERE` and solution modifiers. Graph
//! patterns hold triples (with `;` and `,`, blank nodes, collections and
//! property paths), `OPTIONAL`, `UNION`, `MINUS`, `GRAPH`, `FILTER`,
//! `BIND`, `VALUES` and subqueries. Updates and `SERVICE` parse too; the
//! guard's verdict says they are refused.
//!
//! Two kinds of names are bound: variables (`?x` and `$x` are one), each
//! subquery a scope of its own except for what it projects, and prefixes,
//! declared by `PREFIX` and used by every prefixed name. Both have
//! definitions, references, highlights and renames.
//!
//! The catalog lists classes (by their IRIs) and, under each, the
//! predicates its instances use. Completion writes them with a prefix the
//! query declares, or a well-known prefix it may declare (a code action
//! does that), or as full IRIs.

use std::ops::Range;
use std::sync::Arc;

use super::toolkit::{
    self, ARGUMENTS, Bindings, CALL, CLAUSE, COLLECTION, COMMA, CONSTANT, EXPRESSION, FUNCTION, Function, IRI, KEYWORD,
    MAX_DEPTH, OPERATOR, PREFIXED_NAME, SUBQUERY, VARIABLE, find_function, function, keyword_items, own_node,
    own_token, statement_at, syntax_errors,
};
use crate::backend::NodeKind;
use crate::guard::QueryLanguage;
use crate::lsp::catalog::{Fetch, View};
use crate::lsp::complete::completion_list;
use crate::lsp::features::{self, KindTable, Symbol, SymbolKind, TokenType};
use crate::lsp::service::{
    CodeAction, Completion, CompletionKind, CompletionList, Diagnostic, Edit, Features, Highlight, Hover, InlayHint,
    LanguageService, Query, Severity, SignatureHelp,
};
use crate::lsp::syntax::parser::{Lexeme, Parser, SyntaxError};
use crate::lsp::syntax::{Bias, Element, Node, SyntaxKind};
use crate::lsp::words;

// ---------------------------------------------------------------------------
// Kinds and tables
// ---------------------------------------------------------------------------

/// A language tag after a string: `@en`.
const LANGTAG: SyntaxKind = own_token(0);
/// A blank node label: `_:b1`.
const BLANK: SyntaxKind = own_token(1);
/// `.` between triples.
const DOT: SyntaxKind = own_token(2);
/// `;` between a subject's predicates.
const SEMICOLON: SyntaxKind = own_token(3);

const PREFIX_DECL: SyntaxKind = own_node(0);
const BASE_DECL: SyntaxKind = own_node(1);
/// `{ ... }`.
const GROUP_PATTERN: SyntaxKind = own_node(2);
/// One subject and its predicates and objects.
const TRIPLES: SyntaxKind = own_node(3);
/// `OPTIONAL`, `MINUS`, `GRAPH`, `SERVICE`, `FILTER`, `BIND`, `VALUES` and
/// `UNION`, each with what it holds.
const PATTERN: SyntaxKind = own_node(4);
const SELECT_CLAUSE: SyntaxKind = own_node(5);
/// `(expression AS ?var)`.
const PROJECTION: SyntaxKind = own_node(6);

/// Namespaces whose usual prefixes completion and code actions offer.
pub static WELL_KNOWN: &[(&str, &str)] = &[
    ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
    ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
    ("owl", "http://www.w3.org/2002/07/owl#"),
    ("xsd", "http://www.w3.org/2001/XMLSchema#"),
    ("foaf", "http://xmlns.com/foaf/0.1/"),
    ("dc", "http://purl.org/dc/elements/1.1/"),
    ("dcterms", "http://purl.org/dc/terms/"),
    ("skos", "http://www.w3.org/2004/02/skos/core#"),
    ("schema", "http://schema.org/"),
    ("sh", "http://www.w3.org/ns/shacl#"),
    ("prov", "http://www.w3.org/ns/prov#"),
    ("geo", "http://www.opengis.net/ont/geosparql#"),
    ("wgs84", "http://www.w3.org/2003/01/geo/wgs84_pos#"),
    ("dcat", "http://www.w3.org/ns/dcat#"),
    ("void", "http://rdfs.org/ns/void#"),
    ("vcard", "http://www.w3.org/2006/vcard/ns#"),
    ("org", "http://www.w3.org/ns/org#"),
    ("time", "http://www.w3.org/2006/time#"),
    ("qb", "http://purl.org/linked-data/cube#"),
    ("wd", "http://www.wikidata.org/entity/"),
    ("wdt", "http://www.wikidata.org/prop/direct/"),
    ("p", "http://www.wikidata.org/prop/"),
    ("ps", "http://www.wikidata.org/prop/statement/"),
    ("pq", "http://www.wikidata.org/prop/qualifier/"),
    ("wikibase", "http://wikiba.se/ontology#"),
    ("bd", "http://www.bigdata.com/rdf#"),
    ("dbo", "http://dbpedia.org/ontology/"),
    ("dbr", "http://dbpedia.org/resource/"),
    ("dbp", "http://dbpedia.org/property/"),
];

/// `rdf:type`, which `a` stands for.
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// SPARQL's built-in functions and aggregates.
pub static FUNCTIONS: &[Function] = &[
    function(
        "STR",
        "term",
        "literal",
        "The lexical form of a literal, or an IRI as a string.",
    ),
    function("LANG", "literal", "literal", "The language tag of a literal, or \"\"."),
    function(
        "LANGMATCHES",
        "tag, range",
        "boolean",
        "Whether a language tag matches a range such as \"en\" or \"*\".",
    ),
    function("DATATYPE", "literal", "iri", "The datatype IRI of a literal."),
    function("BOUND", "var", "boolean", "Whether the variable has a value."),
    function(
        "IRI",
        "string",
        "iri",
        "An IRI made from a string, resolved against BASE.",
    ),
    function("URI", "string", "iri", "IRI under its other name."),
    function(
        "BNODE",
        "[string]",
        "blank node",
        "A fresh blank node, the same one for the same string in a solution.",
    ),
    function("RAND", "", "double", "A random number from 0 up to 1."),
    function("ABS", "number", "", "The absolute value."),
    function("CEIL", "number", "", "The number rounded up."),
    function("FLOOR", "number", "", "The number rounded down."),
    function("ROUND", "number", "", "The number rounded to the nearest integer."),
    function("CONCAT", "string, ...", "literal", "The strings joined."),
    function("STRLEN", "string", "integer", "The length of a string."),
    function("UCASE", "string", "literal", "The string in upper case."),
    function("LCASE", "string", "literal", "The string in lower case."),
    function(
        "ENCODE_FOR_URI",
        "string",
        "literal",
        "The string with characters escaped for a URI.",
    ),
    function(
        "CONTAINS",
        "string, substring",
        "boolean",
        "Whether the string contains the substring.",
    ),
    function(
        "STRSTARTS",
        "string, prefix",
        "boolean",
        "Whether the string starts with the prefix.",
    ),
    function(
        "STRENDS",
        "string, suffix",
        "boolean",
        "Whether the string ends with the suffix.",
    ),
    function(
        "STRBEFORE",
        "string, separator",
        "literal",
        "The part of the string before the separator.",
    ),
    function(
        "STRAFTER",
        "string, separator",
        "literal",
        "The part of the string after the separator.",
    ),
    function("YEAR", "datetime", "integer", "The year of a date."),
    function("MONTH", "datetime", "integer", "The month of a date."),
    function("DAY", "datetime", "integer", "The day of a date."),
    function("HOURS", "datetime", "integer", "The hours of a time."),
    function("MINUTES", "datetime", "integer", "The minutes of a time."),
    function("SECONDS", "datetime", "decimal", "The seconds of a time."),
    function(
        "TIMEZONE",
        "datetime",
        "duration",
        "The time zone of a date as a duration.",
    ),
    function("TZ", "datetime", "literal", "The time zone of a date as text."),
    function("NOW", "", "datetime", "When the query runs."),
    function("UUID", "", "iri", "A fresh urn:uuid: IRI."),
    function("STRUUID", "", "literal", "A fresh UUID as text."),
    function("MD5", "string", "literal", "The MD5 hash."),
    function("SHA1", "string", "literal", "The SHA-1 hash."),
    function("SHA256", "string", "literal", "The SHA-256 hash."),
    function("SHA384", "string", "literal", "The SHA-384 hash."),
    function("SHA512", "string", "literal", "The SHA-512 hash."),
    function(
        "COALESCE",
        "expression, ...",
        "",
        "The first expression that has a value without error.",
    ),
    function(
        "IF",
        "condition, then, else",
        "",
        "`then` when the condition is true, otherwise `else`.",
    ),
    function("STRLANG", "string, lang", "literal", "A string with a language tag."),
    function("STRDT", "string, datatype", "literal", "A literal of a datatype."),
    function(
        "sameTerm",
        "term1, term2",
        "boolean",
        "Whether two terms are the same RDF term.",
    ),
    function("isIRI", "term", "boolean", "Whether the term is an IRI."),
    function("isURI", "term", "boolean", "Whether the term is an IRI."),
    function("isBLANK", "term", "boolean", "Whether the term is a blank node."),
    function("isLITERAL", "term", "boolean", "Whether the term is a literal."),
    function("isNUMERIC", "term", "boolean", "Whether the term is a number."),
    function(
        "REGEX",
        "text, pattern, [flags]",
        "boolean",
        "Whether the text matches a regular expression; flag \"i\" ignores case.",
    ),
    function(
        "SUBSTR",
        "string, start, [length]",
        "literal",
        "Part of a string, from 1.",
    ),
    function(
        "REPLACE",
        "string, pattern, replacement, [flags]",
        "literal",
        "The string with every match of the pattern replaced.",
    ),
    function(
        "COUNT",
        "[DISTINCT] expression | *",
        "integer",
        "How many solutions, or values, there are in the group.",
    ),
    function("SUM", "[DISTINCT] expression", "", "The sum of the group's values."),
    function(
        "MIN",
        "[DISTINCT] expression",
        "",
        "The smallest of the group's values.",
    ),
    function("MAX", "[DISTINCT] expression", "", "The largest of the group's values."),
    function("AVG", "[DISTINCT] expression", "", "The average of the group's values."),
    function("SAMPLE", "[DISTINCT] expression", "", "Any one of the group's values."),
    function(
        "GROUP_CONCAT",
        "[DISTINCT] expression; SEPARATOR = \"separator\"",
        "literal",
        "The group's values joined, with a separator (a space by default).",
    ),
];

/// What a keyword does, for hover.
fn keyword_doc(word: &str) -> Option<&'static str> {
    Some(match word.to_ascii_uppercase().as_str() {
        "PREFIX" => "`PREFIX name: <iri>` lets `name:local` stand for the IRI followed by `local`.",
        "BASE" => "`BASE <iri>` resolves relative IRIs against this one.",
        "SELECT" => "Returns the variables named (or `*`, all of them) for each solution.",
        "ASK" => "Returns whether the pattern has a solution.",
        "CONSTRUCT" => "Returns the triples of the template, filled in from each solution.",
        "DESCRIBE" => "Returns triples about the resources named, as the endpoint chooses.",
        "WHERE" => "The graph pattern the solutions must match.",
        "OPTIONAL" => "Adds the pattern's bindings where it matches, keeping the solution where it does not.",
        "UNION" => "Solutions of either pattern.",
        "MINUS" => "Removes solutions that match the pattern on a shared variable.",
        "FILTER" => "Keeps the solutions for which the condition is true.",
        "BIND" => "`BIND(expression AS ?var)` gives a variable the expression's value.",
        "VALUES" => "Gives variables the values listed, a row a solution.",
        "GRAPH" => "Matches the pattern in a named graph.",
        "SERVICE" => "Sends the pattern to another endpoint; gridpnt refuses it.",
        "FROM" => "`FROM <iri>` adds a graph to the default graph; `FROM NAMED <iri>` names one for GRAPH.",
        "DISTINCT" => "Removes duplicate solutions.",
        "REDUCED" => "Allows duplicate solutions to be removed.",
        "ORDER" => "`ORDER BY` sorts the solutions; `DESC(?x)` sorts largest first.",
        "GROUP" => "`GROUP BY` groups the solutions for aggregates.",
        "HAVING" => "Keeps the groups for which the condition is true.",
        "LIMIT" => "Returns at most this many solutions.",
        "OFFSET" => "Skips this many solutions first.",
        "A" => "`a` is `rdf:type`: the subject is an instance of the class.",
        "EXISTS" => "Whether the pattern has a match for the solution.",
        "UNDEF" => "In VALUES, leaves the variable unbound in that row.",
        _ => return None,
    })
}

/// Keywords that begin a pattern inside braces.
const PATTERN_KEYWORDS: &[&str] = &["OPTIONAL", "FILTER", "BIND", "VALUES", "MINUS", "GRAPH", "UNION"];
/// Keywords after the WHERE pattern.
const MODIFIER_KEYWORDS: &[&str] = &["GROUP BY", "HAVING", "ORDER BY", "LIMIT", "OFFSET", "VALUES"];

pub static SPARQL_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (FUNCTION, TokenType::Function),
        (VARIABLE, TokenType::Variable),
        (IRI, TokenType::Namespace),
        (PREFIXED_NAME, TokenType::Property),
        (COLLECTION, TokenType::Class),
        (CONSTANT, TokenType::Keyword),
        (OPERATOR, TokenType::Operator),
        (LANGTAG, TokenType::Type),
        (BLANK, TokenType::Variable),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, GROUP_PATTERN, SUBQUERY],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '%') || !c.is_ascii()
}

fn lex(text: &str) -> Vec<Lexeme> {
    let mut out = Vec::new();
    let mut i = 0;
    // Whether the last significant token was a string, for `@en`.
    let mut after_string = false;
    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let (kind, len) = if matches!(c, ' ' | '\t' | '\r' | '\n') {
            (
                SyntaxKind::WHITESPACE,
                rest.find(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
                    .unwrap_or(rest.len()),
            )
        } else if c == '#' {
            (SyntaxKind::LINE_COMMENT, rest.find(['\n', '\r']).unwrap_or(rest.len()))
        } else if c == '<' && iri_len(rest).is_some() {
            (IRI, iri_len(rest).unwrap_or(1))
        } else if c == '"' || c == '\'' {
            string(rest, c)
        } else if (c == '?' || c == '$') && rest[1..].starts_with(is_name_char) {
            let len = 1 + rest[1..].find(|c: char| !is_name_char(c)).unwrap_or(rest.len() - 1);
            (VARIABLE, len)
        } else if c == '@' && after_string {
            let len = 1 + rest[1..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                .unwrap_or(rest.len() - 1);
            (LANGTAG, len)
        } else if c.is_ascii_digit() || (c == '.' && rest[1..].starts_with(|c: char| c.is_ascii_digit())) {
            (SyntaxKind::NUMBER, number(rest))
        } else if c.is_alphabetic() || c == '_' || c == ':' || !c.is_ascii() {
            name(rest)
        } else if c == '(' || c == '[' || c == '{' {
            (SyntaxKind::OPEN_BRACKET, 1)
        } else if c == ')' || c == ']' || c == '}' {
            (SyntaxKind::CLOSE_BRACKET, 1)
        } else if c == '.' {
            (DOT, 1)
        } else if c == ';' {
            (SEMICOLON, 1)
        } else if c == ',' {
            (COMMA, 1)
        } else if ["^^", "||", "&&", "!=", "<=", ">="]
            .iter()
            .any(|op| rest.starts_with(op))
        {
            (OPERATOR, 2)
        } else {
            (OPERATOR, c.len_utf8())
        };
        if !kind.is_trivia() {
            after_string = matches!(kind, SyntaxKind::STRING);
        }
        out.push(Lexeme { kind, len });
        i += len;
    }
    out
}

/// The length of an IRI in angle brackets at the start of `rest`, if one is
/// there: no spaces or `<>"{}|^`\` inside.
fn iri_len(rest: &str) -> Option<usize> {
    for (at, c) in rest.char_indices().skip(1) {
        if c == '>' {
            return Some(at + 1);
        }
        if c <= ' ' || "<\"{}|^`\\".contains(c) {
            return None;
        }
    }
    None
}

/// A string in single, double or triple quotes, backslash escapes
/// included. A one-line string ends at a line break when it never closes.
fn string(rest: &str, quote: char) -> (SyntaxKind, usize) {
    let triple: String = std::iter::repeat_n(quote, 3).collect();
    let long = rest.starts_with(&triple);
    let bytes = rest.as_bytes();
    let mut j = if long { 3 } else { 1 };
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if long {
            if rest[j..].starts_with(&triple) {
                return (SyntaxKind::STRING, j + 3);
            }
        } else if bytes[j] == quote as u8 {
            return (SyntaxKind::STRING, j + 1);
        } else if matches!(bytes[j], b'\n' | b'\r') {
            return (SyntaxKind::UNTERMINATED, j);
        }
        j += 1;
    }
    let mut end = bytes.len();
    while !rest.is_char_boundary(end) {
        end -= 1;
    }
    (SyntaxKind::UNTERMINATED, end)
}

fn number(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    let mut j = 0;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    if j + 1 < bytes.len() && bytes[j] == b'.' && bytes[j + 1].is_ascii_digit() {
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
    }
    if j < bytes.len() && matches!(bytes[j], b'e' | b'E') {
        let mut k = j + 1;
        if k < bytes.len() && matches!(bytes[k], b'+' | b'-') {
            k += 1;
        }
        if k < bytes.len() && bytes[k].is_ascii_digit() {
            while k < bytes.len() && bytes[k].is_ascii_digit() {
                k += 1;
            }
            j = k;
        }
    }
    j.max(1)
}

/// A word, a prefixed name (`foaf:name`, `:x`, `ex:`) or a blank node
/// label (`_:b`). A name never ends in `.`, which ends a triple.
fn name(rest: &str) -> (SyntaxKind, usize) {
    let mut end = 0;
    for (at, c) in rest.char_indices() {
        if is_name_char(c) || c == ':' || c == '.' {
            end = at + c.len_utf8();
        } else if c == '\\' && rest[at + 1..].starts_with(|n: char| "_~.-!$&'()*+,;=/?#@%".contains(n)) {
            end = at + 2;
        } else {
            break;
        }
    }
    while end > 1 && rest[..end].ends_with('.') {
        end -= 1;
    }
    let word = &rest[..end.max(1)];
    let kind = if word.starts_with("_:") {
        BLANK
    } else if word.contains(':') {
        PREFIXED_NAME
    } else {
        SyntaxKind::WORD
    };
    (kind, end.max(1))
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

fn at_word(p: &Parser<'_>, word: &str) -> bool {
    p.at(SyntaxKind::WORD) && p.current_text().eq_ignore_ascii_case(word)
}

fn at_text(p: &Parser<'_>, kind: SyntaxKind, text: &str) -> bool {
    p.at(kind) && p.current_text() == text
}

fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lex(text);
    let mut p = Parser::new(text, &lexemes);
    let root = p.start();
    query(&mut p);
    root.complete(&mut p, SyntaxKind::STATEMENT);
    p.finish()
}

fn query(p: &mut Parser<'_>) {
    // The prologue.
    loop {
        if at_word(p, "PREFIX") {
            let m = p.start();
            p.bump_as(KEYWORD);
            if p.at(PREFIXED_NAME) && p.current_text().ends_with(':') {
                p.bump();
            } else {
                p.error("expected a prefix such as `ex:`");
            }
            if !p.eat(IRI) {
                p.error("expected the namespace IRI in angle brackets");
            }
            m.complete(p, PREFIX_DECL);
        } else if at_word(p, "BASE") {
            let m = p.start();
            p.bump_as(KEYWORD);
            if !p.eat(IRI) {
                p.error("expected the base IRI in angle brackets");
            }
            m.complete(p, BASE_DECL);
        } else {
            break;
        }
    }
    if at_word(p, "SELECT") {
        select_clause(p);
        datasets(p);
        where_clause(p, true);
        modifiers(p);
    } else if at_word(p, "ASK") {
        p.bump_as(KEYWORD);
        datasets(p);
        where_clause(p, true);
        modifiers(p);
    } else if at_word(p, "CONSTRUCT") {
        p.bump_as(KEYWORD);
        if at_text(p, SyntaxKind::OPEN_BRACKET, "{") {
            group(p, 0, true);
            datasets(p);
            where_clause(p, true);
        } else {
            datasets(p);
            where_clause(p, true);
        }
        modifiers(p);
    } else if at_word(p, "DESCRIBE") {
        p.bump_as(KEYWORD);
        if at_text(p, OPERATOR, "*") {
            p.bump();
        } else {
            let mut any = false;
            while p.at(VARIABLE) || p.at(IRI) || p.at(PREFIXED_NAME) {
                p.bump();
                any = true;
            }
            if !any {
                p.error("expected the resources to describe, or `*`");
            }
        }
        datasets(p);
        if at_word(p, "WHERE") || at_text(p, SyntaxKind::OPEN_BRACKET, "{") {
            where_clause(p, true);
        }
        modifiers(p);
    } else if !p.at_end() {
        // Updates and anything else: read as words, which the guard
        // refuses.
        p.error("a SPARQL query starts with SELECT, ASK, CONSTRUCT or DESCRIBE");
        while !p.at_end() {
            if at_text(p, SyntaxKind::OPEN_BRACKET, "{") {
                group(p, 0, false);
            } else {
                term_or_bump(p);
            }
        }
        return;
    }
    if at_word(p, "VALUES") {
        values(p);
    }
    if !p.at_end() {
        p.recover(&[], "nothing may follow the query");
    }
}

/// A token where anything may stand, given its kind.
fn term_or_bump(p: &mut Parser<'_>) {
    match p.current() {
        SyntaxKind::WORD => p.bump_as(KEYWORD),
        _ => p.bump(),
    }
}

fn select_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump_as(KEYWORD);
    if at_word(p, "DISTINCT") || at_word(p, "REDUCED") {
        p.bump_as(KEYWORD);
    }
    if at_text(p, OPERATOR, "*") {
        p.bump();
    } else {
        let mut any = false;
        loop {
            if p.at(VARIABLE) {
                p.bump();
            } else if at_text(p, SyntaxKind::OPEN_BRACKET, "(") {
                let projection = p.start();
                p.bump();
                expression(p, 1);
                if at_word(p, "AS") {
                    p.bump_as(KEYWORD);
                    if !p.eat(VARIABLE) {
                        p.error("expected the variable after AS");
                    }
                } else {
                    p.error("expected AS and a variable");
                }
                close(p, ")");
                projection.complete(p, PROJECTION);
            } else {
                break;
            }
            any = true;
        }
        if !any {
            p.error("expected the variables to select, or `*`");
        }
    }
    m.complete(p, SELECT_CLAUSE);
}

/// `FROM <iri>` and `FROM NAMED <iri>`.
fn datasets(p: &mut Parser<'_>) {
    while at_word(p, "FROM") {
        let m = p.start();
        p.bump_as(KEYWORD);
        if at_word(p, "NAMED") {
            p.bump_as(KEYWORD);
        }
        if !p.eat(IRI) && !p.eat(PREFIXED_NAME) {
            p.error("expected the graph's IRI");
        }
        m.complete(p, CLAUSE);
    }
}

/// `[WHERE] { ... }`.
fn where_clause(p: &mut Parser<'_>, required: bool) {
    let m = p.start();
    if at_word(p, "WHERE") {
        p.bump_as(KEYWORD);
    }
    if at_text(p, SyntaxKind::OPEN_BRACKET, "{") {
        group(p, 0, false);
    } else if required {
        p.error("expected `{` and a graph pattern");
    }
    m.complete(p, CLAUSE);
}

/// GROUP BY, HAVING, ORDER BY, LIMIT and OFFSET.
fn modifiers(p: &mut Parser<'_>) {
    loop {
        if at_word(p, "GROUP") || at_word(p, "ORDER") {
            let m = p.start();
            let order = at_word(p, "ORDER");
            p.bump_as(KEYWORD);
            if at_word(p, "BY") {
                p.bump_as(KEYWORD);
            } else {
                p.error("expected BY");
            }
            let mut any = false;
            loop {
                if order && (at_word(p, "ASC") || at_word(p, "DESC")) {
                    p.bump_as(KEYWORD);
                    if at_text(p, SyntaxKind::OPEN_BRACKET, "(") {
                        bracketed(p, 1);
                    } else {
                        p.error("expected `(` after ASC or DESC");
                    }
                } else if p.at(VARIABLE) {
                    p.bump();
                } else if at_text(p, SyntaxKind::OPEN_BRACKET, "(") {
                    let g = p.start();
                    p.bump();
                    expression(p, 1);
                    if at_word(p, "AS") {
                        p.bump_as(KEYWORD);
                        if !p.eat(VARIABLE) {
                            p.error("expected the variable after AS");
                        }
                    }
                    close(p, ")");
                    g.complete(p, PROJECTION);
                } else if (p.at(SyntaxKind::WORD) || p.at(PREFIXED_NAME) || p.at(IRI))
                    && p.nth(1) == SyntaxKind::OPEN_BRACKET
                {
                    call(p, 1);
                } else {
                    break;
                }
                any = true;
            }
            if !any {
                p.error("expected what to group or order by");
            }
            m.complete(p, CLAUSE);
        } else if at_word(p, "HAVING") {
            let m = p.start();
            p.bump_as(KEYWORD);
            let mut any = false;
            while at_text(p, SyntaxKind::OPEN_BRACKET, "(")
                || (p.at(SyntaxKind::WORD) && p.nth(1) == SyntaxKind::OPEN_BRACKET)
            {
                constraint(p, 1);
                any = true;
            }
            if !any {
                p.error("expected a condition in brackets");
            }
            m.complete(p, CLAUSE);
        } else if at_word(p, "LIMIT") || at_word(p, "OFFSET") {
            let m = p.start();
            p.bump_as(KEYWORD);
            if !p.eat(SyntaxKind::NUMBER) {
                p.error("expected a number");
            }
            m.complete(p, CLAUSE);
        } else {
            return;
        }
    }
}

fn close(p: &mut Parser<'_>, bracket: &str) {
    if at_text(p, SyntaxKind::CLOSE_BRACKET, bracket) {
        p.bump();
    } else {
        p.error(format!("expected `{bracket}`"));
    }
}

/// `{ ... }`: a subquery, or patterns. `template` for CONSTRUCT's
/// template, which holds only triples.
fn group(p: &mut Parser<'_>, depth: usize, template: bool) {
    let m = p.start();
    p.bump();
    if depth >= MAX_DEPTH {
        flat(p);
        m.complete(p, GROUP_PATTERN);
        return;
    }
    if at_word(p, "SELECT") {
        let s = p.start();
        select_clause(p);
        where_clause(p, true);
        modifiers(p);
        if at_word(p, "VALUES") {
            values(p);
        }
        s.complete(p, SUBQUERY);
    } else {
        loop {
            if p.at_end() || p.at(SyntaxKind::CLOSE_BRACKET) {
                break;
            }
            if p.eat(DOT) {
                continue;
            }
            if !template && p.at(SyntaxKind::WORD) {
                let word = p.current_text().to_ascii_uppercase();
                match word.as_str() {
                    "OPTIONAL" | "MINUS" => {
                        let k = p.start();
                        p.bump_as(KEYWORD);
                        expect_group(p, depth);
                        k.complete(p, PATTERN);
                        continue;
                    }
                    "GRAPH" | "SERVICE" => {
                        let k = p.start();
                        p.bump_as(KEYWORD);
                        if at_word(p, "SILENT") {
                            p.bump_as(KEYWORD);
                        }
                        if !(p.eat(VARIABLE) || p.eat(IRI) || p.eat(PREFIXED_NAME)) {
                            p.error("expected a graph's IRI or a variable");
                        }
                        expect_group(p, depth);
                        k.complete(p, PATTERN);
                        continue;
                    }
                    "FILTER" => {
                        let k = p.start();
                        p.bump_as(KEYWORD);
                        constraint(p, depth + 1);
                        k.complete(p, PATTERN);
                        continue;
                    }
                    "BIND" => {
                        let k = p.start();
                        p.bump_as(KEYWORD);
                        if at_text(p, SyntaxKind::OPEN_BRACKET, "(") {
                            p.bump();
                            expression(p, depth + 1);
                            if at_word(p, "AS") {
                                p.bump_as(KEYWORD);
                                if !p.eat(VARIABLE) {
                                    p.error("expected the variable after AS");
                                }
                            } else {
                                p.error("expected AS and a variable");
                            }
                            close(p, ")");
                        } else {
                            p.error("expected `(` after BIND");
                        }
                        k.complete(p, PATTERN);
                        continue;
                    }
                    "VALUES" => {
                        values(p);
                        continue;
                    }
                    _ => {}
                }
            }
            if at_text(p, SyntaxKind::OPEN_BRACKET, "{") && !template {
                // A group, or groups joined by UNION.
                let u = p.start();
                group(p, depth + 1, false);
                let mut union = false;
                while at_word(p, "UNION") {
                    p.bump_as(KEYWORD);
                    expect_group(p, depth);
                    union = true;
                }
                if union {
                    u.complete(p, PATTERN);
                } else {
                    u.abandon(p);
                }
                continue;
            }
            if !triples(p, depth) {
                p.err_and_bump("expected a triple or a pattern");
            }
        }
    }
    close(p, "}");
    m.complete(p, GROUP_PATTERN);
}

fn expect_group(p: &mut Parser<'_>, depth: usize) {
    if at_text(p, SyntaxKind::OPEN_BRACKET, "{") {
        group(p, depth + 1, false);
    } else {
        p.error("expected `{`");
    }
}

/// `VALUES ?x { ... }` or `VALUES (?x ?y) { (...) ... }`.
fn values(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump_as(KEYWORD);
    let rows = if p.at(VARIABLE) {
        p.bump();
        false
    } else if at_text(p, SyntaxKind::OPEN_BRACKET, "(") {
        p.bump();
        while p.at(VARIABLE) {
            p.bump();
        }
        close(p, ")");
        true
    } else {
        p.error("expected a variable or `(` and variables");
        false
    };
    if at_text(p, SyntaxKind::OPEN_BRACKET, "{") {
        p.bump();
        while !p.at_end() && !at_text(p, SyntaxKind::CLOSE_BRACKET, "}") {
            if rows && at_text(p, SyntaxKind::OPEN_BRACKET, "(") {
                p.bump();
                while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) {
                    if !data_value(p) {
                        p.err_and_bump("expected a value");
                    }
                }
                close(p, ")");
            } else if !data_value(p) {
                p.err_and_bump("expected a value");
            }
        }
        close(p, "}");
    } else {
        p.error("expected `{` and the values");
    }
    m.complete(p, PATTERN);
}

fn data_value(p: &mut Parser<'_>) -> bool {
    match p.current() {
        IRI | PREFIXED_NAME | SyntaxKind::NUMBER => p.bump(),
        SyntaxKind::STRING | SyntaxKind::UNTERMINATED => literal(p),
        SyntaxKind::WORD
            if ["UNDEF", "true", "false"]
                .iter()
                .any(|w| p.current_text().eq_ignore_ascii_case(w)) =>
        {
            p.bump_as(CONSTANT)
        }
        OPERATOR if matches!(p.current_text(), "-" | "+") && p.nth(1) == SyntaxKind::NUMBER => {
            p.bump();
            p.bump();
        }
        _ => return false,
    }
    true
}

/// A string with its language tag or datatype.
fn literal(p: &mut Parser<'_>) {
    p.bump();
    if p.at(LANGTAG) {
        p.bump();
    } else if at_text(p, OPERATOR, "^^") {
        p.bump();
        if !(p.eat(IRI) || p.eat(PREFIXED_NAME)) {
            p.error("expected the datatype's IRI after `^^`");
        }
    }
}

/// One subject's triples: `subject verb object, object ; verb object`.
/// False when nothing here starts a triple.
fn triples(p: &mut Parser<'_>, depth: usize) -> bool {
    let m = p.start();
    let blank_subject = at_text(p, SyntaxKind::OPEN_BRACKET, "[");
    if !graph_node(p, depth) {
        m.abandon(p);
        return false;
    }
    let starts_verb = |p: &Parser<'_>| {
        p.at(VARIABLE)
            || p.at(IRI)
            || p.at(PREFIXED_NAME)
            || at_word(p, "a")
            || (p.at(OPERATOR) && matches!(p.current_text(), "^" | "!"))
            || at_text(p, SyntaxKind::OPEN_BRACKET, "(")
    };
    if !starts_verb(p) && !blank_subject {
        p.error("expected a predicate");
    }
    while starts_verb(p) {
        verb(p, depth);
        objects(p, depth);
        if !p.eat(SEMICOLON) {
            break;
        }
        while p.eat(SEMICOLON) {}
    }
    m.complete(p, TRIPLES);
    true
}

/// A predicate: a variable, or a property path.
fn verb(p: &mut Parser<'_>, depth: usize) {
    if p.at(VARIABLE) {
        p.bump();
        return;
    }
    path(p, depth);
}

/// A property path: elements joined by `/` and `|`, each maybe inverted
/// with `^` and repeated with `?`, `*` or `+`.
fn path(p: &mut Parser<'_>, depth: usize) {
    loop {
        if at_text(p, OPERATOR, "^") {
            p.bump();
        }
        if at_text(p, OPERATOR, "!") {
            p.bump();
        }
        match p.current() {
            IRI | PREFIXED_NAME => p.bump(),
            SyntaxKind::WORD if p.current_text() == "a" => p.bump_as(KEYWORD),
            SyntaxKind::OPEN_BRACKET if p.current_text() == "(" && depth < MAX_DEPTH => {
                let m = p.start();
                p.bump();
                path(p, depth + 1);
                close(p, ")");
                m.complete(p, SyntaxKind::GROUP);
            }
            _ => {
                p.error("expected a predicate");
                return;
            }
        }
        if p.at(OPERATOR) && matches!(p.current_text(), "?" | "*" | "+") {
            p.bump();
        }
        if p.at(OPERATOR) && matches!(p.current_text(), "/" | "|") {
            p.bump();
            continue;
        }
        return;
    }
}

/// Objects separated by commas.
fn objects(p: &mut Parser<'_>, depth: usize) {
    loop {
        if !graph_node(p, depth) {
            p.error("expected an object");
            return;
        }
        if !p.eat(COMMA) {
            return;
        }
    }
}

/// A subject or object: a variable, IRI, prefixed name, literal, blank
/// node, `[ properties ]` or `( collection )`.
fn graph_node(p: &mut Parser<'_>, depth: usize) -> bool {
    match p.current() {
        VARIABLE | IRI | PREFIXED_NAME | BLANK | SyntaxKind::NUMBER => p.bump(),
        SyntaxKind::STRING | SyntaxKind::UNTERMINATED => literal(p),
        SyntaxKind::WORD
            if ["true", "false"]
                .iter()
                .any(|w| p.current_text().eq_ignore_ascii_case(w)) =>
        {
            p.bump_as(CONSTANT)
        }
        OPERATOR if matches!(p.current_text(), "-" | "+") && p.nth(1) == SyntaxKind::NUMBER => {
            p.bump();
            p.bump();
        }
        SyntaxKind::OPEN_BRACKET if p.current_text() == "[" => {
            let m = p.start();
            p.bump();
            if depth < MAX_DEPTH && !p.at(SyntaxKind::CLOSE_BRACKET) {
                let inner = p.start();
                let starts = p.at(VARIABLE) || p.at(IRI) || p.at(PREFIXED_NAME) || at_word(p, "a");
                if starts {
                    loop {
                        verb(p, depth + 1);
                        objects(p, depth + 1);
                        if !p.eat(SEMICOLON) {
                            break;
                        }
                        if p.at(SyntaxKind::CLOSE_BRACKET) {
                            break;
                        }
                    }
                }
                inner.complete(p, TRIPLES);
            }
            close(p, "]");
            m.complete(p, SyntaxKind::GROUP);
        }
        SyntaxKind::OPEN_BRACKET if p.current_text() == "(" => {
            let m = p.start();
            p.bump();
            while depth < MAX_DEPTH && !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) {
                if !graph_node(p, depth + 1) {
                    p.err_and_bump("expected a member of the collection");
                }
            }
            close(p, ")");
            m.complete(p, SyntaxKind::GROUP);
        }
        _ => return false,
    }
    true
}

/// FILTER's or HAVING's condition: bracketed, or a call.
fn constraint(p: &mut Parser<'_>, depth: usize) {
    if at_text(p, SyntaxKind::OPEN_BRACKET, "(") {
        bracketed(p, depth);
    } else if (p.at(SyntaxKind::WORD) || p.at(PREFIXED_NAME) || p.at(IRI)) && p.nth(1) == SyntaxKind::OPEN_BRACKET {
        call(p, depth);
    } else if at_word(p, "EXISTS") || at_word(p, "NOT") {
        expression(p, depth);
    } else {
        p.error("expected a condition in brackets");
    }
}

/// `( expression )`.
fn bracketed(p: &mut Parser<'_>, depth: usize) {
    let m = p.start();
    p.bump();
    expression(p, depth + 1);
    close(p, ")");
    m.complete(p, SyntaxKind::GROUP);
}

/// A call of a built-in function or an aggregate, or of a function named
/// by an IRI (`xsd:integer(?x)`).
fn call(p: &mut Parser<'_>, depth: usize) {
    let m = p.start();
    if p.at(SyntaxKind::WORD) {
        p.bump_as(FUNCTION);
    } else {
        p.bump();
    }
    let a = p.start();
    p.bump();
    if depth >= MAX_DEPTH {
        flat(p);
    } else {
        if at_word(p, "DISTINCT") {
            p.bump_as(KEYWORD);
        }
        loop {
            if p.at_end() || p.at(SyntaxKind::CLOSE_BRACKET) {
                break;
            }
            if p.eat(COMMA) {
                continue;
            }
            if at_text(p, OPERATOR, "*") {
                p.bump();
                continue;
            }
            if p.at(SEMICOLON) {
                // GROUP_CONCAT(?x; SEPARATOR = ", ")
                p.bump();
                if at_word(p, "SEPARATOR") {
                    p.bump_as(KEYWORD);
                    if at_text(p, OPERATOR, "=") {
                        p.bump();
                    }
                    if p.at(SyntaxKind::STRING) {
                        p.bump();
                    } else {
                        p.error("expected the separator in quotes");
                    }
                }
                continue;
            }
            if !expression(p, depth + 1) {
                p.err_and_bump("unexpected text in a function's arguments");
            }
        }
    }
    close(p, ")");
    a.complete(p, ARGUMENTS);
    m.complete(p, CALL);
}

const WORD_OPERATORS: &[&str] = &["IN"];

/// An expression: operands joined by operators.
fn expression(p: &mut Parser<'_>, depth: usize) -> bool {
    let m = p.start();
    if !operand(p, depth) {
        m.abandon(p);
        return false;
    }
    loop {
        if p.at(OPERATOR) && !matches!(p.current_text(), "^^" | "^") {
            p.bump();
        } else if at_word(p, "NOT") || at_word(p, "IN") {
            if at_word(p, "NOT") {
                p.bump_as(KEYWORD);
            }
            if at_word(p, "IN") {
                p.bump_as(KEYWORD);
                if at_text(p, SyntaxKind::OPEN_BRACKET, "(") {
                    let l = p.start();
                    p.bump();
                    while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) {
                        if !p.eat(COMMA) && !expression(p, depth + 1) {
                            p.err_and_bump("expected a value");
                        }
                    }
                    close(p, ")");
                    l.complete(p, SyntaxKind::GROUP);
                } else {
                    p.error("expected `(` after IN");
                }
                continue;
            }
            p.error("expected IN after NOT");
            break;
        } else {
            break;
        }
        if !operand(p, depth) {
            p.error("expected an expression after the operator");
            break;
        }
    }
    m.complete(p, EXPRESSION);
    true
}

fn operand(p: &mut Parser<'_>, depth: usize) -> bool {
    while p.at(OPERATOR) && matches!(p.current_text(), "!" | "-" | "+") {
        p.bump();
    }
    match p.current() {
        VARIABLE | SyntaxKind::NUMBER | BLANK => p.bump(),
        SyntaxKind::STRING | SyntaxKind::UNTERMINATED => literal(p),
        IRI | PREFIXED_NAME => {
            if p.nth(1) == SyntaxKind::OPEN_BRACKET {
                call(p, depth);
            } else {
                p.bump();
            }
        }
        SyntaxKind::WORD => {
            let word = p.current_text().to_ascii_uppercase();
            if word == "EXISTS" || word == "NOT" {
                let m = p.start();
                p.bump_as(KEYWORD);
                if at_word(p, "EXISTS") {
                    p.bump_as(KEYWORD);
                }
                expect_group(p, depth);
                m.complete(p, EXPRESSION);
            } else if word == "TRUE" || word == "FALSE" {
                p.bump_as(CONSTANT);
            } else if WORD_OPERATORS.contains(&word.as_str()) || word == "AS" {
                return false;
            } else if p.nth(1) == SyntaxKind::OPEN_BRACKET {
                call(p, depth);
            } else {
                p.err_and_bump(format!("`{}` is not a function, variable or value", p.current_text()));
            }
        }
        SyntaxKind::OPEN_BRACKET if p.current_text() == "(" => {
            if depth >= MAX_DEPTH {
                flat(p);
            } else {
                bracketed(p, depth);
            }
        }
        _ => return false,
    }
    true
}

/// Brackets past the nesting cap: their tokens, flat, to the matching
/// close.
fn flat(p: &mut Parser<'_>) {
    let mut depth = 1usize;
    while !p.at_end() {
        match p.current() {
            SyntaxKind::OPEN_BRACKET => depth += 1,
            SyntaxKind::CLOSE_BRACKET => {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
            _ => {}
        }
        p.bump();
    }
}

// ---------------------------------------------------------------------------
// Names: prefixes and variables
// ---------------------------------------------------------------------------

/// The scope prefixes are bound in, apart from every variable's.
const PREFIX_SCOPE: usize = usize::MAX;

/// What a statement binds, and its prefixes.
#[derive(Debug, Default)]
struct Names {
    bindings: Bindings,
    /// Declared prefixes: name (with its colon) to namespace.
    prefixes: Vec<(String, String, Range<usize>)>,
    /// Prefixed names whose prefix is not declared.
    undeclared: Vec<(Range<usize>, String)>,
}

/// Where a variable stands, which says whether it is bound there.
fn binds_here(ancestors: &[SyntaxKind], previous: Option<&str>) -> bool {
    let in_triples = ancestors.contains(&TRIPLES);
    let after_as = previous.is_some_and(|p| p.eq_ignore_ascii_case("AS"));
    let in_values = ancestors.last() == Some(&PATTERN) && !ancestors.contains(&EXPRESSION);
    in_triples || after_as || in_values
}

/// The names of a statement whose tree starts at `start`.
fn names(tree: &Node, start: usize) -> Names {
    let mut out = Names::default();
    // Prefixes first: the prologue, at the statement's top.
    for (at, child) in toolkit::children(tree, start) {
        let Element::Node(decl) = child else { continue };
        if decl.kind != PREFIX_DECL {
            continue;
        }
        let tokens = toolkit::significant(decl, at);
        if let (Some(name), Some(iri)) = (
            tokens.iter().find(|t| t.item.kind == PREFIXED_NAME),
            tokens.iter().find(|t| t.item.kind == IRI),
        ) {
            let range = toolkit::token_range(name);
            out.bindings.add(PREFIX_SCOPE, &name.item.text, range.clone(), true);
            let namespace = iri.item.text.trim_start_matches('<').trim_end_matches('>').to_string();
            out.prefixes.push((name.item.text.to_string(), namespace, range));
        }
    }
    // Variables, by scope: each subquery is one, except for what it
    // projects.
    let mut scopes: Vec<(usize, Vec<String>, bool)> = vec![(0, Vec::new(), false)];
    let mut next_scope = 1;
    walk_names(
        tree,
        start,
        &mut Vec::new(),
        &mut scopes,
        &mut next_scope,
        &mut out,
        &mut None,
    );
    for binding in &mut out.bindings.list {
        // A variable a query projects but never binds keeps its name; it
        // is still the query's own to rename.
        binding.renamable = true;
    }
    out
}

/// The variables a subquery's SELECT projects, and whether it is `*`.
fn projected(subquery: &Node) -> (Vec<String>, bool) {
    let mut names = Vec::new();
    let mut star = false;
    for child in subquery.children() {
        let Element::Node(clause) = child else { continue };
        if clause.kind != SELECT_CLAUSE {
            continue;
        }
        for element in clause.children() {
            match element {
                Element::Token(token) if token.kind == VARIABLE => names.push(token.text[1..].to_string()),
                Element::Token(token) if &*token.text == "*" => star = true,
                Element::Node(projection) if projection.kind == PROJECTION => {
                    if let Some(var) = projection.children().iter().rev().find_map(|e| match e {
                        Element::Token(t) if t.kind == VARIABLE => Some(t.text[1..].to_string()),
                        _ => None,
                    }) {
                        names.push(var);
                    }
                }
                _ => {}
            }
        }
    }
    (names, star)
}

#[allow(clippy::too_many_arguments)]
fn walk_names(
    node: &Node,
    start: usize,
    ancestors: &mut Vec<SyntaxKind>,
    scopes: &mut Vec<(usize, Vec<String>, bool)>,
    next_scope: &mut usize,
    out: &mut Names,
    previous: &mut Option<String>,
) {
    ancestors.push(node.kind);
    let pushed = node.kind == SUBQUERY;
    if pushed {
        let (names, star) = projected(node);
        scopes.push((*next_scope, names, star));
        *next_scope += 1;
    }
    for (at, child) in toolkit::children(node, start) {
        match child {
            Element::Node(inner) => {
                if ancestors.len() < MAX_DEPTH * 4 {
                    walk_names(inner, at, ancestors, scopes, next_scope, out, previous);
                }
            }
            Element::Token(token) if token.kind.is_trivia() => {}
            Element::Token(token) => {
                let range = at..at + token.len();
                match token.kind {
                    VARIABLE => {
                        let name = &token.text[1..];
                        // The innermost scope that does not project it.
                        let mut scope = 0;
                        for (id, names, star) in scopes.iter().rev() {
                            if *id == 0 || !(*star || names.iter().any(|n| n == name)) {
                                scope = *id;
                                break;
                            }
                        }
                        let definition = binds_here(ancestors, previous.as_deref());
                        out.bindings.add(scope, name, range, definition);
                    }
                    PREFIXED_NAME if ancestors.last() != Some(&PREFIX_DECL) => {
                        let prefix = format!("{}:", token.text.split(':').next().unwrap_or(""));
                        if out.prefixes.iter().any(|(p, _, _)| *p == prefix) {
                            out.bindings.add(PREFIX_SCOPE, &prefix, at..at + prefix.len(), false);
                        } else {
                            out.undeclared.push((range, prefix));
                        }
                    }
                    _ => {}
                }
                *previous = Some(token.text.to_string());
            }
        }
    }
    if pushed {
        scopes.pop();
    }
    ancestors.pop();
}

/// The IRI a prefixed name or an IRI token stands for.
fn expand(token: &str, prefixes: &[(String, String, Range<usize>)]) -> Option<String> {
    if let Some(iri) = token.strip_prefix('<') {
        return Some(iri.trim_end_matches('>').to_string());
    }
    let (prefix, local) = token.split_once(':')?;
    let prefix = format!("{prefix}:");
    let namespace = prefixes
        .iter()
        .find(|(p, _, _)| *p == prefix)
        .map(|(_, ns, _)| ns.clone())
        .or_else(|| {
            WELL_KNOWN
                .iter()
                .find(|(p, _)| format!("{p}:") == prefix)
                .map(|(_, ns)| ns.to_string())
        })?;
    Some(format!("{namespace}{}", local.replace('\\', "")))
}

/// An IRI written with the first declared prefix whose namespace starts
/// it, when the rest is a plain local name.
fn shorten(iri: &str, prefixes: &[(String, String)]) -> Option<String> {
    prefixes.iter().find_map(|(prefix, namespace)| {
        let local = iri.strip_prefix(namespace.as_str())?;
        let plain = local.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') && !local.starts_with('-');
        plain.then(|| format!("{prefix}{local}"))
    })
}

// ---------------------------------------------------------------------------
// The service
// ---------------------------------------------------------------------------

/// What a word being completed is made of: a name, with the `:` of a
/// prefixed name, the `?` or `$` of a variable, and dots inside names.
fn completes(c: char) -> bool {
    is_name_char(c) || matches!(c, ':' | '?' | '$' | '.')
}

pub struct SparqlService;

/// Where a term typed at the cursor would stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Nothing typed yet: the prologue and query forms.
    Start,
    /// After `PREFIX`.
    PrefixName,
    /// The variables and expressions after SELECT.
    Projection,
    /// A new triple or pattern inside braces.
    Subject,
    /// After a subject, or after `;`.
    Predicate,
    /// After a predicate, or after `,`; `typed` after `a` or `rdf:type`.
    Object {
        typed: bool,
    },
    /// After the WHERE pattern.
    Modifier,
    /// Inside FILTER, BIND or another expression.
    Expression,
    Nothing,
}

/// The place for a cursor after `tokens` (significant, before the word
/// being typed), and the subject of the triple it is in, if any.
fn place(tokens: &[(SyntaxKind, String)]) -> (Place, Option<String>) {
    let Some((last_kind, last)) = tokens.last() else {
        return (Place::Start, None);
    };
    let upper = last.to_ascii_uppercase();
    if *last_kind == KEYWORD && upper == "PREFIX" {
        return (Place::PrefixName, None);
    }
    // Inside brackets of an expression?
    let mut braces = 0i32;
    let mut parens = 0i32;
    let mut in_select = false;
    for (kind, text) in tokens.iter().rev() {
        match (*kind, text.as_str()) {
            (SyntaxKind::CLOSE_BRACKET, ")") => parens += 1,
            (SyntaxKind::OPEN_BRACKET, "(") => parens -= 1,
            (SyntaxKind::CLOSE_BRACKET, "}") => braces += 1,
            (SyntaxKind::OPEN_BRACKET, "{") => {
                braces -= 1;
                if braces < 0 {
                    break;
                }
            }
            (KEYWORD, word) if braces == 0 && word.eq_ignore_ascii_case("SELECT") => {
                in_select = true;
                break;
            }
            (KEYWORD, word) if braces == 0 && word.eq_ignore_ascii_case("WHERE") => break,
            _ => {}
        }
    }
    if parens < 0 {
        return (Place::Expression, None);
    }
    if in_select {
        return (Place::Projection, None);
    }
    let depth: i32 = tokens
        .iter()
        .map(|(kind, text)| match (*kind, text.as_str()) {
            (SyntaxKind::OPEN_BRACKET, "{") => 1,
            (SyntaxKind::CLOSE_BRACKET, "}") => -1,
            _ => 0,
        })
        .sum();
    if depth <= 0 {
        return if tokens.iter().any(|(k, t)| *k == SyntaxKind::CLOSE_BRACKET && t == "}") {
            (Place::Modifier, None)
        } else {
            (Place::Nothing, None)
        };
    }
    // Inside braces: count the terms of the triple being written.
    let mut terms: Vec<&str> = Vec::new();
    let mut separator = "{";
    let mut nesting = 0i32;
    for (kind, text) in tokens.iter().rev() {
        match (*kind, text.as_str()) {
            (SyntaxKind::CLOSE_BRACKET, ")" | "]") => nesting += 1,
            (SyntaxKind::OPEN_BRACKET, "(" | "[") if nesting > 0 => nesting -= 1,
            _ if nesting > 0 => {}
            (SyntaxKind::OPEN_BRACKET | SyntaxKind::CLOSE_BRACKET, _) | (DOT, _) => {
                separator = if text == "}" { "}" } else { "." };
                break;
            }
            (SEMICOLON, _) | (COMMA, _) => {
                if terms.is_empty() {
                    separator = text;
                }
                terms.push(text);
            }
            (OPERATOR, "/" | "|" | "^" | "^^" | "*" | "+" | "?") | (LANGTAG, _) => {}
            (KEYWORD, word) if PATTERN_KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(word)) => {
                separator = ".";
                break;
            }
            _ => terms.push(text),
        }
    }
    terms.reverse();
    let subject = terms.first().map(|s| s.to_string());
    let place = match separator {
        ";" => Place::Predicate,
        "," => {
            let typed = terms.iter().rev().nth(1).is_some_and(|v| is_type_verb(v));
            Place::Object { typed }
        }
        _ => {
            let plain: Vec<&str> = terms.iter().copied().filter(|t| *t != ";" && *t != ",").collect();
            match plain.len() {
                0 => Place::Subject,
                1 => Place::Predicate,
                2 => Place::Object {
                    typed: is_type_verb(plain[1]),
                },
                _ => {
                    // After `;` the verb and object follow the last `;`.
                    let after: Vec<&str> = terms.iter().rev().take_while(|t| **t != ";").copied().collect();
                    match after.len() {
                        0 => Place::Predicate,
                        1 => Place::Object {
                            typed: is_type_verb(after[0]),
                        },
                        _ => Place::Subject,
                    }
                }
            }
        }
    };
    (place, subject)
}

fn is_type_verb(verb: &str) -> bool {
    verb == "a" || verb == "rdf:type" || verb == format!("<{RDF_TYPE}>")
}

impl SparqlService {
    fn names_at(&self, q: &Query<'_>, at: usize) -> Option<Names> {
        let (statement, _) = statement_at(q, at)?;
        Some(names(&statement.tree, statement.range.start))
    }
}

/// The prefix part (with its colon) of the prefixed name at `at`, as a
/// document range, when the cursor is anywhere on the name.
fn prefix_at(q: &Query<'_>, at: usize) -> Option<usize> {
    let (statement, rel) = statement_at(q, at)?;
    let cover = statement.tree.covering(rel.min(statement.tree.len()), Bias::Right)?;
    let token = cover.token.item;
    let start = statement.range.start + cover.token.start;
    let inside = start <= at && at <= start + token.len();
    (token.kind == PREFIXED_NAME && inside).then_some(start)
}

impl LanguageService for SparqlService {
    fn features(&self) -> Features {
        Features::COMPLETION
            .union(Features::HOVER)
            .union(Features::SIGNATURE_HELP)
            .union(Features::DEFINITION)
            .union(Features::REFERENCES)
            .union(Features::HIGHLIGHT)
            .union(Features::RENAME)
            .union(Features::FORMATTING)
            .union(Features::RANGE_FORMATTING)
            .union(Features::INLAY_HINTS)
    }

    fn parse_statement(&self, text: &str, _language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        parse(text)
    }

    fn kinds(&self) -> &'static KindTable {
        &SPARQL_KINDS
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        Some(toolkit::typed_range(q.text(), at, completes))
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        let (prefix_start, typed) = toolkit::typed_prefix(q.text(), at, completes);
        let mut out = Vec::new();
        let statement = statement_at(q, at).map(|(s, _)| s);
        let tokens: Vec<(SyntaxKind, String)> = statement
            .map(|s| {
                s.tree
                    .tokens(s.range.start)
                    .into_iter()
                    .filter(|t| !t.item.kind.is_trivia() && t.start + t.item.len() <= prefix_start)
                    .map(|t| (t.item.kind, t.item.text.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let names = statement.map(|s| names(&s.tree, s.range.start)).unwrap_or_default();
        let declared: Vec<(String, String)> = names
            .prefixes
            .iter()
            .map(|(p, ns, _)| (p.clone(), ns.clone()))
            .collect();
        let (place, subject) = place(&tokens);
        let variables = |out: &mut Vec<Completion>, rank: u8| {
            let mut seen = Vec::new();
            for binding in names.bindings.list.iter().filter(|b| b.scope != PREFIX_SCOPE) {
                // The word being typed is no variable of its own.
                let elsewhere = binding.occurrences.iter().any(|o| o.range.start != prefix_start);
                if seen.contains(&binding.name) || !elsewhere {
                    continue;
                }
                seen.push(binding.name.clone());
                let label = format!("?{}", binding.name);
                let typed_var = typed.trim_start_matches(['?', '$']);
                if toolkit::starts_with_ignore_case(&binding.name, typed_var)
                    && (typed.starts_with(['?', '$']) || !typed.contains(':'))
                {
                    out.push(Completion {
                        label,
                        kind: CompletionKind::Variable,
                        detail: plural(binding.occurrences.len(), "occurrence"),
                        filter_text: None,
                        rank,
                        snippet: None,
                    });
                }
            }
        };
        let mut more = false;
        match place {
            Place::Start => out.extend(keyword_items(
                &["PREFIX", "BASE", "SELECT", "ASK", "CONSTRUCT", "DESCRIBE"],
                typed,
                "keyword",
                0,
            )),
            Place::PrefixName => {
                for (prefix, namespace) in WELL_KNOWN {
                    let taken = declared.iter().any(|(p, _)| *p == format!("{prefix}:"));
                    if !taken && toolkit::starts_with_ignore_case(prefix, typed.trim_end_matches(':')) {
                        out.push(Completion {
                            label: format!("{prefix}: <{namespace}>"),
                            kind: CompletionKind::Module,
                            detail: namespace.to_string(),
                            filter_text: Some(format!("{prefix}:")),
                            rank: 0,
                            snippet: None,
                        });
                    }
                }
            }
            Place::Projection => {
                variables(&mut out, 0);
                if !typed.starts_with(['?', '$']) {
                    out.extend(keyword_items(
                        &["DISTINCT", "REDUCED", "WHERE", "FROM"],
                        typed,
                        "keyword",
                        2,
                    ));
                    toolkit::function_items(FUNCTIONS, typed, 3, toolkit::paren_follows(q.text(), at), &mut out);
                }
            }
            Place::Subject => {
                variables(&mut out, 0);
                if !typed.starts_with(['?', '$']) {
                    let mut words = PATTERN_KEYWORDS.to_vec();
                    if tokens
                        .last()
                        .is_some_and(|(k, t)| *k == SyntaxKind::OPEN_BRACKET && t == "{")
                    {
                        words.push("SELECT");
                    }
                    out.extend(keyword_items(&words, typed, "keyword", 2));
                    if typed.contains(':') {
                        more |= iri_items(q.catalog, typed, &declared, Kind::Both, &mut out);
                    }
                }
            }
            Place::Predicate => {
                variables(&mut out, 1);
                if !typed.starts_with(['?', '$']) {
                    out.extend(keyword_items(&["a"], typed, "rdf:type", 0));
                    let class = subject.as_deref().and_then(|s| class_of(&tokens, s, &names));
                    more |= predicate_items(q.catalog, typed, &declared, class.as_deref(), &mut out);
                }
            }
            Place::Object { typed: true } => {
                variables(&mut out, 0);
                if !typed.starts_with(['?', '$']) {
                    more |= iri_items(q.catalog, typed, &declared, Kind::Classes, &mut out);
                }
            }
            Place::Object { typed: false } => {
                variables(&mut out, 0);
                if typed.contains(':') {
                    more |= iri_items(q.catalog, typed, &declared, Kind::Both, &mut out);
                }
            }
            Place::Modifier => {
                variables(&mut out, 0);
                if !typed.starts_with(['?', '$']) {
                    out.extend(keyword_items(MODIFIER_KEYWORDS, typed, "keyword", 1));
                    out.extend(keyword_items(&["ASC", "DESC"], typed, "keyword", 2));
                }
            }
            Place::Expression => {
                variables(&mut out, 0);
                if !typed.starts_with(['?', '$']) {
                    toolkit::function_items(FUNCTIONS, typed, 1, toolkit::paren_follows(q.text(), at), &mut out);
                    out.extend(keyword_items(
                        &["EXISTS", "NOT EXISTS", "IN", "NOT IN", "true", "false", "AS"],
                        typed,
                        "keyword",
                        3,
                    ));
                }
            }
            Place::Nothing => {}
        }
        let mut list = completion_list(out);
        list.incomplete |= more;
        list
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        if let Some(f) = find_function(FUNCTIONS, label) {
            return Some(f.card("sparql"));
        }
        keyword_doc(label.split(' ').next().unwrap_or(label)).map(str::to_string)
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        let (statement, rel) = statement_at(q, at)?;
        let cover = statement.tree.covering(rel.min(statement.tree.len()), Bias::Right)?;
        let token = cover.token.item;
        let range = statement.range.start + cover.token.start..statement.range.start + cover.token.start + token.len();
        let names = names(&statement.tree, statement.range.start);
        let markdown = match token.kind {
            VARIABLE => {
                let name = &token.text[1..];
                let (binding, _) = names.bindings.at(range.start)?;
                let bound = binding.occurrences.iter().filter(|o| o.definition).count();
                let used = binding.occurrences.len() - bound;
                let scope = if binding.scope == 0 { "the query" } else { "a subquery" };
                format!(
                    "**variable** `?{name}` — bound in {} and used in {}, in {scope}",
                    plural(bound, "place"),
                    plural(used, "place")
                )
            }
            KEYWORD => keyword_doc(&token.text)?.to_string(),
            FUNCTION => find_function(FUNCTIONS, &token.text)?.card("sparql"),
            PREFIXED_NAME | IRI => {
                if cover.ancestor(PREFIX_DECL).is_some() {
                    let (prefix, namespace, _) = names.prefixes.iter().find(|(p, _, _)| **p == *token.text)?;
                    return Some(Hover {
                        markdown: format!("**prefix** `{prefix}` stands for `<{namespace}>`"),
                        range: Some(range),
                    });
                }
                let iri = expand(&token.text, &names.prefixes)?;
                let mut md = if token.kind == PREFIXED_NAME {
                    format!("`{}` is `<{iri}>`", token.text)
                } else {
                    let declared: Vec<(String, String)> = names
                        .prefixes
                        .iter()
                        .map(|(p, ns, _)| (p.clone(), ns.clone()))
                        .collect();
                    match shorten(&iri, &declared) {
                        Some(short) => format!("`<{iri}>`, or `{short}`"),
                        None => format!("`<{iri}>`"),
                    }
                };
                if let Some(card) = catalog_card(q.catalog, &iri) {
                    md.push_str("\n\n");
                    md.push_str(&card);
                }
                md
            }
            _ => return None,
        };
        Some(Hover {
            markdown,
            range: Some(range),
        })
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        let (statement, rel) = statement_at(q, at)?;
        let (name, argument, _) = toolkit::call_at(&statement.tree, rel)?;
        Some(find_function(FUNCTIONS, &name)?.signature_help(argument))
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        let Some(names) = self.names_at(q, at) else {
            return Vec::new();
        };
        let at = prefix_at(q, at).unwrap_or(at);
        names.bindings.definition(at)
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        let Some(names) = self.names_at(q, at) else {
            return Vec::new();
        };
        let at = prefix_at(q, at).unwrap_or(at);
        names.bindings.references(at, include_declaration)
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        let Some(names) = self.names_at(q, at) else {
            return Vec::new();
        };
        let at = prefix_at(q, at).unwrap_or(at);
        names.bindings.highlights(at)
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        self.names_at(q, at)?.bindings.prepare_rename(at)
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        let Some(names) = self.names_at(q, at) else {
            return Ok(Vec::new());
        };
        let Some((binding, _)) = names.bindings.at(at) else {
            return Ok(Vec::new());
        };
        if binding.scope == PREFIX_SCOPE {
            let name = new_name.trim().trim_end_matches(':');
            let valid = name.is_empty()
                || (name.starts_with(|c: char| c.is_alphabetic())
                    && name
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
                    && !name.ends_with('.'));
            if !valid {
                return Err(format!("`{name}` is not a prefix name"));
            }
            return names.bindings.rename(at, q.text(), |_| Ok(format!("{name}:")));
        }
        let name = new_name.trim().trim_start_matches(['?', '$']);
        if name.is_empty() || !name.chars().all(is_name_char) || name.contains('-') || name.contains('%') {
            return Err(format!("`{name}` is not a variable name"));
        }
        names
            .bindings
            .rename(at, q.text(), |old| Ok(format!("{}{name}", &old[..1])))
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = syntax_errors(q);
        for statement in &q.analysis.statements {
            if q.cancel.is_cancelled() {
                break;
            }
            let names = names(&statement.tree, statement.range.start);
            for (range, prefix) in &names.undeclared {
                out.push(Diagnostic {
                    range: range.start..range.start + prefix.len(),
                    severity: Severity::Warning,
                    message: format!(
                        "prefix `{prefix}` is not declared here; an endpoint that does not predefine it refuses the query"
                    ),
                    code: Some("undeclared-prefix".into()),
                });
            }
            for binding in &names.bindings.list {
                if binding.scope == PREFIX_SCOPE {
                    if binding.occurrences.len() == 1 {
                        out.push(Diagnostic {
                            range: binding.occurrences[0].range.clone(),
                            severity: Severity::Hint,
                            message: format!("prefix `{}` is declared but not used", binding.name),
                            code: Some("unused-prefix".into()),
                        });
                    }
                    continue;
                }
                if !binding.occurrences.iter().any(|o| o.definition) {
                    for occurrence in &binding.occurrences {
                        out.push(Diagnostic {
                            range: occurrence.range.clone(),
                            severity: Severity::Warning,
                            message: format!("`?{}` is never bound by the pattern, so it has no value", binding.name),
                            code: Some("unbound-variable".into()),
                        });
                    }
                }
            }
            // Classes the cached catalog lists in full and does not hold.
            if let Some(classes) = q.catalog.complete(&[])
                && classes.len() < 500
            {
                let tokens = toolkit::significant(&statement.tree, statement.range.start);
                for pair in tokens.windows(2) {
                    let (verb, object) = (&pair[0], &pair[1]);
                    if !is_type_verb(&verb.item.text) || !matches!(object.item.kind, IRI | PREFIXED_NAME) {
                        continue;
                    }
                    let Some(iri) = expand(&object.item.text, &names.prefixes) else {
                        continue;
                    };
                    if !classes.iter().any(|c| c.name == iri) {
                        out.push(toolkit::unknown(
                            toolkit::token_range(object),
                            format!("no class `<{iri}>` in the cached catalog"),
                        ));
                    }
                }
            }
        }
        out
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        let Some((statement, rel)) = statement_at(q, range.start) else {
            return Vec::new();
        };
        let names = names(&statement.tree, statement.range.start);
        let mut out = Vec::new();
        // Where a declaration goes: after the last one, or before the query.
        let insert_at = names
            .prefixes
            .iter()
            .map(|(_, _, r)| r.end)
            .max()
            .and_then(|after| q.text()[after..].find('\n').map(|n| after + n + 1))
            .unwrap_or(statement.range.start);
        // Declare the prefixes of names that need one.
        let mut offered: Vec<String> = Vec::new();
        for (name_range, prefix) in &names.undeclared {
            let near = name_range.start <= range.end + 1 && range.start <= name_range.end;
            if !near || offered.contains(prefix) {
                continue;
            }
            let Some((_, namespace)) = WELL_KNOWN.iter().find(|(p, _)| format!("{p}:") == *prefix) else {
                continue;
            };
            offered.push(prefix.clone());
            out.push(CodeAction {
                title: format!("Declare {}", words::code(&format!("PREFIX {prefix} <{namespace}>"))),
                kind: "quickfix",
                edits: vec![Edit {
                    range: insert_at..insert_at,
                    new_text: format!("PREFIX {prefix} <{namespace}>\n"),
                }],
                command: None,
            });
        }
        // Write full IRIs with prefixes, declared or well known.
        let declared: Vec<(String, String)> = names
            .prefixes
            .iter()
            .map(|(p, ns, _)| (p.clone(), ns.clone()))
            .collect();
        let iris: Vec<(Range<usize>, String)> = toolkit::significant(&statement.tree, statement.range.start)
            .into_iter()
            .filter(|t| t.item.kind == IRI && t.item.text.len() > 2)
            .filter(|t| t.start >= names.prefixes.iter().map(|(_, _, r)| r.end).max().unwrap_or(0))
            .map(|t| {
                (
                    toolkit::token_range(&t),
                    t.item.text.trim_matches(['<', '>']).to_string(),
                )
            })
            .collect();
        let known: Vec<(String, String)> = WELL_KNOWN
            .iter()
            .map(|(p, ns)| (format!("{p}:"), ns.to_string()))
            .filter(|(p, _)| !declared.iter().any(|(d, _)| d == p))
            .collect();
        let mut edits = Vec::new();
        let mut needed: Vec<(String, String)> = Vec::new();
        for (iri_range, iri) in &iris {
            if let Some(short) = shorten(iri, &declared) {
                edits.push(Edit {
                    range: iri_range.clone(),
                    new_text: short,
                });
            } else if let Some(short) = shorten(iri, &known) {
                let prefix = format!("{}:", short.split(':').next().unwrap_or(""));
                if let Some(pair) = known.iter().find(|(p, _)| *p == prefix)
                    && !needed.contains(pair)
                {
                    needed.push(pair.clone());
                }
                edits.push(Edit {
                    range: iri_range.clone(),
                    new_text: short,
                });
            }
        }
        if !edits.is_empty() {
            for (prefix, namespace) in &needed {
                edits.push(Edit {
                    range: insert_at..insert_at,
                    new_text: format!("PREFIX {prefix} <{namespace}>\n"),
                });
            }
            out.push(CodeAction {
                title: match edits.len() - needed.len() {
                    1 => "Write 1 IRI with a prefix".to_string(),
                    n => format!("Write {n} IRIs with prefixes"),
                },
                kind: "refactor",
                edits,
                command: None,
            });
        }
        // The prefixed name at the cursor as a full IRI.
        if let Some(cover) = statement.tree.covering(rel.min(statement.tree.len()), Bias::Right)
            && cover.token.item.kind == PREFIXED_NAME
            && cover.ancestor(PREFIX_DECL).is_none()
            && let Some(iri) = expand(&cover.token.item.text, &names.prefixes)
        {
            let at = statement.range.start + cover.token.start;
            out.push(CodeAction {
                title: format!(
                    "Write {} as {}",
                    words::code(&cover.token.item.text),
                    words::code(&format!("<{iri}>"))
                ),
                kind: "refactor",
                edits: vec![Edit {
                    range: at..at + cover.token.item.len(),
                    new_text: format!("<{iri}>"),
                }],
                command: None,
            });
        }
        out
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        toolkit::format_statements(q, range, |statement| Some(format_statement(&statement.tree)))
    }

    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        toolkit::parameter_hints(q, range, |name| {
            find_function(FUNCTIONS, name).map(|f| f.parameter_list())
        })
    }

    /// Each statement, with its prefixes and the variables it selects.
    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        let mut symbols = features::symbols(&q.analysis.tree, q.text(), &SPARQL_KINDS);
        for (symbol, statement) in symbols.iter_mut().zip(&q.analysis.statements) {
            for at in statement.tree.nodes(statement.range.start) {
                let kind = match at.item.kind {
                    PREFIX_DECL => SymbolKind::Namespace,
                    SELECT_CLAUSE => SymbolKind::Variable,
                    _ => continue,
                };
                for token in toolkit::significant(at.item, at.start) {
                    let wanted = match kind {
                        SymbolKind::Namespace => token.item.kind == PREFIXED_NAME,
                        _ => token.item.kind == VARIABLE,
                    };
                    if wanted {
                        let range = toolkit::token_range(&token);
                        symbol.children.push(Symbol {
                            name: token.item.text.to_string(),
                            detail: String::new(),
                            kind,
                            range: range.clone(),
                            selection: range,
                            children: Vec::new(),
                        });
                    }
                }
            }
        }
        symbols
    }
}

/// What to complete from the catalog: classes, predicates, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Classes,
    Both,
}

/// An IRI from the catalog as completion writes it: with a declared
/// prefix (rank 0), a well-known one the query may declare (rank 1), or
/// whole (rank 2).
fn iri_item(iri: &str, detail: &str, typed: &str, declared: &[(String, String)]) -> Option<Completion> {
    let known: Vec<(String, String)> = WELL_KNOWN
        .iter()
        .map(|(p, ns)| (format!("{p}:"), ns.to_string()))
        .collect();
    let (label, rank, detail) = if let Some(short) = shorten(iri, declared) {
        (short, 0, detail.to_string())
    } else if let Some(short) = shorten(iri, &known) {
        let prefix = short.split(':').next().unwrap_or("");
        (short.clone(), 1, format!("{detail}; needs PREFIX {prefix}:"))
    } else {
        (format!("<{iri}>"), 2, detail.to_string())
    };
    let wanted = typed.trim_start_matches('<');
    let matches = toolkit::starts_with_ignore_case(&label, typed)
        || toolkit::starts_with_ignore_case(iri, wanted)
        || iri
            .rsplit(['/', '#'])
            .next()
            .is_some_and(|local| toolkit::starts_with_ignore_case(local, typed));
    matches.then_some(Completion {
        label,
        kind: CompletionKind::Class,
        detail,
        filter_text: None,
        rank,
        snippet: None,
    })
}

/// Classes (and with `Both`, predicates) from the catalog.
fn iri_items(view: &View, typed: &str, declared: &[(String, String)], kind: Kind, out: &mut Vec<Completion>) -> bool {
    let Some(classes) = view.listing(&[], Fetch::Always) else {
        return false;
    };
    for class in classes.iter().filter(|c| c.kind == NodeKind::Table) {
        out.extend(iri_item(&class.name, "class", typed, declared));
    }
    if kind == Kind::Both {
        let mut seen = Vec::new();
        for (path, listing) in view.listings() {
            if path.len() != 1 {
                continue;
            }
            for predicate in listing.iter().filter(|p| p.kind == NodeKind::Column) {
                if !seen.contains(&predicate.name) {
                    seen.push(predicate.name.clone());
                    out.extend(iri_item(&predicate.name, "predicate", typed, declared));
                }
            }
        }
    }
    out.len() > 2000
}

/// Predicates from the catalog, those of `class` first.
fn predicate_items(
    view: &View,
    typed: &str,
    declared: &[(String, String)],
    class: Option<&str>,
    out: &mut Vec<Completion>,
) -> bool {
    let mut seen: Vec<String> = Vec::new();
    if let Some(class) = class {
        for predicate in view.children(&[class.to_string()], Fetch::Always) {
            if predicate.kind == NodeKind::Column
                && let Some(item) = iri_item(&predicate.name, &format!("predicate of <{class}>"), typed, declared)
            {
                seen.push(predicate.name.clone());
                out.push(item);
            }
        }
    }
    for (path, listing) in view.listings() {
        if path.len() != 1 {
            continue;
        }
        for predicate in listing.iter().filter(|p| p.kind == NodeKind::Column) {
            if seen.contains(&predicate.name) {
                continue;
            }
            seen.push(predicate.name.clone());
            if let Some(mut item) = iri_item(&predicate.name, "predicate", typed, declared) {
                item.rank += 3;
                out.push(item);
            }
        }
    }
    seen.len() > 2000
}

/// The class `subject` has in the pattern: `?s a ex:C` or `?s rdf:type
/// ex:C` before the cursor.
fn class_of(tokens: &[(SyntaxKind, String)], subject: &str, names: &Names) -> Option<String> {
    tokens.windows(3).find_map(|w| {
        (w[0].1 == subject && is_type_verb(&w[1].1) && matches!(w[2].0, IRI | PREFIXED_NAME))
            .then(|| expand(&w[2].1, &names.prefixes))
            .flatten()
    })
}

/// What the catalog says of an IRI: a class and its predicates, or a
/// predicate and the classes that use it.
fn catalog_card(view: &View, iri: &str) -> Option<String> {
    if let Some(class) = toolkit::top_node(view, iri).filter(|n| n.kind == NodeKind::Table) {
        let predicates = view.children(std::slice::from_ref(&class.name), Fetch::Never);
        return Some(toolkit::catalog_card(
            "class",
            &class,
            &predicates,
            ("predicate", "predicates"),
        ));
    }
    let users: Vec<String> = view
        .listings()
        .filter(|(path, listing)| path.len() == 1 && listing.iter().any(|n| n.name == iri))
        .map(|(path, _)| format!("`<{}>`", path[0]))
        .collect();
    (!users.is_empty()).then(|| format!("**predicate** of {}", users.join(", ")))
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

/// `n` and a noun, with an s when there are several.
fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// The longest group that stays on one line.
const INLINE_WIDTH: usize = 60;

/// A statement laid out: one declaration a line, the query form on its own
/// line, `{` ending its line and `}` on its own, one triple a line with
/// `;` continuations indented, and each pattern keyword and solution
/// modifier starting a line. A small group (one triple, no comment) stays
/// on its line: `OPTIONAL { ?s ex:p ?o }`.
fn format_statement(tree: &Node) -> String {
    let pieces = toolkit::pieces(tree);
    let inline = inline_groups(&pieces);
    let mut printer = toolkit::Printer::new();
    // For each open `{`: whether it is inline, and whether `;` indented.
    let mut groups: Vec<bool> = Vec::new();
    let mut continued = false;
    let mut parens = 0usize;
    let mut previous: Option<toolkit::Piece<'_>> = None;
    let mut after_comment = false;
    for (i, piece) in pieces.iter().enumerate() {
        let text = piece.text;
        let upper = text.to_ascii_uppercase();
        let depth = groups.len();
        let in_inline = groups.iter().any(|g| *g);
        if piece.kind.is_comment() {
            if piece.broken && !printer.is_empty() {
                printer.line();
            } else {
                printer.stay();
            }
            printer.token(piece.kind, text);
            after_comment = true;
            continue;
        }
        // Where this token starts.
        let keyword = piece.kind == KEYWORD;
        let starts_line = !in_inline
            && parens == 0
            && (keyword
                && (matches!(
                    upper.as_str(),
                    "PREFIX" | "BASE" | "SELECT" | "ASK" | "CONSTRUCT" | "DESCRIBE"
                ) || depth == 0
                    && matches!(
                        upper.as_str(),
                        "FROM" | "GROUP" | "HAVING" | "ORDER" | "LIMIT" | "OFFSET" | "VALUES"
                    )
                    || depth > 0
                        && matches!(
                            upper.as_str(),
                            "OPTIONAL" | "MINUS" | "GRAPH" | "SERVICE" | "FILTER" | "BIND" | "VALUES"
                        )
                    || depth > 0
                        && matches!(upper.as_str(), "GROUP" | "HAVING" | "ORDER" | "LIMIT" | "OFFSET")
                        && previous.is_some_and(|p| p.text == "}")));
        if starts_line {
            continued = false;
            printer.set_indent(depth);
            printer.line();
        } else if let Some(before) = previous
            && !after_comment
        {
            if glued(&before, piece) {
                printer.glue();
            } else {
                printer.space();
            }
        }
        after_comment = false;
        match (piece.kind, text) {
            (SyntaxKind::OPEN_BRACKET, "{") => {
                printer.token(piece.kind, text);
                let one_line = in_inline || inline.contains(&i);
                groups.push(one_line);
                if !one_line {
                    printer.set_indent(groups.len());
                    printer.line();
                }
                continued = false;
            }
            (SyntaxKind::CLOSE_BRACKET, "}") => {
                let one_line = groups.pop().unwrap_or(false);
                if !one_line && !in_inline_parent(&groups) {
                    printer.set_indent(groups.len());
                    printer.line();
                } else {
                    printer.space();
                }
                printer.token(piece.kind, text);
                continued = false;
            }
            (DOT, _) if parens == 0 && !in_inline && depth > 0 => {
                printer.space();
                printer.token(piece.kind, text);
                continued = false;
                printer.set_indent(depth);
                printer.line();
            }
            (SEMICOLON, _) if parens == 0 && !in_inline && depth > 0 => {
                printer.space();
                printer.token(piece.kind, text);
                if !continued {
                    continued = true;
                }
                printer.set_indent(depth + 1);
                printer.line();
            }
            (SyntaxKind::OPEN_BRACKET, "(") => {
                parens += 1;
                printer.token(piece.kind, text);
            }
            (SyntaxKind::CLOSE_BRACKET, ")") => {
                parens = parens.saturating_sub(1);
                printer.token(piece.kind, text);
            }
            _ => printer.token(piece.kind, text),
        }
        previous = Some(*piece);
    }
    printer.finish()
}

fn in_inline_parent(groups: &[bool]) -> bool {
    groups.iter().any(|g| *g)
}

/// Whether two tokens go together with no space between them.
fn glued(before: &toolkit::Piece<'_>, piece: &toolkit::Piece<'_>) -> bool {
    let opens = before.kind == SyntaxKind::OPEN_BRACKET && before.text == "(";
    let closes = piece.kind == SyntaxKind::CLOSE_BRACKET && piece.text == ")";
    let call =
        (before.kind == FUNCTION || matches!(before.kind, PREFIXED_NAME | IRI) && !piece.spaced) && piece.text == "(";
    let comma = piece.kind == COMMA;
    let datatype = before.text == "^^" || piece.text == "^^" || piece.kind == LANGTAG;
    // Path operators and signs stay as written.
    let path = matches!(before.text, "/" | "|" | "^" | "!") || matches!(piece.text, "/" | "|" | "?" | "*" | "+");
    let kept = path && !piece.spaced;
    let filter_call = before.kind == KEYWORD
        && matches!(before.text.to_ascii_uppercase().as_str(), "FILTER" | "BIND")
        && piece.text == "("
        && !piece.spaced;
    opens || closes || call || comma || datatype || kept || filter_call
}

/// The `{` pieces whose groups stay on one line: no group or comment
/// inside, at most one triple, short, and not the query's own pattern or a
/// subquery's.
fn inline_groups(pieces: &[toolkit::Piece<'_>]) -> Vec<usize> {
    let mut out = Vec::new();
    for (i, piece) in pieces.iter().enumerate() {
        if !(piece.kind == SyntaxKind::OPEN_BRACKET && piece.text == "{") {
            continue;
        }
        // The pattern of WHERE, ASK and SELECT ... { } is never inline.
        let before = i.checked_sub(1).map(|b| &pieces[b]);
        let main = before.is_none_or(|b| {
            matches!(b.text.to_ascii_uppercase().as_str(), "WHERE" | "ASK")
                || b.kind == VARIABLE && depth_at(pieces, i) == 0
                || b.text == "*" && depth_at(pieces, i) == 0
        });
        if main {
            continue;
        }
        let mut width = 0;
        let mut ok = true;
        let mut dots = 0;
        for inner in &pieces[i + 1..] {
            if inner.text == "}" {
                break;
            }
            if inner.text == "{"
                || inner.kind.is_comment()
                || inner.kind == SEMICOLON
                || inner.text.eq_ignore_ascii_case("SELECT")
            {
                ok = false;
                break;
            }
            if inner.kind == DOT {
                dots += 1;
            }
            width += inner.text.len() + 1;
        }
        if ok && dots <= 1 && width <= INLINE_WIDTH {
            out.push(i);
        }
    }
    out
}

/// How many braces are open before piece `i`.
fn depth_at(pieces: &[toolkit::Piece<'_>], i: usize) -> i32 {
    pieces[..i]
        .iter()
        .map(|p| match p.text {
            "{" => 1,
            "}" => -1,
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::super::toolkit::fixture::{Fixture, Listing};
    use super::*;
    use crate::guard;

    const FOAF: &str = "http://xmlns.com/foaf/0.1/";

    const GRAPH: &[Listing<'static>] = &[
        (
            &[],
            &[
                ("http://xmlns.com/foaf/0.1/Person", NodeKind::Table, "class"),
                ("http://example.org/Thing", NodeKind::Table, "class"),
            ],
        ),
        (
            &["http://xmlns.com/foaf/0.1/Person"],
            &[
                ("http://xmlns.com/foaf/0.1/name", NodeKind::Column, "predicate"),
                ("http://xmlns.com/foaf/0.1/mbox", NodeKind::Column, "predicate"),
            ],
        ),
        (
            &["http://example.org/Thing"],
            &[("http://example.org/label", NodeKind::Column, "predicate")],
        ),
    ];

    /// The guard corpus's reads and more, which must parse cleanly.
    const READS: &[&str] = &[
        "SELECT * WHERE { ?s ?p ?o } LIMIT 10",
        "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\nSELECT ?name WHERE { ?p foaf:name ?name }",
        "BASE <http://example.org/> PREFIX ex: <ns#> SELECT ?x WHERE { ?x a ex:Person }",
        "ASK { ?s a <http://schema.org/Person> }",
        "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o } LIMIT 5",
        "DESCRIBE <http://example.org/alice>",
        "select distinct ?class where { [] a ?class } order by ?class",
        "SELECT (COUNT(*) AS ?n) FROM <http://example.org/graph> FROM NAMED <http://example.org/g2> WHERE { ?s ?p ?o }",
        "SELECT * WHERE { GRAPH ?g { ?s ?p ?o } } LIMIT 10 OFFSET 5",
        "SELECT ?s WHERE { VALUES ?s { <http://a> <http://b> } }",
        "SELECT ?age WHERE { ?p <http://ex.org/age> ?age FILTER(?age < 30 && ?age >= 18) }",
        "SELECT (GROUP_CONCAT(?n; SEPARATOR=\", \") AS ?names) WHERE { ?p <http://ex.org/name> ?n }",
        "SELECT ?x WHERE { ?x <http://ex.org/note> \"INSERT DATA { <a> <b> <c> }\" }",
        "SELECT ?x # DELETE WHERE {}\nWHERE { ?x ?p ?o }",
        "SELECT ?s WHERE { ?s ?p \"\"\"multi\nline 'quoted' DELETE\"\"\" }",
        "PREFIX ex: <http://ex.org/> SELECT ?s WHERE { ?s ex:load ?o ; ex:drop ?d }",
        "SELECT ?s WHERE { ?s ?p 'SERVICE <http://x>' }",
        "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\nSELECT ?name (COUNT(?friend) AS ?friends) WHERE {\n  ?p a foaf:Person ;\n     foaf:name ?name ;\n     foaf:knows+ ?friend .\n  OPTIONAL { ?p foaf:mbox ?mbox }\n  FILTER(LANG(?name) = \"en\" && !BOUND(?mbox))\n  BIND(STRLEN(?name) AS ?len)\n}\nGROUP BY ?name\nHAVING (COUNT(?friend) > 2)\nORDER BY DESC(?friends) ?name\nLIMIT 10",
        "SELECT ?x WHERE { { ?x a <http://a> } UNION { ?x a <http://b> } MINUS { ?x <http://c> 1.5e3 } }",
        "SELECT * WHERE { { SELECT ?s WHERE { ?s ?p ?o } LIMIT 3 } ?s <http://p>/^<http://q>|<http://r> \"x\"@en, \"1\"^^<http://www.w3.org/2001/XMLSchema#int> }",
        "SELECT * WHERE { ?s ?p [ <http://a> ?b ; <http://c> ( 1 2 ?d ) ] FILTER NOT EXISTS { ?s <http://x> _:b1 } FILTER(?s IN (<http://a>, <http://b>)) }",
        "SELECT ?s WHERE { ?s ?p ?o } VALUES (?s ?o) { (<http://a> UNDEF) (<http://b> 2) }",
        "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT (xsd:integer(?v) AS ?i) WHERE { ?s ?p ?v FILTER(REGEX(STR(?v), \"^1\", \"i\")) }",
    ];

    #[test]
    fn the_guards_reads_parse_without_errors() {
        for text in READS {
            let (tree, errors) = parse(text);
            assert!(errors.is_empty(), "{text}: {errors:?}");
            assert_eq!(tree.text(), *text);
            assert!(
                guard::classify_in(QueryLanguage::Sparql, text).allowed_read_only(),
                "{text}"
            );
        }
        let (_, errors) = parse("SELECT ?s WHERE { ?s ?p }");
        assert_eq!(errors[0].message, "expected an object");
        let (_, errors) = parse("SELECT ?s WHERE { ?s ?p ?o");
        assert_eq!(errors[0].message, "expected `}`");
    }

    #[test]
    fn keywords_variables_and_catalog_iris_complete_by_place() {
        assert_eq!(Fixture::new("sparql", "sel‸").labels(), ["select"]);
        let f = Fixture::new("sparql", "PREFIX fo‸");
        assert_eq!(f.labels(), [format!("foaf: <{FOAF}>")]);
        let f = Fixture::new("sparql", "SELECT ?n WHERE { ?person ?p ?name . FILTER(?na‸");
        assert_eq!(f.labels(), ["?name"]);
        // After `a`, classes; with a declared prefix, written with it.
        let text = format!("PREFIX foaf: <{FOAF}>\nSELECT * WHERE {{ ?p a ‸");
        let f = Fixture::with_catalog("sparql", &text, GRAPH);
        assert!(f.offers("foaf:Person"), "{:?}", f.labels());
        assert!(f.offers("<http://example.org/Thing>"), "{:?}", f.labels());
        // Predicates of the subject's class come first.
        let text = format!("PREFIX foaf: <{FOAF}>\nSELECT * WHERE {{ ?p a foaf:Person ; ‸");
        let f = Fixture::with_catalog("sparql", &text, GRAPH);
        let labels = f.labels();
        assert_eq!(&labels[..3], ["a", "foaf:mbox", "foaf:name"], "{labels:?}");
        // A well-known prefix not declared yet is offered too.
        let f = Fixture::with_catalog("sparql", "SELECT * WHERE { ?p foaf:na‸", GRAPH);
        assert!(f.offers("foaf:name"), "{:?}", f.labels());
        let f = Fixture::new("sparql", "SELECT * WHERE { ?s ?p ?o } ORD‸");
        assert_eq!(f.labels(), ["ORDER BY"]);
    }

    #[test]
    fn variables_and_prefixes_are_bound_names() {
        let text = "PREFIX ex: <http://ex.org/>\nSELECT ?x WHERE { ?x ex:p ?y . FILTER(?y > 1) { SELECT ?z WHERE { ?z ex:q ?y } } }";
        let f = Fixture::new("sparql", &text.replacen("FILTER(?y", "FILTER(?‸y", 1));
        let q = f.query();
        // ?y in the subquery is its own: not projected.
        assert_eq!(f.service().references(&q, f.cursor, true).len(), 2);
        assert_eq!(f.texts(&f.service().definition(&q, f.cursor)), ["?y"]);
        let renamed = f.renamed("value").unwrap();
        assert!(renamed.contains("?x ex:p ?value . FILTER(?value > 1)"), "{renamed}");
        assert!(renamed.contains("?z ex:q ?y"), "{renamed}");
        // A prefix: from a use to its declaration, and renamed everywhere.
        let f = Fixture::new("sparql", &text.replacen("ex:p", "ex:‸p", 1));
        let definition = f.service().definition(&f.query(), f.cursor);
        assert_eq!(f.texts(&definition), ["ex:"]);
        let f = Fixture::new("sparql", &text.replacen("ex:p", "e‸x:p", 1));
        let renamed = f.renamed("my").unwrap();
        assert!(renamed.starts_with("PREFIX my: <http://ex.org/>"), "{renamed}");
        assert!(
            renamed.contains("?x my:p ?y") && renamed.contains("?z my:q ?y"),
            "{renamed}"
        );
    }

    #[test]
    fn hover_expands_names_and_shows_the_catalog() {
        let text = format!("PREFIX foaf: <{FOAF}>\nSELECT * WHERE {{ ?p a foaf:Per‸son }}");
        let f = Fixture::with_catalog("sparql", &text, GRAPH);
        let hover = f.hover();
        assert!(
            hover.starts_with(&format!("`foaf:Person` is `<{FOAF}Person>`")),
            "{hover}"
        );
        assert!(
            hover.contains("**class**") && hover.contains("foaf/0.1/name"),
            "{hover}"
        );
        let f = Fixture::new("sparql", "SELECT * WHERE { ?s ?p ?o FILTER(STR‸LEN(?o) > 1) }");
        assert!(f.hover().contains("STRLEN(string)"), "{}", f.hover());
        let f = Fixture::new("sparql", "SELECT ?o WHERE { ?s ?p ?‸o }");
        assert_eq!(
            f.hover(),
            "**variable** `?o` — bound in 1 place and used in 1 place, in the query"
        );
    }

    #[test]
    fn diagnostics_find_undeclared_prefixes_unbound_variables_and_unknown_classes() {
        let f = Fixture::with_catalog(
            "sparql",
            "PREFIX unused: <http://u/>\nSELECT ?nmae WHERE { ?s a foaf:Person ; foaf:name ?name . ?s a <http://nope/C> }",
            GRAPH,
        );
        let messages = f.messages();
        assert!(
            messages.contains(
                &"prefix `foaf:` is not declared here; an endpoint that does not predefine it refuses the query"
                    .to_string()
            ),
            "{messages:?}"
        );
        assert!(
            messages.contains(&"`?nmae` is never bound by the pattern, so it has no value".to_string()),
            "{messages:?}"
        );
        assert!(
            messages.contains(&"no class `<http://nope/C>` in the cached catalog".to_string()),
            "{messages:?}"
        );
        assert!(
            messages.contains(&"prefix `unused:` is declared but not used".to_string()),
            "{messages:?}"
        );
        assert!(!messages.iter().any(|m| m.contains("foaf/0.1/Person")), "{messages:?}");
    }

    #[test]
    fn code_actions_declare_prefixes_and_shorten_iris() {
        let f = Fixture::new("sparql", "SELECT * WHERE { ?s a foaf:Per‸son }");
        let actions = f.actions();
        assert_eq!(actions[0].title, format!("Declare `PREFIX foaf: <{FOAF}>`"));
        assert_eq!(
            f.apply(actions[0].edits.clone()),
            format!("PREFIX foaf: <{FOAF}>\nSELECT * WHERE {{ ?s a foaf:Person }}")
        );
        assert!(
            actions
                .iter()
                .any(|a| a.title == format!("Write `foaf:Person` as `<{FOAF}Person>`"))
        );
        let text = format!("SELECT * WHERE {{ ?s <{FOAF}name> ?n ; <http://x/y> ?z }}‸");
        let f = Fixture::new("sparql", &text);
        let shorten = f.actions().into_iter().find(|a| a.kind == "refactor").unwrap();
        assert_eq!(shorten.title, "Write 1 IRI with a prefix");
        assert_eq!(
            f.apply(shorten.edits),
            format!("PREFIX foaf: <{FOAF}>\nSELECT * WHERE {{ ?s foaf:name ?n ; <http://x/y> ?z }}")
        );
    }

    #[test]
    fn formatting_lays_out_patterns_and_is_stable() {
        let text = "PREFIX foaf: <http://xmlns.com/foaf/0.1/> SELECT ?name WHERE { ?p a foaf:Person ; foaf:name ?name . OPTIONAL { ?p foaf:mbox ?m } FILTER(?name != \"x\") } ORDER BY ?name LIMIT 10";
        let f = Fixture::new("sparql", text);
        let formatted = f.formatted();
        assert_eq!(
            formatted,
            "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\nSELECT ?name WHERE {\n  ?p a foaf:Person ;\n    foaf:name ?name .\n  OPTIONAL { ?p foaf:mbox ?m }\n  FILTER(?name != \"x\")\n}\nORDER BY ?name\nLIMIT 10"
        );
        assert_eq!(Fixture::new("sparql", &formatted).formatted(), formatted);
        let commented = Fixture::new("sparql", "SELECT * # all\nWHERE { ?s ?p ?o . # a triple\n ?o ?q ?r }");
        let formatted = commented.formatted();
        assert_eq!(
            formatted,
            "SELECT * # all\nWHERE {\n  ?s ?p ?o . # a triple\n  ?o ?q ?r\n}"
        );
        assert_eq!(Fixture::new("sparql", &formatted).formatted(), formatted);
    }

    #[test]
    fn signature_help_for_builtins() {
        let f = Fixture::new("sparql", "SELECT * WHERE { ?s ?p ?o FILTER(REGEX(?o, \"a\", ‸");
        let help = f.service().signature_help(&f.query(), f.cursor).unwrap();
        assert_eq!(help.signatures[0].label, "REGEX(text, pattern, [flags]) → boolean");
        assert_eq!(help.active_parameter, 2);
    }

    #[test]
    fn the_corpus_formats_stably_and_every_prefix_reads() {
        super::super::toolkit::fixture::corpus("sparql", READS);
    }

    #[test]
    fn deep_nesting_and_two_mebibytes_are_read() {
        let depth = super::super::toolkit::fixture::DEPTH;
        let deep = format!("SELECT * WHERE {}?s ?p ?o{}", "{ ".repeat(depth), " }".repeat(depth));
        let big = format!("SELECT * WHERE {{{} }}", " ?s ?p ?o .".repeat(200_000));
        super::super::toolkit::fixture::robustness("sparql", &deep, &big);
    }
}
