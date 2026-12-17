//! A document can mention the same unknown metric or label thousands of
//! times. Keep misses (including absent suggestions) for this check only.
use std::collections::HashMap;
use std::sync::Arc;

use crate::backend::CatalogNode;
use crate::lsp::catalog::View;
use crate::lsp::text::support;

pub(crate) struct RootNames<'a> {
    view: &'a View,
    nodes: Arc<Vec<CatalogNode>>,
    misses: HashMap<String, Option<String>>,
}

impl<'a> RootNames<'a> {
    pub(crate) fn complete(view: &'a View) -> Option<Self> {
        Some(Self {
            view,
            nodes: view.complete(&[])?,
            misses: HashMap::new(),
        })
    }

    /// Success means an exact, case-sensitive match. An unknown name is
    /// still reported at every occurrence, even when no fix is available.
    pub(crate) fn check(&mut self, name: &str) -> Result<(), Option<String>> {
        if let Some(suggestion) = self.misses.get(name) {
            return Err(suggestion.clone());
        }
        if self.view.cached_child(&[], name, true).is_some() {
            return Ok(());
        }
        // closest allows at most three edits. For ASCII, byte length is
        // character length even after case folding. Leave Unicode to closest.
        let ascii = name.is_ascii();
        let candidates = self
            .nodes
            .iter()
            .map(|node| node.name.as_str())
            .filter(|known| !ascii || name.len().abs_diff(known.len()) <= 3 || !known.is_ascii());
        let suggestion = support::closest(name, candidates).map(str::to_owned);
        self.misses.insert(name.to_owned(), suggestion.clone());
        Err(suggestion)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::NodeKind::{Schema, Table};
    use crate::lsp::text::testing::{Fixture, complete};

    #[test]
    fn repeated_misses_are_shared_only_inside_one_check() {
        let first = Fixture::with_catalog("promql", "", &[(&[], &[("requests", Table, "")])]);
        let mut names = RootNames::complete(&first.view).unwrap();
        for _ in 0..100 {
            assert_eq!(names.check("Requests"), Err(Some("requests".into())));
            assert_eq!(names.check("unrelated_metric_total"), Err(None));
            assert_eq!(names.check("requests"), Ok(()));
        }
        assert_eq!(names.misses.len(), 2);
        let next = Fixture::with_catalog("promql", "", &[(&[], &[("Requests", Table, "")])]);
        assert_eq!(RootNames::complete(&next.view).unwrap().check("Requests"), Ok(()));
    }

    #[test]
    fn repeated_unknown_names_keep_each_warning_and_suggestion() {
        for (dialect, query, kind) in [
            ("promql", "appp", Table),
            ("metricsql", "appp", Table),
            ("logql", "{appp=\"api\"}", Schema),
            ("logsql", "_stream:{appp=\"api\"}", Schema),
        ] {
            let text = format!("{query}\n\n{query}");
            let fixture = Fixture::with_catalog(dialect, &text, &[(&[], &[("app", kind, "")])]);
            let messages = fixture.service().diagnostics(&fixture.query());
            let warnings = messages
                .iter()
                .filter(|d| d.message.contains("did you mean") && d.message.contains("app"))
                .count();
            assert_eq!(warnings, 2, "{dialect}");
        }
    }

    #[test]
    fn a_completion_after_the_cap_is_found_when_the_prefix_narrows() {
        let names: Vec<_> = (0..800).map(|i| format!("metric_{i:04}")).collect();
        for (dialect, input, kind, expected) in [
            ("promql", "metric_0799‸", Table, "metric_0799"),
            ("logql", "{metric_0799‸", Schema, "metric_0799"),
            ("logsql", "metric_0799‸", Schema, "metric_0799:"),
            (
                "logs-insights",
                "-- log groups: metric_0799‸\nfields @message",
                Table,
                "metric_0799",
            ),
        ] {
            let roots: Vec<_> = names.iter().map(|s| (s.as_str(), kind, "")).collect();
            let found = complete(dialect, input, &[(&[], &roots)]);
            assert!(found.iter().any(|s| s == expected), "{dialect}: {found:?}");
        }
    }
}
