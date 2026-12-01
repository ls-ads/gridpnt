//! The service for languages whose engine has not arrived yet (waves L5
//! to L8): reading their text as SQL would guess wrong, so completion
//! offers the names gridpnt knows instead, and the generic features come
//! from the shared scanner's tree. (D-032, D-052)

use super::catalog::Fetch;
use super::complete::{best, candidate, completion_list, kind_label, node_kind};
use super::service::{Completion, CompletionList, Features, LanguageService, Query};
use crate::backend::{CatalogNode, NodeKind};

/// The service for languages with no engine of their own yet.
pub struct NamesService;

impl LanguageService for NamesService {
    fn features(&self) -> Features {
        Features::COMPLETION
    }

    /// Relations and columns whose names match the word being typed:
    /// everything cached, plus the columns of any relation the document
    /// names, fetched so its fields are offered from the first keystroke.
    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        let prefix = word_before(q.text(), at);
        let mut out: Vec<Completion> = Vec::new();
        for node in q.catalog.children(&[], Fetch::Always) {
            out.extend(candidate(
                &node.name,
                node_kind(node.kind),
                kind_label(node.kind).into(),
                None,
                &prefix,
            ));
            let named = q
                .text()
                .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '@')))
                .any(|word| word == node.name);
            if named && node.has_children {
                q.catalog.children(std::slice::from_ref(&node.name), Fetch::Always);
            }
        }
        // A fresh view, so names fetched just now are included.
        let view = q.catalog.source().map(|source| source.view());
        let catalog = view.as_ref().unwrap_or(q.catalog);
        let every_node = catalog.listings().flat_map(|(_, nodes)| nodes.iter());
        let (found, more) = best(every_node, |node: &CatalogNode| &node.name, &prefix);
        for (rank, node) in found {
            let detail = match node.kind {
                NodeKind::Column => node.detail.clone(),
                kind => kind_label(kind).to_string(),
            };
            out.push(Completion {
                label: node.name.clone(),
                kind: node_kind(node.kind),
                detail,
                filter_text: None,
                rank,
                snippet: None,
            });
        }
        let mut list = completion_list(out);
        list.incomplete |= more;
        list
    }
}

/// The partial name just before `at`, such as `cust` in `FROM cust`.
pub fn word_before(text: &str, at: usize) -> String {
    let before = text.get(..at).unwrap_or(text);
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | '.' | '@' | '-'))
        .last()
        .map_or(before.len(), |(i, _)| i);
    before[start..].to_string()
}
