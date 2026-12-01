//! What every service's completion shares: smartcase matching, and a list
//! that is ranked, without duplicates, and capped so huge schemas stay
//! quick (EDIT-009). With 100,000 tables in one schema, nothing here copies
//! or sorts them all: the best matches are picked first, then sorted.

use std::cmp::Ordering;
use std::collections::HashSet;

use super::service::{Completion, CompletionKind, CompletionList};
use crate::backend::NodeKind;

/// Most completion items returned per request.
pub const MAX_COMPLETIONS: usize = 200;

/// How many matches are kept before sorting: room for the list and for
/// duplicates dropped from it.
const KEPT: usize = MAX_COMPLETIONS * 2;

/// Smartcase match: a prefix match ranks 0 and a substring match 1; a
/// prefix with a capital letter matches case for case.
pub fn match_rank(candidate: &str, prefix: &str) -> Option<u8> {
    if prefix.is_empty() {
        return Some(0);
    }
    if prefix.chars().any(char::is_uppercase) {
        return rank_of(candidate.starts_with(prefix), candidate.contains(prefix));
    }
    if candidate.is_ascii() && prefix.is_ascii() {
        // The common case, compared in place rather than lower-cased.
        let (name, wanted) = (candidate.as_bytes(), prefix.as_bytes());
        let starts = name.len() >= wanted.len() && name[..wanted.len()].eq_ignore_ascii_case(wanted);
        return rank_of(
            starts,
            starts || name.windows(wanted.len()).any(|w| w.eq_ignore_ascii_case(wanted)),
        );
    }
    let lower = candidate.to_lowercase();
    rank_of(lower.starts_with(prefix), lower.contains(prefix))
}

fn rank_of(starts: bool, contains: bool) -> Option<u8> {
    if starts {
        Some(0)
    } else if contains {
        Some(1)
    } else {
        None
    }
}

/// Order by ASCII lower case without allocating, as completion lists are
/// sorted.
pub fn cmp_ignore_ascii_case(a: &str, b: &str) -> Ordering {
    a.bytes()
        .map(|c| c.to_ascii_lowercase())
        .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

/// The best matches for `prefix` among `items`, named by `name`, without
/// copying them: at most enough to fill a list, and whether there were
/// more.
pub fn best<'a, T>(
    items: impl Iterator<Item = &'a T>,
    name: impl Fn(&T) -> &str,
    prefix: &str,
) -> (Vec<(u8, &'a T)>, bool) {
    let mut found: Vec<(u8, &T)> = items
        .filter_map(|item| match_rank(name(item), prefix).map(|rank| (rank, item)))
        .collect();
    let more = found.len() > KEPT;
    if more {
        found.select_nth_unstable_by(KEPT - 1, |a, b| {
            a.0.cmp(&b.0).then_with(|| cmp_ignore_ascii_case(name(a.1), name(b.1)))
        });
        found.truncate(KEPT);
    }
    (found, more)
}

/// A completion for `label` when it matches `prefix`.
pub fn candidate(
    label: &str,
    kind: CompletionKind,
    detail: String,
    filter_text: Option<String>,
    prefix: &str,
) -> Option<Completion> {
    match_rank(label, prefix).map(|rank| Completion {
        label: label.to_string(),
        kind,
        detail,
        filter_text,
        rank,
        snippet: None,
    })
}

/// Rank, drop repeats of the same label and kind, and cap.
pub fn completion_list(mut items: Vec<Completion>) -> CompletionList {
    let order = |a: &Completion, b: &Completion| {
        a.rank
            .cmp(&b.rank)
            .then_with(|| cmp_ignore_ascii_case(&a.label, &b.label))
    };
    let mut incomplete = false;
    if items.len() > KEPT {
        items.select_nth_unstable_by(KEPT - 1, order);
        items.truncate(KEPT);
        incomplete = true;
    }
    items.sort_by(order);
    let mut seen: HashSet<(String, CompletionKind)> = HashSet::new();
    items.retain(|item| seen.insert((item.label.clone(), item.kind)));
    incomplete |= items.len() > MAX_COMPLETIONS;
    items.truncate(MAX_COMPLETIONS);
    CompletionList { items, incomplete }
}

pub fn node_kind(kind: NodeKind) -> CompletionKind {
    match kind {
        NodeKind::Catalog | NodeKind::Schema => CompletionKind::Module,
        NodeKind::Table => CompletionKind::Class,
        NodeKind::View => CompletionKind::Interface,
        NodeKind::Column => CompletionKind::Field,
    }
}

pub fn kind_label(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Catalog => "catalog",
        NodeKind::Schema => "schema",
        NodeKind::Table => "table",
        NodeKind::View => "view",
        NodeKind::Column => "column",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smartcase_prefix_then_substring() {
        assert_eq!(match_rank("Orders", "ord"), Some(0));
        assert_eq!(match_rank("old_orders", "ord"), Some(1));
        assert_eq!(match_rank("orders", "Ord"), None);
        assert_eq!(match_rank("Orders", "Ord"), Some(0));
        assert_eq!(match_rank("Ärger", "är"), Some(0));
        assert_eq!(match_rank("anything", ""), Some(0));
        assert_eq!(match_rank("ab", "abc"), None);
    }

    #[test]
    fn ordering_ignores_ascii_case_as_lowercasing_would() {
        assert_eq!(
            cmp_ignore_ascii_case("Orders", "order_items"),
            "orders".cmp("order_items")
        );
        assert_eq!(cmp_ignore_ascii_case("a", "B"), Ordering::Less);
    }

    #[test]
    fn lists_are_ranked_deduplicated_and_capped() {
        let items: Vec<Completion> = (0..300)
            .map(|i| candidate(&format!("t{i:03}"), CompletionKind::Class, String::new(), None, "").unwrap())
            .chain(candidate("t000", CompletionKind::Class, String::new(), None, ""))
            .collect();
        let list = completion_list(items);
        assert!(list.incomplete);
        assert_eq!(list.items.len(), MAX_COMPLETIONS);
        assert_eq!(list.items[1].label, "t001");
    }

    #[test]
    fn only_the_best_of_many_are_kept() {
        let names: Vec<String> = (0..10_000).rev().map(|i| format!("t{i:05}")).collect();
        let (found, more) = best(names.iter(), |n| n.as_str(), "t");
        assert!(more);
        assert_eq!(found.len(), KEPT);
        let mut kept: Vec<&str> = found.iter().map(|(_, n)| n.as_str()).collect();
        kept.sort();
        assert_eq!(kept[0], "t00000");
        assert_eq!(kept[KEPT - 1], format!("t{:05}", KEPT - 1));
    }
}
