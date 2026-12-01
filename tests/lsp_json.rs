//! The JSON languages in the language server, end to end: completion,
//! hover, signature help, diagnostics, formatting, the outline, folding,
//! semantic tokens, code actions, names, and inlay hints, for MongoDB,
//! Mango, Firestore, the vector stores, Solr, etcd, Azure Table,
//! Meilisearch and the Realtime Database. (EDIT-005, D-052)
//!
//! A fixture's text marks the cursor with `‸`.

#[path = "common/dir.rs"]
mod dir;
#[path = "common/lsp_session.rs"]
mod session;

use std::sync::atomic::{AtomicUsize, Ordering};

use dir::Dir;
use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::{Configured, LspServer, dialect};
use serde_json::{Value as Json, json};
use session::{Session, position};

const CURSOR: char = '‸';

/// A listing for the catalog cache: its path and its nodes.
type Listing<'a> = (&'a [&'a str], &'a [(&'a str, NodeKind, &'a str)]);

fn node(name: &str, kind: NodeKind, detail: &str) -> CatalogNode {
    CatalogNode {
        name: name.into(),
        kind,
        detail: detail.into(),
        has_children: kind != NodeKind::Column,
    }
}

/// A server launched for a connection in `dialect` whose catalog holds
/// `listings`.
fn server(dir: &Dir, dialect_id: &str, listings: &[Listing<'_>]) -> Session {
    let mut cache = CatalogCache::at(dir.0.join(format!("catalog-{dialect_id}.json")));
    for (path, nodes) in listings {
        let path: Vec<String> = path.iter().map(|p| p.to_string()).collect();
        let nodes: Vec<CatalogNode> = nodes.iter().map(|(n, k, d)| node(n, *k, d)).collect();
        cache.put(&path, &nodes);
    }
    let dialect = dialect::by_name(dialect_id).unwrap();
    let mut s = Session::start(LspServer::launched("shop", dialect, false, None, cache, false));
    s.initialize(json!({}));
    s
}

/// A server launched for a vector store's connection, its `store` as
/// `connections.ini` gives it.
fn vector_server(dir: &Dir, store: &'static str) -> Session {
    let mut cache = CatalogCache::at(dir.0.join(format!("catalog-{store}.json")));
    cache.put(&[], &[node("docs", NodeKind::Table, "")]);
    cache.put(&["docs".to_string()], &[node("city", NodeKind::Column, "keyword")]);
    let dialect = dialect::by_name("vector").unwrap();
    let configured = Configured {
        name: "embeddings".into(),
        dialect,
        write: false,
        local: false,
        cache: None,
        pinned: false,
        store: Some(store),
    };
    let server =
        LspServer::launched("embeddings", dialect, false, None, cache, false).with_connections(vec![configured], None);
    let mut s = Session::start(server);
    s.initialize(json!({}));
    s
}

/// A server with no connection; documents pick their dialect.
fn bare() -> Session {
    let mut s = Session::start(LspServer::without_target());
    s.initialize(json!({}));
    s
}

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Open `text` (with its cursor mark taken out) as a new document; returns
/// its URI, its text and the cursor's offset.
fn open(s: &mut Session, text: &str) -> (String, String, usize) {
    let at = text.find(CURSOR).unwrap_or(text.len());
    let clean = text.replacen(CURSOR, "", 1);
    let uri = format!("file:///fixture-{}.json", NEXT.fetch_add(1, Ordering::Relaxed));
    s.open(&uri, "", &clean);
    (uri, clean, at)
}

fn at(uri: &str, text: &str, offset: usize) -> Json {
    json!({ "textDocument": { "uri": uri }, "position": position(text, offset, false) })
}

fn complete(s: &mut Session, text: &str) -> Json {
    let (uri, clean, offset) = open(s, text);
    s.result("textDocument/completion", at(&uri, &clean, offset))
}

fn labels(s: &mut Session, text: &str) -> Vec<String> {
    let result = complete(s, text);
    result["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap().to_string())
        .collect()
}

#[track_caller]
fn has(found: &[String], wanted: &[&str]) {
    for want in wanted {
        assert!(found.iter().any(|f| f == want), "{want} is missing from {found:?}");
    }
}

#[track_caller]
fn lacks(found: &[String], unwanted: &[&str]) {
    for name in unwanted {
        assert!(
            !found.iter().any(|f| f == name),
            "{name} must not be offered: {found:?}"
        );
    }
}

fn hover(s: &mut Session, text: &str) -> String {
    let (uri, clean, offset) = open(s, text);
    let result = s.result("textDocument/hover", at(&uri, &clean, offset));
    result["contents"]["value"].as_str().unwrap_or("").to_string()
}

fn diagnostics(s: &mut Session, text: &str) -> Vec<(String, String, String)> {
    let (uri, clean, _) = open(s, text);
    s.diagnostics(&uri)
        .iter()
        .map(|d| {
            let start = offset_of(&clean, &d["range"]["start"]);
            let end = offset_of(&clean, &d["range"]["end"]);
            (
                d["code"].as_str().unwrap_or("").to_string(),
                d["message"].as_str().unwrap().to_string(),
                clean[start..end].to_string(),
            )
        })
        .collect()
}

/// The byte offset of an LSP position (UTF-16) in `text`.
fn offset_of(text: &str, position: &Json) -> usize {
    let line = position["line"].as_u64().unwrap() as usize;
    let character = position["character"].as_u64().unwrap() as usize;
    let start: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
    let mut units = 0;
    for (at, c) in text[start..].char_indices() {
        if units >= character {
            return start + at;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// Apply LSP text edits to `text`.
fn apply(text: &str, edits: &Json) -> String {
    let mut edits: Vec<(usize, usize, String)> = edits
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                offset_of(text, &e["range"]["start"]),
                offset_of(text, &e["range"]["end"]),
                e["newText"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut out = text.to_string();
    for (start, end, new_text) in edits {
        out.replace_range(start..end, &new_text);
    }
    out
}

const SHOP: &[Listing<'static>] = &[
    (&[], &[("shop", NodeKind::Schema, "")]),
    (
        &["shop"],
        &[("orders", NodeKind::Table, ""), ("customers", NodeKind::Table, "")],
    ),
    (
        &["shop", "orders"],
        &[
            ("status", NodeKind::Column, "string"),
            ("amount", NodeKind::Column, "double"),
            ("cust_id", NodeKind::Column, "objectId"),
        ],
    ),
];

#[test]
fn mongodb_completion_follows_the_guard_and_the_catalog() {
    let dir = Dir::new("mql-completion");
    let mut s = server(&dir, "mql", SHOP);
    has(&labels(&mut s, "db.‸"), &["orders", "customers", "getCollectionNames"]);
    let methods = labels(&mut s, "db.orders.‸");
    has(&methods, &["find", "aggregate", "countDocuments", "distinct"]);
    lacks(&methods, &["insertOne", "deleteMany", "drop", "findOne"]);
    let modifiers = labels(&mut s, "db.orders.find().‸");
    has(&modifiers, &["sort", "projection", "limit", "skip"]);
    lacks(&modifiers, &["count", "hint", "forEach"]);
    // A filter: the collection's fields and the query operators.
    let filter = labels(&mut s, "db.orders.find({‸})");
    has(&filter, &["status", "amount", "cust_id", "$and", "$or", "$expr"]);
    lacks(&filter, &["$where", "$function", "$out"]);
    // The operator being written is replaced whole, `$` and all.
    let result = complete(&mut s, "db.orders.find({amount: {$gt‸}})");
    let gte = result["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "$gte")
        .expect("$gte is offered");
    assert_eq!(gte["textEdit"]["range"]["start"]["character"], 25);
    assert_eq!(gte["textEdit"]["range"]["end"]["character"], 28);
    // Stages: those the guard allows, never `$out` or `$merge`.
    let stages = labels(&mut s, "db.orders.aggregate([{$match: {}}, {‸}])");
    has(
        &stages,
        &["$group", "$lookup", "$project", "$sort", "$facet", "$unionWith"],
    );
    lacks(&stages, &["$out", "$merge", "$changeStream", "$collStats"]);
    // `$field` paths from the catalog and from earlier stages.
    let paths = labels(
        &mut s,
        "db.orders.aggregate([{$lookup: {from: 'customers', localField: 'cust_id', foreignField: '_id', as: 'buyer'}}, {$group: {_id: '$‸'}}])",
    );
    has(&paths, &["$status", "$amount", "$buyer"]);
    // Variables in scope, and MongoDB's own.
    let variables = labels(
        &mut s,
        r#"{"aggregate": "orders", "pipeline": [{"$project": {"t": {"$let": {"vars": {"rate": 2}, "in": "$$‸"}}}}]}"#,
    );
    has(&variables, &["$$rate", "$$NOW", "$$ROOT"]);
    // Command documents: the commands, then the chosen command's options.
    has(
        &labels(&mut s, r#"{"‸"}"#),
        &["find", "aggregate", "count", "distinct", "listCollections", "dbStats"],
    );
    let options = labels(&mut s, r#"{"find": "orders", "‸"}"#);
    has(
        &options,
        &["filter", "projection", "sort", "limit", "skip", "collation", "$db"],
    );
    lacks(&options, &["pipeline", "writeConcern", "tailable"]);
    has(&labels(&mut s, r#"{"find": "‸"}"#), &["orders", "customers"]);
    // Values the shell can construct.
    has(
        &labels(&mut s, "db.orders.find({cust_id: ‸})"),
        &["ObjectId", "ISODate"],
    );
    s.finish();
}

#[test]
fn every_json_language_completes_its_keys_words_and_catalog_names() {
    let dir = Dir::new("json-completion");
    // CouchDB Mango.
    let mut s = server(
        &dir,
        "mango",
        &[
            (&[], &[("people", NodeKind::Table, "")]),
            (
                &["people"],
                &[
                    ("name", NodeKind::Column, "string"),
                    ("age", NodeKind::Column, "number"),
                ],
            ),
        ],
    );
    let keys = labels(&mut s, "{‸}");
    has(
        &keys,
        &[
            "\"selector\"",
            "\"fields\"",
            "\"limit\"",
            "\"use_index\"",
            "\"database\"",
        ],
    );
    has(
        &labels(&mut s, r#"{"selector": {"‸"}}"#),
        &["name", "age", "$and", "$or"],
    );
    has(
        &labels(&mut s, r#"{"selector": {"age": {"$‸"}}}"#),
        &["$gt", "$in", "$elemMatch"],
    );
    has(&labels(&mut s, r#"{"selector": {}, "stale": "‸"}"#), &["ok"]);
    has(
        &labels(&mut s, r#"{"selector": {}, "fields": ["‸"]}"#),
        &["name", "age"],
    );
    has(&labels(&mut s, r#"{"selector": {}, "database": "‸"}"#), &["people"]);
    s.finish();

    // Firestore.
    let mut s = server(
        &dir,
        "firestore",
        &[
            (&[], &[("people", NodeKind::Table, "")]),
            (&["people"], &[("age", NodeKind::Column, "integer")]),
        ],
    );
    let keys = labels(&mut s, r#"{"‸"}"#);
    has(&keys, &["collection", "collectionGroup", "where", "orderBy", "select"]);
    let operators = labels(&mut s, r#"{"collection": "people", "where": [["age", "‸"]]}"#);
    has(&operators, &["==", ">=", "in", "array-contains", "is-null"]);
    has(
        &labels(&mut s, r#"{"collection": "people", "where": [["‸"]]}"#),
        &["age"],
    );
    has(
        &labels(&mut s, r#"{"collection": "people", "orderBy": [["age", "‸"]]}"#),
        &["asc", "desc"],
    );
    has(&labels(&mut s, r#"{"collection": "‸"}"#), &["people"]);
    s.finish();

    // Vector stores: the query's keys, and each store's filter keys.
    let mut s = server(
        &dir,
        "vector",
        &[
            (&[], &[("docs", NodeKind::Table, "")]),
            (&["docs"], &[("city", NodeKind::Column, "keyword")]),
        ],
    );
    has(
        &labels(&mut s, r#"{"‸"}"#),
        &["collection", "vector", "ids", "filter", "limit", "include_vectors"],
    );
    let filter = labels(&mut s, r#"{"collection": "docs", "filter": {"‸"}}"#);
    has(&filter, &["must", "should", "path", "operator", "$and", "city"]);
    has(
        &labels(&mut s, r#"{"filter": {"must": [{"key": "city", "‸"}]}}"#),
        &["match", "range"],
    );
    s.finish();

    // Solr JSON requests.
    let mut s = server(
        &dir,
        "solr",
        &[
            (&[], &[("techproducts", NodeKind::Table, "collection")]),
            (
                &["techproducts"],
                &[
                    ("price", NodeKind::Column, "pfloat"),
                    ("name", NodeKind::Column, "text_general"),
                ],
            ),
        ],
    );
    has(
        &labels(&mut s, r#"{"‸"}"#),
        &["query", "filter", "fields", "sort", "facet", "params", "collection"],
    );
    has(
        &labels(&mut s, r#"{"params": {"‸"}}"#),
        &["defType", "qf", "mm", "q.op"],
    );
    has(&labels(&mut s, r#"{"query": "{!‸"}"#), &["edismax", "lucene", "knn"]);
    lacks(&labels(&mut s, r#"{"query": "{!‸"}"#), &["xmlparser", "ltr"]);
    has(
        &labels(&mut s, r#"{"query": {"edismax": {"‸"}}}"#),
        &["query", "qf", "mm"],
    );
    has(&labels(&mut s, r#"{"fields": "id,[‸"}"#), &["docid", "explain"]);
    lacks(&labels(&mut s, r#"{"fields": "id,[‸"}"#), &["subquery", "features"]);
    has(&labels(&mut s, r#"{"sort": "‸"}"#), &["price", "name"]);
    has(
        &labels(&mut s, r#"{"facet": {"f": {"type": "‸"}}}"#),
        &["terms", "range"],
    );
    s.finish();

    // etcd.
    let mut s = server(&dir, "etcd", &[(&[], &[("/app/", NodeKind::Table, "prefix")])]);
    has(
        &labels(&mut s, r#"{"‸"}"#),
        &["key", "prefix", "limit", "revision", "keys_only"],
    );
    has(&labels(&mut s, r#"{"prefix": "‸"}"#), &["/app/"]);
    s.finish();

    // Azure Table, and its OData filter.
    let mut s = server(
        &dir,
        "azuretable",
        &[
            (&[], &[("people", NodeKind::Table, "table")]),
            (&["people"], &[("Age", NodeKind::Column, "Edm.Int32")]),
        ],
    );
    has(&labels(&mut s, r#"{"‸"}"#), &["table", "filter", "select", "top"]);
    has(
        &labels(&mut s, r#"{"table": "people", "filter": "‸"}"#),
        &["Age", "PartitionKey", "not"],
    );
    has(
        &labels(&mut s, r#"{"table": "people", "filter": "Age ‸"}"#),
        &["eq", "gt", "le"],
    );
    has(
        &labels(&mut s, r#"{"table": "people", "filter": "Age gt 3 ‸"}"#),
        &["and", "or"],
    );
    has(&labels(&mut s, r#"{"table": "people", "select": ["‸"]}"#), &["Age"]);
    s.finish();

    // Meilisearch, and its filter.
    let mut s = server(
        &dir,
        "meilisearch",
        &[
            (&[], &[("movies", NodeKind::Table, "index")]),
            (
                &["movies"],
                &[
                    ("genres", NodeKind::Column, "string filterable"),
                    ("year", NodeKind::Column, "number filterable sortable"),
                ],
            ),
        ],
    );
    let keys = labels(&mut s, r#"{"‸"}"#);
    has(&keys, &["q", "filter", "sort", "facets", "matchingStrategy", "index"]);
    lacks(&keys, &["hybrid", "vector", "page", "hitsPerPage"]);
    has(
        &labels(&mut s, r#"{"filter": "‸"}"#),
        &["genres", "year", "_geoRadius", "NOT"],
    );
    has(
        &labels(&mut s, r#"{"filter": "genres ‸"}"#),
        &["=", "IN", "EXISTS", "IS NULL"],
    );
    has(&labels(&mut s, r#"{"filter": "genres = horror ‸"}"#), &["AND", "OR"]);
    has(&labels(&mut s, r#"{"sort": ["‸"]}"#), &["year:asc", "year:desc"]);
    has(
        &labels(&mut s, r#"{"matchingStrategy": "‸"}"#),
        &["last", "all", "frequency"],
    );
    s.finish();

    // Firebase Realtime Database.
    let mut s = server(
        &dir,
        "rtdb",
        &[
            (&[], &[("users", NodeKind::Table, "")]),
            (&["users"], &[("age", NodeKind::Column, "number")]),
        ],
    );
    has(
        &labels(&mut s, r#"{"‸"}"#),
        &["path", "orderBy", "startAt", "limitToFirst", "limitToLast"],
    );
    has(&labels(&mut s, r#"{"path": "‸"}"#), &["users"]);
    has(
        &labels(&mut s, r#"{"path": "users", "orderBy": "‸"}"#),
        &["$key", "$value", "$priority", "age"],
    );
    s.finish();
}

#[test]
fn hover_documents_keys_operators_stages_methods_and_catalog_names() {
    let dir = Dir::new("json-hover");
    let mut s = server(&dir, "mql", SHOP);
    assert!(hover(&mut s, "db.orders.find({amount: {$g‸te: 5}})").contains("greater than or equal"));
    let stage = hover(&mut s, "db.orders.aggregate([{$loo‸kup: {}}])");
    assert!(
        stage.contains("`$lookup`") && stage.contains("another collection"),
        "{stage}"
    );
    let method = hover(&mut s, "db.orders.fi‸nd({})");
    assert!(method.contains("find(filter?, projection?)"), "{method}");
    assert!(hover(&mut s, "db.orders.find({cust_id: Obje‸ctId('00')})").contains("ObjectId(hex)"));
    let collection = hover(&mut s, "db.ord‸ers.find({})");
    assert!(
        collection.contains("**collection** `orders` in `shop`") && collection.contains("`amount`: double"),
        "{collection}"
    );
    let field = hover(&mut s, "db.orders.find({amo‸unt: 1})");
    assert!(field.contains("**field** `amount` (double)"), "{field}");
    let update = hover(&mut s, "db.orders.find({$in‸c: 1})");
    assert!(update.contains("guard refuses every update"), "{update}");
    s.finish();

    let mut s = bare();
    let limit = hover(&mut s, "// gridpnt: dialect=mango\n{\"selector\": {}, \"lim‸it\": 10}");
    assert!(limit.contains("**`limit`** — a whole number, 0 or more"), "{limit}");
    let word = hover(
        &mut s,
        "// gridpnt: dialect=meilisearch\n{\"matchingStrategy\": \"fre‸quency\"}",
    );
    assert!(word.contains("most frequent words"), "{word}");
    s.finish();
}

#[test]
fn signature_help_and_inlay_hints_name_a_methods_parameters() {
    let mut s = bare();
    let (uri, text, offset) = open(&mut s, "// gridpnt: dialect=mql\ndb.orders.find({a: 1}, ‸)");
    let help = s.result("textDocument/signatureHelp", at(&uri, &text, offset));
    assert_eq!(help["signatures"][0]["label"], "find(filter?, projection?)");
    assert_eq!(help["activeParameter"], 1);
    let (uri, text, offset) = open(&mut s, "// gridpnt: dialect=mql\ndb.orders.find({a: Timestamp(1, ‸)})");
    let help = s.result("textDocument/signatureHelp", at(&uri, &text, offset));
    assert_eq!(help["signatures"][0]["label"], "Timestamp(seconds, increment)");
    assert_eq!(help["activeParameter"], 1);
    let (uri, text, _) = open(
        &mut s,
        "// gridpnt: dialect=mql\ndb.orders.distinct('status', {amount: 1})",
    );
    let hints = s.result(
        "textDocument/inlayHint",
        json!({ "textDocument": { "uri": uri }, "range": { "start": position(&text, 0, false), "end": position(&text, text.len(), false) } }),
    );
    let labels: Vec<&str> = hints
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["field: ", "filter: "]);
    s.finish();
}

#[test]
fn diagnostics_place_the_guards_reason_and_say_what_the_schema_knows() {
    let mut s = bare();
    // A syntax error, where it is.
    let found = diagnostics(&mut s, "// gridpnt: dialect=mango\n{\"selector\": {} \"limit\": 5}");
    assert!(
        found.contains(&(
            "syntax".into(),
            "expected `,` between members".into(),
            "\"limit\"".into()
        )),
        "{found:?}"
    );
    // The guard's reason, on the key it is about.
    let found = diagnostics(&mut s, "// gridpnt: dialect=mango\n{\"selector\": {}, \"docs\": []}");
    assert!(
        found.contains(&(
            "guard".into(),
            "`docs` is not a Mango find option".into(),
            "\"docs\"".into()
        )),
        "{found:?}"
    );
    // ... and on the value it is about.
    let found = diagnostics(&mut s, "// gridpnt: dialect=mango\n{\"selector\": {}, \"limit\": -1}");
    assert!(
        found.contains(&("guard".into(), "`limit` has the wrong type".into(), "-1".into())),
        "{found:?}"
    );
    // Inside an Azure Table filter, where the filter goes wrong.
    let found = diagnostics(
        &mut s,
        "// gridpnt: dialect=azuretable\n{\"filter\": \"Age gt 3 AND b eq 1\"}",
    );
    assert!(found.iter().any(|d| d.0 == "guard" && d.2 == "AND"), "{found:?}");
    // A Meilisearch filter Meilisearch would refuse.
    let found = diagnostics(&mut s, "// gridpnt: dialect=meilisearch\n{\"filter\": \"genres = \"}");
    assert!(
        found.contains(&("filter".into(), "expected a value".into(), "".into())),
        "{found:?}"
    );
    // MongoDB: an operator the guard refuses anywhere, at the operator.
    let found = diagnostics(
        &mut s,
        "// gridpnt: dialect=mql\ndb.a.find({x: {$elemMatch: {$where: 'f'}}})",
    );
    assert!(
        found.contains(&(
            "guard".into(),
            "JavaScript, output and internal operators are refused".into(),
            "$where".into()
        )),
        "{found:?}"
    );
    // A stage the guard refuses, at the stage.
    let found = diagnostics(
        &mut s,
        "// gridpnt: dialect=mql\ndb.a.aggregate([{$match: {}}, {$out: 'b'}])",
    );
    assert!(found.iter().any(|d| d.0 == "guard" && d.2 == "$out"), "{found:?}");
    // An operator MongoDB does not have: the guard lets it through, but the
    // server would refuse it.
    let found = diagnostics(&mut s, "// gridpnt: dialect=mql\ndb.a.find({x: {$gtt: 1}})");
    assert!(
        found.contains(&(
            "schema".into(),
            "unknown operator `$gtt` in a field condition".into(),
            "$gtt".into()
        )),
        "{found:?}"
    );
    // A wrong kind of value.
    let found = diagnostics(
        &mut s,
        "// gridpnt: dialect=mql\ndb.a.aggregate([{$sample: {size: 'x'}}])",
    );
    assert!(found.iter().any(|d| d.0 == "schema" && d.2 == "'x'"), "{found:?}");
    // A valid query says nothing of its own.
    assert!(diagnostics(&mut s, "// gridpnt: dialect=mql\ndb.a.find({x: {$gte: 1}}).limit(5)").is_empty());
    s.finish();
}

#[test]
fn unknown_catalog_names_are_warned_of_only_when_the_listing_is_cached() {
    let dir = Dir::new("json-catalog");
    let mut s = server(&dir, "mql", SHOP);
    let found = diagnostics(
        &mut s,
        "db.ordrs.find({})\n\ndb.orders.aggregate([{$lookup: {from: 'custmers', as: 'c'}}])",
    );
    let catalog: Vec<&(String, String, String)> = found.iter().filter(|d| d.0 == "catalog").collect();
    assert_eq!(catalog.len(), 2, "{found:?}");
    assert_eq!(catalog[0].1, "no collection `ordrs` in the cached catalog");
    assert_eq!(catalog[1].2, "custmers");
    s.finish();
    // Without a cached listing, nothing can be said.
    let mut s = bare();
    let found = diagnostics(&mut s, "// gridpnt: dialect=mql\ndb.ordrs.find({})");
    assert!(found.iter().all(|d| d.0 != "catalog"), "{found:?}");
    s.finish();
}

#[test]
fn formatting_pretty_prints_and_keeps_the_directive_and_comments() {
    let mut s = bare();
    let text = "// gridpnt: dialect=mql\n// the big spenders\ndb.orders.aggregate([{$match:{status:'A'}},{$group:{_id:'$cust_id',total:{$sum:'$amount'}}},{$sort:{total:-1}}]) // done\n\n{\"find\":\"orders\",\"filter\":{\"status\":\"A\"}}\n";
    let (uri, clean, _) = open(&mut s, text);
    let edits = s.result(
        "textDocument/formatting",
        json!({ "textDocument": { "uri": uri }, "options": { "tabSize": 2, "insertSpaces": true } }),
    );
    let formatted = apply(&clean, &edits);
    assert_eq!(
        formatted,
        "// gridpnt: dialect=mql\n// the big spenders\ndb.orders.aggregate([\n  { $match: { status: 'A' } },\n  { $group: { _id: '$cust_id', total: { $sum: '$amount' } } },\n  { $sort: { total: -1 } }\n]) // done\n\n{\"find\": \"orders\", \"filter\": {\"status\": \"A\"}}\n"
    );
    s.replace(&uri, 2, &formatted);
    let again = s.result(
        "textDocument/formatting",
        json!({ "textDocument": { "uri": uri }, "options": {} }),
    );
    assert_eq!(again, json!([]), "formatting twice changes nothing");
    // A range formats the statements it touches, and only those.
    let text = "// gridpnt: dialect=mango\n{ \"selector\" :{} }\n{ \"selector\" :{\"a\":1} }\n";
    let (uri, clean, _) = open(&mut s, text);
    let second = clean.rfind("{ \"selector\"").unwrap();
    let edits = s.result(
        "textDocument/rangeFormatting",
        json!({ "textDocument": { "uri": uri }, "range": { "start": position(&clean, second, false), "end": position(&clean, second + 3, false) }, "options": {} }),
    );
    assert_eq!(
        apply(&clean, &edits),
        "// gridpnt: dialect=mango\n{ \"selector\" :{} }\n{\"selector\": {\"a\": 1}}\n"
    );
    s.finish();
}

#[test]
fn completion_items_carry_their_documentation() {
    let mut s = bare();
    let result = complete(&mut s, "// gridpnt: dialect=mql\ndb.orders.aggregate([{$‸}])");
    let item = result["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "$lookup")
        .expect("$lookup is offered")
        .clone();
    assert!(
        item["detail"].as_str().unwrap().contains("`$lookup`'s options"),
        "{item}"
    );
    let resolved = s.result("completionItem/resolve", item);
    let documentation = resolved["documentation"]["value"].as_str().unwrap();
    assert!(
        documentation.contains("Joins documents of another collection"),
        "{documentation}"
    );
    s.finish();
}

#[test]
fn outline_folding_tokens_and_selection_follow_the_tree() {
    let mut s = bare();
    let text = "// gridpnt: dialect=mql\ndb.orders.aggregate([\n  {$match: {status: 'A'}},\n  {$facet: {byCity: [{$sortByCount: '$city'}]}}\n])";
    let (uri, clean, _) = open(&mut s, text);
    let symbols = s.result("textDocument/documentSymbol", json!({ "textDocument": { "uri": uri } }));
    assert_eq!(symbols[0]["name"], "db.orders.aggregate");
    let stages: Vec<&str> = symbols[0]["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(stages, ["$match", "$facet"]);
    assert_eq!(symbols[0]["children"][1]["children"][0]["name"], "byCity");
    assert_eq!(
        symbols[0]["children"][1]["children"][0]["children"][0]["name"],
        "$sortByCount"
    );
    let folds = s.result("textDocument/foldingRange", json!({ "textDocument": { "uri": uri } }));
    assert!(
        folds
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["startLine"] == 1 && f["endLine"] == 4),
        "{folds}"
    );
    let selection = s.result(
        "textDocument/selectionRange",
        json!({ "textDocument": { "uri": uri }, "positions": [position(&clean, clean.find("'A'").unwrap() + 1, false)] }),
    );
    // The string, its member, its object, ... out to the statement.
    assert_eq!(
        selection[0]["range"]["start"],
        position(&clean, clean.find("'A'").unwrap(), false)
    );
    assert_eq!(
        selection[0]["parent"]["range"]["start"],
        position(&clean, clean.find("status:").unwrap(), false)
    );
    s.finish();

    let mut s = bare();
    let text = "// gridpnt: dialect=azuretable\n{\"table\": \"people\", \"filter\": \"Age gt 30\"}";
    let (uri, clean, _) = open(&mut s, text);
    let capabilities_legend = [
        "keyword",
        "variable",
        "string",
        "number",
        "comment",
        "operator",
        "function",
        "type",
        "parameter",
        "property",
        "namespace",
        "class",
        "regexp",
    ];
    let tokens = s.result(
        "textDocument/semanticTokens/full",
        json!({ "textDocument": { "uri": uri } }),
    );
    let decoded = decode(&clean, tokens["data"].as_array().unwrap(), &capabilities_legend);
    for wanted in [
        ("\"table\"", "property"),
        ("Age", "property"),
        ("gt", "keyword"),
        ("30", "number"),
        ("// gridpnt: dialect=azuretable", "comment"),
    ] {
        assert!(
            decoded.iter().any(|(text, kind)| text == wanted.0 && kind == wanted.1),
            "{wanted:?} in {decoded:?}"
        );
    }
    s.finish();
}

/// Semantic tokens as (text, type) pairs.
fn decode(text: &str, data: &[Json], legend: &[&str]) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut line, mut start) = (0usize, 0usize);
    data.chunks(5)
        .map(|chunk| {
            let delta_line = chunk[0].as_u64().unwrap() as usize;
            let delta_start = chunk[1].as_u64().unwrap() as usize;
            let length = chunk[2].as_u64().unwrap() as usize;
            if delta_line > 0 {
                line += delta_line;
                start = delta_start;
            } else {
                start += delta_start;
            }
            let units: Vec<u16> = lines[line].encode_utf16().collect();
            let piece = String::from_utf16_lossy(&units[start..start + length]);
            (piece, legend[chunk[3].as_u64().unwrap() as usize].to_string())
        })
        .collect()
}

#[test]
fn code_actions_add_required_keys_quote_keys_and_make_lists() {
    let mut s = bare();
    let actions_for = |s: &mut Session, text: &str| -> (String, Vec<(String, String)>) {
        let (uri, clean, offset) = open(s, text);
        let found = s.result(
            "textDocument/codeAction",
            json!({ "textDocument": { "uri": uri }, "range": { "start": position(&clean, offset, false), "end": position(&clean, offset, false) }, "context": { "diagnostics": [] } }),
        );
        let applied = found
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a.get("edit").is_some())
            .map(|a| {
                let edits = a["edit"]["changes"][&uri].clone();
                (a["title"].as_str().unwrap().to_string(), apply(&clean, &edits))
            })
            .collect();
        (clean, applied)
    };
    let (_, found) = actions_for(&mut s, "// gridpnt: dialect=mango\n{‸\"limit\": 5}");
    assert!(
        found.contains(&(
            "Add `selector`".into(),
            "// gridpnt: dialect=mango\n{\"selector\": {}, \"limit\": 5}".into()
        )),
        "{found:?}"
    );
    let (_, found) = actions_for(&mut s, "// gridpnt: dialect=firestore\n{‸}");
    assert!(found.iter().any(|(title, _)| title == "Add `collection`"), "{found:?}");
    let (_, found) = actions_for(&mut s, "// gridpnt: dialect=mango\n{\"selector\": {}, li‸mit: 5}");
    assert!(
        found.contains(&(
            "Quote the key `limit`".into(),
            "// gridpnt: dialect=mango\n{\"selector\": {}, \"limit\": 5}".into()
        )),
        "{found:?}"
    );
    let (_, found) = actions_for(
        &mut s,
        "// gridpnt: dialect=mango\n{\"selector\": {}, \"fields\": \"na‸me\"}",
    );
    assert!(
        found.contains(&(
            "Put `\"name\"` in a list".into(),
            "// gridpnt: dialect=mango\n{\"selector\": {}, \"fields\": [\"name\"]}".into()
        )),
        "{found:?}"
    );
    let (_, found) = actions_for(&mut s, "// gridpnt: dialect=mql\n{\"aggregate\": \"orders\"‸}");
    assert!(found.iter().any(|(title, _)| title == "Add `pipeline`"), "{found:?}");
    s.finish();
}

#[test]
fn aggregation_names_have_definitions_references_and_renames() {
    let mut s = bare();
    let text = "// gridpnt: dialect=mql\ndb.orders.aggregate([{$lookup: {from: 'stock', let: {want: '$qty'}, pipeline: [{$match: {$expr: {$gte: ['$level', '$$want']}}}], as: 'stock'}}, {$unwind: '$st‸ock'}, {$project: {s: '$stock.sku'}}])";
    let (uri, clean, offset) = open(&mut s, text);
    let here = at(&uri, &clean, offset);
    let definition = s.result("textDocument/definition", here.clone());
    let defined_at = clean.find("as: 'stock'").unwrap() + 5;
    assert_eq!(definition[0]["range"]["start"], position(&clean, defined_at, false));
    let references = s.result(
        "textDocument/references",
        json!({ "textDocument": { "uri": uri }, "position": position(&clean, offset, false), "context": { "includeDeclaration": true } }),
    );
    assert_eq!(references.as_array().unwrap().len(), 3);
    let highlights = s.result("textDocument/documentHighlight", here.clone());
    assert_eq!(highlights.as_array().unwrap().len(), 3);
    let prepared = s.result("textDocument/prepareRename", here.clone());
    assert_eq!(prepared["placeholder"], "stock");
    let renamed = s.result(
        "textDocument/rename",
        json!({ "textDocument": { "uri": uri }, "position": position(&clean, offset, false), "newName": "inventory" }),
    );
    let after = apply(&clean, &renamed["changes"][&uri]);
    assert!(after.contains("as: 'inventory'") && after.contains("'$inventory'") && after.contains("'$inventory.sku'"));
    // The `from` collection keeps its name; it is not the field.
    assert!(after.contains("from: 'stock'"), "{after}");
    // A variable is renamed where it is seen.
    let variable = clean.find("$$want").unwrap() + 3;
    let renamed = s.result(
        "textDocument/rename",
        json!({ "textDocument": { "uri": uri }, "position": position(&clean, variable, false), "newName": "need" }),
    );
    let after = apply(&clean, &renamed["changes"][&uri]);
    assert!(
        after.contains("let: {need: '$qty'}") && after.contains("'$$need'"),
        "{after}"
    );
    // A name MongoDB would not take is refused.
    let refused = s.call(
        "textDocument/rename",
        json!({ "textDocument": { "uri": uri }, "position": position(&clean, variable, false), "newName": "Need" }),
    );
    assert!(refused.get("error").is_some(), "{refused}");
    s.finish();
}

#[test]
fn solr_reads_json_requests_here_and_sql_there() {
    let mut s = bare();
    let text = "// gridpnt: dialect=solr\nSELECT id FROM techproducts;\n{\"query\": \"*:*\", \"limitt\": 3}";
    let found = diagnostics(&mut s, text);
    let guard: Vec<_> = found.iter().filter(|d| d.0 == "guard").collect();
    assert_eq!(guard.len(), 1, "{found:?}");
    assert_eq!(guard[0].2, "\"limitt\"");
    let (uri, _, _) = open(&mut s, text);
    let symbols = s.result("textDocument/documentSymbol", json!({ "textDocument": { "uri": uri } }));
    assert_eq!(symbols.as_array().unwrap().len(), 2, "{symbols}");
    let keys = labels(&mut s, "// gridpnt: dialect=solr\nSELECT 1;\n{\"‸\"}");
    has(&keys, &["query", "facet"]);
    s.finish();
}

#[test]
fn completion_never_offers_a_name_the_guard_refuses() {
    use gridpnt::guard::{self, QueryLanguage};
    let mut s = bare();
    // At the top of each statement, the names offered are the guard's.
    for (dialect, language, allowed) in [
        ("mango", QueryLanguage::Mango, guard::mango::KEYS),
        ("vector", QueryLanguage::Vector, guard::vector::KEYS),
        ("solr", QueryLanguage::Solr, guard::solr::KEYS),
        ("etcd", QueryLanguage::Etcd, guard::etcd::KEYS),
        ("azuretable", QueryLanguage::AzureTable, guard::azuretable::KEYS),
        ("meilisearch", QueryLanguage::Meilisearch, guard::meilisearch::KEYS),
        ("rtdb", QueryLanguage::Rtdb, guard::rtdb::KEYS),
    ] {
        let mut offered = labels(&mut s, &format!("// gridpnt: dialect={dialect}\n{{\"‸\"}}"));
        offered.sort();
        let mut wanted: Vec<String> = allowed.iter().map(|k| k.to_string()).collect();
        wanted.sort();
        assert_eq!(offered, wanted, "{language:?}");
    }
    // MongoDB: stages, options and operators offered are never refused.
    let offered = labels(&mut s, "// gridpnt: dialect=mql\ndb.a.aggregate([{‸}])");
    for stage in &offered {
        let text = format!("db.a.aggregate([{{{stage}: {{}}}}])");
        let verdict = guard::classify_in(QueryLanguage::Mql, &text);
        assert!(
            verdict.allowed_read_only() || verdict.reason != "unrecognized read-only pipeline stage",
            "{stage}: {}",
            verdict.reason
        );
    }
    for text in [
        "db.a.find({‸})",
        "db.a.find({x: {‸}})",
        "db.a.aggregate([{$project: {x: {‸}}}])",
        "db.a.aggregate([{$group: {_id: null, n: {‸}}}])",
    ] {
        for name in labels(&mut s, &format!("// gridpnt: dialect=mql\n{text}")) {
            let refused = guard::classify_in(QueryLanguage::Mql, &format!("db.a.find({{x: {{'{name}': 1}}}})"));
            assert!(
                refused.reason != "JavaScript, output and internal operators are refused",
                "{name} is offered in {text}"
            );
        }
    }
    s.finish();
}

#[test]
fn a_vector_filter_offers_its_own_stores_keys() {
    let dir = Dir::new("vector-stores");
    let filter = r#"{"collection": "docs", "filter": {"‸"}}"#;
    let mut s = vector_server(&dir, "qdrant");
    let found = labels(&mut s, filter);
    has(&found, &["must", "should", "must_not", "min_should"]);
    lacks(&found, &["path", "operator", "valueText", "$and", "city"]);
    s.finish();
    let mut s = vector_server(&dir, "weaviate");
    let found = labels(&mut s, filter);
    has(&found, &["path", "operator", "operands", "valueText"]);
    lacks(&found, &["must", "$and", "city"]);
    s.finish();
    let mut s = vector_server(&dir, "chroma");
    let found = labels(&mut s, filter);
    has(&found, &["$and", "$or", "city"]);
    lacks(&found, &["must", "path"]);
    let found = labels(&mut s, r#"{"filter": {"city": {"‸"}}}"#);
    has(&found, &["$eq", "$in"]);
    lacks(&found, &["$exists"]);
    s.finish();
    let mut s = vector_server(&dir, "pinecone");
    let found = labels(&mut s, r#"{"filter": {"city": {"‸"}}}"#);
    has(&found, &["$eq", "$exists"]);
    s.finish();
    // Milvus filters with an expression string: no keys at all.
    let mut s = vector_server(&dir, "milvus");
    assert!(labels(&mut s, filter).is_empty());
    s.finish();
    // With no connection, every store's keys.
    let mut s = bare();
    let found = labels(&mut s, &format!("// gridpnt: dialect=vector\n{filter}"));
    has(&found, &["must", "path", "$and"]);
    s.finish();
}

#[test]
fn mongodb_names_its_foreign_fields_and_databases_from_the_catalog() {
    let dir = Dir::new("mql-foreign");
    let mut listings: Vec<Listing<'_>> = SHOP.to_vec();
    listings.push((
        &["shop", "customers"],
        &[
            ("_id", NodeKind::Column, "objectId"),
            ("name", NodeKind::Column, "string"),
        ],
    ));
    listings[0] = (
        &[],
        &[("shop", NodeKind::Schema, ""), ("archive", NodeKind::Schema, "")],
    );
    let mut s = server(&dir, "mql", &listings);
    // `foreignField` names a field of the collection `from` joins.
    let found = labels(
        &mut s,
        "db.orders.aggregate([{$lookup: {from: 'customers', localField: 'cust_id', foreignField: '‸', as: 'buyer'}}])",
    );
    has(&found, &["_id", "name"]);
    lacks(&found, &["status", "amount"]);
    let found = labels(
        &mut s,
        r#"{"aggregate": "orders", "$db": "shop", "pipeline": [{"$graphLookup": {"from": "customers", "startWith": "$cust_id", "connectFromField": "‸", "connectToField": "_id", "as": "x"}}]}"#,
    );
    has(&found, &["_id", "name"]);
    // `$db` names a database of the catalog.
    has(
        &labels(&mut s, r#"{"find": "orders", "$db": "‸"}"#),
        &["shop", "archive"],
    );
    s.finish();
}
