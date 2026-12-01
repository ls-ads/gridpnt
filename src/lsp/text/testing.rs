//! Fixtures for the text languages' tests: a document in a dialect, maybe
//! with a connection whose catalog is given, and a cursor written `‸`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::backend::{Backend, CatalogNode, Limits, NodeKind, ResultSet};
use crate::cache::CatalogCache;
use crate::lsp::analysis::{self, Analysis};
use crate::lsp::catalog::{Source, View};
use crate::lsp::context::{ConnectionInfo, Context};
use crate::lsp::dialect;
use crate::lsp::document::Document;
use crate::lsp::service::{self, Cancel, CompletionList, Edit, LanguageService, Query};

/// A catalog listing: the path, and each child's name, kind and detail.
pub type Listing<'a> = (&'a [&'a str], &'a [(&'a str, NodeKind, &'a str)]);

pub struct Fixture {
    pub document: Document,
    pub context: Context,
    pub analysis: Analysis,
    pub view: View,
    pub cancel: Cancel,
}

impl Fixture {
    /// `text` as a document in `dialect` with no connection.
    pub fn new(dialect: &str, text: &str) -> Fixture {
        Fixture::build(dialect, text, None, None)
    }

    /// `text` on a connection whose cached catalog holds `listings`.
    pub fn with_catalog(dialect: &str, text: &str, listings: &[Listing<'_>]) -> Fixture {
        Fixture::build(dialect, text, Some(listings), None)
    }

    /// `with_catalog`, on a connection that answers every listing it is
    /// asked for (with one column) and counts how often it is asked.
    pub fn asking(dialect: &str, text: &str, listings: &[Listing<'_>]) -> (Fixture, Arc<AtomicUsize>) {
        let asked = Arc::new(AtomicUsize::new(0));
        let backend = Counting {
            asked: Arc::clone(&asked),
        };
        (
            Fixture::build(dialect, text, Some(listings), Some(Box::new(backend))),
            asked,
        )
    }

    fn build(
        dialect_id: &str,
        text: &str,
        listings: Option<&[Listing<'_>]>,
        backend: Option<Box<dyn Backend>>,
    ) -> Fixture {
        let dialect = dialect::by_name(dialect_id).expect("a dialect");
        let (connection, view) = match listings {
            Some(listings) => {
                let mut cache = CatalogCache::default();
                for (path, children) in listings {
                    let path: Vec<String> = path.iter().map(|p| p.to_string()).collect();
                    let nodes: Vec<CatalogNode> = children
                        .iter()
                        .map(|(name, kind, detail)| CatalogNode {
                            name: name.to_string(),
                            kind: *kind,
                            detail: detail.to_string(),
                            has_children: *kind != NodeKind::Column,
                        })
                        .collect();
                    cache.put(&path, &nodes);
                }
                let source = Source::new("test", dialect, cache, backend, false);
                let info = ConnectionInfo {
                    name: "test".into(),
                    dialect,
                    write: false,
                    store: None,
                };
                (Some(info), source.view())
            }
            None => (None, View::empty()),
        };
        let context = Context {
            connection,
            dialect,
            directive: None,
            body_start: 0,
            chosen_by: "test",
            notes: Vec::new(),
        };
        let analysis = analysis::analyze(text, &context, None);
        Fixture {
            document: Document::new("file:///test", "", 1, text.to_string()),
            context,
            analysis,
            view,
            cancel: Cancel::default(),
        }
    }

    pub fn query(&self) -> Query<'_> {
        Query {
            document: &self.document,
            analysis: &self.analysis,
            context: &self.context,
            catalog: &self.view,
            cancel: &self.cancel,
        }
    }

    pub fn service(&self) -> &'static dyn LanguageService {
        service::for_dialect(self.context.dialect)
    }

    pub fn text(&self) -> &str {
        &self.document.text
    }
}

/// A connection that answers every listing with one column, `id`, and
/// counts the listings it is asked for.
struct Counting {
    asked: Arc<AtomicUsize>,
}

impl Backend for Counting {
    fn label(&self) -> String {
        "test".into()
    }
    fn children(&mut self, _: &[String]) -> crate::backend::Result<Vec<CatalogNode>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(vec![CatalogNode {
            name: "id".into(),
            kind: NodeKind::Column,
            detail: "long".into(),
            has_children: false,
        }])
    }
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        Some(path.join("."))
    }
    fn query(&mut self, _: &str, _: &Limits) -> crate::backend::Result<ResultSet> {
        Ok(ResultSet::default())
    }
    fn canceller(&self) -> crate::backend::Cancel {
        Box::new(|| {})
    }
}

/// A list of one range, as definition and references answer.
pub fn one(range: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
    vec![range]
}

/// `marked` without its `‸`, and where the `‸` was.
pub fn cursor(marked: &str) -> (String, usize) {
    let at = marked.find('‸').expect("a cursor marked ‸");
    (marked.replacen('‸', "", 1), at)
}

/// The labels of a completion list, in order.
pub fn labels(list: &CompletionList) -> Vec<String> {
    list.items.iter().map(|item| item.label.clone()).collect()
}

/// `text` with `edits` made.
pub fn apply(text: &str, edits: &[Edit]) -> String {
    let mut sorted: Vec<&Edit> = edits.iter().collect();
    sorted.sort_by_key(|e| std::cmp::Reverse(e.range.start));
    let mut out = text.to_string();
    for edit in sorted {
        out.replace_range(edit.range.clone(), &edit.new_text);
    }
    out
}

/// Completion labels at the `‸` in `marked`, in `dialect`.
pub fn complete(dialect: &str, marked: &str, listings: &[Listing<'_>]) -> Vec<String> {
    let (text, at) = cursor(marked);
    let fixture = Fixture::with_catalog(dialect, &text, listings);
    labels(&fixture.service().completion(&fixture.query(), at))
}

/// The document formatted, in `dialect`.
pub fn format(dialect: &str, text: &str) -> String {
    let fixture = Fixture::new(dialect, text);
    apply(text, &fixture.service().format(&fixture.query(), None))
}

/// The significant tokens of `text` in `dialect`, as written, for checking
/// that formatting kept them (keywords compared without regard to case).
pub fn significant_tokens(dialect: &str, text: &str) -> Vec<String> {
    let fixture = Fixture::new(dialect, text);
    fixture
        .analysis
        .tree
        .tokens(0)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| t.item.text.to_lowercase())
        .collect()
}
