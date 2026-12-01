//! A Meilisearch search, as one strict JSON object: the body of
//! `POST /indexes/{index}/search`, plus gridpnt's own `index`, which picks
//! the index and is not sent. (DB-052, D-042)
//!
//! Search parameters only, each with the type Meilisearch documents: `q`,
//! `filter` (a string, or a list of strings and lists of strings), `sort`,
//! `limit`, `offset`, `facets`, `distinct`, `attributesToRetrieve`,
//! `attributesToCrop`, `cropLength`, `cropMarker`, `attributesToHighlight`,
//! `highlightPreTag`, `highlightPostTag`, `showMatchesPosition`,
//! `matchingStrategy`, `showRankingScore`, `showRankingScoreDetails`,
//! `rankingScoreThreshold`, `attributesToSearchOn`, `locales` and
//! `retrieveVectors`. A search only reads, but these are refused all the
//! same: `hybrid`, `vector` and `media`, because an embedder may call an
//! outside service (and bill for it) on every query; `page` and
//! `hitsPerPage`, because a page cannot be capped without changing which
//! page it is; and anything that is not a search parameter, so a document,
//! a setting, a key or a task can never be named.

use serde_json::{Map, Value};

use super::json::{self as strict, Json, to_value};
use super::{Kind, Verdict};

/// A checked search.
#[derive(Debug, Clone, PartialEq)]
pub struct Search {
    /// The index it names, if any.
    pub index: Option<String>,
    /// The search body, without `index`.
    pub body: Map<String, Value>,
}

/// The keys a search may hold: Meilisearch's search parameters that only
/// read, and gridpnt's own `index`. The language server offers exactly
/// these.
pub const KEYS: &[&str] = &[
    "index",
    "q",
    "filter",
    "sort",
    "limit",
    "offset",
    "facets",
    "distinct",
    "attributesToRetrieve",
    "attributesToCrop",
    "cropLength",
    "cropMarker",
    "attributesToHighlight",
    "highlightPreTag",
    "highlightPostTag",
    "showMatchesPosition",
    "matchingStrategy",
    "showRankingScore",
    "showRankingScoreDetails",
    "rankingScoreThreshold",
    "attributesToSearchOn",
    "locales",
    "retrieveVectors",
];

/// Search parameters refused because an embedder may call an outside
/// service, and bill for it, on every query.
pub const EMBEDDER_KEYS: &[&str] = &["hybrid", "vector", "media"];

/// Page-numbered paging, refused because a page cannot be capped without
/// changing which page it is.
pub const PAGE_KEYS: &[&str] = &["page", "hitsPerPage"];

/// The values `matchingStrategy` takes.
pub const MATCHING_STRATEGIES: &[&str] = &["last", "all", "frequency"];

pub(super) fn classify(text: &str) -> Verdict {
    match parse(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

/// Check `text` and return the search it asks for.
pub fn parse(text: &str) -> Result<Search, String> {
    let Json::Object(pairs) = strict::parse(text)? else {
        return Err("a Meilisearch search is one JSON object, such as {\"q\": \"batman\"}".into());
    };
    let mut index = None;
    let mut body = Map::new();
    for (key, value) in &pairs {
        let ok = match key.as_str() {
            name if EMBEDDER_KEYS.contains(&name) => {
                return Err(format!(
                    "`{key}` is not allowed: an embedder search may call an outside service for every query"
                ));
            }
            name if PAGE_KEYS.contains(&name) => {
                return Err(format!(
                    "`{key}` is not allowed: use `limit` and `offset`, which gridpnt can cap without changing the page"
                ));
            }
            name if !KEYS.contains(&name) => {
                return Err(format!(
                    "`{key}` is not a Meilisearch search parameter (use q, filter, sort, limit, offset, facets, attributesToRetrieve ... or index)"
                ));
            }
            "index" => {
                let Json::String(uid) = value else {
                    return Err("`index` is an index name".into());
                };
                check_index(uid)?;
                index = Some(uid.clone());
                continue;
            }
            "q" => matches!(value, Json::String(_) | Json::Null),
            "offset" | "limit" | "cropLength" => matches!(value, Json::Integer(n) if *n >= 0),
            "filter" => match value {
                Json::String(_) => true,
                Json::Array(items) => items.iter().all(|item| match item {
                    Json::String(_) => true,
                    Json::Array(group) => strings(group),
                    _ => false,
                }),
                _ => false,
            },
            "facets"
            | "sort"
            | "attributesToRetrieve"
            | "attributesToCrop"
            | "attributesToHighlight"
            | "attributesToSearchOn"
            | "locales" => matches!(value, Json::Array(items) if strings(items)),
            "distinct" | "cropMarker" | "highlightPreTag" | "highlightPostTag" => matches!(value, Json::String(_)),
            "showMatchesPosition" | "showRankingScore" | "showRankingScoreDetails" | "retrieveVectors" => {
                matches!(value, Json::Bool(_))
            }
            "matchingStrategy" => {
                matches!(value, Json::String(s) if MATCHING_STRATEGIES.contains(&s.as_str()))
            }
            "rankingScoreThreshold" => match value {
                Json::Integer(n) => (0..=1).contains(n),
                Json::Double(x) => (0.0..=1.0).contains(x),
                _ => false,
            },
            _ => {
                return Err(format!(
                    "`{key}` is not a Meilisearch search parameter (use q, filter, sort, limit, offset, facets, attributesToRetrieve ... or index)"
                ));
            }
        };
        if !ok {
            return Err(format!("`{key}` has the wrong type or value"));
        }
        body.insert(key.clone(), to_value(value));
    }
    Ok(Search { index, body })
}

/// Meilisearch's rule for index names: letters, digits, `-` and `_`, at most
/// 400 bytes. The name becomes part of a URL path, so nothing else may pass.
pub fn check_index(uid: &str) -> Result<(), String> {
    let valid =
        !uid.is_empty() && uid.len() <= 400 && uid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if valid {
        Ok(())
    } else {
        Err(format!(
            "`{uid}` is not a Meilisearch index name (letters, digits, `-` and `_`)"
        ))
    }
}

fn strings(items: &[Json]) -> bool {
    items.iter().all(|item| matches!(item, Json::String(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_is_taken_out_and_the_rest_is_sent() {
        let search = parse(r#"{"index": "movies", "q": "x", "limit": 3}"#).unwrap();
        assert_eq!(search.index.as_deref(), Some("movies"));
        assert_eq!(Value::Object(search.body), serde_json::json!({"q": "x", "limit": 3}));
    }
}
