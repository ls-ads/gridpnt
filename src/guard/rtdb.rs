//! A Firebase Realtime Database read, as one strict JSON object. (DB-051)
//!
//! ```json
//! {"path": "users", "orderBy": "age", "startAt": 18, "limitToFirst": 10}
//! ```
//!
//! `path` (required, `""` for the root) names the node whose children
//! become rows; the rest are the REST API's documented filters: `orderBy`
//! (`$key`, `$value`, `$priority` or a child path such as `address/city`),
//! `startAt`, `endAt` and `equalTo` (a string, number or boolean) and
//! `limitToFirst` or `limitToLast` (a whole number from 1). Every other key
//! is refused, so no option that changes what a request does (`print`,
//! `callback`, `format`, `shallow`, a method override) can be written.
//!
//! A path segment, and each part of an `orderBy` child path, must be a key
//! the database could hold: none of `. $ # [ ] /` (which it refuses in keys),
//! nor `?`, `%` or `\`, nor control characters or line breaks. So a path can
//! never end in `.json` early, add a query string, climb with `..` or name a
//! special location such as `.settings`.
//!
//! The REST API reads with `GET`, which never writes; gridpnt sends only
//! `GET`, and never a method override.

use serde_json::Value;

use super::json::{self as strict, Json, to_value};
use super::{Kind, Verdict};

/// The database's limit on key length, in bytes.
const MAX_KEY_BYTES: usize = 768;
/// The database's limit on path depth.
pub const MAX_DEPTH: usize = 32;

/// How children are ordered, and what the filters compare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    Key,
    Value,
    Priority,
    /// A child's value at this path.
    Child(Vec<String>),
}

impl Order {
    /// The `orderBy` value as the REST API reads it, before JSON quoting.
    pub fn name(&self) -> String {
        match self {
            Order::Key => "$key".into(),
            Order::Value => "$value".into(),
            Order::Priority => "$priority".into(),
            Order::Child(path) => path.join("/"),
        }
    }
}

/// How many children to read, from which end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    First(u64),
    Last(u64),
}

/// A checked query.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    /// The node's path from the root; empty for the root.
    pub path: Vec<String>,
    pub order_by: Option<Order>,
    pub start_at: Option<Value>,
    pub end_at: Option<Value>,
    pub equal_to: Option<Value>,
    pub limit: Option<Limit>,
}

/// The keys a query may hold: `path` and the REST API's documented
/// filters. The language server offers exactly these.
pub const KEYS: &[&str] = &[
    "path",
    "orderBy",
    "startAt",
    "endAt",
    "equalTo",
    "limitToFirst",
    "limitToLast",
];

/// What `orderBy` may name besides a child path.
pub const ORDER_BY_SPECIAL: &[&str] = &["$key", "$value", "$priority"];

pub(super) fn classify(text: &str) -> Verdict {
    match parse(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

/// Check `text` and return the read it asks for.
pub fn parse(text: &str) -> Result<Query, String> {
    let Json::Object(pairs) = strict::parse(text)? else {
        return Err("a Realtime Database query is one JSON object, such as {\"path\": \"users\"}".into());
    };
    let mut query = Query {
        path: Vec::new(),
        order_by: None,
        start_at: None,
        end_at: None,
        equal_to: None,
        limit: None,
    };
    let mut named_path = false;
    for (key, value) in &pairs {
        if !KEYS.contains(&key.as_str()) {
            return Err(format!(
                "`{key}` is not part of a Realtime Database query (use path, orderBy, startAt, endAt, equalTo, limitToFirst or limitToLast)"
            ));
        }
        match key.as_str() {
            "path" => {
                let Json::String(path) = value else {
                    return Err("`path` is a string, such as \"users/alice\" (\"\" for the root)".into());
                };
                query.path = parse_path(path)?;
                named_path = true;
            }
            "orderBy" => {
                let Json::String(order) = value else {
                    return Err("`orderBy` is \"$key\", \"$value\", \"$priority\" or a child path".into());
                };
                query.order_by = Some(parse_order(order)?);
            }
            "startAt" => query.start_at = Some(bound(key, value)?),
            "endAt" => query.end_at = Some(bound(key, value)?),
            "equalTo" => query.equal_to = Some(bound(key, value)?),
            "limitToFirst" | "limitToLast" => {
                let count = match value {
                    Json::Integer(n) if *n >= 1 => *n as u64,
                    _ => return Err(format!("`{key}` is a whole number from 1")),
                };
                if query.limit.is_some() {
                    return Err("use one of `limitToFirst` and `limitToLast`".into());
                }
                query.limit = Some(if key == "limitToFirst" {
                    Limit::First(count)
                } else {
                    Limit::Last(count)
                });
            }
            _ => {
                return Err(format!(
                    "`{key}` is not part of a Realtime Database query (use path, orderBy, startAt, endAt, equalTo, limitToFirst or limitToLast)"
                ));
            }
        }
    }
    if !named_path {
        return Err("a Realtime Database query names its `path` (\"\" for the root)".into());
    }
    let filtered = query.start_at.is_some() || query.end_at.is_some() || query.equal_to.is_some();
    if query.equal_to.is_some() && (query.start_at.is_some() || query.end_at.is_some()) {
        return Err("`equalTo` cannot be combined with `startAt` or `endAt`".into());
    }
    match &query.order_by {
        None if filtered => {
            return Err("`startAt`, `endAt` and `equalTo` compare what `orderBy` names, so name it".into());
        }
        Some(Order::Key)
            if [&query.start_at, &query.end_at, &query.equal_to]
                .into_iter()
                .flatten()
                .any(|v| !v.is_string()) =>
        {
            return Err("keys are strings, so with \"$key\" the bounds are strings too".into());
        }
        _ => {}
    }
    Ok(query)
}

/// A path such as `users/alice`, or `""` for the root.
fn parse_path(path: &str) -> Result<Vec<String>, String> {
    if path.is_empty() {
        return Ok(Vec::new());
    }
    let segments: Vec<String> = path.split('/').map(str::to_string).collect();
    if segments.len() > MAX_DEPTH {
        return Err(format!("a path is at most {MAX_DEPTH} keys deep"));
    }
    for segment in &segments {
        check_key(segment)?;
    }
    Ok(segments)
}

fn parse_order(order: &str) -> Result<Order, String> {
    match order {
        special if ORDER_BY_SPECIAL.contains(&special) => Ok(match special {
            "$key" => Order::Key,
            "$value" => Order::Value,
            _ => Order::Priority,
        }),
        "" => Err("`orderBy` cannot be empty".into()),
        child => {
            let path = parse_path(child)?;
            Ok(Order::Child(path))
        }
    }
}

/// A `startAt`, `endAt` or `equalTo` value: a string, number or boolean.
fn bound(key: &str, value: &Json) -> Result<Value, String> {
    match value {
        Json::String(_) | Json::Integer(_) | Json::Double(_) | Json::Bool(_) => Ok(to_value(value)),
        _ => Err(format!("`{key}` is a string, a number or true or false")),
    }
}

/// One key of a path: something the database could hold as a key, and
/// nothing that could change the request it goes into.
pub fn check_key(key: &str) -> Result<(), String> {
    if key.is_empty() {
        return Err("a path has an empty key (`//`, or a `/` at either end)".into());
    }
    if key.len() > MAX_KEY_BYTES {
        return Err(format!("a key is at most {MAX_KEY_BYTES} bytes"));
    }
    if let Some(c) = key
        .chars()
        .find(|c| matches!(c, '.' | '$' | '#' | '[' | ']' | '/' | '?' | '%' | '\\'))
    {
        return Err(format!("`{c}` is not allowed in a key"));
    }
    if key
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("control characters and line breaks are not allowed in a key".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_query_is_read_into_its_parts() {
        let query =
            parse(r#"{"path": "users/alice", "orderBy": "address/city", "startAt": "A", "limitToLast": 3}"#).unwrap();
        assert_eq!(query.path, ["users", "alice"]);
        assert_eq!(
            query.order_by,
            Some(Order::Child(vec!["address".into(), "city".into()]))
        );
        assert_eq!(query.start_at, Some(json!("A")));
        assert_eq!(query.limit, Some(Limit::Last(3)));
        assert_eq!(query.order_by.unwrap().name(), "address/city");
        assert!(parse(r#"{"path": ""}"#).unwrap().path.is_empty());
        assert_eq!(
            parse(r#"{"path": "x", "orderBy": "$value", "equalTo": 2.5}"#)
                .unwrap()
                .equal_to,
            Some(json!(2.5))
        );
    }
}
