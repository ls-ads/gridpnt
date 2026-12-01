//! The query language for vector databases: one strict JSON object that
//! reads. (DB-037, D-035)
//!
//! ```json
//! {"collection": "docs", "vector": [0.1, 0.2], "filter": {...}, "limit": 10}
//! ```
//!
//! `vector` searches for the nearest records and `ids` fetches records by
//! id; with neither, records are read in the store's order. `filter` is the
//! store's own filter (an object, or Milvus's expression string), `fields`
//! picks payload fields, `namespace` names a Pinecone namespace or a
//! Weaviate tenant, `using` names a vector field, and `include_vectors`
//! shows each record's vector. Any other key, a repeated key, a wrong type
//! or trailing text is refused, so no write can be named.

use serde_json::{Map, Number, Value};

use super::json::{self as strict, Json};
use super::{Kind, Verdict};

/// The most numbers a query vector or ids a fetch may hold.
const MAX_ITEMS: usize = 65_536;

#[derive(Debug, Clone, PartialEq)]
pub enum Search {
    /// Read records in the store's order.
    Scan,
    /// The records nearest this vector.
    Nearest(Vec<f64>),
    /// These records (ids are strings or integers).
    Ids(Vec<Value>),
}

/// A checked vector database read.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorQuery {
    pub collection: Option<String>,
    pub search: Search,
    pub filter: Option<Value>,
    pub limit: Option<u64>,
    pub fields: Option<Vec<String>>,
    pub namespace: Option<String>,
    pub using: Option<String>,
    pub include_vectors: bool,
}

/// The keys a vector query may hold. The language server offers exactly
/// these.
pub const KEYS: &[&str] = &[
    "collection",
    "vector",
    "ids",
    "filter",
    "limit",
    "fields",
    "namespace",
    "using",
    "include_vectors",
];

pub(super) fn classify(text: &str) -> Verdict {
    match parse(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

fn name(key: &str, value: &Json) -> Result<String, String> {
    match value {
        Json::String(s) if !s.is_empty() => Ok(s.clone()),
        _ => Err(format!("`{key}` is a non-empty string")),
    }
}

/// Check `text` and return the read it asks for.
pub fn parse(text: &str) -> Result<VectorQuery, String> {
    let Json::Object(pairs) = strict::parse(text)? else {
        return Err("a vector query is one JSON object".into());
    };
    let mut query = VectorQuery {
        collection: None,
        search: Search::Scan,
        filter: None,
        limit: None,
        fields: None,
        namespace: None,
        using: None,
        include_vectors: false,
    };
    let mut seen: Vec<&str> = Vec::new();
    for (key, value) in &pairs {
        if seen.contains(&key.as_str()) {
            return Err(format!("`{key}` is given twice"));
        }
        seen.push(key);
        if !KEYS.contains(&key.as_str()) {
            return Err(format!("`{key}` is not part of a vector query"));
        }
        match key.as_str() {
            "collection" => query.collection = Some(name(key, value)?),
            "namespace" => query.namespace = Some(name(key, value)?),
            "using" => query.using = Some(name(key, value)?),
            "vector" => {
                let Json::Array(items) = value else {
                    return Err("`vector` is a list of numbers".into());
                };
                if items.is_empty() || items.len() > MAX_ITEMS {
                    return Err(format!("`vector` holds 1 to {MAX_ITEMS} numbers"));
                }
                let numbers = items
                    .iter()
                    .map(|item| match item {
                        Json::Integer(n) => Ok(*n as f64),
                        Json::Double(f) => Ok(*f),
                        _ => Err("`vector` is a list of numbers".to_string()),
                    })
                    .collect::<Result<Vec<f64>, String>>()?;
                query.search = Search::Nearest(numbers);
            }
            "ids" => {
                let Json::Array(items) = value else {
                    return Err("`ids` is a list of strings or integers".into());
                };
                if items.is_empty() || items.len() > MAX_ITEMS {
                    return Err(format!("`ids` holds 1 to {MAX_ITEMS} ids"));
                }
                let ids = items
                    .iter()
                    .map(|item| match item {
                        Json::String(s) => Ok(Value::String(s.clone())),
                        Json::Integer(n) => Ok(Value::from(*n)),
                        _ => Err("`ids` is a list of strings or integers".to_string()),
                    })
                    .collect::<Result<Vec<Value>, String>>()?;
                query.search = Search::Ids(ids);
            }
            "filter" => match value {
                Json::Object(_) | Json::String(_) => query.filter = Some(to_value(value)),
                _ => return Err("`filter` is the store's filter: an object, or Milvus's expression".into()),
            },
            "limit" => match value {
                Json::Integer(n) if *n >= 0 => query.limit = Some(*n as u64),
                _ => return Err("`limit` is a whole number".into()),
            },
            "fields" => {
                let Json::Array(items) = value else {
                    return Err("`fields` is a list of field names".into());
                };
                let fields = items
                    .iter()
                    .map(|item| match item {
                        Json::String(s) => Ok(s.clone()),
                        _ => Err("`fields` is a list of field names".to_string()),
                    })
                    .collect::<Result<Vec<String>, String>>()?;
                query.fields = Some(fields);
            }
            "include_vectors" => match value {
                Json::Bool(b) => query.include_vectors = *b,
                _ => return Err("`include_vectors` is true or false".into()),
            },
            _ => return Err(format!("`{key}` is not part of a vector query")),
        }
    }
    if seen.contains(&"vector") && seen.contains(&"ids") {
        return Err("give `vector` to search or `ids` to fetch, not both".into());
    }
    Ok(query)
}

fn to_value(value: &Json) -> Value {
    match value {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Integer(n) => Value::Number((*n).into()),
        Json::Double(f) => Number::from_f64(*f).map_or(Value::Null, Value::Number),
        Json::String(s) => Value::String(s.clone()),
        Json::Array(items) => Value::Array(items.iter().map(to_value).collect()),
        Json::Object(pairs) => {
            let object: Map<String, Value> = pairs.iter().map(|(k, v)| (k.clone(), to_value(v))).collect();
            Value::Object(object)
        }
    }
}
