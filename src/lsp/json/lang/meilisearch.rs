//! A Meilisearch search: the keys its guard allows. The filter's own
//! language is in `meili`.

use super::Language;
use crate::lsp::json::schema::{Inner, Key, Object, Shape, Text, Word};

pub static LANGUAGE: Language = Language {
    name: "Meilisearch search",
    root: Shape::Object(&QUERY),
    shell: false,
    container: "index",
    container_key: Some("index"),
    one_of: &[],
    check: |text| crate::guard::meilisearch::parse(text).map(|_| ()),
};

const fn key(name: &'static str, value: Shape, doc: &'static str) -> Key {
    Key {
        name,
        value,
        doc,
        required: false,
    }
}

const TEXT: Shape = Shape::Text(Text::Free);
const FIELD: Shape = Shape::Text(Text::Field);
const FIELDS: Shape = Shape::List(&FIELD);
const FILTER: Shape = Shape::Text(Text::Inner(Inner::MeiliFilter));

static QUERY: Object = Object {
    what: "a Meilisearch search",
    keys: &[
        key(
            "index",
            Shape::Text(Text::Container),
            "gridpnt's own key: the index to search, instead of the connection's. It is not sent to Meilisearch.",
        ),
        key(
            "q",
            Shape::Either(&[TEXT, Shape::Null]),
            "The words to search for. `\"\"` or `null` (a placeholder search) matches every document.",
        ),
        key(
            "filter",
            Shape::Either(&[FILTER, Shape::List(&Shape::Either(&[FILTER, Shape::List(&FILTER)]))]),
            "Keep only documents that match, on filterable attributes: an expression such as `\"genres = horror AND year > 2000\"`, or a list whose items must all hold, and whose inner lists are alternatives.",
        ),
        key(
            "sort",
            Shape::List(&Shape::Text(Text::Inner(Inner::MeiliSort))),
            "The order: `\"attribute:asc\"` or `\"attribute:desc\"` on sortable attributes, most significant first.",
        ),
        key(
            "limit",
            Shape::Integer(0),
            "The most hits to return; 20 when left out. gridpnt's row cap still applies.",
        ),
        key("offset", Shape::Integer(0), "How many hits to skip first."),
        key(
            "facets",
            FIELDS,
            "Count the hits per value of these filterable attributes; `[\"*\"]` for all of them.",
        ),
        key(
            "distinct",
            FIELD,
            "Return at most one hit per value of this filterable attribute.",
        ),
        key(
            "attributesToRetrieve",
            FIELDS,
            "The attributes each hit returns; `[\"*\"]` for all of them.",
        ),
        key(
            "attributesToCrop",
            Shape::List(&TEXT),
            "Crop these attributes' values around the matched words; `\"attribute:20\"` sets one's length.",
        ),
        key(
            "cropLength",
            Shape::Integer(0),
            "How many words a cropped value keeps; 10 when left out.",
        ),
        key(
            "cropMarker",
            TEXT,
            "What marks where a value was cropped; `\"…\"` when left out.",
        ),
        key(
            "attributesToHighlight",
            FIELDS,
            "Wrap the matched words of these attributes in the highlight tags; `[\"*\"]` for all of them.",
        ),
        key(
            "highlightPreTag",
            TEXT,
            "What goes before a highlighted word; `\"<em>\"` when left out.",
        ),
        key(
            "highlightPostTag",
            TEXT,
            "What goes after a highlighted word; `\"</em>\"` when left out.",
        ),
        key(
            "showMatchesPosition",
            Shape::Boolean,
            "Include where each matched word is, in `_matchesPosition`.",
        ),
        key(
            "matchingStrategy",
            Shape::Text(Text::OneOf(STRATEGIES)),
            "How many of the query's words a hit must hold: `\"last\"` (drop words from the end until hits are found), `\"all\"` or `\"frequency\"`.",
        ),
        key(
            "showRankingScore",
            Shape::Boolean,
            "Include each hit's relevance score, from 0 to 1, in `_rankingScore`.",
        ),
        key(
            "showRankingScoreDetails",
            Shape::Boolean,
            "Include how each ranking rule scored the hit.",
        ),
        key(
            "rankingScoreThreshold",
            Shape::Number,
            "Leave out hits whose relevance score, from 0 to 1, is below this.",
        ),
        key(
            "attributesToSearchOn",
            FIELDS,
            "Search only these searchable attributes.",
        ),
        key(
            "locales",
            Shape::List(&TEXT),
            "The languages of the query and the documents, as ISO 639 codes such as `\"eng\"`.",
        ),
        key(
            "retrieveVectors",
            Shape::Boolean,
            "Include the documents' stored vectors in `_vectors`.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

/// What `matchingStrategy` takes, in the guard's order.
pub const STRATEGIES: &[Word] = &[
    Word {
        name: "last",
        doc: "Drop the query's words from the end, one by one, until documents match.",
    },
    Word {
        name: "all",
        doc: "Only documents holding every word of the query.",
    },
    Word {
        name: "frequency",
        doc: "Drop the query's most frequent words first, until documents match.",
    },
];

#[cfg(test)]
mod tests {
    use super::super::parity::{sorted, top_keys};
    use super::*;
    use crate::guard::meilisearch;

    #[test]
    fn the_names_are_exactly_those_the_guard_allows() {
        assert_eq!(top_keys(LANGUAGE.root), sorted(meilisearch::KEYS));
        let strategies: Vec<&str> = STRATEGIES.iter().map(|w| w.name).collect();
        assert_eq!(strategies, meilisearch::MATCHING_STRATEGIES);
    }
}
