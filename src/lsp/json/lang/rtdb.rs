//! gridpnt's Firebase Realtime Database read: the keys its guard allows.

use super::Language;
use crate::lsp::json::schema::{Inner, Key, Object, Shape, Text, Word};

pub static LANGUAGE: Language = Language {
    name: "Realtime Database read",
    root: Shape::Object(&QUERY),
    shell: false,
    container: "node",
    container_key: Some("path"),
    one_of: &[],
    check: |text| crate::guard::rtdb::parse(text).map(|_| ()),
};

const fn key(name: &'static str, value: Shape, doc: &'static str) -> Key {
    Key {
        name,
        value,
        doc,
        required: false,
    }
}

/// What `startAt`, `endAt` and `equalTo` compare with.
const BOUND: Shape = Shape::Either(&[Shape::Text(Text::Free), Shape::Number, Shape::Boolean]);

static QUERY: Object = Object {
    what: "a Realtime Database read",
    keys: &[
        Key {
            name: "path",
            value: Shape::Text(Text::Container),
            doc: "The node whose children become rows, such as `\"users\"` or `\"users/alice/posts\"`; `\"\"` for the root. Required.",
            required: true,
        },
        key(
            "orderBy",
            Shape::Text(Text::Inner(Inner::RtdbOrder)),
            "How children are ordered, and what `startAt`, `endAt` and `equalTo` compare: `\"$key\"`, `\"$value\"`, `\"$priority\"`, or a child path such as `\"address/city\"`.",
        ),
        key(
            "startAt",
            BOUND,
            "Children from this value on, in `orderBy` order. Needs `orderBy`.",
        ),
        key(
            "endAt",
            BOUND,
            "Children up to this value, in `orderBy` order. Needs `orderBy`.",
        ),
        key(
            "equalTo",
            BOUND,
            "Children equal to this value, in `orderBy`'s terms. Not with `startAt` or `endAt`.",
        ),
        key(
            "limitToFirst",
            Shape::Integer(1),
            "The first this many children, in `orderBy` order. Not with `limitToLast`.",
        ),
        key(
            "limitToLast",
            Shape::Integer(1),
            "The last this many children, in `orderBy` order. Not with `limitToFirst`.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

/// What `orderBy` may name besides a child path.
pub const ORDER_SPECIAL: &[Word] = &[
    Word {
        name: "$key",
        doc: "Order by each child's key; the bounds are then strings.",
    },
    Word {
        name: "$value",
        doc: "Order by each child's own value.",
    },
    Word {
        name: "$priority",
        doc: "Order by each child's priority.",
    },
];

#[cfg(test)]
mod tests {
    use super::super::parity::{sorted, top_keys};
    use super::*;

    #[test]
    fn the_names_are_exactly_those_the_guard_allows() {
        assert_eq!(top_keys(LANGUAGE.root), sorted(crate::guard::rtdb::KEYS));
        let specials: Vec<&str> = ORDER_SPECIAL.iter().map(|w| w.name).collect();
        assert_eq!(specials, crate::guard::rtdb::ORDER_BY_SPECIAL);
    }
}
