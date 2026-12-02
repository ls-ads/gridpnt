//! ArangoDB's AQL. (EDIT-005, D-052)
//!
//! A query is a series of operations, each read into a `CLAUSE` node:
//! `WITH`, `FOR` (over a collection, a view, an array or a graph
//! traversal), `FILTER`, `SEARCH`, `LET`, `COLLECT`, `WINDOW`, `SORT`,
//! `LIMIT`, `PRUNE` and `RETURN`. A subquery in brackets is a `SUBQUERY`
//! of its own. The data-modification operations parse too; the guard's
//! verdict says they are refused.
//!
//! Variables are bound by `FOR`, `LET`, `COLLECT` (groups, aggregates,
//! `INTO` and `WITH COUNT INTO`), `WINDOW` aggregates and `PRUNE`. Each
//! (sub)query is a scope that sees its enclosing scopes up to where it
//! starts; `COLLECT` hides the variables before it in its scope. A name
//! that is no variable in scope is a collection (or a view), as AQL reads
//! it. Attributes of a `FOR` variable over a collection complete from the
//! catalog's sample of that collection's documents.

use std::ops::Range;
use std::sync::Arc;

use super::toolkit::{
    self, ARGUMENTS, ARRAY, Bindings, CALL, CLAUSE, COLLECTION, COMMA, CONSTANT, FIELD, FUNCTION, Function, KEYWORD,
    MAX_DEPTH, NAME, NameIndex, OBJECT, OPERATOR, PARAMETER, SUBQUERY, VARIABLE, closest, find_function, function,
    keyword_items, own_node, own_token, statement_at, syntax_errors, unknown,
};
use crate::backend::NodeKind;
use crate::guard::QueryLanguage;
use crate::lsp::catalog::Fetch;
use crate::lsp::complete::completion_list;
use crate::lsp::features::{self, KindTable, Symbol, SymbolKind, TokenType};
use crate::lsp::service::{
    CodeAction, Completion, CompletionKind, CompletionList, Diagnostic, Edit, Features, Highlight, Hover, InlayHint,
    LanguageService, Query, SignatureHelp,
};
use crate::lsp::syntax::parser::{Lexeme, Parser, SyntaxError};
use crate::lsp::syntax::{Bias, Element, Node, SyntaxKind};
use crate::lsp::words;

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

/// Words that start an operation.
const OPERATIONS: &[&str] = &[
    "FOR", "RETURN", "FILTER", "SEARCH", "SORT", "LIMIT", "LET", "COLLECT", "WINDOW", "WITH", "PRUNE", "INSERT",
    "UPDATE", "REPLACE", "REMOVE", "UPSERT",
];

/// The operations a read may use, for completion.
const READ_OPERATIONS: &[&str] = &[
    "FOR", "FILTER", "SEARCH", "LET", "COLLECT", "WINDOW", "SORT", "LIMIT", "RETURN",
];

/// Every keyword AQL reserves.
const KEYWORDS: &[&str] = &[
    "FOR",
    "RETURN",
    "FILTER",
    "SEARCH",
    "SORT",
    "LIMIT",
    "LET",
    "COLLECT",
    "WINDOW",
    "WITH",
    "PRUNE",
    "INSERT",
    "UPDATE",
    "REPLACE",
    "REMOVE",
    "UPSERT",
    "IN",
    "INTO",
    "AGGREGATE",
    "KEEP",
    "COUNT",
    "DISTINCT",
    "ASC",
    "DESC",
    "OUTBOUND",
    "INBOUND",
    "ANY",
    "ALL",
    "NONE",
    "GRAPH",
    "SHORTEST_PATH",
    "K_SHORTEST_PATHS",
    "K_PATHS",
    "ALL_SHORTEST_PATHS",
    "TO",
    "OPTIONS",
    "LIKE",
    "NOT",
    "AND",
    "OR",
    "AT",
    "LEAST",
    "TRUE",
    "FALSE",
    "NULL",
];

fn is_keyword(word: &str) -> bool {
    KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(word))
}

fn keyword_doc(word: &str) -> Option<&'static str> {
    Some(match word.to_ascii_uppercase().as_str() {
        "FOR" => {
            "`FOR variable IN expression` runs the operations after it once for each element: each document of a collection or view, each value of an array, or each vertex of a traversal."
        }
        "RETURN" => "`RETURN [DISTINCT] expression` gives the result of each iteration; it ends a query or subquery.",
        "FILTER" => "`FILTER condition` keeps the iterations for which the condition is true.",
        "SEARCH" => "`SEARCH condition` filters a view through its search index.",
        "SORT" => "`SORT expression [ASC | DESC], ...` orders the iterations.",
        "LIMIT" => "`LIMIT [offset,] count` keeps `count` iterations after skipping `offset`.",
        "LET" => "`LET variable = expression` gives a variable a value, a subquery's result included.",
        "COLLECT" => {
            "`COLLECT group = expression ... [AGGREGATE name = function(...)] [INTO groups] [WITH COUNT INTO n]` groups iterations; it hides the variables before it."
        }
        "WINDOW" => {
            "`WINDOW { preceding, following } AGGREGATE name = function(...)` aggregates over neighbouring rows."
        }
        "WITH" => "`WITH collection, ...` names the collections a traversal reads, before the query.",
        "PRUNE" => "`PRUNE condition` stops a traversal going deeper where the condition holds.",
        "OUTBOUND" => "Follows edges from `_from` to `_to`.",
        "INBOUND" => "Follows edges from `_to` to `_from`.",
        "ANY" => "Follows edges in either direction.",
        "GRAPH" => "`GRAPH \"name\"` traverses a named graph's edge collections.",
        "SHORTEST_PATH" => "Finds one shortest path between two vertices.",
        "K_SHORTEST_PATHS" => "Finds paths between two vertices, shortest first.",
        "K_PATHS" => "Finds every path between two vertices within the depth given.",
        "ALL_SHORTEST_PATHS" => "Finds every shortest path between two vertices.",
        "INTO" => "In COLLECT, gathers each group's iterations into a variable.",
        "AGGREGATE" => "In COLLECT or WINDOW, computes aggregates such as `SUM(...)` per group.",
        "DISTINCT" => "After RETURN, removes duplicate results.",
        "OPTIONS" => "Settings for the operation, as an object.",
        "LIKE" => "`text LIKE pattern` matches with `%` and `_`.",
        _ => return None,
    })
}

/// AQL's functions, user-defined ones aside. CALL and APPLY, which the
/// guard refuses, are left out.
pub static FUNCTIONS: &[Function] = &[
    // Strings.
    function(
        "CHAR_LENGTH",
        "value",
        "number",
        "The number of characters in a string.",
    ),
    function(
        "CONCAT",
        "value1, value2, ...",
        "string",
        "The values joined into one string.",
    ),
    function(
        "CONCAT_SEPARATOR",
        "separator, value1, ...",
        "string",
        "The values joined with a separator.",
    ),
    function(
        "CONTAINS",
        "text, search, [returnIndex]",
        "bool",
        "Whether the text contains the search string (or where).",
    ),
    function("CRC32", "text", "string", "The CRC32 checksum."),
    function(
        "ENCODE_URI_COMPONENT",
        "value",
        "string",
        "The string escaped for a URI.",
    ),
    function(
        "FIND_FIRST",
        "text, search, [start], [end]",
        "number",
        "Where the search string first appears, or -1.",
    ),
    function(
        "FIND_LAST",
        "text, search, [start], [end]",
        "number",
        "Where the search string last appears, or -1.",
    ),
    function("JSON_PARSE", "text", "", "A JSON string read as a value."),
    function("JSON_STRINGIFY", "value", "string", "A value written as JSON."),
    function("LEFT", "value, n", "string", "The first n characters."),
    function(
        "LENGTH",
        "value",
        "number",
        "The length of a string, array or object, or a collection's document count.",
    ),
    function(
        "LEVENSHTEIN_DISTANCE",
        "value1, value2",
        "number",
        "How many edits turn one string into the other.",
    ),
    function(
        "LIKE",
        "text, search, [caseInsensitive]",
        "bool",
        "Whether the text matches a pattern with `%` and `_`.",
    ),
    function("LOWER", "value", "string", "The string in lower case."),
    function(
        "LTRIM",
        "value, [chars]",
        "string",
        "The string without leading whitespace or characters.",
    ),
    function("MD5", "text", "string", "The MD5 hash."),
    function(
        "RANDOM_TOKEN",
        "length",
        "string",
        "A random string of letters and digits.",
    ),
    function(
        "REGEX_MATCHES",
        "text, regex, [caseInsensitive]",
        "array",
        "The matches of a regular expression.",
    ),
    function(
        "REGEX_SPLIT",
        "text, splitExpression, [caseInsensitive], [limit]",
        "array",
        "The text split at a regular expression.",
    ),
    function(
        "REGEX_TEST",
        "text, search, [caseInsensitive]",
        "bool",
        "Whether the text matches a regular expression.",
    ),
    function(
        "REGEX_REPLACE",
        "text, search, replacement, [caseInsensitive]",
        "string",
        "The text with every match replaced.",
    ),
    function("REVERSE", "value", "", "A string or array backwards."),
    function("RIGHT", "value, length", "string", "The last characters."),
    function(
        "RTRIM",
        "value, [chars]",
        "string",
        "The string without trailing whitespace or characters.",
    ),
    function("SHA1", "text", "string", "The SHA-1 hash."),
    function("SHA512", "text", "string", "The SHA-512 hash."),
    function("SOUNDEX", "value", "string", "The Soundex code."),
    function(
        "SPLIT",
        "value, [separator], [limit]",
        "array",
        "The string split into an array.",
    ),
    function(
        "STARTS_WITH",
        "text, prefix",
        "bool",
        "Whether the text starts with the prefix.",
    ),
    function(
        "SUBSTITUTE",
        "value, search, replace, [limit]",
        "string",
        "The string with each search string replaced.",
    ),
    function(
        "SUBSTRING",
        "value, offset, [length]",
        "string",
        "Part of a string, from 0.",
    ),
    function(
        "TOKENS",
        "input, analyzer",
        "array",
        "The tokens an analyzer makes of the input.",
    ),
    function("TO_BASE64", "value", "string", "The value in base64."),
    function("TO_HEX", "value", "string", "The value in hexadecimal."),
    function(
        "TRIM",
        "value, [type]",
        "string",
        "The string without whitespace at either end.",
    ),
    function("UPPER", "value", "string", "The string in upper case."),
    function("UUID", "", "string", "A random UUID."),
    // Numbers.
    function("ABS", "value", "number", "The absolute value."),
    function("ACOS", "value", "number", "The arccosine."),
    function("ASIN", "value", "number", "The arcsine."),
    function("ATAN", "value", "number", "The arctangent."),
    function("ATAN2", "y, x", "number", "The angle of the point (x, y)."),
    function(
        "AVERAGE",
        "numArray",
        "number",
        "The average of an array's numbers (AVG).",
    ),
    function("AVG", "numArray", "number", "The average of an array's numbers."),
    function("CEIL", "value", "number", "The number rounded up."),
    function("COS", "value", "number", "The cosine."),
    function(
        "COSINE_SIMILARITY",
        "x, y",
        "number",
        "The cosine similarity of two vectors.",
    ),
    function("DEGREES", "rad", "number", "Radians as degrees."),
    function("EXP", "value", "number", "e to the power of the value."),
    function("FLOOR", "value", "number", "The number rounded down."),
    function(
        "L1_DISTANCE",
        "x, y",
        "number",
        "The Manhattan distance of two vectors.",
    ),
    function(
        "L2_DISTANCE",
        "x, y",
        "number",
        "The Euclidean distance of two vectors.",
    ),
    function("LOG", "value", "number", "The natural logarithm."),
    function("LOG10", "value", "number", "The base-10 logarithm."),
    function("LOG2", "value", "number", "The base-2 logarithm."),
    function("MAX", "anyArray", "", "The largest element."),
    function("MEDIAN", "numArray", "number", "The median of the numbers."),
    function("MIN", "anyArray", "", "The smallest element."),
    function(
        "PERCENTILE",
        "numArray, n, [method]",
        "number",
        "The nth percentile of the numbers.",
    ),
    function("PI", "", "number", "Pi."),
    function("POW", "base, exp", "number", "`base` to the power of `exp`."),
    function("PRODUCT", "numArray", "number", "The product of the numbers."),
    function("RADIANS", "deg", "number", "Degrees as radians."),
    function("RAND", "", "number", "A random number from 0 up to 1."),
    function(
        "RANGE",
        "start, stop, [step]",
        "array",
        "The numbers from start to stop.",
    ),
    function("ROUND", "value", "number", "The number rounded to the nearest integer."),
    function("SIN", "value", "number", "The sine."),
    function("SQRT", "value", "number", "The square root."),
    function("STDDEV", "numArray", "number", "The population standard deviation."),
    function("STDDEV_SAMPLE", "numArray", "number", "The sample standard deviation."),
    function("SUM", "numArray", "number", "The sum of the numbers."),
    function("TAN", "value", "number", "The tangent."),
    function("VARIANCE", "numArray", "number", "The population variance."),
    function("VARIANCE_SAMPLE", "numArray", "number", "The sample variance."),
    // Types.
    function("TO_BOOL", "value", "bool", "The value as a boolean."),
    function("TO_NUMBER", "value", "number", "The value as a number."),
    function("TO_STRING", "value", "string", "The value as a string."),
    function("TO_ARRAY", "value", "array", "The value as an array."),
    function("IS_NULL", "value", "bool", "Whether the value is null."),
    function("IS_BOOL", "value", "bool", "Whether the value is a boolean."),
    function("IS_NUMBER", "value", "bool", "Whether the value is a number."),
    function("IS_STRING", "value", "bool", "Whether the value is a string."),
    function("IS_ARRAY", "value", "bool", "Whether the value is an array."),
    function("IS_OBJECT", "value", "bool", "Whether the value is an object."),
    function("IS_DATESTRING", "value", "bool", "Whether the value is a date string."),
    function("IS_KEY", "value", "bool", "Whether the value could be a document key."),
    function(
        "TYPENAME",
        "value",
        "string",
        "The value's type: null, bool, number, string, array or object.",
    ),
    // Arrays.
    function(
        "APPEND",
        "anyArray, values, [unique]",
        "array",
        "The array with values added at the end.",
    ),
    function("COUNT", "anyArray", "number", "The length of an array."),
    function("COUNT_DISTINCT", "anyArray", "number", "How many distinct elements."),
    function("FIRST", "anyArray", "", "The first element."),
    function("FLATTEN", "anyArray, [depth]", "array", "Nested arrays flattened."),
    function(
        "INTERSECTION",
        "array1, array2, ...",
        "array",
        "The elements every array has.",
    ),
    function("LAST", "anyArray", "", "The last element."),
    function(
        "MINUS",
        "array1, array2, ...",
        "array",
        "The elements of the first array the others lack.",
    ),
    function("NTH", "anyArray, position", "", "The element at a position, from 0."),
    function(
        "OUTERSECTION",
        "array1, array2, ...",
        "array",
        "The elements only one array has.",
    ),
    function(
        "POSITION",
        "anyArray, search, [returnIndex]",
        "",
        "Whether (or where) the array holds the value.",
    ),
    function(
        "PUSH",
        "anyArray, value, [unique]",
        "array",
        "The array with a value added.",
    ),
    function(
        "REMOVE_VALUE",
        "anyArray, value, [limit]",
        "array",
        "The array without the value.",
    ),
    function("SLICE", "anyArray, start, [length]", "array", "Part of an array."),
    function("SORTED", "anyArray", "array", "The array sorted."),
    function(
        "SORTED_UNIQUE",
        "anyArray",
        "array",
        "The array sorted, without duplicates.",
    ),
    function("UNION", "array1, array2, ...", "array", "The arrays joined."),
    function(
        "UNION_DISTINCT",
        "array1, array2, ...",
        "array",
        "The arrays joined, without duplicates.",
    ),
    function("UNIQUE", "anyArray", "array", "The array without duplicates."),
    // Objects and documents.
    function(
        "ATTRIBUTES",
        "document, [removeSystemAttrs], [sort]",
        "array",
        "The attribute names of a document.",
    ),
    function(
        "DOCUMENT",
        "collection, id",
        "",
        "The document with the id (or ids) given.",
    ),
    function("ENTRIES", "document", "array", "The document's [name, value] pairs."),
    function(
        "HAS",
        "document, attributeName",
        "bool",
        "Whether the document has the attribute.",
    ),
    function(
        "KEEP",
        "document, attributeName1, ...",
        "object",
        "The document with only the attributes named.",
    ),
    function(
        "KEYS",
        "document, [removeSystemAttrs], [sort]",
        "array",
        "The attribute names of a document.",
    ),
    function(
        "MATCHES",
        "document, examples, [returnIndex]",
        "bool",
        "Whether the document matches an example.",
    ),
    function(
        "MERGE",
        "document1, document2, ...",
        "object",
        "The documents merged, later ones winning.",
    ),
    function(
        "MERGE_RECURSIVE",
        "document1, document2, ...",
        "object",
        "The documents merged at every level.",
    ),
    function(
        "PARSE_IDENTIFIER",
        "documentIdentifier",
        "object",
        "A document id split into collection and key.",
    ),
    function(
        "TRANSLATE",
        "value, lookupDocument, [defaultValue]",
        "",
        "The value looked up in a document.",
    ),
    function(
        "UNSET",
        "document, attributeName1, ...",
        "object",
        "The document without the attributes named.",
    ),
    function("VALUE", "document, path", "", "The value at a path in the document."),
    function(
        "VALUES",
        "document, [removeSystemAttrs]",
        "array",
        "The attribute values of a document.",
    ),
    function(
        "ZIP",
        "keys, values",
        "object",
        "An object from arrays of keys and values.",
    ),
    // Dates.
    function("DATE_NOW", "", "number", "Now, in milliseconds since 1970."),
    function("DATE_ISO8601", "date", "string", "A date as an ISO 8601 string."),
    function("DATE_TIMESTAMP", "date", "number", "A date in milliseconds since 1970."),
    function("DATE_DAYOFWEEK", "date", "number", "The weekday, 0 for Sunday."),
    function("DATE_YEAR", "date", "number", "The year."),
    function("DATE_MONTH", "date", "number", "The month."),
    function("DATE_DAY", "date", "number", "The day of the month."),
    function("DATE_HOUR", "date", "number", "The hour."),
    function("DATE_MINUTE", "date", "number", "The minute."),
    function("DATE_SECOND", "date", "number", "The second."),
    function("DATE_DAYOFYEAR", "date", "number", "The day of the year."),
    function("DATE_ISOWEEK", "date", "number", "The ISO week."),
    function("DATE_QUARTER", "date", "number", "The quarter."),
    function(
        "DATE_TRUNC",
        "date, unit",
        "string",
        "A date cut to a unit such as \"day\".",
    ),
    function(
        "DATE_FORMAT",
        "date, format",
        "string",
        "A date formatted, such as \"%yyyy-%mm-%dd\".",
    ),
    function("DATE_ADD", "date, amount, unit", "string", "A date moved forward."),
    function("DATE_SUBTRACT", "date, amount, unit", "string", "A date moved back."),
    function(
        "DATE_DIFF",
        "date1, date2, unit, [asFloat]",
        "number",
        "The difference between two dates in a unit.",
    ),
    function(
        "DATE_COMPARE",
        "date1, date2, unitRangeStart, [unitRangeEnd]",
        "bool",
        "Whether parts of two dates are equal.",
    ),
    // Geography.
    function(
        "DISTANCE",
        "latitude1, longitude1, latitude2, longitude2",
        "number",
        "The distance between two points, in meters.",
    ),
    function(
        "GEO_CONTAINS",
        "geoJsonA, geoJsonB",
        "bool",
        "Whether the first geometry contains the second.",
    ),
    function(
        "GEO_DISTANCE",
        "geoJsonA, geoJsonB",
        "number",
        "The distance between two geometries, in meters.",
    ),
    function(
        "GEO_AREA",
        "geoJson",
        "number",
        "The area of a polygon, in square meters.",
    ),
    function(
        "GEO_INTERSECTS",
        "geoJsonA, geoJsonB",
        "bool",
        "Whether two geometries intersect.",
    ),
    function(
        "GEO_IN_RANGE",
        "geoJsonA, geoJsonB, low, high",
        "bool",
        "Whether the distance between two geometries is within a range.",
    ),
    function("GEO_POINT", "longitude, latitude", "object", "A GeoJSON point."),
    function("GEO_POLYGON", "points", "object", "A GeoJSON polygon."),
    // Search views.
    function(
        "ANALYZER",
        "expr, analyzer",
        "",
        "Applies an analyzer to the search expression.",
    ),
    function("BOOST", "expr, boost", "", "Weighs a search expression's score."),
    function("BM25", "doc, [k], [b]", "number", "A document's BM25 relevance score."),
    function(
        "TFIDF",
        "doc, [normalize]",
        "number",
        "A document's TF-IDF relevance score.",
    ),
    function(
        "EXISTS",
        "path, [type]",
        "bool",
        "Whether the attribute is indexed in the view.",
    ),
    function(
        "IN_RANGE",
        "path, low, high, includeLow, includeHigh",
        "bool",
        "Whether the attribute is in a range.",
    ),
    function(
        "MIN_MATCH",
        "expr1, ..., minMatchCount",
        "bool",
        "Whether at least so many expressions match.",
    ),
    function(
        "NGRAM_MATCH",
        "path, target, [threshold], [analyzer]",
        "bool",
        "Whether the attribute is similar to a target by n-grams.",
    ),
    function(
        "PHRASE",
        "path, phrasePart, analyzer",
        "bool",
        "Whether the attribute holds a phrase.",
    ),
    function(
        "LEVENSHTEIN_MATCH",
        "path, target, distance, [transpositions]",
        "bool",
        "Whether the attribute is within an edit distance of a target.",
    ),
    // Miscellaneous.
    function(
        "FIRST_DOCUMENT",
        "alternative, ...",
        "",
        "The first argument that is a document.",
    ),
    function(
        "FIRST_LIST",
        "alternative, ...",
        "",
        "The first argument that is an array.",
    ),
    function(
        "NOT_NULL",
        "alternative, ...",
        "",
        "The first argument that is not null.",
    ),
    function(
        "COLLECTION_COUNT",
        "coll",
        "number",
        "How many documents a collection holds.",
    ),
    function("COLLECTIONS", "", "array", "The database's collections."),
    function("CURRENT_DATABASE", "", "string", "The database's name."),
    function("CURRENT_USER", "", "string", "The user running the query."),
    function("HASH", "value", "number", "A hash of the value."),
    function("VERSION", "", "string", "The server's version."),
    function("PASSTHRU", "value", "", "The value, as it is."),
];

pub static AQL_KINDS: KindTable = KindTable {
    tokens: &[
        (KEYWORD, TokenType::Keyword),
        (FUNCTION, TokenType::Function),
        (VARIABLE, TokenType::Variable),
        (PARAMETER, TokenType::Parameter),
        (FIELD, TokenType::Property),
        (COLLECTION, TokenType::Class),
        (CONSTANT, TokenType::Keyword),
        (OPERATOR, TokenType::Operator),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::BLOCK_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[SyntaxKind::STATEMENT, SUBQUERY, OBJECT, ARRAY, ARGUMENTS],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

/// A lone `=`, which binds rather than compares.
const ASSIGN: SyntaxKind = own_token(0);
/// `OUTBOUND`, `INBOUND` or `ANY`: a traversal's direction, or `ANY` in
/// an array comparison.
const DIRECTION: SyntaxKind = own_token(1);
/// A variable's name where an operation binds it.
const BINDING: SyntaxKind = own_node(0);

fn lex(text: &str) -> Vec<Lexeme> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let (kind, len) = if matches!(c, ' ' | '\t' | '\r' | '\n') {
            (
                SyntaxKind::WHITESPACE,
                rest.find(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
                    .unwrap_or(rest.len()),
            )
        } else if rest.starts_with("//") {
            (SyntaxKind::LINE_COMMENT, rest.find(['\n', '\r']).unwrap_or(rest.len()))
        } else if let Some(body) = rest.strip_prefix("/*") {
            match body.find("*/") {
                Some(at) => (SyntaxKind::BLOCK_COMMENT, at + 4),
                None => (SyntaxKind::UNTERMINATED, rest.len()),
            }
        } else if c == '\'' || c == '"' {
            quoted(rest, c, SyntaxKind::STRING, true)
        } else if c == '`' || c == '´' {
            quoted(rest, c, SyntaxKind::QUOTED_NAME, false)
        } else if c == '@' {
            let start = if rest[1..].starts_with('@') { 2 } else { 1 };
            let len = start
                + rest[start..]
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len() - start);
            (PARAMETER, len)
        } else if c.is_ascii_digit() {
            (SyntaxKind::NUMBER, number(rest))
        } else if c.is_ascii_alphabetic() || c == '_' || c == '$' {
            let len = 1 + rest[1..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len() - 1);
            let word = &rest[..len];
            let direction = ["OUTBOUND", "INBOUND", "ANY"]
                .iter()
                .any(|d| d.eq_ignore_ascii_case(word));
            // A name before `(` is a function's: `LENGTH(x)`, and `COUNT(`,
            // `LIKE(` and `KEEP(`, which are keywords elsewhere.
            let called = rest[len..].trim_start_matches([' ', '\t', '\r', '\n']).starts_with('(')
                && (!is_keyword(word) || find_function(FUNCTIONS, word).is_some());
            let kind = if direction {
                DIRECTION
            } else if called {
                FUNCTION
            } else {
                SyntaxKind::WORD
            };
            (kind, len)
        } else if c == '(' || c == '[' || c == '{' {
            (SyntaxKind::OPEN_BRACKET, 1)
        } else if c == ')' || c == ']' || c == '}' {
            (SyntaxKind::CLOSE_BRACKET, 1)
        } else if c == ',' {
            (COMMA, 1)
        } else if ["==", "!=", "<=", ">=", "=~", "!~", "&&", "||", "..", "::"]
            .iter()
            .any(|op| rest.starts_with(op))
        {
            (OPERATOR, 2)
        } else if c == '=' {
            (ASSIGN, 1)
        } else {
            (OPERATOR, c.len_utf8())
        };
        out.push(Lexeme { kind, len });
        i += len;
    }
    out
}

/// A quoted string or name; a backslash escapes the next character in
/// strings.
fn quoted(rest: &str, quote: char, kind: SyntaxKind, escapes: bool) -> (SyntaxKind, usize) {
    let mut chars = rest.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        if escapes && c == '\\' {
            chars.next();
        } else if c == quote {
            return (kind, at + c.len_utf8());
        }
    }
    (SyntaxKind::UNTERMINATED, rest.len())
}

fn number(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    if rest.starts_with("0x") || rest.starts_with("0b") {
        return 2 + rest[2..]
            .find(|c: char| !c.is_ascii_hexdigit())
            .unwrap_or(rest.len() - 2);
    }
    let mut j = 0;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    // `1..3` is a range: those dots are no decimal point.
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

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

fn at_word(p: &Parser<'_>, word: &str) -> bool {
    p.at(SyntaxKind::WORD) && p.current_text().eq_ignore_ascii_case(word)
}

fn at_text(p: &Parser<'_>, kind: SyntaxKind, text: &str) -> bool {
    p.at(kind) && p.current_text() == text
}

/// Whether the parser stands at a word that starts an operation.
fn at_operation(p: &Parser<'_>) -> bool {
    p.at(SyntaxKind::WORD) && OPERATIONS.iter().any(|o| o.eq_ignore_ascii_case(p.current_text()))
}

/// The variables the parser has seen bound, by scope, so it can tell a
/// variable from a collection as it reads.
#[derive(Default)]
struct Scopes(Vec<Vec<String>>);

impl Scopes {
    fn bind(&mut self, name: &str) {
        if let Some(scope) = self.0.last_mut() {
            scope.push(name.to_string());
        }
    }

    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|scope| scope.iter().any(|n| n == name))
    }
}

fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lex(text);
    let mut p = Parser::new(text, &lexemes);
    let root = p.start();
    let mut scopes = Scopes(vec![Vec::new()]);
    operations(&mut p, &mut scopes, 0);
    while !p.at_end() {
        p.err_and_bump("a closing bracket with nothing open before it");
        operations(&mut p, &mut scopes, 0);
    }
    root.complete(&mut p, SyntaxKind::STATEMENT);
    p.finish()
}

/// Operations up to the end, or the `)` closing a subquery.
fn operations(p: &mut Parser<'_>, s: &mut Scopes, depth: usize) {
    while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) {
        if at_operation(p) {
            operation(p, s, depth);
        } else {
            p.err_and_bump("expected an operation such as FOR, FILTER, LET or RETURN");
        }
    }
}

/// A variable's name where an operation binds one.
fn bind(p: &mut Parser<'_>, s: &mut Scopes, what: &str) -> bool {
    if p.at(SyntaxKind::WORD) && !is_keyword(p.current_text()) {
        s.bind(p.current_text());
        let m = p.start();
        p.bump_as(VARIABLE);
        m.complete(p, BINDING);
        true
    } else {
        p.error(format!("expected {what}"));
        false
    }
}

fn operation(p: &mut Parser<'_>, s: &mut Scopes, depth: usize) {
    let m = p.start();
    let word = p.current_text().to_ascii_uppercase();
    p.bump_as(KEYWORD);
    match word.as_str() {
        "WITH" => loop {
            if p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) || p.at(PARAMETER) {
                p.bump_as(COLLECTION);
            } else {
                p.error("expected a collection's name");
                break;
            }
            if !p.eat(COMMA) {
                break;
            }
        },
        "FOR" => {
            bind(p, s, "a variable's name after FOR");
            while p.eat(COMMA) {
                bind(p, s, "a variable's name");
            }
            if at_word(p, "IN") {
                p.bump_as(KEYWORD);
            } else {
                p.error("expected IN");
            }
            traversal_or_expression(p, s, depth);
            if at_word(p, "OPTIONS") {
                p.bump_as(KEYWORD);
                expression(p, s, depth);
            }
        }
        "LET" => {
            bind(p, s, "a variable's name after LET");
            if p.at(ASSIGN) {
                p.bump_as(OPERATOR);
            } else {
                p.error("expected `=`");
            }
            if !expression(p, s, depth) {
                p.error("expected the value after `=`");
            }
        }
        "FILTER" | "SEARCH" | "PRUNE" => {
            if word == "PRUNE" && p.at(SyntaxKind::WORD) && p.nth(1) == ASSIGN {
                // `PRUNE name = condition` names the condition.
                bind(p, s, "a variable's name");
                p.bump_as(OPERATOR);
            }
            if !expression(p, s, depth) {
                p.error("expected a condition");
            }
            if at_word(p, "OPTIONS") {
                p.bump_as(KEYWORD);
                expression(p, s, depth);
            }
        }
        "SORT" => loop {
            if !expression(p, s, depth) {
                p.error("expected what to sort by");
                break;
            }
            if at_word(p, "ASC") || at_word(p, "DESC") {
                p.bump_as(KEYWORD);
            }
            if !p.eat(COMMA) {
                break;
            }
        },
        "LIMIT" => {
            if !expression(p, s, depth) {
                p.error("expected a count");
            }
            if p.eat(COMMA) && !expression(p, s, depth) {
                p.error("expected a count");
            }
        }
        "COLLECT" => collect(p, s, depth),
        "WINDOW" => {
            if !at_word(p, "AGGREGATE") {
                expression(p, s, depth);
                if at_word(p, "WITH") {
                    p.bump_as(KEYWORD);
                    expression(p, s, depth);
                }
            }
            if at_word(p, "AGGREGATE") {
                p.bump_as(KEYWORD);
                assignments(p, s, depth);
            } else {
                p.error("expected AGGREGATE");
            }
        }
        "RETURN" => {
            if at_word(p, "DISTINCT") {
                p.bump_as(KEYWORD);
            }
            if !expression(p, s, depth) {
                p.error("expected what to return");
            }
        }
        _ => {
            // INSERT, UPDATE, REPLACE, REMOVE and UPSERT: their words and
            // expressions, as far as the next operation.
            while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) && !at_operation(p) {
                if p.at(SyntaxKind::WORD) && is_keyword(p.current_text()) {
                    p.bump_as(KEYWORD);
                } else if !expression(p, s, depth) {
                    p.bump();
                }
            }
        }
    }
    m.complete(p, CLAUSE);
}

/// What a FOR iterates: a traversal (`[min[..max]] OUTBOUND start ...`),
/// or any expression.
fn traversal_or_expression(p: &mut Parser<'_>, s: &mut Scopes, depth: usize) {
    let depths = (p.at(SyntaxKind::NUMBER) || p.at(PARAMETER))
        && (p.nth(1) == DIRECTION
            || p.nth(1) == OPERATOR && matches!(p.nth(2), SyntaxKind::NUMBER | PARAMETER) && p.nth(3) == DIRECTION);
    if depths {
        p.bump();
        if p.at(OPERATOR) {
            p.bump();
            p.bump();
        }
    }
    if !p.at(DIRECTION) {
        if !expression(p, s, depth) {
            p.error("expected what to iterate over");
        }
        return;
    }
    p.bump_as(KEYWORD);
    let paths = ["SHORTEST_PATH", "K_SHORTEST_PATHS", "K_PATHS", "ALL_SHORTEST_PATHS"];
    let path_search = p.at(SyntaxKind::WORD) && paths.iter().any(|w| w.eq_ignore_ascii_case(p.current_text()));
    if path_search {
        p.bump_as(KEYWORD);
    }
    if !expression(p, s, depth) {
        p.error("expected the start vertex");
    }
    if path_search {
        if at_word(p, "TO") {
            p.bump_as(KEYWORD);
            expression(p, s, depth);
        } else {
            p.error("expected TO and the target vertex");
        }
    }
    if at_word(p, "GRAPH") {
        p.bump_as(KEYWORD);
        if !(p.eat(SyntaxKind::STRING) || p.eat(PARAMETER)) {
            if p.at(SyntaxKind::WORD) {
                p.bump_as(NAME);
            } else {
                p.error("expected the graph's name");
            }
        }
    } else {
        // Edge collections, each maybe with a direction of its own.
        loop {
            if p.at(DIRECTION) {
                p.bump_as(KEYWORD);
            }
            if p.at(SyntaxKind::WORD) || p.at(SyntaxKind::QUOTED_NAME) || p.at(PARAMETER) {
                p.bump_as(COLLECTION);
            } else {
                p.error("expected GRAPH or edge collections");
                break;
            }
            if !p.eat(COMMA) {
                break;
            }
        }
    }
}

fn collect(p: &mut Parser<'_>, s: &mut Scopes, depth: usize) {
    // What COLLECT binds replaces the scope's variables after it; its own
    // expressions still read those before it.
    s.0.push(Vec::new());
    if at_word(p, "WITH") {
        with_count(p, s);
    } else {
        if p.at(SyntaxKind::WORD) && !is_keyword(p.current_text()) {
            assignments(p, s, depth);
        }
        if at_word(p, "AGGREGATE") {
            p.bump_as(KEYWORD);
            assignments(p, s, depth);
        }
        if at_word(p, "INTO") {
            p.bump_as(KEYWORD);
            bind(p, s, "the variable for the groups");
            if p.at(ASSIGN) {
                p.bump_as(OPERATOR);
                expression(p, s, depth);
            }
        }
        if at_word(p, "KEEP") {
            p.bump_as(KEYWORD);
            loop {
                if p.at(SyntaxKind::WORD) {
                    p.bump_as(VARIABLE);
                } else {
                    p.error("expected a variable to keep");
                    break;
                }
                if !p.eat(COMMA) {
                    break;
                }
            }
        }
        if at_word(p, "WITH") {
            with_count(p, s);
        }
    }
    if at_word(p, "OPTIONS") {
        p.bump_as(KEYWORD);
        expression(p, s, depth);
    }
    let bound = s.0.pop().unwrap_or_default();
    if let Some(scope) = s.0.last_mut() {
        *scope = bound;
    }
}

/// `WITH COUNT INTO variable`.
fn with_count(p: &mut Parser<'_>, s: &mut Scopes) {
    p.bump_as(KEYWORD);
    if at_word(p, "COUNT") {
        p.bump_as(KEYWORD);
    } else {
        p.error("expected COUNT");
    }
    if at_word(p, "INTO") {
        p.bump_as(KEYWORD);
        bind(p, s, "the variable for the count");
    } else {
        p.error("expected INTO");
    }
}

/// `name = expression` separated by commas.
fn assignments(p: &mut Parser<'_>, s: &mut Scopes, depth: usize) {
    loop {
        let m = p.start();
        if !bind(p, s, "a variable's name") {
            m.abandon(p);
            return;
        }
        if p.at(ASSIGN) {
            p.bump_as(OPERATOR);
            if !expression(p, s, depth) {
                p.error("expected the value after `=`");
            }
        } else {
            p.error("expected `=`");
        }
        m.complete(p, toolkit::ASSIGNMENT);
        if !p.eat(COMMA) {
            return;
        }
    }
}

/// Words that join operands.
const WORD_OPERATORS: &[&str] = &["AND", "OR", "IN", "LIKE", "NOT", "ALL", "NONE", "AT", "LEAST"];

/// An expression: operands joined by operators, `?:` included. False
/// when nothing was there.
fn expression(p: &mut Parser<'_>, s: &mut Scopes, depth: usize) -> bool {
    let m = p.start();
    if !operand(p, s, depth) {
        m.abandon(p);
        return false;
    }
    let word_operator = |p: &Parser<'_>| {
        p.at(DIRECTION)
            || p.at(SyntaxKind::WORD) && WORD_OPERATORS.iter().any(|w| w.eq_ignore_ascii_case(p.current_text()))
    };
    loop {
        if p.at(OPERATOR) {
            p.bump();
        } else if word_operator(p) {
            p.bump_as(KEYWORD);
            // `NOT IN`, `ANY ==`, `AT LEAST (n) ==`: another word or an
            // operator follows before the operand.
            if p.at(OPERATOR) || word_operator(p) {
                continue;
            }
        } else {
            break;
        }
        if !operand(p, s, depth) {
            p.error("expected an expression after the operator");
            break;
        }
    }
    m.complete(p, toolkit::EXPRESSION);
    true
}

fn operand(p: &mut Parser<'_>, s: &mut Scopes, depth: usize) -> bool {
    while (p.at(OPERATOR) && matches!(p.current_text(), "-" | "+" | "!")) || at_word(p, "NOT") {
        let kind = if p.at(OPERATOR) { OPERATOR } else { KEYWORD };
        p.bump_as(kind);
    }
    if depth >= MAX_DEPTH {
        return flat_operand(p);
    }
    match p.current() {
        SyntaxKind::NUMBER | SyntaxKind::STRING | SyntaxKind::UNTERMINATED | PARAMETER => p.bump(),
        SyntaxKind::QUOTED_NAME => {
            let name = p.current_text().trim_matches(['`', '´']).to_string();
            p.bump_as(if s.has(&name) { VARIABLE } else { COLLECTION });
        }
        FUNCTION => call(p, s, depth),
        SyntaxKind::WORD => {
            let word = p.current_text();
            if ["true", "false", "null"].iter().any(|c| c.eq_ignore_ascii_case(word)) {
                p.bump_as(CONSTANT);
            } else if is_keyword(word) {
                return false;
            } else if s.has(word) || matches!(word, "CURRENT" | "NEW" | "OLD") {
                p.bump_as(VARIABLE);
            } else {
                p.bump_as(COLLECTION);
            }
        }
        SyntaxKind::OPEN_BRACKET => match p.current_text() {
            "(" => {
                let m = p.start();
                p.bump();
                if at_operation(p) {
                    // A subquery: a scope of its own.
                    s.0.push(Vec::new());
                    operations(p, s, depth + 1);
                    s.0.pop();
                    close(p, ")");
                    m.complete(p, SUBQUERY);
                } else {
                    expression(p, s, depth + 1);
                    close(p, ")");
                    m.complete(p, SyntaxKind::GROUP);
                }
            }
            "[" => {
                let m = p.start();
                p.bump();
                while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) {
                    if !p.eat(COMMA) && !expression(p, s, depth + 1) {
                        p.err_and_bump("expected a value in the array");
                    }
                }
                close(p, "]");
                m.complete(p, ARRAY);
            }
            _ => object(p, s, depth),
        },
        _ => return false,
    }
    postfix(p, s, depth);
    true
}

/// `.attribute`, `[index]`, `[*]`, `[**]` and inline filters after an
/// operand.
fn postfix(p: &mut Parser<'_>, s: &mut Scopes, depth: usize) {
    loop {
        if at_text(p, OPERATOR, ".") {
            p.bump();
            match p.current() {
                SyntaxKind::WORD | SyntaxKind::QUOTED_NAME | DIRECTION => p.bump_as(FIELD),
                PARAMETER => p.bump(),
                _ => {
                    p.error("expected an attribute's name after `.`");
                    return;
                }
            }
        } else if at_text(p, SyntaxKind::OPEN_BRACKET, "[") {
            let m = p.start();
            p.bump();
            // `[*]`, `[**]`, `[* FILTER ... RETURN ...]`, or an index.
            while at_text(p, OPERATOR, "*") || at_text(p, OPERATOR, "?") {
                p.bump();
            }
            while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) {
                if at_word(p, "FILTER") || at_word(p, "RETURN") || at_word(p, "LIMIT") {
                    p.bump_as(KEYWORD);
                    continue;
                }
                if !p.eat(COMMA) && !expression(p, s, depth + 1) {
                    p.err_and_bump("unexpected text in brackets");
                }
            }
            close(p, "]");
            m.complete(p, ARRAY);
        } else {
            return;
        }
    }
}

fn call(p: &mut Parser<'_>, s: &mut Scopes, depth: usize) {
    let m = p.start();
    p.bump_as(FUNCTION);
    let a = p.start();
    p.bump();
    while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) {
        if !p.eat(COMMA) && !expression(p, s, depth + 1) {
            p.err_and_bump("unexpected text in a function's arguments");
        }
    }
    close(p, ")");
    a.complete(p, ARGUMENTS);
    m.complete(p, CALL);
}

/// `{ key: value, shorthand, [computed]: value }`.
fn object(p: &mut Parser<'_>, s: &mut Scopes, depth: usize) {
    let m = p.start();
    p.bump();
    while !p.at_end() && !p.at(SyntaxKind::CLOSE_BRACKET) {
        if p.eat(COMMA) {
            continue;
        }
        match p.current() {
            SyntaxKind::WORD
            | SyntaxKind::QUOTED_NAME
            | SyntaxKind::STRING
            | PARAMETER
            | SyntaxKind::NUMBER
            | DIRECTION
                if p.nth(1) == OPERATOR =>
            {
                p.bump_as(FIELD);
                if at_text(p, OPERATOR, ":") {
                    p.bump();
                    if !expression(p, s, depth + 1) {
                        p.error("expected the attribute's value");
                    }
                }
            }
            SyntaxKind::WORD => {
                // `{ name }` is `{ name: name }`.
                let name = p.current_text().to_string();
                p.bump_as(if s.has(&name) { VARIABLE } else { COLLECTION });
            }
            SyntaxKind::OPEN_BRACKET if p.current_text() == "[" => {
                p.bump();
                expression(p, s, depth + 1);
                close(p, "]");
                if at_text(p, OPERATOR, ":") {
                    p.bump();
                    expression(p, s, depth + 1);
                }
            }
            _ => p.err_and_bump("expected an attribute"),
        }
    }
    close(p, "}");
    m.complete(p, OBJECT);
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
        if p.at_end() || p.at(SyntaxKind::CLOSE_BRACKET) || p.at(COMMA) {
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
// Variables
// ---------------------------------------------------------------------------

/// A variable an operation binds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Variable {
    name: String,
    /// The binding's index in `Names::bindings`.
    binding: usize,
    /// The operation that binds it, as written (its first line).
    origin: String,
    /// The collection a FOR iterates, when it names one.
    collection: Option<String>,
    /// Where it can be used: from the end of its operation to the end of
    /// its scope, or to a COLLECT that hides it.
    visible: Range<usize>,
}

#[derive(Debug, Default)]
struct Names {
    bindings: Bindings,
    variables: Vec<Variable>,
    /// Names that are no variable: collections (or views), with where each
    /// is and whether a FOR iterates it.
    collections: Vec<(Range<usize>, String, bool)>,
    /// Variables written as `{ name }` in an object, whose rename must keep
    /// the attribute's name.
    shorthands: Vec<Range<usize>>,
}

/// One scope's variables (indexes into `Names::variables`) and its end.
struct Scope {
    variables: Vec<usize>,
    end: usize,
}

/// Walks a statement's tree, binding and resolving variables in order.
struct Walker {
    names: Names,
    scopes: Vec<Scope>,
    /// The keyword of the operation being walked.
    clause: String,
}

/// The variables of a statement whose tree starts at `start`.
fn names(tree: &Node, start: usize) -> Names {
    // The query's own scope runs on past its last token, where the cursor
    // may be.
    let mut walker = Walker {
        names: Names::default(),
        scopes: vec![Scope {
            variables: Vec::new(),
            end: usize::MAX,
        }],
        clause: String::new(),
    };
    walker.walk(tree, start, 0);
    walker.names
}

impl Walker {
    fn walk(&mut self, node: &Node, start: usize, depth: usize) {
        if depth > MAX_DEPTH * 4 {
            return;
        }
        for (at, child) in toolkit::children(node, start) {
            match child {
                Element::Node(inner) if inner.kind == SUBQUERY => self.subquery(inner, at, depth),
                Element::Node(inner) if inner.kind == CLAUSE => self.clause(inner, at, depth),
                Element::Node(inner) => self.walk(inner, at, depth + 1),
                Element::Token(token) => self.token(token, at, node.kind == OBJECT),
            }
        }
    }

    fn subquery(&mut self, node: &Node, start: usize, depth: usize) {
        let clause = std::mem::take(&mut self.clause);
        self.scopes.push(Scope {
            variables: Vec::new(),
            end: start + node.len(),
        });
        self.walk(node, start, depth + 1);
        self.scopes.pop();
        self.clause = clause;
    }

    /// An operation: its uses resolve as they are read; what it binds is
    /// visible from its end on.
    fn clause(&mut self, clause: &Node, start: usize, depth: usize) {
        let keyword = toolkit::significant(clause, start)
            .first()
            .map(|t| t.item.text.to_ascii_uppercase())
            .unwrap_or_default();
        let previous = std::mem::replace(&mut self.clause, keyword.clone());
        let mut bound: Vec<(String, Range<usize>)> = Vec::new();
        self.clause_walk(clause, start, depth, &mut bound);
        let end = start + clause.len();
        if keyword == "COLLECT"
            && let Some(scope) = self.scopes.last_mut()
        {
            // COLLECT hides the variables before it in its scope.
            for index in scope.variables.drain(..) {
                self.names.variables[index].visible.end = start;
            }
        }
        let origin = features::first_line(&clause.text());
        let collection = if keyword == "FOR" { for_collection(clause) } else { None };
        let scope_end = self.scopes.last().map_or(end, |s| s.end);
        for (i, (name, range)) in bound.into_iter().enumerate() {
            self.names.bindings.add(range.start, &name, range, true);
            let index = self.names.variables.len();
            self.names.variables.push(Variable {
                name,
                binding: self.names.bindings.list.len() - 1,
                origin: origin.clone(),
                collection: if i == 0 { collection.clone() } else { None },
                visible: end..scope_end,
            });
            if let Some(scope) = self.scopes.last_mut() {
                scope.variables.push(index);
            }
        }
        self.clause = previous;
    }

    fn clause_walk(&mut self, node: &Node, start: usize, depth: usize, bound: &mut Vec<(String, Range<usize>)>) {
        for (at, child) in toolkit::children(node, start) {
            match child {
                Element::Node(inner) if inner.kind == SUBQUERY => self.subquery(inner, at, depth),
                Element::Node(inner) if inner.kind == BINDING => {
                    for token in toolkit::significant(inner, at) {
                        bound.push((token.item.text.to_string(), toolkit::token_range(&token)));
                    }
                }
                // A traversal's own PRUNE.
                Element::Node(inner) if inner.kind == CLAUSE => self.clause(inner, at, depth + 1),
                Element::Node(inner) if depth < MAX_DEPTH * 4 => {
                    if inner.kind == OBJECT {
                        self.walk(inner, at, depth + 1);
                    } else {
                        self.clause_walk(inner, at, depth + 1, bound);
                    }
                }
                Element::Node(_) => {}
                Element::Token(token) => self.token(token, at, node.kind == OBJECT),
            }
        }
    }

    fn token(&mut self, token: &crate::lsp::syntax::Token, at: usize, in_object: bool) {
        if !matches!(token.kind, VARIABLE | COLLECTION) {
            return;
        }
        let range = at..at + token.len();
        let name = token.text.trim_matches(['`', '´']).to_string();
        match self.resolve(&name, at) {
            Some(index) => {
                let binding = &self.names.bindings.list[self.names.variables[index].binding];
                let scope = binding.scope;
                self.names.bindings.add(scope, &name, range.clone(), false);
                if in_object {
                    self.names.shorthands.push(range);
                }
            }
            None if token.kind == COLLECTION => {
                let in_for = self.clause == "FOR";
                self.names.collections.push((range, name, in_for));
            }
            // CURRENT, NEW, OLD and names bound nowhere in the text.
            None => self.names.bindings.add(usize::MAX, &name, range, false),
        }
    }

    /// The variable `name` refers to at `at`: the latest one visible, the
    /// innermost scope first.
    fn resolve(&self, name: &str, at: usize) -> Option<usize> {
        self.names
            .variables
            .iter()
            .enumerate()
            .rev()
            .find(|(_, v)| v.name == name && v.visible.start <= at && at < v.visible.end.max(v.visible.start + 1))
            .map(|(index, _)| index)
    }
}

/// The collection a FOR iterates, when it names one directly.
fn for_collection(clause: &Node) -> Option<String> {
    let tokens = toolkit::significant(clause, 0);
    let in_at = tokens
        .iter()
        .position(|t| t.item.kind == KEYWORD && t.item.text.eq_ignore_ascii_case("IN"))?;
    let next = tokens.get(in_at + 1)?;
    let after = tokens.get(in_at + 2);
    let plain = after.is_none_or(|t| t.item.kind == KEYWORD);
    (next.item.kind == COLLECTION && plain).then(|| next.item.text.trim_matches(['`', '´']).to_string())
}

impl Names {
    /// The variables visible at `at`, latest first, one per name.
    fn visible_at(&self, at: usize) -> Vec<&Variable> {
        let mut seen: Vec<&str> = Vec::new();
        let mut out = Vec::new();
        for variable in self.variables.iter().rev() {
            if variable.visible.start <= at && at <= variable.visible.end && !seen.contains(&variable.name.as_str()) {
                seen.push(&variable.name);
                out.push(variable);
            }
        }
        out
    }

    fn variable(&self, binding: usize) -> Option<&Variable> {
        self.variables.iter().find(|v| v.binding == binding)
    }
}

// ---------------------------------------------------------------------------
// The service
// ---------------------------------------------------------------------------

/// What a word being completed is made of: a name, or a bind
/// parameter's `@name`.
fn completes(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '@'
}

pub struct AqlService;

impl AqlService {
    fn names_at<'a>(&self, q: &'a Query<'_>, at: usize) -> Option<(&'a crate::lsp::analysis::Statement, Names)> {
        let (statement, _) = statement_at(q, at)?;
        Some((statement, names(&statement.tree, statement.range.start)))
    }
}

/// The significant tokens of a statement that end before `at`.
fn before(statement: &crate::lsp::analysis::Statement, at: usize) -> Vec<(SyntaxKind, String, usize)> {
    statement
        .tree
        .tokens(statement.range.start)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia() && t.start + t.item.len() <= at)
        .map(|t| (t.item.kind, t.item.text.to_string(), t.start))
        .collect()
}

impl LanguageService for AqlService {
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
        &AQL_KINDS
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        Some(toolkit::typed_range(q.text(), at, completes))
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        let (prefix_start, prefix) = toolkit::typed_prefix(q.text(), at, completes);
        let Some((statement, names)) = self.names_at(q, at) else {
            return completion_list(keyword_items(&["FOR", "LET", "RETURN", "WITH"], prefix, "operation", 0));
        };
        let tokens = before(statement, prefix_start);
        // Where the operation the cursor is in starts: what it binds is not
        // visible inside it.
        let clause_start = tokens
            .iter()
            .rev()
            .find(|(k, t, _)| *k == KEYWORD && OPERATIONS.iter().any(|o| o.eq_ignore_ascii_case(t)))
            .map_or(statement.range.start, |(_, _, start)| *start);
        let mut out = Vec::new();
        let last = tokens.last().map(|(k, t, _)| (*k, t.to_ascii_uppercase()));
        let variables = |out: &mut Vec<Completion>, rank: u8| {
            for variable in names.visible_at(prefix_start) {
                let own = names.bindings.list[variable.binding].occurrences[0].range.start >= clause_start;
                if !own {
                    out.extend(toolkit::name_item(
                        &variable.name,
                        CompletionKind::Variable,
                        &variable.origin,
                        prefix,
                        rank,
                    ));
                }
            }
        };
        let collections = |out: &mut Vec<Completion>, rank: u8| {
            toolkit::listing_items(q.catalog, &[], Fetch::Always, prefix, rank, out)
        };
        let mut more = false;
        match last {
            None => out.extend(keyword_items(&["FOR", "LET", "RETURN", "WITH"], prefix, "operation", 0)),
            // A new variable's name: nothing to offer.
            Some((KEYWORD, word)) if matches!(word.as_str(), "FOR" | "LET" | "INTO") => {}
            Some((VARIABLE, _))
                if current_clause(&tokens) == "FOR"
                    && !tokens
                        .iter()
                        .any(|(k, t, s)| *k == KEYWORD && *s >= clause_start && t.eq_ignore_ascii_case("IN")) =>
            {
                out.extend(keyword_items(&["IN"], prefix, "keyword", 0));
            }
            Some((KEYWORD, word)) if word == "WITH" => more |= collections(&mut out, 0),
            Some((OPERATOR, op)) if op == "." => {
                // Attributes of the variable before the dot.
                let target = tokens
                    .iter()
                    .rev()
                    .nth(1)
                    .map(|(_, t, _)| t.clone())
                    .unwrap_or_default();
                let variable = names
                    .visible_at(prefix_start)
                    .into_iter()
                    .find(|v| v.name == target)
                    .cloned();
                if let Some(collection) = variable.and_then(|v| v.collection) {
                    for attribute in q.catalog.children(std::slice::from_ref(&collection), Fetch::Always) {
                        if attribute.kind == NodeKind::Column {
                            out.extend(toolkit::name_item(
                                &attribute.name,
                                CompletionKind::Field,
                                &format!("{} (`{collection}`)", toolkit::node_detail(&attribute)),
                                prefix,
                                0,
                            ));
                        }
                    }
                }
            }
            Some((KEYWORD, word)) if word == "IN" && current_clause(&tokens) == "FOR" => {
                more |= collections(&mut out, 0);
                variables(&mut out, 1);
                out.extend(keyword_items(&["OUTBOUND", "INBOUND", "ANY"], prefix, "traversal", 2));
            }
            Some((KEYWORD, word))
                if matches!(word.as_str(), "OUTBOUND" | "INBOUND" | "ANY") && current_clause(&tokens) == "FOR" =>
            {
                variables(&mut out, 0);
                out.extend(keyword_items(
                    &["SHORTEST_PATH", "K_SHORTEST_PATHS", "K_PATHS", "ALL_SHORTEST_PATHS"],
                    prefix,
                    "path search",
                    2,
                ));
            }
            Some((kind, _)) if ends_operand(kind) => {
                // After a value: an operator word, or the next operation.
                let mut words: Vec<&str> = READ_OPERATIONS.to_vec();
                words.extend(["AND", "OR", "NOT", "IN", "LIKE"]);
                match current_clause(&tokens).as_str() {
                    "SORT" => words.extend(["ASC", "DESC"]),
                    "COLLECT" => words.extend(["AGGREGATE", "INTO", "KEEP", "WITH COUNT INTO"]),
                    "FOR" => words.extend(["GRAPH", "PRUNE", "OPTIONS"]),
                    _ => {}
                }
                out.extend(keyword_items(&words, prefix, "keyword", 1));
            }
            _ => {
                // An expression starts here.
                variables(&mut out, 0);
                toolkit::function_items(FUNCTIONS, prefix, 2, toolkit::paren_follows(q.text(), at), &mut out);
                if !prefix.is_empty() {
                    out.extend(keyword_items(
                        &["true", "false", "null", "NOT", "DISTINCT"],
                        prefix,
                        "keyword",
                        3,
                    ));
                    more |= collections(&mut out, 4);
                }
            }
        }
        let mut list = completion_list(out);
        list.incomplete |= more;
        list
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        if let Some(f) = find_function(FUNCTIONS, label) {
            return Some(f.card("aql"));
        }
        keyword_doc(label.split(' ').next().unwrap_or(label)).map(str::to_string)
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        let (statement, names) = self.names_at(q, at)?;
        let rel = at - statement.range.start;
        let cover = statement.tree.covering(rel.min(statement.tree.len()), Bias::Right)?;
        let token = cover.token.item;
        let range = statement.range.start + cover.token.start..statement.range.start + cover.token.start + token.len();
        let markdown = match token.kind {
            KEYWORD => keyword_doc(&token.text)?.to_string(),
            FUNCTION => find_function(FUNCTIONS, &token.text)?.card("aql"),
            VARIABLE => {
                let (binding, _) = names.bindings.at(range.start)?;
                let index = names.bindings.list.iter().position(|b| std::ptr::eq(b, binding))?;
                let variable = names.variable(index)?;
                let mut md = format!("**variable** `{}` — `{}`", variable.name, variable.origin);
                if let Some(collection) = &variable.collection {
                    md.push_str(&format!("\n\nEach document of the collection `{collection}`"));
                    if let Some(node) = toolkit::top_node(q.catalog, collection) {
                        md.push_str(&format!(" ({})", toolkit::node_detail(&node)));
                    }
                    md.push('.');
                }
                md
            }
            COLLECTION => {
                let name = token.text.trim_matches(['`', '´']);
                let node = toolkit::top_node(q.catalog, name)?;
                let attributes = q.catalog.children(std::slice::from_ref(&node.name), Fetch::Always);
                toolkit::catalog_card("collection", &node, &attributes, ("attribute", "attributes"))
            }
            FIELD => {
                // `variable.attribute`, for a FOR variable over a collection.
                let tokens = toolkit::significant(&statement.tree, statement.range.start);
                let index = tokens.iter().position(|t| t.start == range.start)?;
                let owner = tokens.get(index.checked_sub(2)?)?;
                if &*tokens.get(index - 1)?.item.text != "." {
                    return None;
                }
                let variable = names
                    .visible_at(range.start)
                    .into_iter()
                    .find(|v| *v.name == *owner.item.text)?;
                let collection = variable.collection.clone()?;
                let attribute = q
                    .catalog
                    .children(std::slice::from_ref(&collection), Fetch::Always)
                    .into_iter()
                    .find(|a| a.name == *token.text)?;
                format!(
                    "**attribute** `{}` — {} (`{collection}`)",
                    attribute.name,
                    toolkit::node_detail(&attribute)
                )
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
        self.names_at(q, at)
            .map(|(_, names)| {
                if names.bindings.at(at).is_some_and(|(b, _)| b.scope != usize::MAX) {
                    names.bindings.definition(at)
                } else {
                    Vec::new()
                }
            })
            .unwrap_or_default()
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        self.names_at(q, at)
            .map(|(_, names)| names.bindings.references(at, include_declaration))
            .unwrap_or_default()
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        self.names_at(q, at)
            .map(|(_, names)| names.bindings.highlights(at))
            .unwrap_or_default()
    }

    fn prepare_rename(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        let (_, names) = self.names_at(q, at)?;
        let (binding, occurrence) = names.bindings.at(at)?;
        (binding.scope != usize::MAX).then(|| occurrence.range.clone())
    }

    fn rename(&self, q: &Query<'_>, at: usize, new_name: &str) -> Result<Vec<Edit>, String> {
        let Some((_, names)) = self.names_at(q, at) else {
            return Ok(Vec::new());
        };
        if names.bindings.at(at).is_some_and(|(b, _)| b.scope == usize::MAX) {
            return Err("this name is bound outside the query".into());
        }
        let name = new_name.trim();
        if !toolkit::is_identifier(name) || is_keyword(name) {
            return Err(format!("`{name}` is not a variable name AQL accepts"));
        }
        let mut edits = names.bindings.rename(at, q.text(), |_| Ok(name.to_string()))?;
        // `{ old }` names an attribute too: keep it, as `{ old: new }`.
        for edit in &mut edits {
            if names.shorthands.contains(&edit.range) {
                edit.new_text = format!("{}: {name}", &q.text()[edit.range.clone()]);
            }
        }
        Ok(edits)
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = syntax_errors(q);
        let Some(collections) = q.catalog.complete(&[]).map(NameIndex::of) else {
            return out;
        };
        for statement in &q.analysis.statements {
            if q.cancel.is_cancelled() {
                break;
            }
            let names = names(&statement.tree, statement.range.start);
            let searched = statement.text.to_ascii_uppercase().contains("SEARCH");
            for (range, name, in_for) in &names.collections {
                if name.starts_with('_') || collections.get(name).is_some() {
                    continue;
                }
                // A view is iterated with SEARCH, and the catalog does not
                // list views.
                if *in_for && searched {
                    continue;
                }
                let message = if *in_for {
                    format!("no collection called `{name}` in the cached catalog")
                } else {
                    format!("`{name}` is no variable here, and no collection in the cached catalog")
                };
                out.push(unknown(range.clone(), message));
            }
        }
        out
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        let Some((statement, names)) = self.names_at(q, range.start) else {
            return Vec::new();
        };
        let rel = range.start - statement.range.start;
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
                let mut candidates: Vec<String> = names.visible_at(at.start).iter().map(|v| v.name.clone()).collect();
                if let Some(listed) = q.catalog.complete(&[]) {
                    candidates.extend(listed.iter().map(|n| n.name.clone()));
                }
                let known = candidates.iter().any(|c| *c == *token.text);
                if !known && let Some(near) = closest(&token.text, candidates.iter().map(String::as_str)) {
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

    /// Each statement, with the variables it binds.
    fn symbols(&self, q: &Query<'_>) -> Vec<Symbol> {
        let mut symbols = features::symbols(&q.analysis.tree, q.text(), &AQL_KINDS);
        for (symbol, statement) in symbols.iter_mut().zip(&q.analysis.statements) {
            let names = names(&statement.tree, statement.range.start);
            for variable in &names.variables {
                let range = names.bindings.list[variable.binding].occurrences[0].range.clone();
                symbol.children.push(Symbol {
                    name: variable.name.clone(),
                    detail: variable.origin.clone(),
                    kind: SymbolKind::Variable,
                    range: range.clone(),
                    selection: range,
                    children: Vec::new(),
                });
            }
        }
        symbols
    }
}

/// Whether a token ends an operand, so an operator or operation follows.
fn ends_operand(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        VARIABLE
            | COLLECTION
            | FIELD
            | PARAMETER
            | CONSTANT
            | SyntaxKind::NUMBER
            | SyntaxKind::STRING
            | SyntaxKind::CLOSE_BRACKET
    )
}

/// The operation the cursor is in, by its keyword.
fn current_clause(tokens: &[(SyntaxKind, String, usize)]) -> String {
    tokens
        .iter()
        .rev()
        .find(|(k, t, _)| *k == KEYWORD && OPERATIONS.iter().any(|o| o.eq_ignore_ascii_case(t)))
        .map(|(_, t, _)| t.to_ascii_uppercase())
        .unwrap_or_default()
}

/// A statement laid out one operation a line, the operations after a FOR
/// indented under it, and a subquery of several operations on lines of
/// its own between its brackets.
fn format_statement(tree: &Node) -> String {
    let pieces = toolkit::pieces(tree);
    let mut printer = toolkit::Printer::new();
    // For each open bracket: whether it is a subquery laid out on lines,
    // with the indent and FOR count outside it.
    let mut stack: Vec<(bool, usize, usize)> = Vec::new();
    let mut base = 0usize;
    let mut fors = 0usize;
    let mut previous: Option<toolkit::Piece<'_>> = None;
    let mut after_comment = false;
    for (i, piece) in pieces.iter().enumerate() {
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
        let in_line_brackets = stack.last().is_some_and(|(lines, _, _)| !lines);
        let operation = piece.kind == KEYWORD
            && OPERATIONS.contains(&upper.as_str())
            && (upper != "WITH" || previous.is_none())
            && !in_line_brackets;
        if operation {
            printer.set_indent(base + fors);
            if previous.is_some_and(|p| p.text != "(") {
                printer.line();
            }
            printer.token(piece.kind, piece.text);
            if upper == "FOR" {
                fors += 1;
            }
            previous = Some(*piece);
            after_comment = false;
            continue;
        }
        if let Some(before) = previous
            && !after_comment
        {
            if glued(&before, piece) {
                printer.glue();
            } else {
                printer.space();
            }
        }
        after_comment = false;
        match (piece.kind, piece.text) {
            (SyntaxKind::OPEN_BRACKET, "(") if subquery_on_lines(&pieces, i) => {
                printer.token(piece.kind, piece.text);
                stack.push((true, base, fors));
                base += fors + 1;
                fors = 0;
                printer.set_indent(base);
                printer.line();
            }
            (SyntaxKind::OPEN_BRACKET, _) => {
                printer.token(piece.kind, piece.text);
                stack.push((false, base, fors));
            }
            (SyntaxKind::CLOSE_BRACKET, _) => {
                if let Some((lines, outer_base, outer_fors)) = stack.pop()
                    && lines
                {
                    base = outer_base;
                    fors = outer_fors;
                    printer.set_indent(base + fors);
                    printer.line();
                }
                printer.token(piece.kind, piece.text);
            }
            _ => printer.token(piece.kind, piece.text),
        }
        previous = Some(*piece);
    }
    printer.finish()
}

/// Whether the bracket at `i` opens a subquery of more than one operation,
/// which is laid out on lines of its own.
fn subquery_on_lines(pieces: &[toolkit::Piece<'_>], i: usize) -> bool {
    let operation =
        |p: &toolkit::Piece<'_>| p.kind == KEYWORD && OPERATIONS.contains(&p.text.to_ascii_uppercase().as_str());
    if !pieces[i + 1..]
        .iter()
        .find(|p| !p.kind.is_comment())
        .is_some_and(operation)
    {
        return false;
    }
    let mut depth = 0usize;
    let mut count = 0;
    for piece in &pieces[i + 1..] {
        match piece.kind {
            SyntaxKind::OPEN_BRACKET => depth += 1,
            SyntaxKind::CLOSE_BRACKET if depth == 0 => break,
            SyntaxKind::CLOSE_BRACKET => depth -= 1,
            _ if depth == 0 && operation(piece) => count += 1,
            _ => {}
        }
    }
    count > 1
}

/// Whether two tokens go together with no space between them.
fn glued(before: &toolkit::Piece<'_>, piece: &toolkit::Piece<'_>) -> bool {
    let call = before.kind == FUNCTION && piece.text == "(";
    let member =
        before.text == "." || piece.text == "." || (piece.text == "[" && !piece.spaced && before.kind != KEYWORD);
    let opens = matches!(before.text, "(" | "[");
    let closes = matches!(piece.text, ")" | "]");
    let comma = piece.kind == COMMA;
    let colon = piece.text == ":" && before.kind == FIELD;
    let range = before.text == ".." || piece.text == "..";
    let sign = matches!(before.text, "-" | "+" | "!") && !piece.spaced && !before.spaced;
    call || member || opens || closes || comma || colon || range || sign
}

#[cfg(test)]
mod tests {
    use super::super::toolkit::fixture::{Fixture, Listing};
    use super::*;
    use crate::guard;

    const SHOP: &[Listing<'static>] = &[
        (
            &[],
            &[
                ("orders", NodeKind::Table, "document"),
                ("users", NodeKind::Table, "document"),
                ("knows", NodeKind::Table, "edge"),
            ],
        ),
        (
            &["orders"],
            &[
                ("_key", NodeKind::Column, "string"),
                ("status", NodeKind::Column, "string"),
                ("total", NodeKind::Column, "number"),
                ("customer", NodeKind::Column, "string"),
            ],
        ),
    ];

    const READS: &[&str] = &[
        "FOR u IN users RETURN u",
        "for u in users filter u.age > 30 sort u.name limit 10 return u.name",
        "FOR u IN users FILTER u.name == 'UPDATE users' RETURN u",
        "LET top = (FOR u IN users SORT u.score DESC LIMIT 3 RETURN u) RETURN top",
        "FOR u IN users COLLECT city = u.city WITH COUNT INTO n RETURN { city, n }",
        "FOR v, e, p IN 1..3 OUTBOUND 'users/1' GRAPH 'social' RETURN p",
        "WITH users FOR v IN 1..2 ANY 'users/1' knows RETURN v",
        "with users, `odd`, @@edges for v in 1..2 any 'users/1' graph 'g' return v",
        "WITH users LET n = 1 RETURN n",
        "FOR u IN @@coll FILTER u.age > @min RETURN u",
        "FOR u IN `odd collection` RETURN u.`update`",
        "FOR u IN users RETURN { call: u.call, apply: u.apply, zip: ZIP(['a'], [1]) }",
        "RETURN LENGTH(users)",
        "RETURN DISTINCT 1",
        "FOR d IN view SEARCH ANALYZER(d.text IN TOKENS('x', 'text_en'), 'text_en') RETURN d",
        "FOR u IN users\n  FILTER u.active\r\n  RETURN u",
        "FOR o IN orders\n  FILTER o.status == \"shipped\" AND o.total > 100\n  SORT o.total DESC\n  LIMIT 20\n  RETURN { id: o._key, customer: o.customer, total: o.total }",
        "FOR o IN orders COLLECT s = o.status AGGREGATE total = SUM(o.total), n = COUNT(o) INTO g KEEP o RETURN { s, total, n, ids: g[*].o._key }",
        "FOR v IN OUTBOUND SHORTEST_PATH 'users/1' TO 'users/2' knows RETURN v._key",
        "FOR u IN users LET friends = (FOR f IN 1..1 OUTBOUND u knows RETURN f.name) FILTER LENGTH(friends) > 0 && u.active ? true : false RETURN MERGE(u, { friends })",
        "FOR x IN [1, 2, 3] FILTER x NOT IN [2] RETURN x * -1",
    ];

    #[test]
    fn the_guards_reads_parse_without_errors() {
        for text in READS {
            let (tree, errors) = parse(text);
            assert!(errors.is_empty(), "{text}: {errors:?}");
            assert_eq!(tree.text(), *text);
            assert!(
                guard::classify_in(QueryLanguage::Aql, text).allowed_read_only(),
                "{text}"
            );
        }
        let (_, errors) = parse("FOR u users RETURN u");
        assert_eq!(errors[0].message, "expected IN");
        let (_, errors) = parse("LET x = (FOR u IN users RETURN u");
        assert_eq!(errors[0].message, "expected `)`");
    }

    #[test]
    fn names_are_variables_or_collections_by_scope() {
        let (tree, _) = parse("FOR u IN users LET n = u.name RETURN { n, x: orders }");
        let kinds: Vec<(String, SyntaxKind)> = toolkit::significant(&tree, 0)
            .into_iter()
            .map(|t| (t.item.text.to_string(), t.item.kind))
            .collect();
        assert!(kinds.contains(&("users".into(), COLLECTION)));
        assert!(kinds.contains(&("orders".into(), COLLECTION)));
        assert!(kinds.contains(&("name".into(), FIELD)));
        assert_eq!(kinds.iter().filter(|(t, k)| t == "u" && *k == VARIABLE).count(), 2);
    }

    #[test]
    fn completion_offers_operations_collections_variables_and_attributes() {
        assert_eq!(Fixture::new("aql", "fo‸").labels(), ["for"]);
        let f = Fixture::with_catalog("aql", "FOR o IN ‸", SHOP);
        let labels = f.labels();
        assert!(
            labels.starts_with(&["knows".to_string(), "orders".to_string(), "users".to_string()]),
            "{labels:?}"
        );
        assert!(labels.contains(&"OUTBOUND".to_string()));
        let f = Fixture::with_catalog("aql", "FOR o IN orders FILTER o.st‸", SHOP);
        assert_eq!(f.labels(), ["status", "customer"]);
        let f = Fixture::with_catalog("aql", "FOR o IN orders LET big = o.total > 100 FILTER b‸", SHOP);
        assert_eq!(f.labels()[0], "big");
        let f = Fixture::with_catalog("aql", "FOR o IN orders ‸", SHOP);
        assert!(f.offers("FILTER") && f.offers("RETURN") && f.offers("COLLECT"));
        let f = Fixture::with_catalog("aql", "FOR o IN orders SORT o.total ‸", SHOP);
        assert!(f.offers("DESC"));
        // COLLECT hides the variables before it.
        let f = Fixture::with_catalog("aql", "FOR o IN orders COLLECT s = o.status RETURN ‸", SHOP);
        let labels = f.labels();
        assert!(
            labels.contains(&"s".to_string()) && !labels.contains(&"o".to_string()),
            "{labels:?}"
        );
    }

    #[test]
    fn variables_have_definitions_references_and_renames() {
        let text = "FOR o IN orders LET t = o.total FILTER t > 1 RETURN { t, id: o._key }";
        let f = Fixture::new("aql", &text.replacen("FILTER t", "FILTER ‸t", 1));
        let q = f.query();
        let start = text.find("t =").unwrap();
        let expected = start..start + 1;
        assert_eq!(f.service().definition(&q, f.cursor), [expected]);
        assert_eq!(f.service().references(&q, f.cursor, true).len(), 3);
        assert_eq!(
            f.renamed("total").unwrap(),
            "FOR o IN orders LET total = o.total FILTER total > 1 RETURN { t: total, id: o._key }"
        );
        // A subquery's variable is its own.
        let f = Fixture::new("aql", "LET x = (FOR u IN users RETURN u) FOR ‸u IN orders RETURN u");
        assert_eq!(f.service().references(&f.query(), f.cursor, true).len(), 2);
        assert!(f.renamed("FOR").is_err());
    }

    #[test]
    fn hover_explains_variables_collections_attributes_and_functions() {
        let f = Fixture::with_catalog("aql", "FOR o IN orders RETURN ‸o", SHOP);
        assert_eq!(
            f.hover(),
            "**variable** `o` — `FOR o IN orders`\n\nEach document of the collection `orders` (document)."
        );
        let f = Fixture::with_catalog("aql", "FOR o IN ord‸ers RETURN o", SHOP);
        assert!(
            f.hover().starts_with("**collection** `orders` — document"),
            "{}",
            f.hover()
        );
        let f = Fixture::with_catalog("aql", "FOR o IN orders RETURN o.to‸tal", SHOP);
        assert_eq!(f.hover(), "**attribute** `total` — number (`orders`)");
        let f = Fixture::new("aql", "RETURN LEN‸GTH([1])");
        assert!(f.hover().contains("LENGTH(value)"), "{}", f.hover());
    }

    #[test]
    fn unknown_collections_are_warnings_and_typos_have_fixes() {
        let f = Fixture::with_catalog(
            "aql",
            "FOR o IN ordrs RETURN o\n\nFOR d IN view SEARCH d.x == 1 RETURN d\n\nRETURN LENGTH(usrs)",
            SHOP,
        );
        assert_eq!(
            f.messages(),
            [
                "no collection called `ordrs` in the cached catalog",
                "`usrs` is no variable here, and no collection in the cached catalog",
            ]
        );
        let f = Fixture::with_catalog("aql", "FOR o IN ordrs‸ RETURN o", SHOP);
        assert_eq!(f.actions()[0].title, "Change to `orders`");
    }

    #[test]
    fn formatting_puts_operations_on_lines_under_their_for() {
        let f = Fixture::new(
            "aql",
            "FOR o IN orders FILTER o.status==\"shipped\" FOR u IN users FILTER u._key==o.customer RETURN {id:o._key,user:u.name}",
        );
        let formatted = f.formatted();
        assert_eq!(
            formatted,
            "FOR o IN orders\n  FILTER o.status == \"shipped\"\n  FOR u IN users\n    FILTER u._key == o.customer\n    RETURN { id: o._key, user: u.name }"
        );
        assert_eq!(Fixture::new("aql", &formatted).formatted(), formatted);
        let f = Fixture::new(
            "aql",
            "LET top = (FOR u IN users SORT u.score DESC LIMIT 3 RETURN u) RETURN top",
        );
        let formatted = f.formatted();
        assert_eq!(
            formatted,
            "LET top = (\n  FOR u IN users\n    SORT u.score DESC\n    LIMIT 3\n    RETURN u\n)\nRETURN top"
        );
        assert_eq!(Fixture::new("aql", &formatted).formatted(), formatted);
    }

    #[test]
    fn signature_help_and_hints_for_functions() {
        let f = Fixture::new("aql", "RETURN SUBSTRING('abc', 1, ‸");
        let help = f.service().signature_help(&f.query(), f.cursor).unwrap();
        assert_eq!(help.active_parameter, 2);
        let f = Fixture::new("aql", "RETURN SUBSTRING(name, 1, 2)");
        let hints: Vec<String> = f
            .service()
            .inlay_hints(&f.query(), 0..f.text().len())
            .into_iter()
            .map(|h| h.label)
            .collect();
        assert_eq!(hints, ["offset:", "length:"]);
    }

    #[test]
    fn the_corpus_formats_stably_and_every_prefix_reads() {
        super::super::toolkit::fixture::corpus("aql", READS);
    }

    #[test]
    fn deep_nesting_and_two_mebibytes_are_read() {
        let deep = |depth: usize| format!("RETURN {}1{}", "(".repeat(depth), ")".repeat(depth));
        let big = |size: usize| {
            format!(
                "FOR u IN users FILTER {}true RETURN u",
                "u.a == 1 AND ".repeat(size / 13)
            )
        };
        super::super::toolkit::fixture::robustness("aql", deep, big);
    }
}
