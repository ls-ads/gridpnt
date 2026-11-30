//! CouchDB's Mango query (`POST /{db}/_find`), which only reads, as one
//! strict JSON object. (DB-035, D-035)
//!
//! The object holds a `selector` and CouchDB's read options (`fields`,
//! `sort`, `limit`, `skip`, `use_index`, `bookmark`, `r`, `stale`, `update`,
//! `stable`, `execution_stats`, `conflicts`), and optionally gridpnt's
//! `database`. Unknown or repeated keys, wrong types, a database name
//! CouchDB would not accept, and trailing text are refused.

use serde_json::{Map, Number, Value};

use super::json::{self as strict, Json};
use super::{Kind, Verdict};

/// A checked find: the database it names (if any) and the `_find` body.
#[derive(Debug, Clone, PartialEq)]
pub struct Find {
    pub database: Option<String>,
    pub body: Value,
}

pub(super) fn classify(text: &str) -> Verdict {
    match parse(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

/// Check `text` and return the find it asks for.
pub fn parse(text: &str) -> Result<Find, String> {
    let Json::Object(pairs) = strict::parse(text)? else {
        return Err("a Mango query is one JSON object".into());
    };
    let mut database = None;
    let mut body = Map::new();
    let mut seen: Vec<&str> = Vec::new();
    for (key, value) in &pairs {
        if seen.contains(&key.as_str()) {
            return Err(format!("`{key}` is given twice"));
        }
        seen.push(key);
        let ok = match key.as_str() {
            "database" => {
                let Json::String(name) = value else {
                    return Err("`database` is a database name".into());
                };
                check_database(name)?;
                database = Some(name.clone());
                continue;
            }
            "selector" => matches!(value, Json::Object(_)),
            "fields" => strings(value),
            "sort" => matches!(value, Json::Array(items) if items.iter().all(sort_item)),
            "limit" | "skip" | "r" => matches!(value, Json::Integer(n) if *n >= 0),
            "use_index" => matches!(value, Json::String(_)) || strings(value),
            "bookmark" => matches!(value, Json::String(_)),
            "stale" => matches!(value, Json::String(s) if s == "ok"),
            "update" | "stable" | "execution_stats" | "conflicts" => matches!(value, Json::Bool(_)),
            _ => return Err(format!("`{key}` is not a Mango find option")),
        };
        if !ok {
            return Err(format!("`{key}` has the wrong type"));
        }
        body.insert(key.clone(), to_value(value));
    }
    if !body.contains_key("selector") {
        return Err("a Mango query needs a `selector`".into());
    }
    Ok(Find {
        database,
        body: Value::Object(body),
    })
}

/// CouchDB's rule for database names: a lowercase letter, then lowercase
/// letters, digits and `_ $ ( ) + - /`.
pub fn check_database(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_$()+-/".contains(c));
    if valid {
        Ok(())
    } else {
        Err(format!("`{name}` is not a CouchDB database name"))
    }
}

fn strings(value: &Json) -> bool {
    matches!(value, Json::Array(items) if items.iter().all(|i| matches!(i, Json::String(_))))
}

fn sort_item(item: &Json) -> bool {
    match item {
        Json::String(_) => true,
        Json::Object(pairs) => {
            pairs.len() == 1 && matches!(&pairs[0].1, Json::String(dir) if dir == "asc" || dir == "desc")
        }
        _ => false,
    }
}

fn to_value(value: &Json) -> Value {
    match value {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Integer(n) => Value::Number((*n).into()),
        Json::Double(f) => Number::from_f64(*f).map_or(Value::Null, Value::Number),
        Json::String(s) => Value::String(s.clone()),
        Json::Array(items) => Value::Array(items.iter().map(to_value).collect()),
        Json::Object(pairs) => Value::Object(pairs.iter().map(|(k, v)| (k.clone(), to_value(v))).collect()),
    }
}
