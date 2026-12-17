//! The JSON languages' corpus: realistic queries the guards accept read
//! with no error and draw no diagnostic of the language's own; every
//! prefix of each reads quickly; formatting is stable and keeps every
//! token; every feature answers at every offset without failing; deep
//! nesting and a 2 MiB statement are handled; and a large document stays
//! within the latency budget. (EDIT-005, EDIT-009, D-052)
//!
//! Timings are printed; to see them:
//!
//! ```text
//! cargo test --test lsp_json_corpus -- --nocapture
//! ```

#[path = "common/lsp_session.rs"]
mod session;
#[path = "common/timing.rs"]
mod timing;

use std::time::{Duration, Instant};

use gridpnt::guard::{self, QueryLanguage};
use gridpnt::lsp::LspServer;
use gridpnt::lsp::analysis::{Analysis, analyze};
use gridpnt::lsp::catalog::View;
use gridpnt::lsp::context::{Context, Inputs, resolve};
use gridpnt::lsp::document::Document;
use gridpnt::lsp::service::{Cancel, Query, for_dialect};
use gridpnt::lsp::syntax::SyntaxKind;
use serde_json::json;
use session::{Session, position};

const MQL: &[&str] = &[
    "db.people.find({})",
    "db.people.find({age: {$gte: 21}, name: 'drop(); //',}, {age:1}).sort({age:-1}).skip(1).limit(4)",
    "db.people.find().projection({a:1})",
    "db.people.countDocuments({a: null})",
    "db.people.distinct('role', {active:true})",
    "db.getCollectionNames()",
    r#"{"find":"people","filter":{"_id":{"$oid":"00112233445566778899aabb"}}}"#,
    "db.a.find({o:ObjectId('00112233445566778899aabb'), u:UUID('00112233-4455-6677-8899-aabbccddeeff')})",
    "db.a.find({d:ISODate('1970-01-01T00:00:00Z'), e:new Date('2020-02-29'), t:Timestamp(42, 2)})",
    "db.a.find({v:NumberLong('9007199254740993'), n:NumberInt(2), m:NumberDecimal('1.000000000000000000001')})",
    "db.a.aggregate([{$match:{x:1}},{$set:{a:1}},{$facet:{counts:[{$count:'n'}]}},{$unset:'x'}])",
    "db.a.aggregate([{$lookup:{from:'b',pipeline:[{$limit:1}],as:'b'}},{$unionWith:{coll:'c',pipeline:[{$sort:{x:1}}]}}])",
    r#"{"listCollections":1,"nameOnly":true}"#,
    r#"{"listIndexes":"a"}"#,
    r#"{"dbStats":1}"#,
    r#"{"collStats":"c"}"#,
    r#"{"count":"c","query":{"x":1}}"#,
    r#"{"distinct":"c","key":"a"}"#,
    r#"db.sales.people.find({label:/a[\/]b/im})"#,
    "db.orders.find({$or: [{status: 'A'}, {amount: {$lt: 30}}], tags: {$all: ['x', 'y']}, 'items.qty': {$elemMatch: {$gt: 5}}})",
    "db.orders.find({$text: {$search: 'coffee -decaf'}}, {score: {$meta: 'textScore'}}).sort({score: {$meta: 'textScore'}})",
    "db.places.find({loc: {$near: {$geometry: {type: 'Point', coordinates: [-73.9, 40.7]}, $maxDistance: 500}}})",
    "db.orders.find({name: {$regex: '^a', $options: 'i'}, n: {$exists: true, $type: 'string'}, m: {$mod: [4, 0]}, s: {$size: 2}})",
    "db.orders.aggregate([\n  {$match: {status: 'A', orderDate: {$gte: ISODate('2024-01-01T00:00:00Z')}}},\n  {$group: {_id: '$cust_id', total: {$sum: '$amount'}, avg: {$avg: '$amount'}, n: {$count: {}}}},\n  {$sort: {total: -1}},\n  {$limit: 10},\n  {$project: {_id: 0, cust: '$_id', total: {$round: ['$total', 2]}}}\n])",
    "db.orders.aggregate([{$lookup: {from: 'inventory', let: {item: '$item'}, pipeline: [{$match: {$expr: {$eq: ['$sku', '$$item']}}}, {$project: {_id: 0, qty: 1}}], as: 'stock'}}, {$unwind: {path: '$stock', preserveNullAndEmptyArrays: true}}])",
    "db.orders.aggregate([{$addFields: {big: {$cond: {if: {$gte: ['$total', 100]}, then: true, else: false}}, month: {$dateToString: {format: '%Y-%m', date: '$orderDate'}}, size: {$switch: {branches: [{case: {$lt: ['$qty', 10]}, then: 'small'}], default: 'large'}}}}])",
    "db.sales.aggregate([{$setWindowFields: {partitionBy: '$state', sortBy: {orderDate: 1}, output: {running: {$sum: '$qty', window: {documents: ['unbounded', 'current']}}, rank: {$rank: {}}}}}])",
    "db.items.aggregate([{$bucket: {groupBy: '$price', boundaries: [0, 100, 200], default: 'other', output: {n: {$sum: 1}}}}, {$sortByCount: '$tags'}, {$sample: {size: 3}}, {$count: 'n'}])",
    "db.readings.aggregate([{$densify: {field: 'ts', range: {step: 1, unit: 'hour', bounds: 'full'}}}, {$fill: {sortBy: {ts: 1}, output: {temp: {method: 'linear'}}}}])",
    "db.employees.aggregate([{$graphLookup: {from: 'employees', startWith: '$reportsTo', connectFromField: 'reportsTo', connectToField: 'name', as: 'chain', maxDepth: 3}}, {$replaceRoot: {newRoot: {$mergeObjects: ['$$ROOT', {a: 1}]}}}])",
    "db.places.aggregate([{$geoNear: {near: {type: 'Point', coordinates: [-73.9, 40.7]}, distanceField: 'dist', spherical: true}}, {$redact: {$cond: {if: {$eq: ['$level', 5]}, then: '$$PRUNE', else: '$$DESCEND'}}}])",
    "db.a.aggregate([{$project: {t: {$let: {vars: {total: {$add: ['$p', '$q']}}, in: {$multiply: ['$$total', 2]}}}, m: {$map: {input: '$items', as: 'it', in: '$$it.price'}}, f: {$filter: {input: '$items', as: 'x', cond: {$gt: ['$$x.qty', 1]}}}, r: {$reduce: {input: '$items', initialValue: 0, in: {$add: ['$$value', '$$this.qty']}}}}}])",
    r#"{"aggregate": "orders", "pipeline": [{"$match": {"status": "A"}}, {"$group": {"_id": "$cust_id", "total": {"$sum": "$amount"}}}], "cursor": {}, "let": {"min": 10}}"#,
    r#"{"find": "orders", "filter": {"$expr": {"$gt": ["$amount", "$$min"]}}, "let": {"min": 10}, "collation": {"locale": "fr", "strength": 2}, "hint": {"status": 1}, "$db": "shop"}"#,
];

const MANGO: &[&str] = &[
    "{\"selector\": {}}",
    "{\"database\": \"people\", \"selector\": {\"age\": {\"$gt\": 30}}}",
    "{\"selector\": {\"name\": \"Ada\"}, \"fields\": [\"name\", \"age\"], \"limit\": 10, \"skip\": 5}",
    "{\"selector\": {\"$or\": [{\"a\": 1}, {\"b\": {\"$regex\": \"^x\"}}]}, \"sort\": [{\"name\": \"asc\"}, \"age\"]}",
    "{\"selector\": {}, \"use_index\": [\"ddoc\", \"idx\"], \"bookmark\": \"g1AAAA\", \"execution_stats\": true}",
    "{\"selector\": {}, \"conflicts\": false, \"stable\": true, \"update\": false, \"r\": 1, \"stale\": \"ok\"}",
    "{\"selector\": {\"year\": {\"$gte\": 1990, \"$lt\": 2000}, \"genre\": {\"$in\": [\"drama\", \"crime\"]}, \"tags\": {\"$elemMatch\": {\"$eq\": \"x\"}}, \"title\": {\"$exists\": true}, \"rating\": {\"$not\": {\"$lt\": 5}}, \"n\": {\"$mod\": [2, 1]}, \"t\": {\"$type\": \"string\"}}}",
];

const FIRESTORE: &[&str] = &[
    r#"{"collection": "people"}"#,
    r#"{"collection": "people", "select": ["name", "age"], "where": [["age", ">=", 18]], "orderBy": [["age", "desc"]], "limit": 100, "offset": 0}"#,
    r#"{"collectionGroup": "orders", "where": [["status", "in", ["open", "held"]]]}"#,
    r#"{"collection": "orders", "parent": "users/alice"}"#,
    r#"{"collection": "people", "where": [["nickname", "==", null], ["score", "is-nan"], ["email", "is-not-null"]]}"#,
    r#"{"collection": "people", "where": [["tags", "array-contains", "admin"], ["roles", "array-contains-any", ["a", "b"]]]}"#,
    r#"{"collection": "events", "where": [["at", ">", {"timestamp": "2024-01-01T00:00:00Z"}], ["owner", "==", {"reference": "users/alice"}], ["blob", "==", {"bytes": "3q0="}]]}"#,
    r#"{"collection": "people", "select": ["address.city", "`first name`"]}"#,
];

const VECTOR: &[&str] = &[
    r#"{"collection": "docs"}"#,
    "{}",
    r#"{"collection": "docs", "limit": 5, "fields": ["title", "year"], "include_vectors": true}"#,
    r#"{"collection": "docs", "vector": [0.1, -0.2, 3e-2, 1], "limit": 3}"#,
    r#"{"collection": "docs", "ids": ["a", 2, "c"]}"#,
    r#"{"collection": "docs", "vector": [0.1], "filter": {"must": [{"key": "city", "match": {"value": "Oslo"}}, {"key": "year", "range": {"gte": 1990}}]}}"#,
    r#"{"collection": "docs", "filter": "age > 10 and city == \"x\""}"#,
    r#"{"collection": "Article", "filter": {"path": ["year"], "operator": "GreaterThan", "valueInt": 1900}}"#,
    r#"{"collection": "docs", "filter": {"$and": [{"genre": {"$eq": "drama"}}, {"year": {"$gte": 2020}}]}}"#,
    r#"{"collection": "docs", "namespace": "eu", "using": "text", "vector": [0.5]}"#,
];

const SOLR: &[&str] = &[
    "{}",
    r#"{"query": "*:*"}"#,
    r#"{"collection": "tech_products-2.v1", "query": "name:ipod", "filter": ["inStock:true", "price:[0 TO 100]"], "fields": ["id", "name", "price"], "sort": "price asc", "limit": 10, "offset": 5}"#,
    r#"{"query": {"edismax": {"query": "ipod case", "qf": "name^2 features", "mm": "2"}}}"#,
    r##"{"query": {"bool": {"must": ["name:ipod", {"lucene": {"df": "features", "query": "power"}}], "must_not": [{"#excluded": "inStock:false"}]}}}"##,
    r#"{"query": "{!edismax qf='name features' mm=2}ipod", "fields": "id,name,score,[docid],twice:mul(price,2)"}"#,
    r#"{"query": "*:*", "limit": 0, "facet": {"categories": {"type": "terms", "field": "cat", "limit": 5, "facet": {"avg_price": "avg(price)"}}, "max_price": "max(price)"}}"#,
    r#"{"query": "*:*", "filter": "{!frange l=1 u=5}div(price,2)", "params": {"df": "name", "q.op": "AND"}}"#,
    r#"{"query": "{!tag=top}*:*", "facet": {"by_cat": {"type": "terms", "field": "cat", "domain": {"excludeTags": "top"}}}}"#,
    r#"{"query": "type_s:parent", "fields": ["id", "[child limit=5]", "[explain style=nl]"]}"#,
    r#"{"query": "ipod", "params": {"defType": "edismax", "qf": "name", "mm": "100%"}}"#,
];

const ETCD: &[&str] = &[
    r#"{"key": "/app/name"}"#,
    r#"{"prefix": "/app/config/", "limit": 100}"#,
    r#"{"prefix": ""}"#,
    r#"{"key": "/app/name", "revision": 42}"#,
    r#"{"prefix": "/app/", "keys_only": true}"#,
];

const AZURE_TABLE: &[&str] = &[
    "{}",
    r#"{"table": "people"}"#,
    r#"{"table": "people", "filter": "PartitionKey eq 'a' and Age gt 30", "select": ["Name"]}"#,
    r#"{"table": "people", "filter": "not (Age lt 18) or Name eq 'O''Brien'"}"#,
    r#"{"table": "people", "filter": "Since ge datetime'2008-07-10T00:00:00Z' and Id eq guid'a455c695-df98-5678-aaaa-81d3367e5a34'"}"#,
    r#"{"table": "people", "filter": "Big gt 2147483648L and Score le 100.25 and Active eq true and Data eq X'0A0b'"}"#,
    r#"{"table": "Orders2026", "select": ["PartitionKey", "RowKey", "Timestamp", "Total_Due"], "top": 1000}"#,
];

const MEILISEARCH: &[&str] = &[
    "{}",
    r#"{"q": "batman"}"#,
    r#"{"index": "movies", "q": null}"#,
    r#"{"index": "movies", "q": "", "filter": "genres = horror AND year > 2000", "sort": ["year:desc"], "limit": 20, "offset": 40}"#,
    r#"{"index": "movies", "filter": [["genres = horror", "genres = comedy"], "director = 'Jordan Peele'"]}"#,
    r#"{"index": "movies", "facets": ["genres", "year"], "limit": 0}"#,
    r#"{"index": "movies", "attributesToRetrieve": ["title", "year"], "attributesToHighlight": ["title"], "highlightPreTag": "<b>", "highlightPostTag": "</b>", "attributesToCrop": ["overview"], "cropLength": 10, "cropMarker": "…", "showMatchesPosition": true}"#,
    r#"{"index": "movies", "q": "x", "matchingStrategy": "all", "showRankingScore": true, "rankingScoreThreshold": 0.5}"#,
    r#"{"index": "movies", "filter": "(rating 3 TO 5 OR NOT poster IS NULL) AND id IN [1, 2] AND _geoRadius(48.8, 2.3, 2000)"}"#,
];

const RTDB: &[&str] = &[
    r#"{"path": "users"}"#,
    r#"{"path": "users/alice/posts", "limitToFirst": 10}"#,
    r#"{"path": "users", "orderBy": "age", "startAt": 18, "limitToFirst": 10}"#,
    r#"{"path": "users", "orderBy": "$key", "startAt": "a", "endAt": "m"}"#,
    r#"{"path": "scores", "orderBy": "$value", "limitToLast": 3}"#,
    r#"{"path": "users", "orderBy": "address/city", "equalTo": "Oslo"}"#,
    r#"{"path": ""}"#,
];

/// Every dialect, its guard's language, and its corpus.
const CORPUS: &[(&str, QueryLanguage, &[&str])] = &[
    ("mql", QueryLanguage::Mql, MQL),
    ("mango", QueryLanguage::Mango, MANGO),
    ("firestore", QueryLanguage::Firestore, FIRESTORE),
    ("vector", QueryLanguage::Vector, VECTOR),
    ("solr", QueryLanguage::Solr, SOLR),
    ("etcd", QueryLanguage::Etcd, ETCD),
    ("azuretable", QueryLanguage::AzureTable, AZURE_TABLE),
    ("meilisearch", QueryLanguage::Meilisearch, MEILISEARCH),
    ("rtdb", QueryLanguage::Rtdb, RTDB),
];

/// A document in `dialect`, read as the server reads it.
struct Doc {
    document: Document,
    context: Context,
    analysis: Analysis,
    view: View,
    cancel: Cancel,
}

impl Doc {
    fn new(dialect_id: &str, body: &str) -> Doc {
        let text = format!("// gridpnt: dialect={dialect_id}\n{body}");
        let document = Document::new("file:///corpus.json", "", 1, text);
        let context = resolve(&Inputs {
            text: &document.text,
            uri: &document.uri,
            language_id: "",
            session: None,
            launch: None,
            connections: &[],
        });
        assert_eq!(context.dialect.id, dialect_id);
        let analysis = analyze(&document.text, &context, None);
        Doc {
            document,
            context,
            analysis,
            view: View::empty(),
            cancel: Cancel::default(),
        }
    }

    fn query(&self) -> Query<'_> {
        Query {
            document: &self.document,
            analysis: &self.analysis,
            context: &self.context,
            catalog: &self.view,
            cancel: &self.cancel,
        }
    }

    fn text(&self) -> &str {
        &self.document.text
    }
}

/// The tokens of a text that are not whitespace or comments.
fn significant(doc: &Doc) -> Vec<String> {
    doc.analysis
        .tree
        .tokens(0)
        .iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| t.item.text.to_string())
        .collect()
}

fn apply(text: &str, edits: &[gridpnt::lsp::service::Edit]) -> String {
    let mut edits: Vec<_> = edits.to_vec();
    edits.sort_by_key(|e| std::cmp::Reverse(e.range.start));
    let mut out = text.to_string();
    for edit in edits {
        out.replace_range(edit.range.clone(), &edit.new_text);
    }
    out
}

#[test]
fn every_corpus_query_reads_whole_and_draws_no_diagnostic_of_its_own() {
    for (dialect_id, language, queries) in CORPUS {
        for query in *queries {
            assert!(
                guard::classify_in(*language, query).allowed_read_only(),
                "the corpus holds reads: {query}"
            );
            let doc = Doc::new(dialect_id, query);
            let [statement] = doc.analysis.statements.as_slice() else {
                panic!("one statement: {query}");
            };
            assert_eq!(&*statement.text, *query);
            assert!(statement.errors.is_empty(), "{query}: {:?}", statement.errors);
            assert!(
                !statement.tree.nodes(0).iter().any(|n| n.item.kind == SyntaxKind::ERROR),
                "an ERROR node in {query}"
            );
            let service = for_dialect(doc.context.dialect);
            let found = service.diagnostics(&doc.query());
            assert!(found.is_empty(), "{query}: {found:?}");
        }
    }
}

#[test]
fn formatting_is_stable_and_keeps_every_token() {
    for (dialect_id, _, queries) in CORPUS {
        for query in *queries {
            let doc = Doc::new(dialect_id, query);
            let service = for_dialect(doc.context.dialect);
            let once = apply(doc.text(), &service.format(&doc.query(), None));
            let formatted = Doc::new(dialect_id, once.split_once('\n').unwrap().1);
            assert_eq!(significant(&doc), significant(&formatted), "{query}\n{once}");
            let twice = apply(formatted.text(), &service.format(&formatted.query(), None));
            assert_eq!(once, twice, "formatting twice changed {query}");
            // The formatted text is still one statement the guard reads the
            // same way.
            let [statement] = formatted.analysis.statements.as_slice() else {
                panic!("formatting split {query}");
            };
            assert_eq!(
                guard::classify_in(formatted.context.dialect.language, &statement.text).kind,
                guard::Kind::Read,
                "{once}"
            );
        }
    }
}

#[test]
fn every_feature_answers_at_every_offset() {
    let started = Instant::now();
    for (dialect_id, _, queries) in CORPUS {
        for query in *queries {
            let doc = Doc::new(dialect_id, query);
            let q = doc.query();
            let service = for_dialect(doc.context.dialect);
            let text = doc.text();
            let whole = 0..text.len();
            service.symbols(&q);
            service.folding(&q);
            service.semantic_tokens(&q, None);
            service.inlay_hints(&q, whole.clone());
            for at in (0..=text.len()).filter(|&at| text.is_char_boundary(at)) {
                service.completion(&q, at);
                service.completion_range(&q, at);
                service.hover(&q, at);
                service.signature_help(&q, at);
                service.definition(&q, at);
                service.references(&q, at, true);
                service.highlights(&q, at);
                if service.prepare_rename(&q, at).is_some() {
                    let _ = service.rename(&q, at, "renamed");
                }
                service.code_actions(&q, at..at);
                service.selection(&q, at);
            }
            service.completion_documentation(&q, "$match");
        }
    }
    eprintln!("every feature at every offset of the corpus: {:.2?}", started.elapsed());
}

#[test]
fn every_prefix_of_every_query_reads_and_answers() {
    for (dialect_id, _, queries) in CORPUS {
        timing::read_every_prefix(dialect_id, queries, |prefix| {
            let doc = Doc::new(dialect_id, prefix);
            assert_eq!(doc.analysis.tree.text(), doc.text());
            let q = doc.query();
            let service = for_dialect(doc.context.dialect);
            service.diagnostics(&q);
            service.completion(&q, doc.text().len());
            service.format(&q, None);
        });
    }
}

/// Every feature over `body` in `dialect_id`, without a panic.
fn every_feature_answers(dialect_id: &str, body: &str) {
    let doc = Doc::new(dialect_id, body);
    assert_eq!(doc.analysis.tree.text(), doc.text());
    let q = doc.query();
    let service = for_dialect(doc.context.dialect);
    service.diagnostics(&q);
    service.format(&q, None);
    service.symbols(&q);
    service.folding(&q);
    service.semantic_tokens(&q, None);
    service.completion(&q, doc.text().len() / 2);
    service.hover(&q, doc.text().len() / 2);
}

/// A Mango query read, checked, formatted, completed and coloured; how long
/// each step took.
fn mango_steps(body: &str) -> timing::Steps {
    let mut steps = timing::Steps::default();
    let doc = steps.time("read", || Doc::new("mango", body));
    let q = doc.query();
    let service = for_dialect(doc.context.dialect);
    let found = steps.time("checked", || service.diagnostics(&q));
    assert!(found.is_empty(), "{found:?}");
    steps.time("formatted", || service.format(&q, None));
    steps.time("completion and semantic tokens", || {
        service.completion(&q, doc.text().len() - 2);
        service.semantic_tokens(&q, None);
    });
    steps
}

/// A query of `dialect_id` with brackets nested `depth` deep.
fn nested(dialect_id: &str, depth: usize) -> String {
    match dialect_id {
        "mango" => format!("{{\"selector\": {}1{}}}", "{\"a\":".repeat(depth), "}".repeat(depth)),
        "mql" => format!("db.a.find({}0{})", "[".repeat(depth), "]".repeat(depth)),
        _ => format!("{}{}", "[".repeat(depth), "]".repeat(depth)),
    }
}

/// Nesting far past the parser's cap stays one flat part of the tree, and
/// a 2 MiB statement is read (a quarter of that in a debug build, see
/// `timing::HUGE`). The work on each grows linearly: a sixteenth of the
/// depth or the length, sixteen times over, takes about as long.
#[test]
fn deep_nesting_and_a_two_mebibyte_statement_are_handled() {
    for (dialect_id, depth) in [("mango", 20_000), ("mql", 50_000), ("vector", 100_000)] {
        let (small, large) = (nested(dialect_id, depth / 16), nested(dialect_id, depth));
        let what = format!("{dialect_id}, nested {depth} deep");
        timing::assert_linear(
            &what,
            16,
            || every_feature_answers(dialect_id, &small),
            || every_feature_answers(dialect_id, &large),
        );
    }
    // A Mango query of 2 MiB: a selector naming some 170,000 ids, which the
    // guard takes (a vector query, by contrast, holds at most 65,536
    // numbers).
    let selector = |size: usize| {
        let ids: Vec<String> = (0..size / 12).map(|i| format!("\"id-{i:06}\"")).collect();
        format!(
            r#"{{"selector": {{"_id": {{"$in": [{}]}}}}, "limit": 3}}"#,
            ids.join(", ")
        )
    };
    let (small, huge) = (selector(timing::HUGE / 16), selector(timing::HUGE));
    assert!(huge.len() >= timing::HUGE, "{}", huge.len());
    assert!(guard::classify_in(QueryLanguage::Mango, &huge).allowed_read_only());
    let mut steps = timing::Steps::default();
    let what = format!("a Mango query of {} bytes", huge.len());
    timing::assert_linear(
        &what,
        16,
        || {
            mango_steps(&small);
        },
        || steps = mango_steps(&huge),
    );
    eprintln!("{what}:\n{steps}");
}

/// `statements` MongoDB aggregations, one after another.
fn aggregations(statements: usize) -> String {
    (0..statements)
        .map(|i| {
            format!(
                "db.orders.aggregate([\n  {{ $match: {{ status: 'A', n: {i} }} }},\n  {{ $group: {{ _id: '$cust_id', total: {{ $sum: '$amount' }} }} }},\n  {{ $sort: {{ total: -1 }} }}\n])\n\n"
            )
        })
        .collect()
}

/// `body` read and checked directly, as the server reads and checks a
/// document after an edit, with no server in between.
fn read_and_check(body: &str) {
    let doc = Doc::new("mql", body);
    let found = for_dialect(doc.context.dialect).diagnostics(&doc.query());
    assert!(found.is_empty(), "{found:?}");
}

/// How many times longer than reading and checking the document directly
/// a median answer through the server may take. It also waits for messages
/// to pass between threads and, for diagnostics, the short interval the server lets
/// an editor's changes settle; a few times the direct work is usual.
const THROUGH_THE_SERVER: u32 = 10;

/// A large MongoDB document: completion and diagnostics through the
/// server, as an editor sees them. EDIT-009's budget is for a release
/// build on a quiet machine, so here each is bounded by how long reading
/// and checking the same document directly takes, timed beside it, which
/// a busy machine slows alike; and reading and checking grows linearly
/// with the document: a tenth of it, ten times over, takes about as long.
#[test]
fn a_large_document_stays_within_the_latency_budget() {
    const STATEMENTS: usize = 600;
    let body = aggregations(STATEMENTS);
    let text = format!("// gridpnt: dialect=mql\n{body}");
    let lines = text.lines().count();
    assert!(lines >= 3_600, "{lines}");
    let small = aggregations(STATEMENTS / 10);
    timing::assert_linear(
        "reading and checking",
        10,
        || read_and_check(&small),
        || read_and_check(&body),
    );
    let before = timing::time(|| read_and_check(&body));
    let mut s = Session::start(LspServer::without_target());
    s.initialize(json!({}));
    let uri = "file:///big.mql";
    s.open(uri, "", &text);
    assert!(s.diagnostics(uri).is_empty());
    let cursor = text.rfind("status: 'A'").unwrap();
    let mut completion = Vec::new();
    for _ in 0..20 {
        let started = Instant::now();
        let answer = s.result(
            "textDocument/completion",
            json!({ "textDocument": { "uri": uri }, "position": position(&text, cursor, false) }),
        );
        completion.push(started.elapsed());
        assert!(!answer["items"].as_array().unwrap().is_empty());
    }
    // Each edit adds a refused operator to one statement, which the
    // diagnostics then name.
    let mut publish = Vec::new();
    let mut current = text.clone();
    for edit in 0..20usize {
        let at = current.match_indices("total: -1").nth(edit * 29).unwrap().0;
        let version = 2 + edit as i64;
        let start = position(&current, at, false);
        let end = position(&current, at + "total: -1".len(), false);
        current.replace_range(at..at + "total: -1".len(), "$where: 1");
        let started = Instant::now();
        s.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "range": { "start": start, "end": end }, "text": "$where: 1" }]
            }),
        );
        let published = s.wait(|m| {
            m["method"] == "textDocument/publishDiagnostics"
                && m["params"]["uri"] == uri
                && m["params"]["version"] == version
        });
        publish.push(started.elapsed());
        let found = published["params"]["diagnostics"].as_array().unwrap().len();
        assert!(found > edit, "after edit {edit}: {found}");
    }
    // The slower of a direct read before and after, so that a quiet moment
    // for one of them does not make the bound tighter than it should be.
    let direct = before.max(timing::time(|| read_and_check(&body)));
    completion.sort();
    publish.sort();
    let p50 = |times: &[Duration]| times[times.len() / 2];
    let p95 = |times: &[Duration]| times[(times.len() * 95 / 100).min(times.len() - 1)];
    eprintln!(
        "{lines} lines of MongoDB: completion p50={:.2?} p95={:.2?}; diagnostics after an edit p50={:.2?} p95={:.2?}; \
         read and checked directly in {direct:.2?}",
        p50(&completion),
        p95(&completion),
        p50(&publish),
        p95(&publish)
    );
    // The medians: a single answer a burst of load held up does not decide.
    let bound = direct * THROUGH_THE_SERVER;
    assert!(
        p50(&completion) < bound,
        "completion p50 {:?}, bound {bound:?}",
        p50(&completion)
    );
    assert!(
        p50(&publish) < bound,
        "diagnostics p50 {:?}, bound {bound:?}",
        p50(&publish)
    );

    s.finish();
}
