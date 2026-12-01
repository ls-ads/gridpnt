//! gridpnt's Firestore query: the keys, operators, value types and
//! directions its guard allows.

use super::Language;
use crate::lsp::json::schema::{Key, Object, Shape, Text, Word};

pub static LANGUAGE: Language = Language {
    name: "Firestore query",
    root: Shape::Object(&QUERY),
    shell: false,
    container: "collection",
    container_key: Some("collection"),
    one_of: &[&["collection", "collectionGroup"]],
    check: |text| crate::guard::firestore::parse(text).map(|_| ()),
};

const fn key(name: &'static str, value: Shape, doc: &'static str) -> Key {
    Key {
        name,
        value,
        doc,
        required: false,
    }
}

/// A count Firestore can hold: an int32.
const COUNT: Shape = Shape::Integer(0);

static QUERY: Object = Object {
    what: "a Firestore query",
    keys: &[
        key(
            "collection",
            Shape::Text(Text::Container),
            "The collection to read, by its id. Give this or `collectionGroup`.",
        ),
        key(
            "collectionGroup",
            Shape::Text(Text::Container),
            "Read every collection with this id, wherever it is in the database.",
        ),
        key(
            "parent",
            Shape::Text(Text::Free),
            "The document a sub-collection is under, as collection/document pairs such as `\"users/alice\"`.",
        ),
        key(
            "select",
            Shape::List(&Shape::Text(Text::Field)),
            "The fields each document returns. `__name__` is the document's path; every field when left out.",
        ),
        key(
            "where",
            Shape::List(&CONDITION),
            "Conditions that must all hold: `[field, operator, value]`, or `[field, \"is-null\"]` and the other tests that take no value.",
        ),
        key(
            "orderBy",
            Shape::List(&ORDER),
            "The order: `[field, \"asc\"]` and `[field, \"desc\"]` pairs, most significant first.",
        ),
        key("limit", COUNT, "The most documents to return (up to 2147483647)."),
        key(
            "offset",
            COUNT,
            "How many documents to skip first. Firestore still reads, and bills, the ones it skips.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

/// `[field, operator, value]`.
static CONDITION: Shape = Shape::Tuple(&[Shape::Text(Text::Field), Shape::Text(Text::OneOf(OPERATORS)), VALUE]);

/// The operators, in the guard's order: the comparisons, then the tests
/// that take no value.
pub const OPERATORS: &[Word] = &[
    Word {
        name: "==",
        doc: "Equal to the value. `null` tests for null.",
    },
    Word {
        name: "!=",
        doc: "Not equal to the value. Documents without the field never match.",
    },
    Word {
        name: "<",
        doc: "Less than the value.",
    },
    Word {
        name: "<=",
        doc: "Less than or equal to the value.",
    },
    Word {
        name: ">",
        doc: "Greater than the value.",
    },
    Word {
        name: ">=",
        doc: "Greater than or equal to the value.",
    },
    Word {
        name: "in",
        doc: "Equal to one of the values in a list (up to 30).",
    },
    Word {
        name: "not-in",
        doc: "Equal to none of the values in a list (up to 10).",
    },
    Word {
        name: "array-contains",
        doc: "The field is an array holding the value.",
    },
    Word {
        name: "array-contains-any",
        doc: "The field is an array holding at least one of the values in a list.",
    },
    Word {
        name: "is-null",
        doc: "The field is null. Takes no value.",
    },
    Word {
        name: "is-not-null",
        doc: "The field is present and not null. Takes no value.",
    },
    Word {
        name: "is-nan",
        doc: "The field is NaN. Takes no value.",
    },
    Word {
        name: "is-not-nan",
        doc: "The field is a number other than NaN. Takes no value.",
    },
];

/// A value to compare with: JSON, or a typed value.
const VALUE: Shape = Shape::Either(&[Shape::Object(&TYPED), Shape::Any]);

static TYPED: Object = Object {
    what: "a typed value",
    keys: &[
        key(
            "timestamp",
            Shape::Text(Text::Free),
            "A timestamp, as RFC 3339 text: `\"2024-01-01T00:00:00Z\"`.",
        ),
        key(
            "reference",
            Shape::Text(Text::Free),
            "A reference to a document, as its path: `\"users/alice\"`.",
        ),
        key(
            "bytes",
            Shape::Text(Text::Free),
            "Bytes, as standard base64: `\"3q0=\"`.",
        ),
    ],
    other: None,
    single: true,
    operators: false,
};

/// `[field, direction]`.
static ORDER: Shape = Shape::Tuple(&[
    Shape::Text(Text::Field),
    Shape::Text(Text::OneOf(&[
        Word {
            name: "asc",
            doc: "Ascending: smallest first.",
        },
        Word {
            name: "desc",
            doc: "Descending: largest first.",
        },
    ])),
]);

#[cfg(test)]
mod tests {
    use super::super::parity::{sorted, top_keys};
    use super::*;
    use crate::guard::firestore;

    #[test]
    fn the_names_are_exactly_those_the_guard_allows() {
        assert_eq!(top_keys(LANGUAGE.root), sorted(firestore::KEYS));
        let written: Vec<&str> = OPERATORS.iter().map(|w| w.name).collect();
        let allowed: Vec<&str> = firestore::BINARY_OPERATORS
            .iter()
            .chain(firestore::UNARY_OPERATORS)
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(written, allowed);
        let types: Vec<&str> = TYPED.keys.iter().map(|k| k.name).collect();
        assert_eq!(types, firestore::VALUE_TYPES);
        let Shape::Tuple([_, Shape::Text(Text::OneOf(directions))]) = ORDER else {
            panic!("orderBy is [field, direction]");
        };
        let directions: Vec<&str> = directions.iter().map(|w| w.name).collect();
        let allowed: Vec<&str> = firestore::DIRECTIONS.iter().map(|(name, _)| *name).collect();
        assert_eq!(directions, allowed);
    }
}
