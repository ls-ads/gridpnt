//! gridpnt's vector query, the same for every vector store: the keys its
//! guard allows. Inside `filter` each store speaks its own language, so
//! the filter's keys are each store's, documented with the store's name,
//! and completion offers only those of the connection's store
//! (`filter_takes`).

use super::Language;
use crate::lsp::json::schema::{Key, Names, Object, Other, Shape, Text, Word};

pub static LANGUAGE: Language = Language {
    name: "vector query",
    root: Shape::Object(&QUERY),
    shell: false,
    container: "collection",
    container_key: Some("collection"),
    one_of: &[],
    check: |text| crate::guard::vector::parse(text).map(|_| ()),
};

const fn key(name: &'static str, value: Shape, doc: &'static str) -> Key {
    Key {
        name,
        value,
        doc,
        required: false,
    }
}

const NAME: Shape = Shape::Text(Text::Free);
const FIELD: Shape = Shape::Text(Text::Field);
const FIELDS: Shape = Shape::List(&FIELD);

static QUERY: Object = Object {
    what: "a vector query",
    keys: &[
        key(
            "collection",
            Shape::Text(Text::Container),
            "The collection to read (a Weaviate class, a Pinecone index's records). The connection's own when left out.",
        ),
        key(
            "vector",
            Shape::List(&Shape::Number),
            "Search for the records nearest this vector: 1 to 65,536 numbers. Leave out `vector` and `ids` to read records in the store's order.",
        ),
        key(
            "ids",
            Shape::List(&Shape::Either(&[Shape::Text(Text::Free), Shape::Integer(i64::MIN)])),
            "Fetch these records by id (strings or whole numbers) instead of searching. Not with `vector`.",
        ),
        key(
            "filter",
            Shape::Either(&FILTER_OPTIONS),
            "The store's own filter: Qdrant's `must`, `should` and `must_not`; Weaviate's `path`, `operator` and `value...`; Chroma's and Pinecone's `$` operators on fields; or a Milvus expression string such as `\"year > 1990\"`.",
        ),
        key(
            "limit",
            Shape::Integer(0),
            "The most records to return. gridpnt's row cap still applies.",
        ),
        key("fields", FIELDS, "The payload fields each record returns."),
        key("namespace", NAME, "A Pinecone namespace, or a Weaviate tenant."),
        key(
            "using",
            FIELD,
            "The named vector to search with, when a collection has several.",
        ),
        key(
            "include_vectors",
            Shape::Boolean,
            "Show each record's vector too. `false` when left out.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static FILTER_OPTIONS: [Shape; 2] = [Shape::Object(&FILTER), Shape::Text(Text::Free)];
static FILTER_SHAPE: Shape = Shape::Object(&FILTER);

/// The filter keys of every store, each saying whose it is.
static FILTER: Object = Object {
    what: "a vector store filter",
    keys: &[
        key(
            "must",
            qdrant_conditions(),
            "Qdrant: every condition in the list must hold.",
        ),
        key(
            "should",
            qdrant_conditions(),
            "Qdrant: at least one condition in the list must hold.",
        ),
        key(
            "must_not",
            qdrant_conditions(),
            "Qdrant: no condition in the list may hold.",
        ),
        key(
            "min_should",
            Shape::Object(&QDRANT_MIN_SHOULD),
            "Qdrant: at least `min_count` of `conditions` must hold.",
        ),
        key(
            "path",
            FIELDS,
            "Weaviate: the property the condition is on, as a list of names.",
        ),
        key(
            "operator",
            Shape::Text(Text::OneOf(WEAVIATE_OPERATORS)),
            "Weaviate: how the property is compared, or `And`/`Or` to join `operands`.",
        ),
        key(
            "operands",
            Shape::List(&FILTER_SHAPE),
            "Weaviate: the conditions `And` or `Or` joins.",
        ),
        key("valueText", NAME, "Weaviate: compare with this text."),
        key("valueString", NAME, "Weaviate: compare with this string."),
        key(
            "valueInt",
            Shape::Integer(i64::MIN),
            "Weaviate: compare with this whole number.",
        ),
        key("valueNumber", Shape::Number, "Weaviate: compare with this number."),
        key(
            "valueBoolean",
            Shape::Boolean,
            "Weaviate: compare with `true` or `false`.",
        ),
        key("valueDate", NAME, "Weaviate: compare with this date, as RFC 3339 text."),
        key(
            "valueTextArray",
            Shape::List(&NAME),
            "Weaviate: compare with these texts (`ContainsAny`, `ContainsAll`).",
        ),
        key(
            "$and",
            Shape::List(&FILTER_SHAPE),
            "Chroma and Pinecone: every filter in the list must hold.",
        ),
        key(
            "$or",
            Shape::List(&FILTER_SHAPE),
            "Chroma and Pinecone: at least one filter in the list must hold.",
        ),
    ],
    other: Some(Other {
        names: Names::Fields,
        value: &METADATA_CONDITION,
    }),
    single: false,
    operators: true,
};

static QDRANT_CONDITION_SHAPE: Shape = Shape::Object(&QDRANT_CONDITION);

/// A list of Qdrant conditions.
const fn qdrant_conditions() -> Shape {
    Shape::List(&QDRANT_CONDITION_SHAPE)
}

static QDRANT_MIN_SHOULD: Object = Object {
    what: "Qdrant's `min_should`",
    keys: &[
        key("conditions", qdrant_conditions(), "The conditions to count."),
        key("min_count", Shape::Integer(0), "How many of them must hold."),
    ],
    other: None,
    single: false,
    operators: false,
};

/// One Qdrant condition: on a field, on ids, or a nested filter.
static QDRANT_CONDITION: Object = Object {
    what: "a Qdrant condition",
    keys: &[
        key("key", FIELD, "The payload field the condition is on."),
        key(
            "match",
            Shape::Object(&QDRANT_MATCH),
            "The field equals a value (`value`), one of several (`any`), none of several (`except`), or holds text (`text`).",
        ),
        key(
            "range",
            Shape::Object(&QDRANT_RANGE),
            "The field is within bounds: `gt`, `gte`, `lt`, `lte`.",
        ),
        key(
            "is_empty",
            Shape::Object(&QDRANT_KEY),
            "The field is missing, null or an empty list.",
        ),
        key("is_null", Shape::Object(&QDRANT_KEY), "The field is null."),
        key("has_id", Shape::List(&Shape::Any), "The record's id is one of these."),
        key(
            "values_count",
            Shape::Object(&QDRANT_RANGE),
            "How many values the field holds is within bounds.",
        ),
        key(
            "nested",
            Shape::Any,
            "Conditions on the items of a list of objects: `{\"key\": ..., \"filter\": {...}}`.",
        ),
        key(
            "must",
            qdrant_conditions(),
            "A nested filter: every condition must hold.",
        ),
        key(
            "should",
            qdrant_conditions(),
            "A nested filter: at least one condition must hold.",
        ),
        key(
            "must_not",
            qdrant_conditions(),
            "A nested filter: no condition may hold.",
        ),
        key(
            "geo_radius",
            Shape::Any,
            "The field, a geo point, is within `radius` meters of `center`.",
        ),
        key(
            "geo_bounding_box",
            Shape::Any,
            "The field, a geo point, is within a box from `top_left` to `bottom_right`.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static QDRANT_KEY: Object = Object {
    what: "a field reference",
    keys: &[key("key", FIELD, "The payload field.")],
    other: None,
    single: false,
    operators: false,
};

static QDRANT_MATCH: Object = Object {
    what: "Qdrant's `match`",
    keys: &[
        key("value", Shape::Any, "The field equals this value."),
        key("any", Shape::List(&Shape::Any), "The field equals one of these values."),
        key(
            "except",
            Shape::List(&Shape::Any),
            "The field equals none of these values.",
        ),
        key("text", NAME, "The field, a text field, holds this text."),
    ],
    other: None,
    single: true,
    operators: false,
};

static QDRANT_RANGE: Object = Object {
    what: "a range",
    keys: &[
        key("gt", Shape::Number, "Greater than this."),
        key("gte", Shape::Number, "Greater than or equal to this."),
        key("lt", Shape::Number, "Less than this."),
        key("lte", Shape::Number, "Less than or equal to this."),
    ],
    other: None,
    single: false,
    operators: false,
};

const WEAVIATE_OPERATORS: &[Word] = &[
    Word {
        name: "Equal",
        doc: "The property equals the value.",
    },
    Word {
        name: "NotEqual",
        doc: "The property does not equal the value.",
    },
    Word {
        name: "GreaterThan",
        doc: "The property is greater than the value.",
    },
    Word {
        name: "GreaterThanEqual",
        doc: "The property is greater than or equal to the value.",
    },
    Word {
        name: "LessThan",
        doc: "The property is less than the value.",
    },
    Word {
        name: "LessThanEqual",
        doc: "The property is less than or equal to the value.",
    },
    Word {
        name: "Like",
        doc: "The property matches a pattern with `*` and `?` wildcards.",
    },
    Word {
        name: "IsNull",
        doc: "The property is null (`valueBoolean: true`) or not.",
    },
    Word {
        name: "ContainsAny",
        doc: "The property holds at least one of the values.",
    },
    Word {
        name: "ContainsAll",
        doc: "The property holds every one of the values.",
    },
    Word {
        name: "WithinGeoRange",
        doc: "The property, a geo coordinate, is within a distance of a point.",
    },
    Word {
        name: "And",
        doc: "Every filter in `operands` holds.",
    },
    Word {
        name: "Or",
        doc: "At least one filter in `operands` holds.",
    },
];

/// Whether the filter of `store` (`dialect::store_for_connection`) takes
/// the key `name` of `object`: each store's filter has keys of its own.
/// Without a store, as in a document with no connection, every store's.
pub fn filter_takes(store: Option<&str>, object: &Object, name: &str) -> bool {
    let Some(store) = store else {
        return true;
    };
    if std::ptr::eq(object, &FILTER) {
        let keys: &[&str] = match store {
            "qdrant" => &["must", "should", "must_not", "min_should"],
            "weaviate" => &[
                "path",
                "operator",
                "operands",
                "valueText",
                "valueString",
                "valueInt",
                "valueNumber",
                "valueBoolean",
                "valueDate",
                "valueTextArray",
            ],
            "chroma" | "pinecone" => &["$and", "$or"],
            // Milvus filters with an expression string.
            _ => &[],
        };
        return keys.contains(&name);
    }
    if std::ptr::eq(object, &METADATA_OPERATORS) {
        return name != "$exists" || store == "pinecone";
    }
    true
}

/// Whether the filter of `store` takes metadata fields as keys, as
/// Chroma's and Pinecone's do (`filter_takes`).
pub fn filter_takes_fields(store: Option<&str>, object: &Object) -> bool {
    !std::ptr::eq(object, &FILTER) || store.is_none_or(|store| matches!(store, "chroma" | "pinecone"))
}

/// Chroma's and Pinecone's condition on a metadata field.
static METADATA_CONDITION: Shape = Shape::Either(&METADATA_OPTIONS);
static METADATA_OPTIONS: [Shape; 2] = [Shape::Object(&METADATA_OPERATORS), Shape::Any];

static METADATA_OPERATORS: Object = Object {
    what: "a metadata condition",
    keys: &[
        key("$eq", Shape::Any, "Chroma and Pinecone: the field equals the value."),
        key(
            "$ne",
            Shape::Any,
            "Chroma and Pinecone: the field does not equal the value.",
        ),
        key(
            "$gt",
            Shape::Number,
            "Chroma and Pinecone: the field is greater than the number.",
        ),
        key(
            "$gte",
            Shape::Number,
            "Chroma and Pinecone: the field is greater than or equal to the number.",
        ),
        key(
            "$lt",
            Shape::Number,
            "Chroma and Pinecone: the field is less than the number.",
        ),
        key(
            "$lte",
            Shape::Number,
            "Chroma and Pinecone: the field is less than or equal to the number.",
        ),
        key(
            "$in",
            Shape::List(&Shape::Any),
            "Chroma and Pinecone: the field equals one of the values.",
        ),
        key(
            "$nin",
            Shape::List(&Shape::Any),
            "Chroma and Pinecone: the field equals none of the values.",
        ),
        key(
            "$exists",
            Shape::Boolean,
            "Pinecone: the field is present (`true`) or missing.",
        ),
    ],
    other: None,
    single: false,
    operators: true,
};

#[cfg(test)]
mod tests {
    use super::super::parity::{sorted, top_keys};
    use super::*;

    #[test]
    fn the_keys_are_exactly_those_the_guard_allows() {
        assert_eq!(top_keys(LANGUAGE.root), sorted(crate::guard::vector::KEYS));
    }

    #[test]
    fn every_filter_key_belongs_to_a_store() {
        let stores = ["qdrant", "weaviate", "chroma", "pinecone", "milvus"];
        for key in FILTER.keys {
            assert!(
                stores.iter().any(|store| filter_takes(Some(store), &FILTER, key.name)),
                "{}",
                key.name
            );
        }
    }
}
