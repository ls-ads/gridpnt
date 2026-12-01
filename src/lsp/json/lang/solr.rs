//! A Solr JSON request: the keys, request parameters, query parsers,
//! local parameters and result transformers its guard allows, and the
//! JSON Facet API inside `facet`.

use super::Language;
use crate::lsp::json::schema::{Inner, Key, Names, Object, Other, Shape, Text, Word};

pub static LANGUAGE: Language = Language {
    name: "Solr JSON request",
    root: Shape::Object(&REQUEST),
    shell: false,
    container: "collection",
    container_key: Some("collection"),
    one_of: &[],
    check: |text| crate::guard::solr::parse(text).map(|_| ()),
};

const fn key(name: &'static str, value: Shape, doc: &'static str) -> Key {
    Key {
        name,
        value,
        doc,
        required: false,
    }
}

const fn word(name: &'static str, doc: &'static str) -> Word {
    Word { name, doc }
}

const TEXT: Shape = Shape::Text(Text::Free);
const QUERY_TEXT: Shape = Shape::Text(Text::Inner(Inner::SolrQuery));
const SCALAR: Shape = Shape::Either(&[TEXT, Shape::Number, Shape::Boolean]);
const PARAM_VALUE: Shape = Shape::Either(&[SCALAR, Shape::List(&SCALAR)]);

/// A query: a query string, or a query DSL object naming one parser.
pub const QUERY: Shape = Shape::Either(&[QUERY_TEXT, Shape::Object(&DSL)]);
const QUERIES: Shape = Shape::Either(&[QUERY, Shape::List(&QUERY)]);
const FIELD_LIST: Shape = Shape::Text(Text::Inner(Inner::SolrFields));

static REQUEST: Object = Object {
    what: "a Solr JSON request",
    keys: &[
        key(
            "collection",
            Shape::Text(Text::Container),
            "gridpnt's own key: the collection (or core) to ask, instead of the connection's. It is not sent to Solr.",
        ),
        key(
            "query",
            QUERY,
            "The main query: a query string such as `\"name:ipod\"` (which may start with `{!parser ...}`), or a query DSL object such as `{\"edismax\": {\"query\": \"ipod\", \"qf\": \"name\"}}`.",
        ),
        key(
            "filter",
            QUERIES,
            "Filter queries: they keep or drop documents but do not change scores. One query, or a list.",
        ),
        key(
            "fields",
            Shape::Either(&[FIELD_LIST, Shape::List(&FIELD_LIST)]),
            "The fields each document returns: `\"id,name,score\"` or a list, with result transformers such as `[docid]`.",
        ),
        key(
            "sort",
            Shape::Text(Text::Inner(Inner::SolrSort)),
            "The order: `\"price asc, name desc\"`. By score when left out.",
        ),
        key(
            "limit",
            Shape::Integer(0),
            "The most documents to return (Solr's `rows`). gridpnt's row cap still applies.",
        ),
        key(
            "offset",
            Shape::Integer(0),
            "How many documents to skip first (Solr's `start`).",
        ),
        key(
            "facet",
            Shape::Object(&FACETS),
            "Named facets of the JSON Facet API: counts and statistics over the documents found.",
        ),
        key(
            "params",
            Shape::Object(&PARAMS),
            "Request parameters that say how the query is parsed, such as `defType`, `qf` and `mm`.",
        ),
        key(
            "queries",
            Shape::Object(&NAMED_QUERIES),
            "Named queries that facets and other parts of the request can refer to.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static NAMED_QUERIES: Object = Object {
    what: "named queries",
    keys: &[],
    other: Some(Other {
        names: Names::Free,
        value: &QUERIES,
    }),
    single: false,
    operators: false,
};

/// The request parameters the guard allows under `params`.
static PARAMS: Object = Object {
    what: "request parameters",
    keys: &[
        key("df", TEXT, "The default field, for terms that name none."),
        key(
            "q.op",
            Shape::Text(Text::OneOf(&[
                word("AND", "Every term must match."),
                word("OR", "Any term may match."),
            ])),
            "The default operator between terms.",
        ),
        key(
            "sow",
            Shape::Boolean,
            "Split the query on whitespace before analysing it.",
        ),
        key(
            "defType",
            Shape::Text(Text::OneOf(PARSERS)),
            "The query parser that reads `query`; `lucene` when left out.",
        ),
        key(
            "qf",
            PARAM_VALUE,
            "(e)dismax: the fields to search, with boosts, such as `\"name^2 features\"`.",
        ),
        key(
            "mm",
            PARAM_VALUE,
            "(e)dismax: how many optional clauses must match, such as `\"2\"` or `\"75%\"`.",
        ),
        key(
            "mm.autoRelax",
            Shape::Boolean,
            "(e)dismax: relax `mm` when some clauses are stopwords in some fields.",
        ),
        key(
            "pf",
            PARAM_VALUE,
            "(e)dismax: fields to boost where every term appears as a phrase.",
        ),
        key(
            "pf2",
            PARAM_VALUE,
            "edismax: fields to boost where pairs of adjacent terms appear.",
        ),
        key(
            "pf3",
            PARAM_VALUE,
            "edismax: fields to boost where triples of adjacent terms appear.",
        ),
        key("ps", PARAM_VALUE, "(e)dismax: the phrase slop for `pf`."),
        key("ps2", PARAM_VALUE, "edismax: the phrase slop for `pf2`."),
        key("ps3", PARAM_VALUE, "edismax: the phrase slop for `pf3`."),
        key(
            "qs",
            PARAM_VALUE,
            "(e)dismax: the slop for phrases written in the query.",
        ),
        key(
            "tie",
            PARAM_VALUE,
            "(e)dismax: how much the scores of fields other than the best one count, from 0 to 1.",
        ),
        key("bq", PARAM_VALUE, "(e)dismax: a query whose matches score higher."),
        key(
            "bf",
            PARAM_VALUE,
            "(e)dismax: a function whose value is added to the score.",
        ),
        key("boost", PARAM_VALUE, "edismax: a function the score is multiplied by."),
        key("uf", PARAM_VALUE, "edismax: which fields a query may name."),
        key(
            "lowercaseOperators",
            Shape::Boolean,
            "edismax: read lower-case `and` and `or` as operators.",
        ),
        key(
            "stopwords",
            Shape::Boolean,
            "edismax: whether to drop stopwords from the query.",
        ),
        key(
            "q.alt",
            PARAM_VALUE,
            "(e)dismax: the query to run when `query` is empty.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

/// The query parsers the guard allows, in its order.
pub const PARSERS: &[Word] = &[
    word(
        "lucene",
        "The standard query syntax: `field:value`, `AND`, `OR`, ranges and wildcards.",
    ),
    word(
        "edismax",
        "Extended DisMax: forgiving user queries over several fields (`qf`), with boosts.",
    ),
    word("dismax", "DisMax: simple user queries over several fields (`qf`)."),
    word(
        "func",
        "A function query: scores each document by a function, such as `log(popularity)`.",
    ),
    word("frange", "Documents whose function value lies between `l` and `u`."),
    word("field", "A query on one field (`f`), analysed as that field is."),
    word("term", "One exact term in one field (`f`), not analysed."),
    word(
        "terms",
        "Any of several terms, split at `separator`, in one field (`f`).",
    ),
    word("prefix", "Terms that start with a prefix, in one field (`f`)."),
    word("raw", "One term in one field (`f`), exactly as written."),
    word("bool", "Queries joined by `must`, `should`, `must_not` and `filter`."),
    word("boost", "A query whose scores are multiplied by a function (`b`)."),
    word("complexphrase", "Phrases with wildcards and ranges inside them."),
    word(
        "surround",
        "Span queries: terms within a distance of each other, such as `3w(a, b)`.",
    ),
    word(
        "knn",
        "The nearest neighbours of a vector in a dense vector field (`f`, `topK`).",
    ),
    word(
        "vectorSimilarity",
        "Documents whose vector is at least `minReturn` similar to a query vector.",
    ),
    word("child", "The children of the parent documents that match (`of`)."),
    word("parent", "The parents of the child documents that match (`which`)."),
    word("collapse", "Keep one document per value of `field`, as a filter."),
    word(
        "rerank",
        "Score the top documents again with another query (`reRankQuery`).",
    ),
    word(
        "geofilt",
        "Documents within distance `d` of the point `pt`, in field `sfield`.",
    ),
    word(
        "bbox",
        "Documents within the box around the point `pt` at distance `d`.",
    ),
    word(
        "join",
        "Documents whose `to` field matches the `from` field of other documents; `fromIndex` names another collection on this server.",
    ),
    word("graph", "Documents reached by following edges from `from` to `to`."),
    word("mlt", "More like this: documents similar to a given one."),
    word(
        "simple",
        "A simple syntax for people to type: `+`, `|`, `-` and quotes.",
    ),
    word("payload_score", "Scores from the payloads of the matching terms."),
    word("payload_check", "Terms whose payloads equal the given values."),
    word(
        "significantTerms",
        "The terms most significant in the results, against the whole collection.",
    ),
    word(
        "hash",
        "Split documents by a hash of fields (`partitionKeys`), for parallel work.",
    ),
    word("minhash", "Near-duplicate search with MinHash signatures."),
];

/// What a parser takes in a query object: a query string, or its
/// parameters.
static DSL_VALUE: [Shape; 2] = [QUERY_TEXT, Shape::Object(&LOCAL)];

/// A query DSL object: one parser, with a query string or its parameters.
static DSL: Object = Object {
    what: "a query object",
    keys: &[
        dsl(0),
        dsl(1),
        dsl(2),
        dsl(3),
        dsl(4),
        dsl(5),
        dsl(6),
        dsl(7),
        dsl(8),
        dsl(9),
        dsl(10),
        dsl(11),
        dsl(12),
        dsl(13),
        dsl(14),
        dsl(15),
        dsl(16),
        dsl(17),
        dsl(18),
        dsl(19),
        dsl(20),
        dsl(21),
        dsl(22),
        dsl(23),
        dsl(24),
        dsl(25),
        dsl(26),
        dsl(27),
        dsl(28),
        dsl(29),
        dsl(30),
    ],
    other: None,
    single: true,
    operators: false,
};

/// The query object's key for the `index`th parser, with its documentation.
const fn dsl(index: usize) -> Key {
    Key {
        name: PARSERS[index].name,
        value: Shape::Either(&DSL_VALUE),
        doc: PARSERS[index].doc,
        required: false,
    }
}

/// A parser's parameters in a query object: its local parameters, and
/// `query` for the query string.
static LOCAL: Object = Object {
    what: "a parser's parameters",
    keys: &[
        key(
            "query",
            QUERY_TEXT,
            "The query string the parser reads (`v` in local parameters).",
        ),
        local("type", "The parser, when named as a parameter."),
        local("v", "The query string, as a parameter."),
        local("tag", "A name for this query, which facets can exclude."),
        local("cache", "Whether to cache the result: `false` for a one-off filter."),
        local("cost", "The order filters run in: cheaper first."),
        local("ex", "Tags of filters to leave out of a facet."),
        local("key", "The name a facet's result appears under."),
        local("df", "The default field."),
        local("q.op", "The default operator between terms: `AND` or `OR`."),
        local("sow", "Split on whitespace before analysing."),
        local("qf", "(e)dismax: the fields to search, with boosts."),
        local("mm", "(e)dismax: how many optional clauses must match."),
        local("mm.autoRelax", "(e)dismax: relax `mm` for stopwords."),
        local("pf", "(e)dismax: fields to boost for phrase matches."),
        local("pf2", "edismax: fields to boost for pairs of terms."),
        local("pf3", "edismax: fields to boost for triples of terms."),
        local("ps", "(e)dismax: the phrase slop for `pf`."),
        local("ps2", "edismax: the phrase slop for `pf2`."),
        local("ps3", "edismax: the phrase slop for `pf3`."),
        local("qs", "(e)dismax: the slop for phrases in the query."),
        local("tie", "(e)dismax: how much other fields' scores count."),
        local("bq", "(e)dismax: a query whose matches score higher."),
        local("bf", "(e)dismax: a function added to the score."),
        local("boost", "edismax: a function the score is multiplied by."),
        local("uf", "edismax: which fields a query may name."),
        local("lowercaseOperators", "edismax: read lower-case operators."),
        local("stopwords", "edismax: drop stopwords."),
        local("q.alt", "(e)dismax: the query when the query is empty."),
        local("f", "The field the parser reads."),
        local("separator", "terms: what separates the terms."),
        local("method", "terms: how the terms are matched."),
        local("l", "frange: the lower bound."),
        local("u", "frange: the upper bound."),
        local("incl", "frange: include the lower bound."),
        local("incu", "frange: include the upper bound."),
        local("b", "boost: the function to multiply by."),
        local("inOrder", "complexphrase: whether the terms must be in order."),
        local("must", "bool: queries that must match and score."),
        local("must_not", "bool: queries that must not match."),
        local("should", "bool: queries that may match and score."),
        local("filter", "bool, knn: queries that must match, without scoring."),
        local("excludeTags", "bool: tags of clauses to leave out."),
        local("includeTags", "knn: tags of filters to apply first."),
        local("topK", "knn: how many neighbours to find."),
        local("preFilter", "knn: queries to filter by before searching."),
        local("minReturn", "vectorSimilarity: the least similarity to return."),
        local(
            "minTraverse",
            "vectorSimilarity: the least similarity to keep searching.",
        ),
        local("of", "child: the query that names every parent."),
        local("which", "parent: the query that names every parent."),
        local("filters", "child, parent: filters on the other side."),
        local(
            "score",
            "parent, join: how to combine scores (`none`, `max`, `avg` ...).",
        ),
        local("field", "collapse: the field to collapse on."),
        local("min", "collapse: keep the document with the least of this."),
        local("max", "collapse: keep the document with the most of this."),
        local("sort", "collapse: keep the first document in this order."),
        local("nullPolicy", "collapse: what to do with documents missing the field."),
        local("hint", "collapse: how to collapse (`top_fc`)."),
        local("size", "collapse: the expected number of groups."),
        local("reRankQuery", "rerank: the query that scores again."),
        local("reRankDocs", "rerank: how many top documents to score again."),
        local("reRankWeight", "rerank: how much the second score counts."),
        local("reRankScale", "rerank: scale the second scores to this range."),
        local("reRankMainScale", "rerank: scale the first scores to this range."),
        local(
            "reRankOperator",
            "rerank: how scores combine (`add`, `multiply`, `replace`).",
        ),
        local("sfield", "geofilt, bbox: the spatial field."),
        local("pt", "geofilt, bbox: the point, `lat,lon`."),
        local("d", "geofilt, bbox: the distance, in kilometres."),
        local("from", "join, graph: the field to follow from."),
        local("to", "join, graph: the field to follow to."),
        local("fromIndex", "join: another collection on this server."),
        local("traversalFilter", "graph: a filter on the nodes passed through."),
        local("maxDepth", "graph: how many edges to follow at most."),
        local("returnRoot", "graph: include the starting documents."),
        local("returnOnlyLeaf", "graph: return only the ends."),
        local("useAutn", "graph: use the automaton for many terms."),
        local("mintf", "mlt: the least term frequency to count."),
        local("mindf", "mlt: the least document frequency to count."),
        local("maxdf", "mlt: the most document frequency to count."),
        local("maxdfpct", "mlt: the most document frequency, as a percentage."),
        local("minwl", "mlt: the shortest word to count."),
        local("maxwl", "mlt: the longest word to count."),
        local("maxqt", "mlt: the most terms in the generated query."),
        local("maxntp", "mlt: the most tokens to parse per field."),
        local("q.operators", "simple: which operators are on."),
        local("func", "payload_score: how payloads combine."),
        local("includeSpanScore", "payload_score: multiply by the span's score."),
        local("operator", "payload_score: `phrase` or `or`."),
        local("payloads", "payload_check: the payloads to match."),
        local("numTerms", "significantTerms: how many terms to return."),
        local("minDocFreq", "significantTerms: the least document frequency."),
        local("maxDocFreq", "significantTerms: the most document frequency."),
        local("minTermLength", "significantTerms: the shortest term."),
        local("workers", "hash: how many partitions."),
        local("worker", "hash: which partition this is."),
        local("partitionKeys", "hash: the fields to hash."),
        local("sim", "minhash: the least similarity."),
        local("tp", "minhash: the true positive rate to aim for."),
        local("analyzer_field", "minhash: the field whose analyser reads the input."),
    ],
    other: None,
    single: false,
    operators: false,
};

const fn local(name: &'static str, doc: &'static str) -> Key {
    key(name, Shape::Any, doc)
}

/// The result transformers the guard allows in `fields`.
pub const TRANSFORMERS: &[Word] = &[
    word("docid", "Lucene's internal id of each document."),
    word("shard", "The shard each document came from."),
    word("explain", "How each document's score was computed."),
    word("child", "The document's child documents, as a list."),
    word("json", "A field's value as JSON rather than a string."),
    word("xml", "A field's value as XML rather than a string."),
    word("value", "A constant value, for every document."),
    word("elevated", "Whether the query elevation component raised the document."),
    word("excluded", "Whether the elevation component excluded the document."),
    word("geo", "A spatial field's value as GeoJSON or WKT."),
];

static FACETS: Object = Object {
    what: "named facets",
    keys: &[],
    other: Some(Other {
        names: Names::Free,
        value: &FACET,
    }),
    single: false,
    operators: false,
};

/// One facet: a statistic such as `"avg(price)"`, or a facet object.
static FACET: Shape = Shape::Either(&FACET_FORMS);
static FACET_FORMS: [Shape; 2] = [TEXT, Shape::Object(&FACET_OBJECT)];

static FACET_OBJECT: Object = Object {
    what: "a facet",
    keys: &[
        key(
            "type",
            Shape::Text(Text::OneOf(&[
                word("terms", "Buckets for the values of a field."),
                word("range", "Buckets for ranges of a numeric or date field."),
                word("query", "One bucket for the documents a query matches."),
                word("heatmap", "Counts over a grid of a spatial field."),
            ])),
            "What kind of facet: `terms`, `range`, `query` or `heatmap`.",
        ),
        key(
            "field",
            Shape::Text(Text::Field),
            "The field whose values make the buckets.",
        ),
        key("offset", Shape::Integer(0), "terms: how many buckets to skip."),
        key("limit", Shape::Integer(-1), "terms: the most buckets; -1 for all."),
        key(
            "sort",
            Shape::Either(&[TEXT, Shape::Object(&FACET_SORT)]),
            "terms: the bucket order, such as `\"count desc\"` or `\"index asc\"`.",
        ),
        key(
            "mincount",
            Shape::Integer(0),
            "terms: leave out buckets with fewer documents.",
        ),
        key(
            "missing",
            Shape::Boolean,
            "terms: add a bucket for documents without the field.",
        ),
        key(
            "numBuckets",
            Shape::Boolean,
            "terms: include how many buckets there are.",
        ),
        key(
            "allBuckets",
            Shape::Boolean,
            "terms: add one bucket over all the others.",
        ),
        key("prefix", TEXT, "terms: only values that start with this."),
        key(
            "method",
            Shape::Text(Text::OneOf(&[
                word("smart", "Let Solr choose."),
                word("dv", "Use doc values."),
                word("uif", "Use the un-inverted field cache."),
                word("dvhash", "Use a hash of doc values, for few documents."),
                word("enum", "Walk the terms in index order."),
                word("stream", "Stream buckets in index order."),
            ])),
            "terms: how the facet is computed.",
        ),
        key(
            "overrequest",
            Shape::Integer(-1),
            "terms: extra buckets to ask each shard for.",
        ),
        key("refine", Shape::Boolean, "terms: ask shards again so counts are exact."),
        key(
            "prelim_sort",
            TEXT,
            "terms: a cheaper sort to pick buckets before `sort`.",
        ),
        key(
            "facet",
            Shape::Object(&FACETS),
            "Facets inside each bucket of this one.",
        ),
        key(
            "domain",
            Shape::Object(&DOMAIN),
            "Change the documents this facet counts: drop filters by tag, add a filter, join or walk a block.",
        ),
        key("start", Shape::Any, "range: where the first bucket starts."),
        key("end", Shape::Any, "range: where the last bucket ends."),
        key("gap", Shape::Any, "range: how wide each bucket is."),
        key("hardend", Shape::Boolean, "range: cut the last bucket at `end`."),
        key(
            "other",
            Shape::Text(Text::OneOf(&[
                word("before", "A bucket for values before `start`."),
                word("after", "A bucket for values after `end`."),
                word("between", "A bucket for values from `start` to `end`."),
                word("none", "No other buckets."),
                word("all", "Every other bucket."),
            ])),
            "range: extra buckets outside the ranges.",
        ),
        key(
            "include",
            Shape::Text(Text::OneOf(&[
                word("lower", "Each bucket includes its lower bound."),
                word("upper", "Each bucket includes its upper bound."),
                word("edge", "The first and last buckets include their outer bounds."),
                word("outer", "The `before` and `after` buckets include their bounds."),
                word("all", "Every bound."),
            ])),
            "range: which bounds a bucket includes.",
        ),
        key(
            "ranges",
            Shape::List(&Shape::Any),
            "range: explicit ranges instead of `start`, `end` and `gap`.",
        ),
        key("q", QUERY_TEXT, "query: the query whose matches make the bucket."),
        key("geom", TEXT, "heatmap: the region, as WKT."),
        key("gridLevel", Shape::Integer(1), "heatmap: how fine the grid is."),
    ],
    other: None,
    single: false,
    operators: false,
};

static FACET_SORT: Object = Object {
    what: "a facet's sort",
    keys: &[],
    other: Some(Other {
        names: Names::Free,
        value: &Shape::Text(Text::OneOf(&[word("asc", "Ascending."), word("desc", "Descending.")])),
    }),
    single: true,
    operators: false,
};

static DOMAIN: Object = Object {
    what: "a facet's domain",
    keys: &[
        key(
            "excludeTags",
            Shape::Either(&[TEXT, Shape::List(&TEXT)]),
            "Count as if the filters with these tags were not there.",
        ),
        key("filter", QUERIES, "Count only documents that also match these."),
        key("query", QUERIES, "Count the documents these queries match instead."),
        key("blockParent", QUERY_TEXT, "Count the parents of the documents."),
        key("blockChildren", QUERY_TEXT, "Count the children of the documents."),
        key(
            "join",
            Shape::Object(&JOIN),
            "Count the documents reached by joining `from` to `to`.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static JOIN: Object = Object {
    what: "a join",
    keys: &[
        key("from", Shape::Text(Text::Field), "The field to join from."),
        key("to", Shape::Text(Text::Field), "The field to join to."),
    ],
    other: None,
    single: false,
    operators: false,
};

/// The documentation of a parser, by name.
pub fn parser_doc(name: &str) -> Option<&'static str> {
    PARSERS.iter().find(|word| word.name == name).map(|word| word.doc)
}

#[cfg(test)]
mod tests {
    use super::super::parity::{sorted, top_keys};
    use super::*;
    use crate::guard::solr;

    #[test]
    fn the_names_are_exactly_those_the_guard_allows() {
        assert_eq!(top_keys(LANGUAGE.root), sorted(solr::KEYS));
        let params: Vec<&str> = PARAMS.keys.iter().map(|k| k.name).collect();
        assert_eq!(params, solr::PARAMS);
        let parsers: Vec<&str> = PARSERS.iter().map(|w| w.name).collect();
        assert_eq!(parsers, solr::PARSERS);
        let objects: Vec<&str> = DSL.keys.iter().map(|k| k.name).collect();
        assert_eq!(objects, solr::PARSERS);
        let locals: Vec<&str> = LOCAL.keys.iter().skip(1).map(|k| k.name).collect();
        assert_eq!(locals, solr::LOCAL_PARAMS);
        let transformers: Vec<&str> = TRANSFORMERS.iter().map(|w| w.name).collect();
        assert_eq!(transformers, solr::TRANSFORMERS);
    }
}
