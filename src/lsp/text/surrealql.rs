//! SurrealDB's SurrealQL. (EDIT-005, D-052)
//!
//! A document's statement (its lines up to a blank line) may hold several
//! SurrealQL statements separated by `;`, each read into a node of its
//! own. The reads the guard allows parse clause by clause: `SELECT`
//! (with `VALUE`, `OMIT`, `FROM ONLY`, `WITH INDEX`, `WHERE`, `SPLIT`,
//! `GROUP`, `ORDER`, `LIMIT`, `START`, `FETCH`, `TIMEOUT`, `PARALLEL`,
//! `TEMPFILES` and `EXPLAIN`), `INFO FOR ...` and `SHOW CHANGES FOR ...`.
//! `LET` and `RETURN` parse too, and anything else as its words; the
//! guard's verdict says which are refused.
//!
//! Parameters are bound by `LET` (and `FOR`, `DEFINE PARAM` and closures)
//! for the rest of the document, as a session keeps them: a `$name` refers
//! to the last `LET $name` before it. SurrealDB's own parameters (`$this`,
//! `$parent`, `$auth` ...) are bound by the server and are not renamed.
//! Tables complete from the cached catalog, and the fields of the tables a
//! `SELECT` reads from its cached definitions or sample.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use super::toolkit::{
    self, ARGUMENTS, ARRAY, Bindings, CALL, CLAUSE, COLLECTION, COMMA, CONSTANT, EXPRESSION, FIELD, FUNCTION, Function,
    KEYWORD, MAX_DEPTH, NAME, NameIndex, OBJECT, OPERATOR, PARAMETER, REGEX, SUBQUERY, TYPE, VARIABLE, closest,
    find_function, function, keyword_items, own_node, own_token, statement_at, syntax_errors, unknown,
};
use crate::backend::NodeKind;
use crate::guard::QueryLanguage;
use crate::lsp::catalog::Fetch;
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

/// `;` between statements.
const SEMICOLON: SyntaxKind = own_token(0);
/// A lone `=`.
const ASSIGN: SyntaxKind = own_token(1);
/// One statement of a block.
const STMT: SyntaxKind = own_node(0);
/// `$name` where `LET` (or `FOR`, `DEFINE PARAM`, a closure) binds it.
const BINDING: SyntaxKind = own_node(1);

/// The statements that read, which completion offers at a statement's
/// start.
const READS: &[&str] = &["SELECT", "INFO FOR", "SHOW CHANGES FOR TABLE"];

/// Clause keywords of SELECT, in their order.
const SELECT_CLAUSES: &[&str] = &[
    "FROM",
    "OMIT",
    "WITH",
    "WHERE",
    "SPLIT",
    "GROUP",
    "ORDER",
    "LIMIT",
    "START",
    "FETCH",
    "TIMEOUT",
    "PARALLEL",
    "TEMPFILES",
    "EXPLAIN",
];

/// Words that start a statement.
const STATEMENTS: &[&str] = &[
    "SELECT", "INFO", "SHOW", "LET", "RETURN", "CREATE", "UPDATE", "UPSERT", "DELETE", "INSERT", "RELATE", "DEFINE",
    "REMOVE", "ALTER", "REBUILD", "ACCESS", "USE", "BEGIN", "COMMIT", "CANCEL", "KILL", "LIVE", "SLEEP", "OPTION",
    "THROW", "FOR", "IF", "BREAK", "CONTINUE",
];

/// Words that join operands.
const WORD_OPERATORS: &[&str] = &[
    "AND",
    "OR",
    "IS",
    "NOT",
    "CONTAINS",
    "CONTAINSNOT",
    "CONTAINSALL",
    "CONTAINSANY",
    "CONTAINSNONE",
    "INSIDE",
    "NOTINSIDE",
    "ALLINSIDE",
    "ANYINSIDE",
    "NONEINSIDE",
    "OUTSIDE",
    "INTERSECTS",
    "IN",
    "MATCHES",
    "LIKE",
];

/// The parameters SurrealDB binds itself.
const SYSTEM_PARAMETERS: &[(&str, &str)] = &[
    ("auth", "The record of the user who signed in."),
    ("access", "The access method the user signed in with."),
    ("session", "The current session: namespace, database, IP and more."),
    ("token", "The claims of the token the user signed in with."),
    ("this", "The record being worked on."),
    ("parent", "The record of the enclosing query, in a subquery."),
    ("value", "The value of a field, in a field's definition or an event."),
    ("input", "The value given to a field, before its definition alters it."),
    ("before", "A record before a change, in an event."),
    ("after", "A record after a change, in an event."),
    ("event", "The kind of change an event runs for."),
    ("reference", "The record that refers to this one."),
];

fn keyword_doc(word: &str) -> Option<&'static str> {
    Some(match word.to_ascii_uppercase().as_str() {
        "SELECT" => {
            "`SELECT [VALUE] fields FROM targets [WHERE ...] ...` reads records; `VALUE` returns the bare values."
        }
        "FROM" => {
            "The tables, records (`person:tobie`), ranges or subqueries to read; `ONLY` returns one record, not an array."
        }
        "WHERE" => "Keeps the records for which the condition is true.",
        "SPLIT" => "Turns an array field into one result per element.",
        "GROUP" => "`GROUP BY fields` groups the results for aggregates; `GROUP ALL` makes one group.",
        "ORDER" => "`ORDER BY field [COLLATE] [NUMERIC] [ASC | DESC]` sorts; `ORDER BY RAND()` shuffles.",
        "LIMIT" => "Returns at most this many results.",
        "START" => "Skips this many results first.",
        "FETCH" => "Replaces record links in the fields named with the records they point to.",
        "TIMEOUT" => "Stops the statement after this long.",
        "PARALLEL" => "Reads the tables in parallel.",
        "TEMPFILES" => "Sorts and groups on disk rather than in memory.",
        "EXPLAIN" => "Returns the plan instead of the results; `EXPLAIN FULL` runs it and adds the counts.",
        "OMIT" => "Leaves fields out of the results.",
        "INFO" => {
            "`INFO FOR ROOT | NS | DB | TABLE name | USER name | INDEX name ON table` describes what is defined there."
        }
        "SHOW" => "`SHOW CHANGES FOR TABLE name SINCE versionstamp` lists a table's change feed.",
        "LET" => {
            "`LET $name = value` sets a parameter for the rest of the session; gridpnt refuses it, as it changes the session."
        }
        "RETURN" => "Returns a value.",
        "VALUE" => "Returns each result's value alone, not an object.",
        "ONLY" => "Returns one record (or NONE) rather than an array.",
        _ => return None,
    })
}

/// SurrealQL's functions. Those the guard refuses (`fn::`, `http::`,
/// `api::`, `ml::`, `file::`, `sequence::`, `sleep`) are left out.
pub static FUNCTIONS: &[Function] = &[
    function(
        "count",
        "[value]",
        "int",
        "1, or with a value, 1 when it is truthy; summed in a group: how many records.",
    ),
    function(
        "array::add",
        "array, value",
        "array",
        "The array with the value added, unless it is there.",
    ),
    function("array::all", "array", "bool", "Whether every element is truthy."),
    function("array::any", "array", "bool", "Whether any element is truthy."),
    function(
        "array::append",
        "array, value",
        "array",
        "The array with the value added at the end.",
    ),
    function(
        "array::at",
        "array, index",
        "any",
        "The element at an index; negative counts from the end.",
    ),
    function(
        "array::combine",
        "array1, array2",
        "array",
        "Every pair of elements of the two arrays.",
    ),
    function(
        "array::complement",
        "array1, array2",
        "array",
        "The elements of the first array the second lacks.",
    ),
    function("array::concat", "array, ...", "array", "The arrays joined."),
    function(
        "array::difference",
        "array1, array2",
        "array",
        "The elements in only one of the arrays.",
    ),
    function("array::distinct", "array", "array", "The array without duplicates."),
    function("array::first", "array", "any", "The first element."),
    function("array::flatten", "array", "array", "Nested arrays flattened one level."),
    function(
        "array::group",
        "array",
        "array",
        "The distinct elements of nested arrays.",
    ),
    function(
        "array::intersect",
        "array1, array2",
        "array",
        "The elements both arrays have.",
    ),
    function(
        "array::join",
        "array, separator",
        "string",
        "The elements joined into a string.",
    ),
    function("array::last", "array", "any", "The last element."),
    function("array::len", "array", "int", "The length of the array."),
    function("array::max", "array", "any", "The largest element."),
    function("array::min", "array", "any", "The smallest element."),
    function("array::reverse", "array", "array", "The array backwards."),
    function("array::slice", "array, start, [length]", "array", "Part of the array."),
    function(
        "array::sort",
        "array, [order]",
        "array",
        "The array sorted, \"asc\" or \"desc\".",
    ),
    function(
        "array::union",
        "array1, array2",
        "array",
        "The elements of either array, without duplicates.",
    ),
    function("crypto::md5", "string", "string", "The MD5 hash."),
    function("crypto::sha1", "string", "string", "The SHA-1 hash."),
    function("crypto::sha256", "string", "string", "The SHA-256 hash."),
    function("crypto::sha512", "string", "string", "The SHA-512 hash."),
    function("duration::days", "duration", "int", "Whole days in a duration."),
    function("duration::hours", "duration", "int", "Whole hours in a duration."),
    function("duration::mins", "duration", "int", "Whole minutes in a duration."),
    function("duration::secs", "duration", "int", "Whole seconds in a duration."),
    function("geo::area", "geometry", "float", "The area of a geometry."),
    function(
        "geo::bearing",
        "point1, point2",
        "float",
        "The bearing from one point to another.",
    ),
    function("geo::centroid", "geometry", "point", "The centroid of a geometry."),
    function(
        "geo::distance",
        "point1, point2",
        "float",
        "The distance between two points, in meters.",
    ),
    function(
        "geo::hash::encode",
        "point, [accuracy]",
        "string",
        "A point as a geohash.",
    ),
    function("math::abs", "number", "number", "The absolute value."),
    function("math::ceil", "number", "number", "The number rounded up."),
    function(
        "math::fixed",
        "number, places",
        "number",
        "The number with a fixed number of decimals.",
    ),
    function("math::floor", "number", "number", "The number rounded down."),
    function("math::max", "array", "number", "The largest number."),
    function("math::mean", "array", "number", "The mean of the numbers."),
    function("math::median", "array", "number", "The median of the numbers."),
    function("math::min", "array", "number", "The smallest number."),
    function("math::mode", "array", "number", "The most common number."),
    function(
        "math::percentile",
        "array, percentile",
        "number",
        "A percentile of the numbers.",
    ),
    function("math::pow", "number, exponent", "number", "The number to a power."),
    function("math::product", "array", "number", "The product of the numbers."),
    function(
        "math::round",
        "number",
        "number",
        "The number rounded to the nearest integer.",
    ),
    function("math::sqrt", "number", "number", "The square root."),
    function(
        "math::stddev",
        "array",
        "number",
        "The standard deviation of the numbers.",
    ),
    function("math::sum", "array", "number", "The sum of the numbers."),
    function("math::variance", "array", "number", "The variance of the numbers."),
    function("object::entries", "object", "array", "The object's [key, value] pairs."),
    function(
        "object::from_entries",
        "array",
        "object",
        "An object from [key, value] pairs.",
    ),
    function("object::keys", "object", "array", "The object's keys."),
    function("object::len", "object", "int", "How many keys the object has."),
    function("object::values", "object", "array", "The object's values."),
    function("rand", "", "float", "A random number from 0 up to 1."),
    function("rand::bool", "", "bool", "A random boolean."),
    function("rand::enum", "value, ...", "any", "One of the values, at random."),
    function("rand::float", "[min], [max]", "float", "A random number."),
    function("rand::int", "[min], [max]", "int", "A random integer."),
    function("rand::string", "[length]", "string", "A random string."),
    function("rand::uuid", "", "uuid", "A random UUID."),
    function("rand::ulid", "", "string", "A random ULID."),
    function("record::exists", "record", "bool", "Whether the record exists."),
    function("record::id", "record", "any", "The id part of a record id."),
    function("record::tb", "record", "string", "The table part of a record id."),
    function(
        "meta::id",
        "record",
        "any",
        "The id part of a record id (record::id's old name).",
    ),
    function(
        "meta::tb",
        "record",
        "string",
        "The table part of a record id (record::tb's old name).",
    ),
    function(
        "search::score",
        "reference",
        "number",
        "The relevance score of a full-text match.",
    ),
    function(
        "search::highlight",
        "prefix, suffix, reference",
        "string",
        "The matched text, marked.",
    ),
    function("session::db", "", "string", "The session's database."),
    function("session::id", "", "string", "The session's id."),
    function("session::ip", "", "string", "The session's client address."),
    function("session::ns", "", "string", "The session's namespace."),
    function("string::concat", "string, ...", "string", "The strings joined."),
    function(
        "string::contains",
        "string, substring",
        "bool",
        "Whether the string contains the substring.",
    ),
    function(
        "string::ends_with",
        "string, suffix",
        "bool",
        "Whether the string ends with the suffix.",
    ),
    function(
        "string::join",
        "separator, string, ...",
        "string",
        "The strings joined with a separator.",
    ),
    function("string::len", "string", "int", "The length of the string."),
    function("string::lowercase", "string", "string", "The string in lower case."),
    function(
        "string::matches",
        "string, regex",
        "bool",
        "Whether the string matches a regex.",
    ),
    function("string::repeat", "string, count", "string", "The string repeated."),
    function(
        "string::replace",
        "string, search, replacement",
        "string",
        "The string with each search string replaced.",
    ),
    function("string::reverse", "string", "string", "The string backwards."),
    function(
        "string::slice",
        "string, start, [length]",
        "string",
        "Part of the string.",
    ),
    function("string::slug", "string", "string", "The string as a URL slug."),
    function(
        "string::split",
        "string, separator",
        "array",
        "The string split into an array.",
    ),
    function(
        "string::starts_with",
        "string, prefix",
        "bool",
        "Whether the string starts with the prefix.",
    ),
    function(
        "string::trim",
        "string",
        "string",
        "The string without whitespace at either end.",
    ),
    function("string::uppercase", "string", "string", "The string in upper case."),
    function("string::words", "string", "array", "The string's words."),
    function(
        "string::is::alpha",
        "string",
        "bool",
        "Whether the string holds only letters.",
    ),
    function(
        "string::is::alphanum",
        "string",
        "bool",
        "Whether the string holds only letters and digits.",
    ),
    function(
        "string::is::email",
        "string",
        "bool",
        "Whether the string is an email address.",
    ),
    function(
        "string::is::numeric",
        "string",
        "bool",
        "Whether the string holds only digits.",
    ),
    function("string::is::url", "string", "bool", "Whether the string is a URL."),
    function("string::is::uuid", "string", "bool", "Whether the string is a UUID."),
    function("time::day", "datetime", "int", "The day of the month."),
    function(
        "time::floor",
        "datetime, duration",
        "datetime",
        "The time rounded down to a duration.",
    ),
    function(
        "time::format",
        "datetime, format",
        "string",
        "The time formatted, such as \"%Y-%m-%d\".",
    ),
    function(
        "time::group",
        "datetime, unit",
        "datetime",
        "The time cut to a unit such as \"day\".",
    ),
    function("time::hour", "datetime", "int", "The hour."),
    function("time::minute", "datetime", "int", "The minute."),
    function("time::month", "datetime", "int", "The month."),
    function("time::now", "", "datetime", "Now."),
    function(
        "time::round",
        "datetime, duration",
        "datetime",
        "The time rounded to a duration.",
    ),
    function("time::second", "datetime", "int", "The second."),
    function("time::unix", "datetime", "int", "The time in seconds since 1970."),
    function("time::wday", "datetime", "int", "The weekday, 1 for Monday."),
    function("time::week", "datetime", "int", "The week of the year."),
    function("time::year", "datetime", "int", "The year."),
    function("type::bool", "value", "bool", "The value as a boolean."),
    function("type::datetime", "value", "datetime", "The value as a datetime."),
    function("type::decimal", "value", "decimal", "The value as a decimal."),
    function("type::duration", "value", "duration", "The value as a duration."),
    function("type::field", "name", "any", "The field named, as a projection."),
    function("type::fields", "names", "array", "The fields named, as projections."),
    function("type::float", "value", "float", "The value as a float."),
    function("type::int", "value", "int", "The value as an integer."),
    function("type::number", "value", "number", "The value as a number."),
    function("type::point", "value", "point", "The value as a geometry point."),
    function("type::string", "value", "string", "The value as a string."),
    function("type::table", "name", "table", "A table from its name."),
    function(
        "type::thing",
        "table, id",
        "record",
        "A record id from a table and an id.",
    ),
    function("type::is::array", "value", "bool", "Whether the value is an array."),
    function("type::is::none", "value", "bool", "Whether the value is NONE."),
    function("type::is::null", "value", "bool", "Whether the value is NULL."),
    function("type::is::number", "value", "bool", "Whether the value is a number."),
    function("type::is::object", "value", "bool", "Whether the value is an object."),
    function(
        "type::is::record",
        "value, [table]",
        "bool",
        "Whether the value is a record id, of a table.",
    ),
    function("type::is::string", "value", "bool", "Whether the value is a string."),
    function(
        "vector::distance::euclidean",
        "vector1, vector2",
        "number",
        "The Euclidean distance of two vectors.",
    ),
    function(
        "vector::similarity::cosine",
        "vector1, vector2",
        "number",
        "The cosine similarity of two vectors.",
    ),
    function("not", "value", "bool", "The value negated."),
];

pub static SURREAL_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (FUNCTION, TokenType::Function),
        (VARIABLE, TokenType::Variable),
        (PARAMETER, TokenType::Parameter),
        (FIELD, TokenType::Property),
        (COLLECTION, TokenType::Class),
        (NAME, TokenType::Variable),
        (TYPE, TokenType::Type),
        (CONSTANT, TokenType::Keyword),
        (OPERATOR, TokenType::Operator),
        (REGEX, TokenType::Regexp),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::BLOCK_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, STMT, SUBQUERY, OBJECT, ARRAY],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn lex(text: &str) -> Vec<Lexeme> {
    let mut out = Vec::new();
    let mut i = 0;
    // Whether a value may start here, for `/regex/`.
    let mut value_next = true;
    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let (kind, len) = if matches!(c, ' ' | '\t' | '\r' | '\n') {
            (
                SyntaxKind::WHITESPACE,
                rest.find(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
                    .unwrap_or(rest.len()),
            )
        } else if rest.starts_with("--") || rest.starts_with("//") || c == '#' {
            (SyntaxKind::LINE_COMMENT, rest.find(['\n', '\r']).unwrap_or(rest.len()))
        } else if let Some(body) = rest.strip_prefix("/*") {
            match body.find("*/") {
                Some(at) => (SyntaxKind::BLOCK_COMMENT, at + 4),
                None => (SyntaxKind::UNTERMINATED, rest.len()),
            }
        } else if c == '\'' || c == '"' {
            quoted(rest, c, '\0', SyntaxKind::STRING)
        } else if "rdubsf".contains(c) && rest[1..].starts_with(['\'', '"']) {
            // A prefixed literal: r"person:x", d"2024-01-01", u"...".
            let quote = rest[1..].chars().next().unwrap_or('"');
            let (kind, len) = quoted(&rest[1..], quote, '\0', SyntaxKind::STRING);
            (kind, len + 1)
        } else if c == '`' {
            quoted(rest, '`', '\0', SyntaxKind::QUOTED_NAME)
        } else if c == '⟨' {
            quoted(rest, '⟨', '⟩', SyntaxKind::QUOTED_NAME)
        } else if c == '$' {
            let len = 1 + rest[1..].find(|c: char| !is_name_char(c)).unwrap_or(rest.len() - 1);
            (PARAMETER, len)
        } else if c.is_ascii_digit() {
            (SyntaxKind::NUMBER, number(rest))
        } else if c.is_ascii_alphabetic() || c == '_' {
            // A name, or a function's path `string::len`.
            let mut len = rest.find(|c: char| !is_name_char(c)).unwrap_or(rest.len());
            while rest[len..].starts_with("::")
                && rest[len + 2..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            {
                len += 2 + rest[len + 2..]
                    .find(|c: char| !is_name_char(c))
                    .unwrap_or(rest.len() - len - 2);
            }
            let called = rest[len..].trim_start_matches([' ', '\t']).starts_with('(');
            let word = &rest[..len];
            let kind = if called && (word.contains("::") || !is_reserved(word)) {
                FUNCTION
            } else {
                SyntaxKind::WORD
            };
            (kind, len)
        } else if c == '/'
            && value_next
            && let Some(len) = regex_len(rest)
        {
            (REGEX, len)
        } else if c == '(' || c == '[' || c == '{' {
            (SyntaxKind::OPEN_BRACKET, 1)
        } else if c == ')' || c == ']' || c == '}' {
            (SyntaxKind::CLOSE_BRACKET, 1)
        } else if c == ',' {
            (COMMA, 1)
        } else if c == ';' {
            (SEMICOLON, 1)
        } else if ["<->", "..="].iter().any(|op| rest.starts_with(op)) {
            (OPERATOR, 3)
        } else if [
            "->", "<-", "==", "!=", "?=", "*=", "!~", "?~", "*~", "<=", ">=", "&&", "||", "??", "?:", "..", "**", "+=",
            "-=", "@@", "::",
        ]
        .iter()
        .any(|op| rest.starts_with(op))
        {
            (OPERATOR, 2)
        } else if c == '=' {
            (ASSIGN, 1)
        } else {
            (OPERATOR, c.len_utf8())
        };
        if !kind.is_trivia() {
            // A value follows an operator, an opening bracket, a comma or a
            // keyword; not a value or a closing bracket.
            value_next = !matches!(
                kind,
                SyntaxKind::NUMBER
                    | SyntaxKind::STRING
                    | SyntaxKind::QUOTED_NAME
                    | PARAMETER
                    | SyntaxKind::CLOSE_BRACKET
                    | REGEX
            ) && !(kind == SyntaxKind::WORD && !is_keyword(&rest[..len]));
        }
        out.push(Lexeme { kind, len });
        i += len;
    }
    out
}

fn is_keyword(word: &str) -> bool {
    STATEMENTS
        .iter()
        .chain(SELECT_CLAUSES)
        .chain(WORD_OPERATORS)
        .any(|k| k.eq_ignore_ascii_case(word))
}

/// Words that may stand before `(` without calling: keywords, and the
/// words of clauses.
fn is_reserved(word: &str) -> bool {
    const OTHERS: &[&str] = &[
        "VALUE", "ONLY", "AS", "BY", "ALL", "AT", "THEN", "ELSE", "END", "ON", "SINCE", "TABLE", "NONE", "NULL",
        "TRUE", "FALSE",
    ];
    is_keyword(word) || OTHERS.iter().any(|k| k.eq_ignore_ascii_case(word))
}

/// A quoted string or name, a backslash escaping the next character.
fn quoted(rest: &str, open: char, close: char, kind: SyntaxKind) -> (SyntaxKind, usize) {
    let close = if close == '\0' { open } else { close };
    let mut chars = rest.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == close {
            return (kind, at + c.len_utf8());
        }
    }
    (SyntaxKind::UNTERMINATED, rest.len())
}

/// A number, with a duration's units or a type's suffix: `5s`, `1h30m`,
/// `1.5f`, `10dec`.
fn number(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    let mut j = 0;
    while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'_') {
        j += 1;
    }
    if j + 1 < bytes.len() && bytes[j] == b'.' && bytes[j + 1].is_ascii_digit() {
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
    }
    // Units and suffixes, and the parts of a duration such as `1h30m`.
    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || rest[j..].starts_with('µ')) {
        j += rest[j..].chars().next().map_or(1, char::len_utf8);
    }
    j.max(1)
}

/// The length of a `/regex/` at the start of `rest`, if one closes on the
/// line.
fn regex_len(rest: &str) -> Option<usize> {
    let mut escaped = false;
    for (at, c) in rest.char_indices().skip(1) {
        match c {
            '\n' | '\r' => return None,
            '\\' if !escaped => escaped = true,
            '/' if !escaped => return (at > 1).then_some(at + 1),
            _ => escaped = false,
        }
    }
    None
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

fn at_clause(p: &Parser<'_>) -> bool {
    p.at(SyntaxKind::WORD) && SELECT_CLAUSES.iter().any(|c| c.eq_ignore_ascii_case(p.current_text()))
}

fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lex(text);
    let mut p = Parser::new(text, &lexemes);
    let root = p.start();
    while !p.at_end() {
        if p.eat(SEMICOLON) {
            continue;
        }
        let before = p.current_text().as_ptr();
        statement(&mut p, 0);
        if !p.at_end() && !p.at(SEMICOLON) {
            p.recover(&[SEMICOLON], "expected `;` before the next statement");
        }
        // Never stop on a token no rule takes.
        if p.current_text().as_ptr() == before && !p.at_end() {
            p.err_and_bump("unexpected text");
        }
    }
    root.complete(&mut p, SyntaxKind::STATEMENT);
    p.finish()
}

/// One statement, to its `;`, a closing bracket or the end.
fn statement(p: &mut Parser<'_>, depth: usize) {
    let m = p.start();
    let word = p.current_text().to_ascii_uppercase();
    if !p.at(SyntaxKind::WORD) {
        // A bare value: `(SELECT ...)`, `$x`, `[1, 2]`.
        if !expression(p, depth) {
            p.err_and_bump("expected a statement such as SELECT");
        }
        m.complete(p, STMT);
        return;
    }
    match word.as_str() {
        "SELECT" => select(p, depth),
        "INFO" => {
            p.bump_as(KEYWORD);
            if at_word(p, "FOR") {
                p.bump_as(KEYWORD);
            } else {
                p.error("expected FOR");
            }
            let what = p.current_text().to_ascii_uppercase();
            match what.as_str() {
                "ROOT" | "NS" | "NAMESPACE" | "DB" | "DATABASE" | "KV" => p.bump_as(KEYWORD),
                "TABLE" | "TB" => {
                    p.bump_as(KEYWORD);
                    table_name(p);
                }
                "USER" => {
                    p.bump_as(KEYWORD);
                    name(p, "the user's name");
                    if at_word(p, "ON") {
                        p.bump_as(KEYWORD);
                        if p.at(SyntaxKind::WORD) {
                            p.bump_as(KEYWORD);
                        }
                    }
                }
                "INDEX" => {
                    p.bump_as(KEYWORD);
                    name(p, "the index's name");
                    if at_word(p, "ON") {
                        p.bump_as(KEYWORD);
                        if at_word(p, "TABLE") {
                            p.bump_as(KEYWORD);
                        }
                        table_name(p);
                    } else {
                        p.error("expected ON and the table");
                    }
                }
                _ => p.error("expected ROOT, NS, DB, TABLE, USER or INDEX"),
            }
            if at_word(p, "STRUCTURE") {
                p.bump_as(KEYWORD);
            }
        }
        "SHOW" => {
            p.bump_as(KEYWORD);
            for word in ["CHANGES", "FOR"] {
                if at_word(p, word) {
                    p.bump_as(KEYWORD);
                } else {
                    p.error(format!("expected {word}"));
                }
            }
            if at_word(p, "TABLE") {
                p.bump_as(KEYWORD);
                table_name(p);
            } else if at_word(p, "DATABASE") || at_word(p, "DB") {
                p.bump_as(KEYWORD);
            } else {
                p.error("expected TABLE or DATABASE");
            }
            if at_word(p, "SINCE") {
                p.bump_as(KEYWORD);
                expression(p, depth);
            } else {
                p.error("expected SINCE");
            }
            if at_word(p, "LIMIT") {
                p.bump_as(KEYWORD);
                expression(p, depth);
            }
        }
        "LET" => {
            p.bump_as(KEYWORD);
            binding(p);
            if at_text(p, OPERATOR, ":") {
                p.bump();
                kind_name(p);
            }
            if p.at(ASSIGN) {
                p.bump_as(OPERATOR);
            } else {
                p.error("expected `=`");
            }
            if !expression(p, depth) {
                p.error("expected the value after `=`");
            }
        }
        "RETURN" => {
            p.bump_as(KEYWORD);
            expression(p, depth);
        }
        _ => {
            // Any other statement: its words and values, to its end. A
            // `$name` after FOR or DEFINE PARAM is bound.
            p.bump_as(KEYWORD);
            let binds = word == "FOR" || word == "DEFINE" && at_word(p, "PARAM");
            if word == "DEFINE" && at_word(p, "PARAM") {
                p.bump_as(KEYWORD);
            }
            if binds && p.at(PARAMETER) {
                binding(p);
            }
            while !p.at_end() && !p.at(SEMICOLON) && !p.at(SyntaxKind::CLOSE_BRACKET) {
                if p.at(SyntaxKind::WORD)
                    && (is_keyword(p.current_text()) || p.current_text().chars().all(|c| c.is_ascii_uppercase()))
                {
                    p.bump_as(KEYWORD);
                } else if !expression(p, depth) {
                    p.bump();
                }
            }
        }
    }
    m.complete(p, STMT);
}

/// `$name` where it is bound.
fn binding(p: &mut Parser<'_>) {
    if p.at(PARAMETER) {
        let m = p.start();
        p.bump_as(VARIABLE);
        m.complete(p, BINDING);
    } else {
        p.error("expected a parameter such as $name");
    }
}

/// A table's name: a word or a quoted name.
fn table_name(p: &mut Parser<'_>) {
    if p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) {
        p.bump_as(COLLECTION);
    } else if p.at(PARAMETER) {
        p.bump();
    } else {
        p.error("expected a table's name");
    }
}

fn name(p: &mut Parser<'_>, what: &str) {
    if p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) {
        p.bump_as(NAME);
    } else {
        p.error(format!("expected {what}"));
    }
}

/// A type after `:` or in `<...>`: `int`, `option<string>`, `record<person>`.
fn kind_name(p: &mut Parser<'_>) {
    if !p.at(SyntaxKind::WORD) {
        p.error("expected a type");
        return;
    }
    p.bump_as(TYPE);
    if at_text(p, OPERATOR, "<") {
        p.bump();
        while !p.at_end() && !at_text(p, OPERATOR, ">") && !p.at(SEMICOLON) {
            if p.at(SyntaxKind::WORD) {
                p.bump_as(TYPE);
            } else {
                p.bump();
            }
        }
        if at_text(p, OPERATOR, ">") {
            p.bump();
        }
    }
}

fn select(p: &mut Parser<'_>, depth: usize) {
    p.bump_as(KEYWORD);
    if at_word(p, "VALUE") {
        p.bump_as(KEYWORD);
    }
    projections(p, depth);
    // The clauses, in any order the parser meets them.
    let mut from = false;
    while at_clause(p) {
        let c = p.start();
        let word = p.current_text().to_ascii_uppercase();
        p.bump_as(KEYWORD);
        match word.as_str() {
            "FROM" => {
                from = true;
                if at_word(p, "ONLY") {
                    p.bump_as(KEYWORD);
                }
                targets(p, depth);
            }
            "OMIT" | "FETCH" => list(p, depth),
            "WITH" => {
                if at_word(p, "NOINDEX") {
                    p.bump_as(KEYWORD);
                } else if at_word(p, "INDEX") {
                    p.bump_as(KEYWORD);
                    loop {
                        name(p, "an index's name");
                        if !p.eat(COMMA) {
                            break;
                        }
                    }
                } else {
                    p.error("expected INDEX or NOINDEX");
                }
            }
            "WHERE" => {
                if !expression(p, depth) {
                    p.error("expected a condition");
                }
            }
            "SPLIT" => {
                if at_word(p, "ON") {
                    p.bump_as(KEYWORD);
                }
                list(p, depth);
            }
            "GROUP" => {
                if at_word(p, "ALL") {
                    p.bump_as(KEYWORD);
                } else {
                    if at_word(p, "BY") {
                        p.bump_as(KEYWORD);
                    }
                    list(p, depth);
                }
            }
            "ORDER" => {
                if at_word(p, "BY") {
                    p.bump_as(KEYWORD);
                }
                loop {
                    if !expression(p, depth) {
                        p.error("expected what to order by");
                        break;
                    }
                    while ["COLLATE", "NUMERIC", "ASC", "DESC"].iter().any(|w| at_word(p, w)) {
                        p.bump_as(KEYWORD);
                    }
                    if !p.eat(COMMA) {
                        break;
                    }
                }
            }
            "LIMIT" | "START" => {
                if at_word(p, "BY") || at_word(p, "AT") {
                    p.bump_as(KEYWORD);
                }
                if !expression(p, depth) {
                    p.error("expected a number");
                }
            }
            "TIMEOUT" => {
                if !expression(p, depth) {
                    p.error("expected a duration such as 5s");
                }
            }
            "EXPLAIN" if at_word(p, "FULL") => {
                p.bump_as(KEYWORD);
            }
            _ => {}
        }
        c.complete(p, CLAUSE);
    }
    if !from {
        p.error("expected FROM and what to read");
    }
}

/// The fields after SELECT: `*`, or expressions with `AS name`.
fn projections(p: &mut Parser<'_>, depth: usize) {
    loop {
        if at_text(p, OPERATOR, "*") {
            p.bump();
        } else if !expression(p, depth) {
            p.error("expected the fields to select, or `*`");
            return;
        }
        if at_word(p, "AS") {
            p.bump_as(KEYWORD);
            if p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) {
                p.bump_as(FIELD);
            } else {
                p.error("expected the name after AS");
            }
        }
        if !p.eat(COMMA) {
            return;
        }
    }
}

/// What FROM reads: tables, records, parameters, subqueries.
fn targets(p: &mut Parser<'_>, depth: usize) {
    loop {
        if p.at(SyntaxKind::WORD) && !at_clause(p) || p.at(SyntaxKind::QUOTED_NAME) {
            target(p, depth);
        } else if !expression(p, depth) {
            p.error("expected a table, record or subquery");
            return;
        }
        if !p.eat(COMMA) {
            return;
        }
    }
}

/// A table or record id: `person`, `person:tobie`, `person:1..10`.
fn target(p: &mut Parser<'_>, depth: usize) {
    let m = p.start();
    p.bump_as(COLLECTION);
    if at_text(p, OPERATOR, ":") {
        p.bump();
        record_key(p, depth);
    }
    m.complete(p, EXPRESSION);
}

/// The id part of a record id: a word, number, quoted name, array, object
/// or call, maybe a range.
fn record_key(p: &mut Parser<'_>, depth: usize) {
    match p.current() {
        SyntaxKind::WORD | SyntaxKind::QUOTED_NAME => p.bump_as(NAME),
        SyntaxKind::NUMBER | SyntaxKind::STRING => p.bump(),
        FUNCTION => call(p, depth),
        SyntaxKind::OPEN_BRACKET => {
            operand(p, depth);
        }
        _ => {}
    }
    if at_text(p, OPERATOR, "..") || at_text(p, OPERATOR, "..=") {
        p.bump();
        match p.current() {
            SyntaxKind::WORD | SyntaxKind::QUOTED_NAME => p.bump_as(NAME),
            SyntaxKind::NUMBER | SyntaxKind::STRING => p.bump(),
            SyntaxKind::OPEN_BRACKET => {
                operand(p, depth);
            }
            _ => {}
        }
    }
}

/// Expressions separated by commas.
fn list(p: &mut Parser<'_>, depth: usize) {
    loop {
        if !expression(p, depth) {
            p.error("expected a field");
            return;
        }
        if !p.eat(COMMA) {
            return;
        }
    }
}

/// An expression: operands joined by operators and operator words.
fn expression(p: &mut Parser<'_>, depth: usize) -> bool {
    let m = p.start();
    if !operand(p, depth) {
        m.abandon(p);
        return false;
    }
    loop {
        if p.at(OPERATOR) && !matches!(p.current_text(), "->" | "<-" | "<->" | "." | ":") || p.at(ASSIGN) {
            // A lone `=` compares, as `==` does.
            p.bump_as(OPERATOR);
        } else if p.at(SyntaxKind::WORD) && WORD_OPERATORS.iter().any(|w| w.eq_ignore_ascii_case(p.current_text())) {
            p.bump_as(KEYWORD);
            // `IS NOT`, `NOT IN`: another word may follow.
            if p.at(SyntaxKind::WORD) && WORD_OPERATORS.iter().any(|w| w.eq_ignore_ascii_case(p.current_text())) {
                continue;
            }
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
    while (p.at(OPERATOR) && matches!(p.current_text(), "-" | "+" | "!")) || at_word(p, "NOT") {
        let kind = if p.at(OPERATOR) { OPERATOR } else { KEYWORD };
        p.bump_as(kind);
    }
    if depth >= MAX_DEPTH {
        return flat_operand(p);
    }
    match p.current() {
        SyntaxKind::NUMBER | SyntaxKind::STRING | SyntaxKind::UNTERMINATED | REGEX => p.bump(),
        PARAMETER => p.bump(),
        FUNCTION => call(p, depth),
        SyntaxKind::QUOTED_NAME => p.bump_as(FIELD),
        SyntaxKind::WORD => {
            let word = p.current_text();
            if ["true", "false", "null", "none"]
                .iter()
                .any(|c| c.eq_ignore_ascii_case(word))
            {
                p.bump_as(CONSTANT);
            } else if at_word(p, "IF") {
                if_else(p, depth);
            } else if at_clause(p)
                || at_word(p, "AS")
                || STATEMENTS.iter().any(|s| s.eq_ignore_ascii_case(word))
                || WORD_OPERATORS.iter().any(|w| w.eq_ignore_ascii_case(word))
            {
                // A statement, a clause or a word operator ends the value
                // before it: the word is not a field.
                return false;
            } else {
                p.bump_as(FIELD);
            }
        }
        SyntaxKind::OPEN_BRACKET => match p.current_text() {
            "(" => {
                let m = p.start();
                p.bump();
                if p.at(SyntaxKind::WORD) && STATEMENTS.iter().any(|s| s.eq_ignore_ascii_case(p.current_text())) {
                    statement(p, depth + 1);
                    close(p, ")");
                    m.complete(p, SUBQUERY);
                } else {
                    expression(p, depth + 1);
                    close(p, ")");
                    m.complete(p, SyntaxKind::GROUP);
                }
            }
            "[" => {
                let m = p.start();
                p.bump();
                while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) && !p.at(SEMICOLON) {
                    if !p.eat(COMMA) && !expression(p, depth + 1) {
                        p.err_and_bump("expected a value in the array");
                    }
                }
                close(p, "]");
                m.complete(p, ARRAY);
            }
            _ => object(p, depth),
        },
        OPERATOR if p.current_text() == "<" && p.nth(1) == SyntaxKind::WORD => {
            // A cast: `<int> value`, `<record<person>> value`.
            p.bump();
            kind_name(p);
            if at_text(p, OPERATOR, ">") {
                p.bump();
            } else {
                p.error("expected `>` after the type");
            }
            if !operand(p, depth + 1) {
                p.error("expected the value to cast");
            }
            return true;
        }
        OPERATOR if matches!(p.current_text(), "->" | "<-" | "<->") => {
            // A graph path from the record at hand: `->knows->person`.
        }
        OPERATOR if p.current_text() == "|" => {
            // A closure `|$a, $b| expression`.
            p.bump();
            while p.at(PARAMETER) || p.at(COMMA) || at_text(p, OPERATOR, ":") || p.at(SyntaxKind::WORD) {
                if p.at(PARAMETER) {
                    binding(p);
                } else if p.at(SyntaxKind::WORD) {
                    p.bump_as(TYPE);
                } else {
                    p.bump();
                }
            }
            if at_text(p, OPERATOR, "|") {
                p.bump();
            } else {
                p.error("expected `|` after the closure's parameters");
            }
            if !expression(p, depth + 1) {
                p.error("expected the closure's body");
            }
            return true;
        }
        _ => return false,
    }
    postfix(p, depth);
    true
}

/// `.field`, `[index]`, `.*`, `->edge->table` and `<-edge<-table` after an
/// operand, or alone at a graph path's start.
fn postfix(p: &mut Parser<'_>, depth: usize) {
    loop {
        if at_text(p, OPERATOR, ".") {
            p.bump();
            match p.current() {
                SyntaxKind::WORD | SyntaxKind::QUOTED_NAME => p.bump_as(FIELD),
                FUNCTION => call(p, depth),
                OPERATOR if matches!(p.current_text(), "*" | "@") => p.bump(),
                SyntaxKind::OPEN_BRACKET if p.current_text() == "{" => object(p, depth),
                _ => {
                    p.error("expected a field after `.`");
                    return;
                }
            }
        } else if at_text(p, OPERATOR, ":") {
            // `person:tobie`: the word before was a table.
            p.bump();
            record_key(p, depth);
        } else if p.at(OPERATOR) && matches!(p.current_text(), "->" | "<-" | "<->") {
            p.bump();
            match p.current() {
                SyntaxKind::WORD | SyntaxKind::QUOTED_NAME => p.bump_as(COLLECTION),
                OPERATOR if p.current_text() == "?" => p.bump(),
                SyntaxKind::OPEN_BRACKET if p.current_text() == "(" => {
                    // `->(knows WHERE since > 2020)->person`
                    let m = p.start();
                    p.bump();
                    while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) && !p.at(SEMICOLON) {
                        if p.at(SyntaxKind::WORD) && !at_clause(p) && !is_keyword(p.current_text()) {
                            p.bump_as(COLLECTION);
                        } else if at_clause(p) || p.at(SyntaxKind::WORD) {
                            p.bump_as(KEYWORD);
                            expression(p, depth + 1);
                        } else if !p.eat(COMMA) && !expression(p, depth + 1) {
                            p.err_and_bump("unexpected text in a graph step");
                        }
                    }
                    close(p, ")");
                    m.complete(p, SyntaxKind::GROUP);
                }
                _ => {
                    p.error("expected an edge or table after the arrow");
                    return;
                }
            }
        } else if at_text(p, SyntaxKind::OPEN_BRACKET, "[") {
            let m = p.start();
            p.bump();
            while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) && !p.at(SEMICOLON) {
                if at_word(p, "WHERE") {
                    p.bump_as(KEYWORD);
                    continue;
                }
                if !p.eat(COMMA) && !expression(p, depth + 1) {
                    p.bump();
                }
            }
            close(p, "]");
            m.complete(p, ARRAY);
        } else {
            return;
        }
    }
}

fn call(p: &mut Parser<'_>, depth: usize) {
    let m = p.start();
    p.bump_as(FUNCTION);
    let a = p.start();
    p.bump();
    while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) && !p.at(SEMICOLON) {
        if !p.eat(COMMA) && !expression(p, depth + 1) {
            p.err_and_bump("unexpected text in a function's arguments");
        }
    }
    close(p, ")");
    a.complete(p, ARGUMENTS);
    m.complete(p, CALL);
}

/// `{ key: value, ... }`, or a block of statements.
fn object(p: &mut Parser<'_>, depth: usize) {
    let m = p.start();
    p.bump();
    while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) {
        if p.eat(COMMA) || p.eat(SEMICOLON) {
            continue;
        }
        let keyed = matches!(
            p.current(),
            SyntaxKind::WORD | SyntaxKind::QUOTED_NAME | SyntaxKind::STRING | SyntaxKind::NUMBER
        ) && p.nth(1) == OPERATOR;
        if keyed {
            p.bump_as(FIELD);
            if at_text(p, OPERATOR, ":") {
                p.bump();
            }
            if !expression(p, depth + 1) {
                p.error("expected the value");
            }
        } else if p.at(SyntaxKind::WORD) && STATEMENTS.iter().any(|s| s.eq_ignore_ascii_case(p.current_text())) {
            statement(p, depth + 1);
        } else if !expression(p, depth + 1) {
            p.err_and_bump("expected a key and a value");
        }
    }
    close(p, "}");
    m.complete(p, OBJECT);
}

/// `IF condition THEN value [ELSE IF ...] [ELSE value] END`, or with
/// braces.
fn if_else(p: &mut Parser<'_>, depth: usize) {
    let m = p.start();
    p.bump_as(KEYWORD);
    loop {
        expression(p, depth + 1);
        if at_word(p, "THEN") {
            p.bump_as(KEYWORD);
        }
        expression(p, depth + 1);
        if at_word(p, "ELSE") {
            p.bump_as(KEYWORD);
            if at_word(p, "IF") {
                p.bump_as(KEYWORD);
                continue;
            }
            expression(p, depth + 1);
        }
        break;
    }
    if at_word(p, "END") {
        p.bump_as(KEYWORD);
    }
    m.complete(p, EXPRESSION);
}

fn close(p: &mut Parser<'_>, bracket: &str) {
    if at_text(p, SyntaxKind::CLOSE_BRACKET, bracket) {
        p.bump();
    } else {
        p.error(format!("expected `{bracket}`"));
    }
}

/// An operand past the nesting cap: one token, or brackets read flat.
fn flat_operand(p: &mut Parser<'_>) -> bool {
    if !p.at(SyntaxKind::OPEN_BRACKET) {
        if p.at_end() || p.at(SyntaxKind::CLOSE_BRACKET) || p.at(COMMA) || p.at(SEMICOLON) {
            return false;
        }
        p.bump();
        return true;
    }
    let mut depth = 0usize;
    while !p.at_end() {
        match p.current() {
            SyntaxKind::OPEN_BRACKET => depth += 1,
            SyntaxKind::CLOSE_BRACKET => {
                depth -= 1;
                if depth == 0 {
                    p.bump();
                    return true;
                }
            }
            _ => {}
        }
        p.bump();
    }
    true
}

// ---------------------------------------------------------------------------
// Parameters
// ---------------------------------------------------------------------------

/// The parameters of a document, bound by each `LET` from there on
/// within its statement. gridpnt runs one statement at a time (and the
/// read-only check refuses `LET`), so a `LET` in another statement sets
/// nothing for this one.
#[derive(Debug, Default)]
struct Parameters {
    bindings: Bindings,
    /// Each LET (or other binding) by binding index: its SurrealQL
    /// statement's first line.
    origins: HashMap<usize, String>,
    /// Parameters used with no binding before them, by name.
    unbound: Vec<(Range<usize>, String)>,
}

fn parameters(q: &Query<'_>) -> Parameters {
    let mut out = Parameters::default();
    // Each LET's scope, numbered up from 0.
    let mut next = 0;
    for (index, statement) in q.analysis.statements.iter().enumerate() {
        // The names no LET binds are one scope of the statement's own,
        // numbered down from the top so that they never meet a LET's.
        let unbound = usize::MAX - index;
        // The binding each name has now, by its scope number.
        let mut current: HashMap<String, usize> = HashMap::new();
        // Bindings come into force after the SurrealQL statement that
        // makes them.
        let mut pending: Vec<(String, Range<usize>, String)> = Vec::new();
        walk(
            &statement.tree,
            statement.range.start,
            &mut |kind, name, range, origin| match kind {
                Use::Binding => pending.push((name.to_string(), range, origin.to_string())),
                Use::Reference => {
                    let scope = current.get(name).copied();
                    match scope {
                        Some(scope) => out.bindings.add(scope, name, range, false),
                        None => {
                            out.bindings.add(unbound, name, range.clone(), false);
                            out.unbound.push((range, name.to_string()));
                        }
                    }
                }
                Use::StatementEnd => {
                    for (name, range, origin) in pending.drain(..) {
                        out.bindings.add(next, &name, range, true);
                        out.origins.insert(out.bindings.list.len() - 1, origin);
                        current.insert(name, next);
                        next += 1;
                    }
                }
            },
        );
    }
    out.bindings.fix(|name| {
        SYSTEM_PARAMETERS
            .iter()
            .any(|(system, _)| system.eq_ignore_ascii_case(name))
    });
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Binding,
    Reference,
    StatementEnd,
}

/// Every `$name` in a tree, in order, and the end of each statement.
fn walk(tree: &Node, start: usize, each: &mut impl FnMut(Use, &str, Range<usize>, &str)) {
    for (at, child) in toolkit::children(tree, start) {
        match child {
            Element::Node(stmt) if stmt.kind == STMT => {
                let origin = features::first_line(&stmt.text());
                walk_stmt(stmt, at, &origin, each, 0);
                each(Use::StatementEnd, "", at..at, "");
            }
            Element::Node(other) => walk(other, at, each),
            Element::Token(_) => {}
        }
    }
}

fn walk_stmt(
    node: &Node,
    start: usize,
    origin: &str,
    each: &mut impl FnMut(Use, &str, Range<usize>, &str),
    depth: usize,
) {
    if depth > MAX_DEPTH * 4 {
        return;
    }
    for (at, child) in toolkit::children(node, start) {
        match child {
            Element::Node(inner) if inner.kind == BINDING => {
                for token in toolkit::significant(inner, at) {
                    each(
                        Use::Binding,
                        &token.item.text[1..],
                        toolkit::token_range(&token),
                        origin,
                    );
                }
            }
            Element::Node(inner) => walk_stmt(inner, at, origin, each, depth + 1),
            Element::Token(token) if (token.kind == PARAMETER || token.kind == VARIABLE) && token.len() > 1 => {
                each(Use::Reference, &token.text[1..], at..at + token.len(), origin);
            }
            Element::Token(_) => {}
        }
    }
}

// ---------------------------------------------------------------------------
// The service
// ---------------------------------------------------------------------------

/// What a word being completed is made of: a name, with a parameter's
/// `$` and the `::` of a function's namespace.
fn completes(c: char) -> bool {
    is_name_char(c) || c == '$' || c == ':'
}

pub struct SurrealService;

/// The tables the SELECT around `at` reads.
fn tables_read(stmt: &Node, start: usize) -> Vec<String> {
    let mut out = Vec::new();
    for at in stmt.nodes(start) {
        if at.item.kind != CLAUSE {
            continue;
        }
        let tokens = toolkit::significant(at.item, at.start);
        if !tokens.first().is_some_and(|t| t.item.text.eq_ignore_ascii_case("FROM")) {
            continue;
        }
        for token in tokens.iter().skip(1) {
            if token.item.kind == COLLECTION {
                out.push(token.item.text.trim_matches(['`', '⟨', '⟩']).to_string());
            }
        }
    }
    out
}

/// The innermost STMT around `rel` in a statement's tree, with its start.
fn stmt_at(tree: &Node, rel: usize) -> Option<crate::lsp::syntax::At<'_, Node>> {
    let cover = tree.covering(rel.min(tree.len()), Bias::Left)?;
    cover.ancestor(STMT)
}

impl LanguageService for SurrealService {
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
        &SURREAL_KINDS
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        Some(toolkit::typed_range(q.text(), at, completes))
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        let (prefix_start, prefix) = toolkit::typed_prefix(q.text(), at, completes);
        let mut out = Vec::new();
        let Some((statement, _)) = statement_at(q, at) else {
            out.extend(keyword_items(READS, prefix, "statement", 0));
            return completion_list(out);
        };
        // Parameters: those bound before the cursor in its statement, and
        // SurrealDB's own.
        if let Some(typed) = prefix.strip_prefix('$') {
            let parameters = parameters(q);
            let mut seen: Vec<String> = Vec::new();
            for (index, binding) in parameters.bindings.list.iter().enumerate() {
                let defined_before = binding
                    .occurrences
                    .iter()
                    .any(|o| o.definition && statement.range.start <= o.range.start && o.range.end <= prefix_start);
                if defined_before
                    && !seen.contains(&binding.name)
                    && toolkit::starts_with_ignore_case(&binding.name, typed)
                {
                    seen.push(binding.name.clone());
                    out.push(Completion {
                        label: format!("${}", binding.name),
                        kind: CompletionKind::Variable,
                        detail: parameters.origins.get(&index).cloned().unwrap_or_default(),
                        filter_text: None,
                        rank: 0,
                        snippet: None,
                    });
                }
            }
            for (name, summary) in SYSTEM_PARAMETERS {
                if toolkit::starts_with_ignore_case(name, typed) {
                    out.push(Completion {
                        label: format!("${name}"),
                        kind: CompletionKind::Variable,
                        detail: summary.to_string(),
                        filter_text: None,
                        rank: 1,
                        snippet: None,
                    });
                }
            }
            return completion_list(out);
        }
        // Functions of a namespace: `string::`.
        if prefix.contains("::") {
            toolkit::function_items(FUNCTIONS, prefix, 0, toolkit::paren_follows(q.text(), at), &mut out);
            return completion_list(out);
        }
        let rel = prefix_start - statement.range.start;
        let tokens: Vec<(SyntaxKind, String)> = toolkit::significant(&statement.tree, 0)
            .into_iter()
            .filter(|t| t.start + t.item.len() <= rel)
            .map(|t| (t.item.kind, t.item.text.to_ascii_uppercase()))
            .collect();
        // The tokens of this statement only: after its last `;`.
        let from = tokens.iter().rposition(|(k, _)| *k == SEMICOLON).map_or(0, |i| i + 1);
        let tokens = &tokens[from..];
        let last = tokens.last().cloned();
        let stmt = stmt_at(&statement.tree, rel);
        let tables: Vec<String> = stmt.map(|s| tables_read(s.item, s.start)).unwrap_or_default();
        let fields = |out: &mut Vec<Completion>, rank: u8| {
            for table in &tables {
                for field in q.catalog.children(std::slice::from_ref(table), Fetch::Always) {
                    if field.kind == NodeKind::Column {
                        out.extend(toolkit::name_item(
                            &field.name,
                            CompletionKind::Field,
                            &format!("{} (`{table}`)", toolkit::node_detail(&field)),
                            prefix,
                            rank,
                        ));
                    }
                }
            }
        };
        let mut more = false;
        let first = tokens.first().map(|(_, t)| t.clone()).unwrap_or_default();
        let clause = tokens
            .iter()
            .rev()
            .find(|(k, t)| *k == KEYWORD && SELECT_CLAUSES.contains(&t.as_str()))
            .map(|(_, t)| t.clone());
        match (first.as_str(), last) {
            (_, None) => out.extend(keyword_items(READS, prefix, "statement", 0)),
            ("INFO", Some((_, word))) if word == "FOR" => {
                out.extend(keyword_items(
                    &["ROOT", "NS", "DB", "TABLE", "USER", "INDEX"],
                    prefix,
                    "INFO FOR",
                    0,
                ));
            }
            ("INFO" | "SHOW", Some((_, word))) if word == "TABLE" => {
                more |= toolkit::listing_items(q.catalog, &[], Fetch::Always, prefix, 0, &mut out);
            }
            ("SHOW", Some((_, word))) if word == "FOR" => {
                out.extend(keyword_items(&["TABLE", "DATABASE"], prefix, "SHOW CHANGES FOR", 0))
            }
            ("SHOW", Some((COLLECTION, _))) => out.extend(keyword_items(&["SINCE"], prefix, "keyword", 0)),
            (_, Some((OPERATOR, op))) if op == "->" || op == "<-" || op == "<->" => {
                more |= toolkit::listing_items(q.catalog, &[], Fetch::Always, prefix, 0, &mut out);
            }
            ("SELECT", Some((KEYWORD, word))) if word == "FROM" || word == "ONLY" => {
                more |= toolkit::listing_items(q.catalog, &[], Fetch::Always, prefix, 0, &mut out);
                if word == "FROM" {
                    out.extend(keyword_items(&["ONLY"], prefix, "keyword", 1));
                }
            }
            ("SELECT", Some((kind, _))) if clause.as_deref() == Some("FROM") && ends_value(kind) => {
                out.extend(keyword_items(
                    &[
                        "WHERE",
                        "SPLIT",
                        "GROUP BY",
                        "GROUP ALL",
                        "ORDER BY",
                        "LIMIT",
                        "START",
                        "FETCH",
                        "TIMEOUT",
                        "PARALLEL",
                        "EXPLAIN",
                    ],
                    prefix,
                    "clause",
                    0,
                ));
            }
            ("SELECT", Some((kind, _))) if ends_value(kind) && clause.is_none() => {
                out.extend(keyword_items(&["FROM", "AS", "OMIT"], prefix, "keyword", 0));
            }
            ("SELECT", Some((kind, _))) if ends_value(kind) => {
                let mut words = vec!["AND", "OR", "IS", "CONTAINS", "INSIDE", "IN"];
                match clause.as_deref() {
                    Some("ORDER") => words.extend(["ASC", "DESC", "COLLATE", "NUMERIC"]),
                    Some("WHERE") | Some("GROUP") | Some("SPLIT") | Some("START") | Some("LIMIT") => {
                        words.extend(["ORDER BY", "LIMIT", "START", "FETCH", "GROUP BY", "SPLIT"])
                    }
                    _ => {}
                }
                out.extend(keyword_items(&words, prefix, "keyword", 1));
            }
            _ => {
                // A value starts here.
                fields(&mut out, 0);
                toolkit::function_items(FUNCTIONS, prefix, 2, toolkit::paren_follows(q.text(), at), &mut out);
                if tokens.len() == 1 && first == "SELECT" {
                    out.extend(keyword_items(&["VALUE"], prefix, "keyword", 1));
                }
                if !prefix.is_empty() {
                    out.extend(keyword_items(
                        &["true", "false", "NONE", "NULL", "NOT"],
                        prefix,
                        "keyword",
                        3,
                    ));
                }
            }
        }
        let mut list = completion_list(out);
        list.incomplete |= more;
        list
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        if let Some(f) = find_function(FUNCTIONS, label) {
            return Some(f.card("surql"));
        }
        if let Some(name) = label.strip_prefix('$')
            && let Some((_, summary)) = SYSTEM_PARAMETERS.iter().find(|(n, _)| *n == name)
        {
            return Some(summary.to_string());
        }
        keyword_doc(label.split(' ').next().unwrap_or(label)).map(str::to_string)
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        let (statement, rel) = statement_at(q, at)?;
        let cover = statement.tree.covering(rel.min(statement.tree.len()), Bias::Right)?;
        let token = cover.token.item;
        let range = statement.range.start + cover.token.start..statement.range.start + cover.token.start + token.len();
        let markdown = match token.kind {
            KEYWORD => keyword_doc(&token.text)?.to_string(),
            FUNCTION => find_function(FUNCTIONS, &token.text)?.card("surql"),
            PARAMETER | VARIABLE => {
                let name = &token.text[1..];
                if let Some((_, summary)) = SYSTEM_PARAMETERS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
                    format!("**parameter** `${name}` — SurrealDB's own: {summary}")
                } else {
                    let parameters = parameters(q);
                    let (binding, _) = parameters.bindings.at(range.start)?;
                    let index = parameters.bindings.list.iter().position(|b| std::ptr::eq(b, binding))?;
                    match binding.occurrences.iter().find(|o| o.definition) {
                        Some(def) => {
                            let line = q.document.lines.line_of(def.range.start) + 1;
                            let origin = parameters.origins.get(&index).cloned().unwrap_or_default();
                            format!("**parameter** `${name}` — `{origin}` (line {line})")
                        }
                        None => {
                            format!(
                                "**parameter** `${name}` — no LET sets it before here in this statement; SurrealDB reads it as NONE"
                            )
                        }
                    }
                }
            }
            COLLECTION => {
                let name = token.text.trim_matches(['`', '⟨', '⟩']);
                let node = toolkit::top_node(q.catalog, name)?;
                let fields = q.catalog.children(std::slice::from_ref(&node.name), Fetch::Always);
                toolkit::catalog_card("table", &node, &fields, ("field", "fields"))
            }
            FIELD => {
                let stmt = stmt_at(&statement.tree, rel)?;
                let tables = tables_read(stmt.item, stmt.start);
                let name = token.text.trim_matches('`');
                tables.iter().find_map(|table| {
                    let field = q
                        .catalog
                        .children(std::slice::from_ref(table), Fetch::Always)
                        .into_iter()
                        .find(|f| f.name == name)?;
                    Some(format!(
                        "**field** `{}` — {} (`{table}`)",
                        field.name,
                        toolkit::node_detail(&field)
                    ))
                })?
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
        let parameters = parameters(q);
        let bound = parameters
            .bindings
            .at(at)
            .is_some_and(|(b, _)| b.occurrences.iter().any(|o| o.definition));
        if bound {
            parameters.bindings.definition(at)
        } else {
            Vec::new()
        }
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        parameters(q).bindings.references(at, include_declaration)
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        parameters(q).bindings.highlights(at)
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        parameters(q).bindings.prepare_rename(at)
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        let name = new_name.trim().trim_start_matches('$');
        if name.is_empty() || !name.chars().all(is_name_char) {
            return Err(format!("`${name}` is not a parameter name"));
        }
        if SYSTEM_PARAMETERS
            .iter()
            .any(|(system, _)| system.eq_ignore_ascii_case(name))
        {
            return Err(format!("`${name}` is SurrealDB's own parameter"));
        }
        parameters(q).bindings.rename(at, q.text(), |_| Ok(format!("${name}")))
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = syntax_errors(q);
        let parameters = parameters(q);
        for (range, name) in &parameters.unbound {
            if SYSTEM_PARAMETERS
                .iter()
                .any(|(system, _)| system.eq_ignore_ascii_case(name))
            {
                continue;
            }
            out.push(Diagnostic {
                range: range.clone(),
                severity: Severity::Hint,
                message: format!("no LET sets `${name}` before here in this statement; SurrealDB reads it as NONE"),
                code: Some("unset-parameter".into()),
            });
        }
        if let Some(tables) = q.catalog.complete(&[]).map(NameIndex::of) {
            for statement in &q.analysis.statements {
                for token in toolkit::significant(&statement.tree, statement.range.start) {
                    if token.item.kind != COLLECTION {
                        continue;
                    }
                    let name = token.item.text.trim_matches(['`', '⟨', '⟩']);
                    if tables.get(name).is_none() {
                        out.push(unknown(
                            toolkit::token_range(&token),
                            format!("no table called `{name}` in the cached catalog"),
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
        let Some(cover) = statement.tree.covering(rel.min(statement.tree.len()), Bias::Left) else {
            return Vec::new();
        };
        let token = cover.token.item;
        let at = statement.range.start + cover.token.start..statement.range.start + cover.token.start + token.len();
        let replace = |title: String, new_text: String| CodeAction {
            title,
            kind: "quickfix",
            edits: vec![Edit {
                range: at.clone(),
                new_text,
            }],
            command: None,
        };
        let mut out = Vec::new();
        match token.kind {
            COLLECTION => {
                if let Some(tables) = q.catalog.complete(&[])
                    && !tables.iter().any(|t| t.name == *token.text)
                    && let Some(near) = closest(&token.text, tables.iter().map(|t| t.name.as_str()))
                {
                    out.push(replace(words::change_to(near), near.to_string()));
                }
            }
            FUNCTION if find_function(FUNCTIONS, &token.text).is_none() => {
                if let Some(near) = closest(&token.text, FUNCTIONS.iter().map(|f| f.name)) {
                    out.push(replace(words::change_to(near), near.to_string()));
                }
            }
            _ => {}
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

    /// Each statement, with its SurrealQL statements and the parameters
    /// LET binds.
    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        let mut symbols = features::symbols(&q.analysis.tree, q.text(), &SURREAL_KINDS);
        for (symbol, statement) in symbols.iter_mut().zip(&q.analysis.statements) {
            let stmts: Vec<_> = toolkit::children(&statement.tree, statement.range.start)
                .filter_map(|(at, child)| match child {
                    Element::Node(node) if node.kind == STMT => Some((at, node)),
                    _ => None,
                })
                .collect();
            if stmts.len() < 2 {
                continue;
            }
            for (at, stmt) in stmts {
                let tokens = toolkit::significant(stmt, at);
                let Some(first) = tokens.first() else { continue };
                let last = tokens.last().map_or(first.start, |t| t.start + t.item.len());
                symbol.children.push(Symbol {
                    name: features::first_line(&q.text()[first.start..last]),
                    detail: String::new(),
                    kind: SymbolKind::Function,
                    range: first.start..last,
                    selection: toolkit::token_range(first),
                    children: Vec::new(),
                });
            }
        }
        symbols
    }
}

/// Whether a token ends a value, so a clause or an operator follows.
fn ends_value(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        FIELD
            | COLLECTION
            | NAME
            | PARAMETER
            | VARIABLE
            | CONSTANT
            | SyntaxKind::NUMBER
            | SyntaxKind::STRING
            | SyntaxKind::CLOSE_BRACKET
    )
}

/// A statement laid out one clause a line, and each SurrealQL statement
/// of a block on lines of its own.
fn format_statement(tree: &Node) -> String {
    let pieces = toolkit::pieces(tree);
    let mut printer = toolkit::Printer::new();
    let mut depth = 0usize;
    let mut previous: Option<toolkit::Piece<'_>> = None;
    let mut earlier: Option<toolkit::Piece<'_>> = None;
    let mut after_comment = false;
    for piece in &pieces {
        if piece.kind.is_comment() {
            if piece.broken && !printer.is_empty() {
                printer.line();
            } else {
                printer.stay();
            }
            printer.token(piece.kind, piece.text);
            after_comment = true;
            continue;
        }
        let upper = piece.text.to_ascii_uppercase();
        let clause = piece.kind == KEYWORD && depth == 0 && SELECT_CLAUSES.contains(&upper.as_str())
            // `WITH INDEX` starts a line; other uses of WITH do not occur
            // in a read.
            && !(upper == "FROM" && previous.is_some_and(|p| p.text.eq_ignore_ascii_case("SHOW")));
        let new_statement = previous.is_some_and(|p| p.kind == SEMICOLON) && depth == 0;
        if clause || new_statement {
            printer.set_indent(0);
            printer.line();
        } else if let Some(before) = previous
            && !after_comment
        {
            if glued(earlier.as_ref(), &before, piece) {
                printer.glue();
            } else {
                printer.space();
            }
        }
        after_comment = false;
        match piece.kind {
            SyntaxKind::OPEN_BRACKET => depth += 1,
            SyntaxKind::CLOSE_BRACKET => depth = depth.saturating_sub(1),
            _ => {}
        }
        printer.token(piece.kind, piece.text);
        printer.set_indent(1);
        (earlier, previous) = (previous, Some(*piece));
    }
    printer.finish()
}

/// Whether two tokens go together with no space between them; `earlier`
/// is the token before `before`, which says whether a sign is unary.
fn glued(earlier: Option<&toolkit::Piece<'_>>, before: &toolkit::Piece<'_>, piece: &toolkit::Piece<'_>) -> bool {
    let call = before.kind == FUNCTION && piece.text == "(";
    let opens = matches!(before.text, "(" | "[");
    let closes = matches!(piece.text, ")" | "]");
    let comma = piece.kind == COMMA || piece.kind == SEMICOLON;
    let member = before.text == "." || piece.text == "." || piece.text == "[" && !piece.spaced;
    // A graph path: `->knows->person`, and `person->knows` when written so.
    let value = matches!(
        before.kind,
        FIELD | COLLECTION | NAME | PARAMETER | VARIABLE | SyntaxKind::CLOSE_BRACKET
    );
    let arrow = matches!(before.text, "->" | "<-" | "<->")
        || matches!(piece.text, "->" | "<-" | "<->") && value && !piece.spaced;
    // A record id and a range keep their parts together, a cast its type.
    let record = matches!(before.text, ":" | ".." | "..=") && !piece.spaced
        || matches!(piece.text, ":" | ".." | "..=") && !piece.spaced;
    let cast = before.text == "<" && piece.kind == TYPE || before.kind == TYPE && piece.text == ">";
    let unary = matches!(before.text, "-" | "+" | "!")
        && earlier.is_none_or(|e| {
            matches!(
                e.kind,
                OPERATOR | KEYWORD | COMMA | SEMICOLON | ASSIGN | SyntaxKind::OPEN_BRACKET
            )
        });
    call || opens || closes || comma || member || arrow || record || cast || unary
}

#[cfg(test)]
mod tests {
    use super::super::toolkit::fixture::{Fixture, Listing};
    use super::*;
    use crate::guard;

    const PEOPLE: &[Listing<'static>] = &[
        (
            &[],
            &[
                ("person", NodeKind::Table, "schemafull"),
                ("article", NodeKind::Table, "schemaless"),
                ("knows", NodeKind::Table, "schemaless"),
            ],
        ),
        (
            &["person"],
            &[
                ("id", NodeKind::Column, "record"),
                ("name", NodeKind::Column, "string"),
                ("age", NodeKind::Column, "int"),
            ],
        ),
    ];

    const READS_CORPUS: &[&str] = &[
        "SELECT * FROM person",
        "select name, age FROM person WHERE age > 18 ORDER BY age DESC LIMIT 10 START 5",
        "SELECT * FROM person:tobie",
        "SELECT * FROM person:⟨tobie smith⟩",
        "SELECT * FROM `odd table`",
        "SELECT ->knows->person.name AS friends FROM person:tobie",
        "SELECT *, <-wrote<-author AS authors FROM article",
        "SELECT count() AS n, math::mean(age) FROM person GROUP ALL",
        "SELECT * FROM person WHERE name = 'CREATE person; DELETE person' AND note = \"UPDATE x\"",
        "SELECT * FROM person WHERE created > d\"2024-01-01T00:00:00Z\" AND id = r\"person:x\"",
        "SELECT * FROM person WHERE tags CONTAINSANY ['a', 'b'] AND string::len(name) > 3",
        "SELECT * FROM person WHERE age > $min FETCH friends TIMEOUT 5s",
        "SELECT `update`, `delete` FROM person",
        "SELECT meta.update, meta.delete, file.put FROM person",
        "SELECT name.len(), tags.join(', '), name.uppercase() FROM person",
        "SELECT VALUE object::keys(meta) FROM person",
        "SELECT * FROM person WHERE name = /^A.*/",
        "SELECT count() / 2 AS half FROM person WHERE path = 'a/b'",
        "SELECT age / 2 AS half FROM person",
        "INFO FOR DB",
        "INFO FOR TABLE person",
        "SHOW CHANGES FOR TABLE person SINCE 1",
        "SELECT *\nFROM person\n\tWHERE age > 1\r\n",
        "SELECT name, age, ->knows->person.name AS friends\nFROM person\nWHERE age >= 18\nORDER BY age DESC\nLIMIT 20",
        "SELECT * FROM person WHERE <int> age > 1 AND (SELECT VALUE name FROM article LIMIT 1) != NONE SPLIT tags GROUP BY city",
        "LET $min = 18;\nSELECT * FROM person WHERE age > $min",
        "SELECT * FROM person:1..10 WITH INDEX ft_name WHERE name @@ 'x' PARALLEL EXPLAIN FULL",
    ];

    #[test]
    fn the_guards_reads_parse_without_errors() {
        for text in READS_CORPUS {
            let (tree, errors) = parse(text);
            assert!(errors.is_empty(), "{text}: {errors:?}");
            assert_eq!(tree.text(), *text);
        }
        // The guard allows the reads among them.
        for text in &READS_CORPUS[..23] {
            assert!(
                guard::classify_in(QueryLanguage::SurrealQl, text).allowed_read_only(),
                "{text}"
            );
        }
        let (_, errors) = parse("SELECT name person");
        assert_eq!(errors[0].message, "expected FROM and what to read");
        let (_, errors) = parse("SELECT * FROM person WHERE (age > 1");
        assert_eq!(errors[0].message, "expected `)`");
    }

    #[test]
    fn tables_fields_and_functions_complete_by_place() {
        assert_eq!(Fixture::new("surrealql", "sel‸").labels(), ["select"]);
        let f = Fixture::with_catalog("surrealql", "SELECT * FROM pe‸", PEOPLE);
        assert_eq!(f.labels(), ["person"]);
        // The fields of the tables FROM names, even when FROM comes after.
        let f = Fixture::with_catalog("surrealql", "SELECT na‸ FROM person", PEOPLE);
        assert_eq!(f.labels()[0], "name");
        let f = Fixture::with_catalog("surrealql", "SELECT * FROM person WHERE a‸", PEOPLE);
        assert_eq!(f.labels()[0], "age");
        let f = Fixture::with_catalog("surrealql", "SELECT * FROM person ‸", PEOPLE);
        assert!(f.offers("WHERE") && f.offers("ORDER BY") && f.offers("FETCH"));
        let f = Fixture::new("surrealql", "SELECT string::up‸");
        assert_eq!(f.labels(), ["string::uppercase"]);
        let f = Fixture::with_catalog("surrealql", "INFO FOR TABLE ‸", PEOPLE);
        assert_eq!(f.labels(), ["article", "knows", "person"]);
        let f = Fixture::with_catalog("surrealql", "SELECT ->‸ FROM person", PEOPLE);
        assert!(f.offers("knows"));
    }

    #[test]
    fn parameters_bind_from_their_let_on_within_their_statement() {
        // A LET binds what follows it in its own statement...
        let text = "LET $min = 18;\nSELECT * FROM person WHERE age > $min\n\nSELECT * FROM person WHERE age < $min";
        let f = Fixture::new("surrealql", &text.replacen("> $min", "> $m‸in", 1));
        let q = f.query();
        assert_eq!(f.texts(&f.service().definition(&q, f.cursor)), ["$min"]);
        assert_eq!(f.service().references(&q, f.cursor, true).len(), 2);
        assert_eq!(
            f.renamed("$lowest").unwrap(),
            "LET $lowest = 18;\nSELECT * FROM person WHERE age > $lowest\n\nSELECT * FROM person WHERE age < $min"
        );
        // ...and not the next one: gridpnt runs each statement on its own,
        // so there `$min` has no value.
        let f = Fixture::new("surrealql", &text.replacen("< $min", "< $m‸in", 1));
        let q = f.query();
        assert!(f.service().definition(&q, f.cursor).is_empty());
        assert_eq!(f.service().highlights(&q, f.cursor).len(), 1);
        assert_eq!(
            f.messages(),
            ["no LET sets `$min` before here in this statement; SurrealDB reads it as NONE"]
        );
        let f = Fixture::new("surrealql", "LET $min = 18;\nSELECT * FROM person WHERE age > $‸");
        assert!(f.offers("$min") && f.offers("$this"));
        let f = Fixture::new("surrealql", "LET $min = 18\n\nSELECT * FROM person WHERE age > $‸");
        assert!(!f.offers("$min") && f.offers("$this"));
        // A parameter no LET sets is one name per statement, not one for
        // the whole document.
        let f = Fixture::new(
            "surrealql",
            "SELECT * FROM a WHERE x = $‸v\n\nSELECT * FROM b WHERE y = $v",
        );
        assert_eq!(f.service().highlights(&f.query(), f.cursor).len(), 1);
        let f = Fixture::new("surrealql", "SELECT * FROM person WHERE id = $th‸is");
        assert!(f.service().prepare_rename(&f.query(), f.cursor).is_none());
        assert!(f.hover().contains("SurrealDB's own"), "{}", f.hover());
    }

    #[test]
    fn hover_and_diagnostics_use_the_catalog() {
        let f = Fixture::with_catalog("surrealql", "SELECT * FROM per‸son", PEOPLE);
        assert!(
            f.hover().starts_with("**table** `person` — schemafull"),
            "{}",
            f.hover()
        );
        let f = Fixture::with_catalog("surrealql", "SELECT a‸ge FROM person", PEOPLE);
        assert_eq!(f.hover(), "**field** `age` — int (`person`)");
        let f = Fixture::new("surrealql", "SELECT string::l‸en(name) FROM person");
        assert!(f.hover().contains("string::len(string)"), "{}", f.hover());
        let f = Fixture::with_catalog("surrealql", "SELECT * FROM persn WHERE age > $min", PEOPLE);
        assert_eq!(
            f.messages(),
            [
                "no LET sets `$min` before here in this statement; SurrealDB reads it as NONE",
                "no table called `persn` in the cached catalog",
            ]
        );
        let f = Fixture::with_catalog("surrealql", "SELECT * FROM persn‸", PEOPLE);
        assert_eq!(f.actions()[0].title, "Change to `person`");
    }

    #[test]
    fn formatting_puts_each_clause_on_its_line() {
        let f = Fixture::new(
            "surrealql",
            "SELECT name,age,->knows->person.name AS friends FROM person WHERE age>=18 ORDER BY age DESC LIMIT 20",
        );
        let formatted = f.formatted();
        assert_eq!(
            formatted,
            "SELECT name, age, ->knows->person.name AS friends\nFROM person\nWHERE age >= 18\nORDER BY age DESC\nLIMIT 20"
        );
        assert_eq!(Fixture::new("surrealql", &formatted).formatted(), formatted);
        let f = Fixture::new(
            "surrealql",
            "LET $min = 18; SELECT * FROM person:tobie WHERE string::len(name) > $min",
        );
        let formatted = f.formatted();
        assert_eq!(
            formatted,
            "LET $min = 18;\nSELECT *\nFROM person:tobie\nWHERE string::len(name) > $min"
        );
        assert_eq!(Fixture::new("surrealql", &formatted).formatted(), formatted);
    }

    #[test]
    fn signature_help_for_namespaced_functions() {
        let f = Fixture::new("surrealql", "SELECT string::slice(name, 1, ‸");
        let help = f.service().signature_help(&f.query(), f.cursor).unwrap();
        assert_eq!(
            help.signatures[0].label,
            "string::slice(string, start, [length]) → string"
        );
        assert_eq!(help.active_parameter, 2);
    }

    #[test]
    fn the_corpus_formats_stably_and_every_prefix_reads() {
        super::super::toolkit::fixture::corpus("surrealql", READS_CORPUS);
    }

    #[test]
    fn deep_nesting_and_two_mebibytes_are_read() {
        let depth = super::super::toolkit::fixture::DEPTH;
        let deep = format!("SELECT * FROM person WHERE {}1{}", "(".repeat(depth), ")".repeat(depth));
        let big = format!("SELECT * FROM person WHERE {}true", "a = 1 AND ".repeat(220_000));
        super::super::toolkit::fixture::robustness("surrealql", &deep, &big);
    }
}
