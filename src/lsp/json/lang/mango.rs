//! CouchDB's Mango query (`_find`): the keys its guard allows, and the
//! selector language inside `selector`.

use super::Language;
use crate::lsp::json::schema::{Key, Names, Object, Other, Shape, Text, Word};

pub static LANGUAGE: Language = Language {
    name: "Mango query",
    root: Shape::Object(&QUERY),
    shell: false,
    container: "database",
    container_key: Some("database"),
    one_of: &[],
    check: |text| crate::guard::mango::parse(text).map(|_| ()),
};

const fn key(name: &'static str, value: Shape, doc: &'static str) -> Key {
    Key {
        name,
        value,
        doc,
        required: false,
    }
}

const FIELDS: Shape = Shape::List(&Shape::Text(Text::Field));

static QUERY: Object = Object {
    what: "a Mango query",
    keys: &[
        Key {
            name: "selector",
            value: Shape::Object(&SELECTOR),
            doc: "The documents to find: conditions on fields, joined with `$and`, `$or`, `$nor` and `$not`. Required; `{}` matches every document.",
            required: true,
        },
        key(
            "fields",
            FIELDS,
            "The fields each document returns. Every field when left out.",
        ),
        key(
            "sort",
            Shape::List(&SORT_ITEM),
            "The order: field names, or `{\"field\": \"asc\"}` and `{\"field\": \"desc\"}`. CouchDB sorts only on indexed fields.",
        ),
        key(
            "limit",
            Shape::Integer(0),
            "The most documents to return. CouchDB returns 25 when left out; gridpnt's row cap still applies.",
        ),
        key("skip", Shape::Integer(0), "How many matching documents to skip first."),
        key(
            "use_index",
            Shape::Either(&[Shape::Text(Text::Free), Shape::List(&Shape::Text(Text::Free))]),
            "The index to use: a design document's name, or `[\"design document\", \"index\"]`.",
        ),
        key(
            "bookmark",
            Shape::Text(Text::Free),
            "Where an earlier page ended (its `bookmark`), to read the page after it.",
        ),
        key(
            "r",
            Shape::Integer(0),
            "Read quorum: how many copies of each document must agree. 1 when left out.",
        ),
        key(
            "stale",
            Shape::Text(Text::OneOf(&[Word {
                name: "ok",
                doc: "Read the index as it is, without waiting for it to update.",
            }])),
            "`\"ok\"` reads a possibly stale index. CouchDB deprecates it for `stable` and `update`.",
        ),
        key(
            "update",
            Shape::Boolean,
            "Whether to bring the index up to date before reading it. `true` when left out.",
        ),
        key(
            "stable",
            Shape::Boolean,
            "Whether to read the same set of shard copies on every request.",
        ),
        key(
            "execution_stats",
            Shape::Boolean,
            "Include how the query ran: documents and keys examined, and time taken.",
        ),
        key(
            "conflicts",
            Shape::Boolean,
            "Include each document's conflicting revisions in `_conflicts`.",
        ),
        key(
            "database",
            Shape::Text(Text::Container),
            "gridpnt's own key: the database to ask, instead of the connection's. It is not sent to CouchDB.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static SORT_ITEM: Shape = Shape::Either(&[Shape::Text(Text::Field), Shape::Object(&SORT_RULE)]);

static SORT_RULE: Object = Object {
    what: "a sort rule",
    keys: &[],
    other: Some(Other {
        names: Names::Fields,
        value: &Shape::Text(Text::OneOf(&[
            Word {
                name: "asc",
                doc: "Ascending: smallest first.",
            },
            Word {
                name: "desc",
                doc: "Descending: largest first.",
            },
        ])),
    }),
    single: true,
    operators: false,
};

static SELECTOR_SHAPE: Shape = Shape::Object(&SELECTOR);

/// A list of selectors.
const fn selectors() -> Shape {
    Shape::List(&SELECTOR_SHAPE)
}

/// A selector: conditions on fields, and the combination operators.
static SELECTOR: Object = Object {
    what: "a selector",
    keys: &[
        key("$and", selectors(), "Matches when every selector in the list matches."),
        key(
            "$or",
            selectors(),
            "Matches when at least one selector in the list matches.",
        ),
        key("$nor", selectors(), "Matches when no selector in the list matches."),
        key("$not", Shape::Object(&SELECTOR), "Matches when the selector does not."),
    ],
    other: Some(Other {
        names: Names::Fields,
        value: &CONDITION,
    }),
    single: false,
    operators: true,
};

/// What a field must be: a value it equals, or condition operators.
static CONDITION: Shape = Shape::Either(&CONDITION_OPTIONS);
static CONDITION_OPTIONS: [Shape; 2] = [Shape::Object(&OPERATORS), Shape::Any];

const fn condition() -> Shape {
    Shape::Either(&CONDITION_OPTIONS)
}

const ANY_LIST: Shape = Shape::List(&Shape::Any);

/// What a list item must be: a selector on its fields, or a condition on
/// the item itself (`{"$eq": "x"}`).
static ITEM_MATCH: [Shape; 2] = [Shape::Object(&SELECTOR), Shape::Object(&OPERATORS)];

static OPERATORS: Object = Object {
    what: "a field condition",
    keys: &[
        key("$eq", Shape::Any, "The field equals this value."),
        key("$ne", Shape::Any, "The field does not equal this value."),
        key("$lt", Shape::Any, "The field is less than this value."),
        key("$lte", Shape::Any, "The field is less than or equal to this value."),
        key("$gt", Shape::Any, "The field is greater than this value."),
        key("$gte", Shape::Any, "The field is greater than or equal to this value."),
        key(
            "$exists",
            Shape::Boolean,
            "`true`: the field is present; `false`: it is missing.",
        ),
        key(
            "$type",
            Shape::Text(Text::OneOf(&[
                Word {
                    name: "null",
                    doc: "JSON `null`.",
                },
                Word {
                    name: "boolean",
                    doc: "`true` or `false`.",
                },
                Word {
                    name: "number",
                    doc: "Any number.",
                },
                Word {
                    name: "string",
                    doc: "A string.",
                },
                Word {
                    name: "array",
                    doc: "A list.",
                },
                Word {
                    name: "object",
                    doc: "An object.",
                },
            ])),
            "The field's JSON type is this one.",
        ),
        key("$in", ANY_LIST, "The field equals one of the values in the list."),
        key("$nin", ANY_LIST, "The field equals none of the values in the list."),
        key(
            "$size",
            Shape::Integer(0),
            "The field is a list of exactly this many items.",
        ),
        key(
            "$mod",
            Shape::Tuple(&[Shape::Integer(1), Shape::Integer(i64::MIN)]),
            "`[divisor, remainder]`: the field, a whole number, divided by the divisor leaves the remainder.",
        ),
        key(
            "$regex",
            Shape::Text(Text::Free),
            "The field is a string matching this regular expression (Erlang's syntax).",
        ),
        key(
            "$beginsWith",
            Shape::Text(Text::Free),
            "The field is a string starting with this text. Can use an index.",
        ),
        key(
            "$all",
            ANY_LIST,
            "The field is a list holding every value in this list.",
        ),
        key(
            "$elemMatch",
            Shape::Either(&ITEM_MATCH),
            "The field is a list with at least one item matching this selector or condition.",
        ),
        key(
            "$allMatch",
            Shape::Either(&ITEM_MATCH),
            "The field is a list whose every item matches this selector or condition.",
        ),
        key(
            "$keyMapMatch",
            Shape::Object(&SELECTOR),
            "The field is an object with at least one key matching this selector.",
        ),
        key("$not", condition(), "The field does not meet this condition."),
        key(
            "$and",
            Shape::List(&CONDITION),
            "The field meets every condition in the list.",
        ),
        key(
            "$or",
            Shape::List(&CONDITION),
            "The field meets at least one condition in the list.",
        ),
        key(
            "$nor",
            Shape::List(&CONDITION),
            "The field meets no condition in the list.",
        ),
    ],
    other: Some(Other {
        names: Names::Free,
        value: &CONDITION,
    }),
    single: false,
    operators: true,
};

#[cfg(test)]
mod tests {
    use super::super::parity::{sorted, top_keys};
    use super::*;

    #[test]
    fn the_keys_are_exactly_those_the_guard_allows() {
        assert_eq!(top_keys(LANGUAGE.root), sorted(crate::guard::mango::KEYS));
    }
}
