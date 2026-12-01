//! The guard for Firestore. (DB-025, D-035)
//!
//! Over REST, Firestore is queried with a StructuredQuery sent to
//! `documents:runQuery`, which can only read. gridpnt accepts a small JSON
//! query that maps onto it, for example
//!
//! ```text
//! {"collection": "people", "select": ["name", "age"],
//!  "where": [["age", ">=", 18]], "orderBy": [["age", "desc"]], "limit": 100}
//! ```
//!
//! `collectionGroup` replaces `collection` to search every collection with
//! that id, and `parent` names the document a sub-collection is under
//! (`"users/alice"`). The text is parsed here into a `Query`; the backend
//! sends a StructuredQuery built from that, never the text itself.
//!
//! Anything that is not exactly one object of this shape is refused: unknown
//! or repeated keys, wrong value types, operators outside the list below, and
//! paths that could leave their collection or the database (`..`, empty
//! segments, `/` inside an id, absolute paths, URLs).
//!
//! Values in conditions are typed like this:
//! - a whole JSON number (no `.` or exponent) is an integer, and must fit in
//!   64 bits; any other number is a double (Firestore compares the two by
//!   value, so `18` matches a stored `18.0`);
//! - strings, `true`/`false` and `null` are themselves;
//! - a list is an array (a list inside a list is refused, as in Firestore);
//! - `{"timestamp": "2024-01-01T00:00:00Z"}` is a timestamp (RFC 3339);
//! - `{"reference": "users/alice"}` is a reference to a document, written as
//!   its path below the database;
//! - `{"bytes": "3q0="}` is bytes, written as standard base64.
//!
//! `["field", "==", null]` becomes Firestore's IS_NULL filter and
//! `["field", "!=", null]` its IS_NOT_NULL, as the client libraries do.
//! Several conditions must all hold.

use serde_json::{Map, Value, json};

use super::json::{self as strict, Json};
use super::{Kind, Verdict};

/// Longest query text accepted. A real query is a few hundred bytes.
const MAX_QUERY_BYTES: usize = 1024 * 1024;
/// Firestore's limit on one collection id, document id or field path.
const MAX_NAME_BYTES: usize = 1500;

/// A checked Firestore query.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Query {
    source: Source,
    /// The document the collection is under, as path segments
    /// (`["users", "alice"]`); empty for the top level.
    parent: Vec<String>,
    select: Option<Vec<String>>,
    filters: Vec<Filter>,
    /// Field paths with `ASCENDING` or `DESCENDING`.
    order: Vec<(String, &'static str)>,
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
enum Source {
    Collection(String),
    Group(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Filter {
    Field {
        path: String,
        op: &'static str,
        value: Literal,
    },
    Unary {
        path: String,
        op: &'static str,
    },
}

/// A value written in a condition, already typed.
#[derive(Debug, Clone, PartialEq)]
enum Literal {
    Null,
    Bool(bool),
    Integer(i64),
    Double(f64),
    String(String),
    Timestamp(String),
    /// A document path below the database, as segments.
    Reference(Vec<String>),
    /// Standard base64.
    Bytes(String),
    Array(Vec<Literal>),
}

// The allowlists below are data so that the language server offers exactly
// what this guard accepts (EDIT-005): it reads the same lists.

/// The keys a query may hold.
pub(crate) const KEYS: &[&str] = &[
    "collection",
    "collectionGroup",
    "parent",
    "select",
    "where",
    "orderBy",
    "limit",
    "offset",
];

/// Operators that compare a field with a value, as written and as the
/// REST API names them.
pub(crate) const BINARY_OPERATORS: &[(&str, &str)] = &[
    ("==", "EQUAL"),
    ("!=", "NOT_EQUAL"),
    ("<", "LESS_THAN"),
    ("<=", "LESS_THAN_OR_EQUAL"),
    (">", "GREATER_THAN"),
    (">=", "GREATER_THAN_OR_EQUAL"),
    ("in", "IN"),
    ("not-in", "NOT_IN"),
    ("array-contains", "ARRAY_CONTAINS"),
    ("array-contains-any", "ARRAY_CONTAINS_ANY"),
];

/// Operators that test a field alone.
pub(crate) const UNARY_OPERATORS: &[(&str, &str)] = &[
    ("is-null", "IS_NULL"),
    ("is-not-null", "IS_NOT_NULL"),
    ("is-nan", "IS_NAN"),
    ("is-not-nan", "IS_NOT_NAN"),
];

/// The object values a condition may compare with: `{"timestamp": ...}`
/// and the like.
pub(crate) const VALUE_TYPES: &[&str] = &["timestamp", "reference", "bytes"];

/// The directions `orderBy` takes, as written and as the REST API names
/// them.
pub(crate) const DIRECTIONS: &[(&str, &str)] = &[("asc", "ASCENDING"), ("desc", "DESCENDING")];

pub(super) fn classify(text: &str) -> Verdict {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim_matches([' ', '\t', '\n', '\r']).is_empty() {
        return Verdict::new(Kind::Empty, "nothing to run");
    }
    match parse(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

/// Parse and check one Firestore query.
pub(crate) fn parse(text: &str) -> Result<Query, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.len() > MAX_QUERY_BYTES {
        return Err("a Firestore query may be at most 1 MiB".into());
    }
    let Json::Object(pairs) = strict::parse(text)? else {
        return Err(r#"a Firestore query is one JSON object, such as {"collection": "people"}"#.into());
    };
    let mut collection = None;
    let mut group = None;
    let mut query = Query {
        source: Source::Collection(String::new()),
        parent: Vec::new(),
        select: None,
        filters: Vec::new(),
        order: Vec::new(),
        limit: None,
        offset: None,
    };
    // The reader has already refused repeated keys.
    for (key, value) in pairs {
        if !KEYS.contains(&key.as_str()) {
            return Err("a Firestore query may use only collection, collectionGroup, parent, \
                        select, where, orderBy, limit and offset"
                .into());
        }
        match key.as_str() {
            "collection" => collection = Some(id(string(value, "collection")?, "a collection id")?),
            "collectionGroup" => group = Some(id(string(value, "collectionGroup")?, "a collection id")?),
            "parent" => query.parent = document_path(&string(value, "parent")?, "`parent`")?,
            "select" => query.select = Some(select(value)?),
            "where" => query.filters = conditions(value)?,
            "orderBy" => query.order = orders(value)?,
            "limit" => query.limit = Some(count(value, "limit")?),
            "offset" => query.offset = Some(count(value, "offset")?),
            _ => {
                return Err("a Firestore query may use only collection, collectionGroup, parent, \
                            select, where, orderBy, limit and offset"
                    .into());
            }
        }
    }
    query.source = match (collection, group) {
        (Some(id), None) => Source::Collection(id),
        (None, Some(id)) => Source::Group(id),
        (Some(_), Some(_)) => return Err("give `collection` or `collectionGroup`, not both".into()),
        (None, None) => return Err("a Firestore query needs `collection` or `collectionGroup`".into()),
    };
    Ok(query)
}

impl Query {
    /// The document the query runs under, as path segments; empty for the
    /// top level of the database.
    pub(crate) fn parent(&self) -> &[String] {
        &self.parent
    }

    /// True for a collection-group query, whose documents may come from many
    /// collections.
    pub(crate) fn is_group(&self) -> bool {
        matches!(self.source, Source::Group(_))
    }

    /// The `limit` the query asked for, if any.
    pub(crate) fn limit(&self) -> Option<u32> {
        self.limit
    }

    /// The top-level field names `select` asks for, in its order and without
    /// `__name__`, so results can show them first.
    pub(crate) fn selected_fields(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for path in self.select.iter().flatten() {
            let first = first_segment(path);
            if first != "__name__" && !names.contains(&first) {
                names.push(first);
            }
        }
        names
    }

    /// The StructuredQuery for `runQuery`. `root` is the database's
    /// `projects/<p>/databases/<d>/documents`, which references are written
    /// under, and `limit` is the most documents to ask for.
    pub(crate) fn structured(&self, root: &str, limit: u32) -> Value {
        let (collection_id, all_descendants) = match &self.source {
            Source::Collection(id) => (id, false),
            Source::Group(id) => (id, true),
        };
        let mut query = Map::new();
        query.insert(
            "from".into(),
            json!([{"collectionId": collection_id, "allDescendants": all_descendants}]),
        );
        if let Some(fields) = &self.select {
            let fields: Vec<Value> = fields.iter().map(|path| json!({"fieldPath": path})).collect();
            query.insert("select".into(), json!({ "fields": fields }));
        }
        let mut filters: Vec<Value> = self.filters.iter().map(|f| filter_json(f, root)).collect();
        match filters.len() {
            0 => {}
            1 => {
                query.insert("where".into(), filters.remove(0));
            }
            _ => {
                query.insert(
                    "where".into(),
                    json!({"compositeFilter": {"op": "AND", "filters": filters}}),
                );
            }
        }
        if !self.order.is_empty() {
            let order: Vec<Value> = self
                .order
                .iter()
                .map(|(path, direction)| json!({"field": {"fieldPath": path}, "direction": direction}))
                .collect();
            query.insert("orderBy".into(), Value::Array(order));
        }
        if let Some(offset) = self.offset {
            query.insert("offset".into(), json!(offset));
        }
        query.insert("limit".into(), json!(limit));
        Value::Object(query)
    }
}

fn filter_json(filter: &Filter, root: &str) -> Value {
    match filter {
        Filter::Field { path, op, value } => json!({"fieldFilter": {
            "field": {"fieldPath": path},
            "op": op,
            "value": value_json(value, root),
        }}),
        Filter::Unary { path, op } => json!({"unaryFilter": {"op": op, "field": {"fieldPath": path}}}),
    }
}

/// A value in Firestore's REST form, such as `{"integerValue": "18"}`.
fn value_json(value: &Literal, root: &str) -> Value {
    match value {
        Literal::Null => json!({ "nullValue": null }),
        Literal::Bool(b) => json!({ "booleanValue": b }),
        // int64 travels as a string in JSON, so large values stay exact.
        Literal::Integer(n) => json!({ "integerValue": n.to_string() }),
        Literal::Double(x) => json!({ "doubleValue": x }),
        Literal::String(s) => json!({ "stringValue": s }),
        Literal::Timestamp(t) => json!({ "timestampValue": t }),
        Literal::Reference(path) => json!({ "referenceValue": format!("{root}/{}", path.join("/")) }),
        Literal::Bytes(b) => json!({ "bytesValue": b }),
        Literal::Array(items) => {
            let values: Vec<Value> = items.iter().map(|item| value_json(item, root)).collect();
            json!({"arrayValue": {"values": values}})
        }
    }
}

// ---------------------------------------------------------------------------
// The parts of a query
// ---------------------------------------------------------------------------

fn string(value: Json, key: &str) -> Result<String, String> {
    match value {
        Json::String(text) => Ok(text),
        _ => Err(format!("`{key}` must be a string")),
    }
}

/// Characters no id or field name may hold: control characters, which
/// includes U+0085, and the Unicode line and paragraph separators.
fn forbidden(c: char) -> bool {
    c.is_control() || c == '\u{2028}' || c == '\u{2029}'
}

/// One collection or document id. Firestore itself refuses `.`, `..` and
/// `__x__`; `/` would add a path segment.
fn id(name: String, what: &str) -> Result<String, String> {
    if name.is_empty() {
        return Err(format!("{what} cannot be empty"));
    }
    if name == "." || name == ".." {
        return Err(format!("{what} cannot be `.` or `..`"));
    }
    if name.contains('/') {
        return Err(format!("{what} cannot contain `/` (use `parent` for a sub-collection)"));
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(format!("{what} may be at most {MAX_NAME_BYTES} bytes"));
    }
    if name.chars().any(forbidden) {
        return Err(format!("{what} cannot contain control characters or line separators"));
    }
    if name.len() >= 4 && name.starts_with("__") && name.ends_with("__") {
        return Err(format!("{what} cannot look like `__name__`; Firestore reserves those"));
    }
    Ok(name)
}

/// A document path below the database, such as `users/alice`: pairs of
/// collection id and document id, with no leading or trailing `/`.
fn document_path(path: &str, what: &str) -> Result<Vec<String>, String> {
    let segments = path
        .split('/')
        .map(|segment| id(segment.to_string(), "every segment of a document path"))
        .collect::<Result<Vec<String>, String>>()?;
    if !segments.len().is_multiple_of(2) {
        return Err(format!(
            "{what} must name a document, as collection/document pairs such as `users/alice`"
        ));
    }
    Ok(segments)
}

/// A field path as Firestore writes it: segments joined by `.`, each a
/// simple name (letters, digits, `_`, not starting with a digit) or any text
/// in backticks, where `\` escapes a backtick or a backslash.
fn field_path(path: String) -> Result<String, String> {
    if path.is_empty() {
        return Err("a field path cannot be empty".into());
    }
    if path.len() > MAX_NAME_BYTES {
        return Err(format!("a field path may be at most {MAX_NAME_BYTES} bytes"));
    }
    let mut rest = path.as_str();
    loop {
        rest = match rest.strip_prefix('`') {
            Some(quoted) => quoted_segment(quoted)?,
            None => simple_segment(rest)?,
        };
        if rest.is_empty() {
            return Ok(path);
        }
        rest = rest
            .strip_prefix('.')
            .ok_or("in a field path, a quoted name must be followed by `.` or the end")?;
    }
}

/// A simple field name at the start of `text`; returns what follows it.
fn simple_segment(text: &str) -> Result<&str, String> {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len());
    let name = &text[..end];
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return Err(
            "a field name is letters, digits and `_`, not starting with a digit; put any other name in backticks"
                .into(),
        );
    }
    Ok(&text[end..])
}

/// The rest of a backticked field name, after its opening backtick;
/// returns what follows the closing one.
fn quoted_segment(text: &str) -> Result<&str, String> {
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '`' if at == 0 => return Err("a field name in backticks cannot be empty".into()),
            '`' => return Ok(&text[at + 1..]),
            '\\' => match chars.next() {
                Some((_, '`' | '\\')) => {}
                _ => return Err("inside backticks, `\\` may only escape a backtick or a backslash".into()),
            },
            c if forbidden(c) => {
                return Err("a field name cannot contain control characters or line separators".into());
            }
            _ => {}
        }
    }
    Err("a field name in backticks is missing its closing backtick".into())
}

/// The first segment of a checked field path, without backticks or escapes.
fn first_segment(path: &str) -> String {
    let Some(quoted) = path.strip_prefix('`') else {
        return path.split('.').next().unwrap_or(path).to_string();
    };
    let mut name = String::new();
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        match c {
            '`' => break,
            '\\' => name.extend(chars.next()),
            c => name.push(c),
        }
    }
    name
}

fn select(value: Json) -> Result<Vec<String>, String> {
    let Json::Array(items) = value else {
        return Err(r#"`select` must be a list of field paths, such as ["name", "age"]"#.into());
    };
    if items.is_empty() {
        return Err("`select` needs at least one field (leave it out for every field)".into());
    }
    items
        .into_iter()
        .map(|item| match item {
            Json::String(path) => field_path(path),
            _ => Err("every entry of `select` must be a field path string".into()),
        })
        .collect()
}

fn conditions(value: Json) -> Result<Vec<Filter>, String> {
    let Json::Array(items) = value else {
        return Err(r#"`where` must be a list of conditions, such as [["age", ">=", 18]]"#.into());
    };
    items.into_iter().map(condition).collect()
}

fn condition(item: Json) -> Result<Filter, String> {
    const SHAPE: &str = r#"each condition is [field, operator, value] or [field, "is-null"]"#;
    let Json::Array(parts) = item else {
        return Err(SHAPE.into());
    };
    let mut parts = parts.into_iter();
    let (Some(Json::String(field)), Some(Json::String(op))) = (parts.next(), parts.next()) else {
        return Err(SHAPE.into());
    };
    let value = parts.next();
    if parts.next().is_some() {
        return Err(SHAPE.into());
    }
    let path = field_path(field)?;
    if let Some(unary) = unary_op(&op) {
        return match value {
            None => Ok(Filter::Unary { path, op: unary }),
            Some(_) => Err(format!("`{op}` takes no value")),
        };
    }
    let Some(binary) = binary_op(&op) else {
        return Err("operators are ==, !=, <, <=, >, >=, in, not-in, array-contains, \
                    array-contains-any, is-null, is-not-null, is-nan and is-not-nan"
            .into());
    };
    let Some(value) = value else {
        return Err(format!("`{op}` needs a value"));
    };
    match (binary, value) {
        // As the client libraries do: equality with null is a null check.
        ("EQUAL", Json::Null) => Ok(Filter::Unary { path, op: "IS_NULL" }),
        ("NOT_EQUAL", Json::Null) => Ok(Filter::Unary {
            path,
            op: "IS_NOT_NULL",
        }),
        ("IN" | "NOT_IN" | "ARRAY_CONTAINS_ANY", Json::Array(items)) if !items.is_empty() => Ok(Filter::Field {
            path,
            op: binary,
            value: literal(Json::Array(items), false)?,
        }),
        ("IN" | "NOT_IN" | "ARRAY_CONTAINS_ANY", _) => Err(format!("`{op}` needs a non-empty list of values")),
        ("ARRAY_CONTAINS", Json::Array(_)) => Err("`array-contains` takes one value, not a list".into()),
        (op, value) => Ok(Filter::Field {
            path,
            op,
            value: literal(value, false)?,
        }),
    }
}

fn unary_op(op: &str) -> Option<&'static str> {
    UNARY_OPERATORS
        .iter()
        .find(|(written, _)| *written == op)
        .map(|(_, name)| *name)
}

fn binary_op(op: &str) -> Option<&'static str> {
    BINARY_OPERATORS
        .iter()
        .find(|(written, _)| *written == op)
        .map(|(_, name)| *name)
}

/// Type one written value. `in_list` is true for the items of a list,
/// which may not be lists themselves.
fn literal(value: Json, in_list: bool) -> Result<Literal, String> {
    Ok(match value {
        Json::Null => Literal::Null,
        Json::Bool(b) => Literal::Bool(b),
        Json::Integer(n) => Literal::Integer(n),
        Json::Double(x) => Literal::Double(x),
        Json::String(s) => Literal::String(s),
        Json::Array(_) if in_list => return Err("a list inside a list is not a Firestore value".into()),
        Json::Array(items) => Literal::Array(
            items
                .into_iter()
                .map(|item| literal(item, true))
                .collect::<Result<_, _>>()?,
        ),
        Json::Object(pairs) => typed(pairs)?,
    })
}

/// `{"timestamp": ...}`, `{"reference": ...}` or `{"bytes": ...}`.
fn typed(pairs: Vec<(String, Json)>) -> Result<Literal, String> {
    const KINDS: &str = r#"an object value must be {"timestamp": "..."}, {"reference": "..."} or {"bytes": "..."}"#;
    let mut pairs = pairs.into_iter();
    let (Some((kind, Json::String(text))), None) = (pairs.next(), pairs.next()) else {
        return Err(KINDS.into());
    };
    if !VALUE_TYPES.contains(&kind.as_str()) {
        return Err(KINDS.into());
    }
    match kind.as_str() {
        "timestamp" if is_timestamp(&text) => Ok(Literal::Timestamp(text)),
        "timestamp" => Err("a timestamp is RFC 3339 text, such as 2024-01-01T00:00:00Z".into()),
        "reference" => Ok(Literal::Reference(document_path(&text, "a reference")?)),
        "bytes" if is_base64(&text) => Ok(Literal::Bytes(text)),
        "bytes" => Err("bytes are written as standard base64".into()),
        _ => Err(KINDS.into()),
    }
}

/// `YYYY-MM-DDTHH:MM:SS`, an optional fraction of up to nine digits, then
/// `Z` or an offset such as `+05:30`.
fn is_timestamp(text: &str) -> bool {
    let b = text.as_bytes();
    let two = |at: usize, low: u32, high: u32| match b.get(at..at + 2) {
        Some([x, y]) if x.is_ascii_digit() && y.is_ascii_digit() => {
            let n = u32::from(x - b'0') * 10 + u32::from(y - b'0');
            (low..=high).contains(&n)
        }
        _ => false,
    };
    let date_time = b.len() >= 20
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && two(5, 1, 12)
        && b[7] == b'-'
        && two(8, 1, 31)
        && b[10] == b'T'
        && two(11, 0, 23)
        && b[13] == b':'
        && two(14, 0, 59)
        && b[16] == b':'
        && two(17, 0, 59);
    if !date_time {
        return false;
    }
    let mut zone = &b[19..];
    if let Some(fraction) = zone.strip_prefix(b".") {
        let digits = fraction.iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 || digits > 9 {
            return false;
        }
        zone = &fraction[digits..];
    }
    let offset = b.len() - zone.len();
    match zone {
        [b'Z'] => true,
        [b'+' | b'-', _, _, b':', _, _] => two(offset + 1, 0, 23) && two(offset + 4, 0, 59),
        _ => false,
    }
}

/// Standard base64 with padding (RFC 4648 section 4).
fn is_base64(text: &str) -> bool {
    let body = text.trim_end_matches('=');
    text.len().is_multiple_of(4)
        && text.len() - body.len() <= 2
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

fn orders(value: Json) -> Result<Vec<(String, &'static str)>, String> {
    const SHAPE: &str = r#"`orderBy` is a list of [field, "asc" or "desc"] pairs"#;
    let Json::Array(items) = value else {
        return Err(SHAPE.into());
    };
    items
        .into_iter()
        .map(|item| {
            let Json::Array(pair) = item else {
                return Err(SHAPE.to_string());
            };
            let mut pair = pair.into_iter();
            let (Some(Json::String(field)), Some(Json::String(direction)), None) =
                (pair.next(), pair.next(), pair.next())
            else {
                return Err(SHAPE.to_string());
            };
            let Some(&(_, direction)) = DIRECTIONS.iter().find(|(written, _)| *written == direction) else {
                return Err(SHAPE.to_string());
            };
            Ok((field_path(field)?, direction))
        })
        .collect()
}

/// `limit` or `offset`: a whole number Firestore can hold (an int32).
fn count(value: Json, key: &str) -> Result<u32, String> {
    match value {
        Json::Integer(n) if (0..=i64::from(i32::MAX)).contains(&n) => Ok(n as u32),
        _ => Err(format!("`{key}` must be a whole number from 0 to 2147483647")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "projects/p/databases/(default)/documents";

    #[test]
    fn a_full_query_becomes_one_structured_query() {
        let query = parse(
            r#"{"collection": "people", "select": ["name", "`first name`.x"],
                "where": [["age", ">=", 18], ["nick", "==", null], ["n", "in", [1, 2.5]],
                          ["at", "<", {"timestamp": "2024-01-01T00:00:00Z"}],
                          ["owner", "==", {"reference": "users/alice"}], ["s", "is-nan"]],
                "orderBy": [["age", "desc"]], "limit": 50, "offset": 2}"#,
        )
        .unwrap();
        assert_eq!(query.limit(), Some(50));
        assert!(!query.is_group());
        assert_eq!(query.selected_fields(), ["name", "first name"]);
        assert_eq!(
            query.structured(ROOT, 11),
            json!({
                "from": [{"collectionId": "people", "allDescendants": false}],
                "select": {"fields": [{"fieldPath": "name"}, {"fieldPath": "`first name`.x"}]},
                "where": {"compositeFilter": {"op": "AND", "filters": [
                    {"fieldFilter": {"field": {"fieldPath": "age"}, "op": "GREATER_THAN_OR_EQUAL",
                                     "value": {"integerValue": "18"}}},
                    {"unaryFilter": {"op": "IS_NULL", "field": {"fieldPath": "nick"}}},
                    {"fieldFilter": {"field": {"fieldPath": "n"}, "op": "IN", "value": {"arrayValue": {"values": [
                        {"integerValue": "1"}, {"doubleValue": 2.5}]}}}},
                    {"fieldFilter": {"field": {"fieldPath": "at"}, "op": "LESS_THAN",
                                     "value": {"timestampValue": "2024-01-01T00:00:00Z"}}},
                    {"fieldFilter": {"field": {"fieldPath": "owner"}, "op": "EQUAL",
                                     "value": {"referenceValue": format!("{ROOT}/users/alice")}}},
                    {"unaryFilter": {"op": "IS_NAN", "field": {"fieldPath": "s"}}},
                ]}},
                "orderBy": [{"field": {"fieldPath": "age"}, "direction": "DESCENDING"}],
                "offset": 2,
                "limit": 11,
            })
        );
    }

    #[test]
    fn a_group_query_with_one_condition_and_a_parent() {
        let query =
            parse(r#"{"collectionGroup": "orders", "parent": "users/alice", "where": [["x", "!=", null]]}"#).unwrap();
        assert!(query.is_group());
        assert_eq!(query.parent(), ["users", "alice"]);
        assert_eq!(
            query.structured(ROOT, 3),
            json!({
                "from": [{"collectionId": "orders", "allDescendants": true}],
                "where": {"unaryFilter": {"op": "IS_NOT_NULL", "field": {"fieldPath": "x"}}},
                "limit": 3,
            })
        );
    }

    #[test]
    fn field_paths_and_their_first_names() {
        for (path, first) in [
            ("a", "a"),
            ("a.b.c", "a"),
            ("_x9", "_x9"),
            ("`a.b`.c", "a.b"),
            (r"`back\`tick`", "back`tick"),
            (r"`slash\\`.x", r"slash\"),
            ("`☃`", "☃"),
        ] {
            assert_eq!(field_path(path.into()).unwrap(), path);
            assert_eq!(first_segment(path), first);
        }
        for bad in ["", "a.", ".a", "a..b", "9a", "a-b", "`a`b", "``", "`a", r"`a\b`", "a b"] {
            assert!(field_path(bad.into()).is_err(), "{bad}");
        }
    }

    #[test]
    fn timestamps_and_base64() {
        for good in [
            "2024-01-01T00:00:00Z",
            "2024-02-29T23:59:59.123456789Z",
            "1970-01-01T00:00:00.5-08:00",
        ] {
            assert!(is_timestamp(good), "{good}");
        }
        for bad in [
            "2024-01-01",
            "2024-01-01T00:00:00",
            "2024-00-01T00:00:00Z",
            "2024-01-32T00:00:00Z",
            "2024-01-01T24:00:00Z",
            "2024-01-01T00:00:00.Z",
            "2024-01-01T00:00:00.1234567890Z",
            "2024-01-01T00:00:00+5:30",
            "2024-01-01t00:00:00z",
            "2024-01-01T00:00:00Zjunk",
        ] {
            assert!(!is_timestamp(bad), "{bad}");
        }
        assert!(is_base64("") && is_base64("3q0=") && is_base64("AQID"));
        assert!(!is_base64("3q0") && !is_base64("3q=0") && !is_base64("a===") && !is_base64("3q-_"));
    }
}
