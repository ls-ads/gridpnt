//! An Azure Table query: the keys its guard allows. The filter's own
//! language is in `odata`.

use super::Language;
use crate::lsp::json::schema::{Inner, Key, Object, Shape, Text};

pub static LANGUAGE: Language = Language {
    name: "Azure Table query",
    root: Shape::Object(&QUERY),
    shell: false,
    container: "table",
    container_key: Some("table"),
    one_of: &[],
    check: |text| crate::guard::azuretable::parse(text).map(|_| ()),
};

const fn key(name: &'static str, value: Shape, doc: &'static str) -> Key {
    Key {
        name,
        value,
        doc,
        required: false,
    }
}

static QUERY: Object = Object {
    what: "an Azure Table query",
    keys: &[
        key(
            "table",
            Shape::Text(Text::Container),
            "The table to read. The connection's own when left out.",
        ),
        key(
            "filter",
            Shape::Text(Text::Inner(Inner::OData)),
            "An OData filter, sent as `$filter`: comparisons (`eq ne gt ge lt le`) of properties with values, joined by `and`, `or`, `not` and parentheses, such as `\"PartitionKey eq 'a' and Age gt 30\"`.",
        ),
        key(
            "select",
            Shape::List(&Shape::Text(Text::Field)),
            "The properties each entity returns, sent as `$select`. Every property when left out.",
        ),
        key("top", Shape::Integer(1), "The most entities to return, sent as `$top`."),
    ],
    other: None,
    single: false,
    operators: false,
};

#[cfg(test)]
mod tests {
    use super::super::parity::{sorted, top_keys};
    use super::*;

    #[test]
    fn the_keys_are_exactly_those_the_guard_allows() {
        assert_eq!(top_keys(LANGUAGE.root), sorted(crate::guard::azuretable::KEYS));
    }
}
