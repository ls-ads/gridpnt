//! gridpnt's etcd read: the keys its guard allows.

use super::Language;
use crate::lsp::json::schema::{Key, Object, Shape, Text};

pub static LANGUAGE: Language = Language {
    name: "etcd read",
    root: Shape::Object(&QUERY),
    shell: false,
    container: "key",
    container_key: None,
    one_of: &[&["key", "prefix"]],
    check: |text| crate::guard::etcd::parse(text).map(|_| ()),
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
    what: "an etcd read",
    keys: &[
        key(
            "key",
            Shape::Text(Text::Container),
            "Read this one key. Name `key` or `prefix`, not both.",
        ),
        key(
            "prefix",
            Shape::Text(Text::Container),
            "Read every key that starts with this; `\"\"` reads every key.",
        ),
        key(
            "limit",
            Shape::Integer(0),
            "The most keys to return. 0 leaves only gridpnt's row cap.",
        ),
        key(
            "revision",
            Shape::Integer(1),
            "Read the store as it was at this revision.",
        ),
        key("keys_only", Shape::Boolean, "Leave the values out."),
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
        assert_eq!(top_keys(LANGUAGE.root), sorted(crate::guard::etcd::KEYS));
    }
}
