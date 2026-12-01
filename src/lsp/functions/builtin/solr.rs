//! What Solr's SQL handler adds to standard SQL's functions.

use super::Entry;
use crate::lsp::functions::FunctionKind::Aggregate;

pub(super) const FUNCTIONS: &[Entry] = &[(
    "APPROX_COUNT_DISTINCT",
    Aggregate,
    "field",
    "BIGINT",
    "An approximate count of distinct values, computed by the index.",
)];
