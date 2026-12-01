//! Apache Solr's two ways of asking, both read-only. (DB-047, D-042)
//!
//! - SQL, for the SQL handler of a SolrCloud cluster, which runs nothing but
//!   `SELECT`: checked by the SQL classifier like any other SQL.
//! - One JSON object for the JSON Request API, sent to a collection's
//!   `/select` handler. A search handler does not write, but parameters can
//!   still hand a request to another handler or response writer, read a
//!   file, query other hosts, or load a query parser that fetches external
//!   entities. So every part is checked against an allowlist: the top-level
//!   keys, the request parameters under `params`, the query parsers and
//!   local parameters of every `{!...}` block in every string (keys
//!   included), the parsers the query DSL names, and the result transformers
//!   in `fields`. Macros (`${...}`) are refused because Solr would expand
//!   them after this check has read the text; the backend also sends
//!   `expandMacros=false`.
//!
//! The object may name gridpnt's own `collection`, which picks the
//! collection to ask and is not sent to Solr.

use serde_json::{Map, Value};

use super::json::{self as strict, Json, to_value};
use super::{Kind, Verdict};

/// A checked JSON request.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// The collection it names, if any.
    pub collection: Option<String>,
    /// The body for `/select`, without `collection`.
    pub body: Map<String, Value>,
}

/// Query parsers that only read and reach nothing outside the collections
/// of this server. `xmlparser` is missing on purpose (it resolved external
/// entities in old releases), as are plugins such as `ltr` and `switch`,
/// whose parameters cannot be listed in advance.
pub const PARSERS: &[&str] = &[
    "lucene",
    "edismax",
    "dismax",
    "func",
    "frange",
    "field",
    "term",
    "terms",
    "prefix",
    "raw",
    "bool",
    "boost",
    "complexphrase",
    "surround",
    "knn",
    "vectorSimilarity",
    "child",
    "parent",
    "collapse",
    "rerank",
    "geofilt",
    "bbox",
    "join",
    "graph",
    "mlt",
    "simple",
    "payload_score",
    "payload_check",
    "significantTerms",
    "hash",
    "minhash",
];

/// Local parameters of those parsers. `zkHost` and `solrUrl`, with which a
/// cross-collection join reaches another cluster, are missing on purpose.
pub const LOCAL_PARAMS: &[&str] = &[
    // Any parser.
    "type",
    "v",
    "tag",
    "cache",
    "cost",
    "ex",
    "key",
    "df",
    "q.op",
    "sow",
    // dismax and edismax.
    "qf",
    "mm",
    "mm.autoRelax",
    "pf",
    "pf2",
    "pf3",
    "ps",
    "ps2",
    "ps3",
    "qs",
    "tie",
    "bq",
    "bf",
    "boost",
    "uf",
    "lowercaseOperators",
    "stopwords",
    "q.alt",
    // field, term, terms, prefix, raw, frange, boost, complexphrase.
    "f",
    "separator",
    "method",
    "l",
    "u",
    "incl",
    "incu",
    "b",
    "inOrder",
    // bool, knn, vectorSimilarity.
    "must",
    "must_not",
    "should",
    "filter",
    "excludeTags",
    "includeTags",
    "topK",
    "preFilter",
    "minReturn",
    "minTraverse",
    // child, parent, collapse.
    "of",
    "which",
    "filters",
    "score",
    "field",
    "min",
    "max",
    "sort",
    "nullPolicy",
    "hint",
    "size",
    // rerank.
    "reRankQuery",
    "reRankDocs",
    "reRankWeight",
    "reRankScale",
    "reRankMainScale",
    "reRankOperator",
    // geofilt, bbox, join, graph.
    "sfield",
    "pt",
    "d",
    "from",
    "to",
    "fromIndex",
    "traversalFilter",
    "maxDepth",
    "returnRoot",
    "returnOnlyLeaf",
    "useAutn",
    // mlt.
    "mintf",
    "mindf",
    "maxdf",
    "maxdfpct",
    "minwl",
    "maxwl",
    "maxqt",
    "maxntp",
    // simple, payload_score, payload_check, significantTerms, hash, minhash.
    "q.operators",
    "func",
    "includeSpanScore",
    "operator",
    "payloads",
    "numTerms",
    "minDocFreq",
    "maxDocFreq",
    "minTermLength",
    "workers",
    "worker",
    "partitionKeys",
    "sim",
    "tp",
    "analyzer_field",
];

/// Request parameters allowed under `params`: how a query is parsed. The
/// rest of a search (query, filters, fields, sort, paging) has its own
/// top-level key, and everything else (`qt`, `wt`, `shards`, `stream.*`,
/// `json.*`, `expandMacros` ...) is refused.
pub const PARAMS: &[&str] = &[
    "df",
    "q.op",
    "sow",
    "defType",
    "qf",
    "mm",
    "mm.autoRelax",
    "pf",
    "pf2",
    "pf3",
    "ps",
    "ps2",
    "ps3",
    "qs",
    "tie",
    "bq",
    "bf",
    "boost",
    "uf",
    "lowercaseOperators",
    "stopwords",
    "q.alt",
];

/// Result transformers that only describe the documents found. Missing on
/// purpose: `[subquery]`, which runs a query of its own per document, and
/// `[features]`, which runs a model.
pub const TRANSFORMERS: &[&str] = &[
    "docid", "shard", "explain", "child", "json", "xml", "value", "elevated", "excluded", "geo",
];

/// The keys a JSON request may hold: the JSON Request API's search keys,
/// and gridpnt's own `collection`. The language server offers exactly
/// these.
pub const KEYS: &[&str] = &[
    "collection",
    "query",
    "filter",
    "fields",
    "sort",
    "limit",
    "offset",
    "facet",
    "params",
    "queries",
];

/// Keys refused wherever they stand, in any case, because they send a
/// request to another host, handler, writer or file.
pub const REACHING_OUT: &[&str] = &["zkhost", "solrurl", "shards", "qt", "wt", "expandmacros"];

/// Prefixes of keys refused for the same reason.
pub const REACHING_OUT_PREFIXES: &[&str] = &["stream.", "shards."];

pub(super) fn classify(text: &str) -> Verdict {
    if !is_json(text) {
        return super::classify(text);
    }
    match parse(text) {
        Ok(_) => Verdict::new(Kind::Read, "read"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

/// Whether `text` is a JSON request rather than SQL.
pub fn is_json(text: &str) -> bool {
    text.trim_start().starts_with('{')
}

/// Check a JSON request and return what to send.
pub fn parse(text: &str) -> Result<Request, String> {
    let request = strict::parse(text)?;
    let Json::Object(pairs) = &request else {
        return Err("a Solr JSON request is one JSON object".into());
    };
    plain_strings(&request)?;
    let mut collection = None;
    let mut body = Map::new();
    for (key, value) in pairs {
        if !KEYS.contains(&key.as_str()) {
            return Err(format!(
                "`{key}` is not part of a Solr JSON query (use query, filter, fields, sort, limit, offset, facet, params, queries or collection)"
            ));
        }
        match key.as_str() {
            "collection" => {
                let Json::String(name) = value else {
                    return Err("`collection` is a collection name".into());
                };
                check_collection(name)?;
                collection = Some(name.clone());
                continue;
            }
            "query" => query(value)?,
            "filter" => queries(value)?,
            "fields" => match value {
                Json::String(list) => field_list(list)?,
                Json::Array(items) => {
                    for item in items {
                        let Json::String(list) = item else {
                            return Err("`fields` lists field names".into());
                        };
                        field_list(list)?;
                    }
                }
                _ => return Err("`fields` is a field list or a list of field names".into()),
            },
            "sort" if matches!(value, Json::String(_)) => {}
            "sort" => return Err("`sort` is a string such as \"price asc\"".into()),
            "limit" | "offset" if matches!(value, Json::Integer(n) if *n >= 0) => {}
            "limit" | "offset" => return Err(format!("`{key}` is a whole number, 0 or more")),
            "facet" if matches!(value, Json::Object(_)) => {}
            "facet" => return Err("`facet` is an object of named facets".into()),
            "params" => params(value)?,
            "queries" => {
                let Json::Object(named) = value else {
                    return Err("`queries` is an object of named queries".into());
                };
                for (_, value) in named {
                    queries(value)?;
                }
            }
            _ => {
                return Err(format!(
                    "`{key}` is not part of a Solr JSON query (use query, filter, fields, sort, limit, offset, facet, params, queries or collection)"
                ));
            }
        }
        body.insert(key.clone(), to_value(value));
    }
    Ok(Request { collection, body })
}

/// Solr's rule for collection and core names (letters, digits, `.`, `_` and
/// `-`, not starting with `-`), and never only dots, since the name becomes
/// part of a URL path.
pub fn check_collection(name: &str) -> Result<(), String> {
    let valid = !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !name.bytes().all(|b| b == b'.');
    if valid {
        Ok(())
    } else {
        Err(format!("`{name}` is not a Solr collection name"))
    }
}

/// Every string in the request, keys included: no control characters, no
/// macros, and only allowed parsers and parameters in `{!...}` blocks.
fn plain_strings(value: &Json) -> Result<(), String> {
    match value {
        Json::String(text) => plain_text(text),
        Json::Array(items) => items.iter().try_for_each(plain_strings),
        Json::Object(pairs) => pairs.iter().try_for_each(|(key, value)| {
            plain_text(key)?;
            reaches_out(key)?;
            plain_strings(value)
        }),
        _ => Ok(()),
    }
}

/// Keys that send a request somewhere else (another host, handler, writer
/// or file) are refused wherever they stand, since a facet's keys are not
/// listed one by one.
fn reaches_out(key: &str) -> Result<(), String> {
    let lower = key.to_ascii_lowercase();
    let refused = REACHING_OUT.contains(&lower.as_str())
        || REACHING_OUT_PREFIXES
            .iter()
            .any(|prefix| lower.starts_with(prefix));
    if refused {
        Err(format!("`{key}` is not allowed anywhere in a Solr request"))
    } else {
        Ok(())
    }
}

fn plain_text(text: &str) -> Result<(), String> {
    if text
        .chars()
        .any(|c| (c.is_control() && !matches!(c, '\t' | '\n' | '\r')) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("control characters and line separators are not allowed in a Solr query".into());
    }
    if text.contains("${") {
        return Err("`${...}` macros are not allowed: Solr would expand them after this check".into());
    }
    // Every block is checked, including one inside another's quoted value.
    for (at, _) in text.match_indices("{!") {
        local_params(&text[at + 2..])?;
    }
    Ok(())
}

/// One `{!...}` block, from just after `{!`: bare words name the parser;
/// `key=value` pairs are local parameters, the value bare, quoted with `'`
/// or `"` (with backslash escapes), or a `$parameter` reference.
fn local_params(text: &str) -> Result<(), String> {
    let bytes = text.as_bytes();
    let mut at = 0;
    loop {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        match bytes.get(at) {
            None => return Err("a `{!` local parameter block is never closed".into()),
            Some(b'}') => return Ok(()),
            Some(_) => {}
        }
        let start = at;
        while bytes
            .get(at)
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        {
            at += 1;
        }
        let name = &text[start..at];
        if name.is_empty() {
            return Err("a `{!` block holds a parser name and key=value pairs".into());
        }
        if bytes.get(at) == Some(&b'=') {
            at += 1;
            local_param(name)?;
            let value_start = at;
            match bytes.get(at) {
                Some(&quote @ (b'\'' | b'"')) => {
                    at += 1;
                    loop {
                        match bytes.get(at) {
                            None => return Err("a quoted local parameter is never closed".into()),
                            Some(b'\\') => at += 2,
                            Some(&b) if b == quote => {
                                at += 1;
                                break;
                            }
                            Some(_) => at += 1,
                        }
                    }
                }
                _ => {
                    while bytes.get(at).is_some_and(|b| !b.is_ascii_whitespace() && *b != b'}') {
                        at += 1;
                    }
                }
            }
            let value = &text[value_start..at];
            if value.is_empty() {
                return Err(format!("the local parameter `{name}` has no value"));
            }
            if name == "type" {
                // The parser must be named here, not quoted or taken from
                // another parameter.
                parser(value)?;
            }
        } else {
            parser(name)?;
        }
        if !bytes.get(at).is_none_or(|b| b.is_ascii_whitespace() || *b == b'}') {
            return Err("unexpected text in a `{!` block".into());
        }
    }
}

fn parser(name: &str) -> Result<(), String> {
    if PARSERS.contains(&name) {
        Ok(())
    } else {
        Err(format!("the query parser `{name}` is not allowed"))
    }
}

fn local_param(name: &str) -> Result<(), String> {
    if LOCAL_PARAMS.contains(&name) {
        Ok(())
    } else {
        Err(format!("the local parameter `{name}` is not allowed"))
    }
}

/// A query: a string, or a query DSL object naming one parser (or a tag,
/// `#name`) with its query string or its parameters.
fn query(value: &Json) -> Result<(), String> {
    match value {
        Json::String(_) => Ok(()),
        Json::Object(pairs) => {
            let [(name, inner)] = pairs.as_slice() else {
                return Err("a query object names one query parser, as in {\"lucene\": \"...\"}".into());
            };
            if name.starts_with('#') {
                return queries(inner);
            }
            parser(name)?;
            match inner {
                Json::String(_) => Ok(()),
                Json::Object(params) => params.iter().try_for_each(|(key, value)| {
                    if key != "query" {
                        local_param(key)?;
                    }
                    dsl_value(value)
                }),
                _ => Err(format!("`{name}` takes a query string or an object of its parameters")),
            }
        }
        _ => Err("a query is a string or a query object".into()),
    }
}

/// A query, or a list of them.
fn queries(value: &Json) -> Result<(), String> {
    match value {
        Json::Array(items) if !items.is_empty() => items.iter().try_for_each(query),
        _ => query(value),
    }
}

/// A parameter in the query DSL: a plain value, a query, or a list of them.
fn dsl_value(value: &Json) -> Result<(), String> {
    match value {
        Json::Object(_) => query(value),
        Json::Array(items) => items.iter().try_for_each(|item| match item {
            Json::Object(_) => query(item),
            item if scalar(item) => Ok(()),
            _ => Err("a query parameter's list holds values or queries".into()),
        }),
        value if scalar(value) => Ok(()),
        _ => Err("a query parameter is a value, a query or a list of them".into()),
    }
}

fn scalar(value: &Json) -> bool {
    matches!(
        value,
        Json::String(_) | Json::Integer(_) | Json::Double(_) | Json::Bool(_)
    )
}

fn params(value: &Json) -> Result<(), String> {
    let Json::Object(pairs) = value else {
        return Err("`params` is an object of request parameters".into());
    };
    for (key, value) in pairs {
        if !PARAMS.contains(&key.as_str()) {
            return Err(format!(
                "the request parameter `{key}` is not allowed (allowed: {})",
                PARAMS.join(", ")
            ));
        }
        let ok = match value {
            Json::Array(items) => items.iter().all(scalar),
            value => scalar(value),
        };
        if !ok {
            return Err(format!("`{key}` is a value or a list of values"));
        }
        if key == "defType" {
            let Json::String(name) = value else {
                return Err("`defType` names a query parser".into());
            };
            parser(name)?;
        }
    }
    Ok(())
}

/// Each `[transformer]` in a field list must be one that only describes the
/// documents found.
fn field_list(list: &str) -> Result<(), String> {
    for (at, _) in list.match_indices('[') {
        let name: String = list[at + 1..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !TRANSFORMERS.contains(&name.as_str()) {
            return Err(format!("the result transformer `[{name}]` is not allowed"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_collection_is_taken_out_and_the_rest_is_sent() {
        let request = parse(r#"{"collection": "people", "query": "*:*", "limit": 3}"#).unwrap();
        assert_eq!(request.collection.as_deref(), Some("people"));
        assert_eq!(
            Value::Object(request.body),
            serde_json::json!({"query": "*:*", "limit": 3})
        );
    }

    #[test]
    fn local_parameter_blocks_are_read_like_solr() {
        for ok in [
            "}",
            "lucene}",
            "edismax qf='a b' mm=2}x",
            "tag=t}",
            "lucene v=\"a \\\" }\"}",
            "edismax qf=$qf}",
        ] {
            assert!(local_params(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "lucene",
            "type='lucene'}",
            "type=$t}",
            "lucene df=}",
            "lucene'}",
            "=x}",
            "zkHost=a}",
        ] {
            assert!(local_params(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn collection_names_are_plain() {
        for ok in ["people", "tech_products-2.v1", ".system"] {
            assert!(check_collection(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-x", "..", ".", "a/b", "a b", "a%2Fb", "a?b"] {
            assert!(check_collection(bad).is_err(), "{bad}");
        }
    }
}
