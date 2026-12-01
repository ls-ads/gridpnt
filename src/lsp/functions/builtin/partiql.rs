//! The functions DynamoDB's PartiQL has. They stand alone, and are all
//! there are.

use super::Entry;
use crate::lsp::functions::FunctionKind::Scalar;

pub(super) const FUNCTIONS: &[Entry] = &[
    (
        "begins_with",
        Scalar,
        "path, value",
        "boolean",
        "Whether the attribute's string or binary value starts with `value`.",
    ),
    (
        "contains",
        Scalar,
        "path, value",
        "boolean",
        "Whether the attribute's string holds `value`, or its set or list holds the element.",
    ),
    (
        "attribute_type",
        Scalar,
        "path, type",
        "boolean",
        "Whether the attribute is of a DynamoDB type: 'S', 'N', 'B', 'SS', 'NS', 'BS', 'BOOL', 'NULL', 'L' or 'M'.",
    ),
    (
        "size",
        Scalar,
        "path",
        "number",
        "The length of a string or binary, or how many elements a set, list or map holds.",
    ),
    (
        "exists",
        Scalar,
        "statement",
        "boolean",
        "Whether a `SELECT` finds an item, as a transaction's condition.",
    ),
];
