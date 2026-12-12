//! Runs every backend call on its own thread, so the interface never waits
//! on a database. The interface sends a `Request` and later receives a
//! `Response`; it can cancel the running query at any time.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::backend::{Backend, Cancel, CatalogNode, NodeKind, QueryLanguage, Result, ResultSet};
use crate::cache::CatalogCache;
use crate::erd::{self, Diagram, Scope};
use crate::export::{self, Format};
use crate::{exec, guard};

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Load the catalog entries under `path`. With `refresh`, ask the
    /// database even if the answer is remembered from before.
    Children { path: Vec<String>, refresh: bool },
    /// Show the contents of the table or view at `path`.
    Preview { path: Vec<String> },
    /// Build a runnable `SELECT` skeleton for the table or view at `path`. (EDIT-004)
    Skeleton { path: Vec<String> },
    /// Draw an entity-relationship diagram of `scope` as Mermaid text. (MODEL-001)
    Erd { scope: Scope },
    /// Run read-only SQL the user typed.
    Run { sql: String },
    /// Run a single human-confirmed write or DDL statement on a write-enabled
    /// connection. (SAFE-006)
    RunWrite { sql: String },
    /// Write a loaded result set to disk off the UI thread. (GRID-003, PERF-002)
    Export {
        path: PathBuf,
        format: Format,
        result: ResultSet,
    },
}

#[derive(Debug)]
pub enum Response {
    Children {
        path: Vec<String>,
        result: Result<Vec<CatalogNode>>,
        /// Why this listing read billed documents, when it did: the grid
        /// says so the first time (SAFE-008).
        billed: Option<&'static str>,
    },
    Skeleton {
        result: Result<String>,
    },
    Erd {
        result: Result<Diagram>,
    },
    Ran {
        result: Result<ResultSet>,
        elapsed: Duration,
        /// Why the server's read-only mode is not in force, if it is not.
        /// (SAFE-004)
        server_read_only_off: Option<String>,
    },
    Exported {
        path: PathBuf,
        result: Result<usize>,
    },
}

pub struct Worker {
    requests: Sender<Request>,
    cancel: Cancel,
}

impl Worker {
    /// Start the worker thread. `reply` is called on that thread with each
    /// response. The thread ends when the `Worker` is dropped.
    pub fn spawn(mut backend: Box<dyn Backend>, reply: impl Fn(Response) + Send + 'static) -> Worker {
        let cancel = backend.canceller();
        let (requests, inbox) = mpsc::channel::<Request>();

        thread::spawn(move || {
            let mut cache = backend.cache_name().map(|name| CatalogCache::for_connection(&name));
            for request in inbox {
                reply(handle(backend.as_mut(), cache.as_mut(), request));
            }
        });

        Worker { requests, cancel }
    }

    pub fn send(&self, request: Request) {
        // Sending only fails if the worker thread has died, in which case
        // there is nothing useful left to do with the request.
        let _ = self.requests.send(request);
    }

    pub fn cancel(&self) {
        (self.cancel)();
    }
}

fn handle(backend: &mut dyn Backend, cache: Option<&mut CatalogCache>, request: Request) -> Response {
    match request {
        Request::Children { path, refresh } => {
            // A listing remembered from before reads nothing billed.
            let remembered = !refresh && cache.as_ref().is_some_and(|cache| cache.get(&path).is_some());
            let billed = backend.sampling_cost(&path).filter(|_| !remembered);
            let result = children(backend, cache, &path, refresh);
            Response::Children {
                billed: billed.filter(|_| result.is_ok()),
                path,
                result,
            }
        }
        Request::Skeleton { path } => Response::Skeleton {
            result: select_skeleton(backend, cache, &path),
        },
        Request::Erd { scope } => Response::Erd {
            result: draw_erd(backend, cache, &scope),
        },
        Request::Preview { path } => ran(backend, cache, |backend| exec::preview(backend, &path)),
        Request::Run { sql } => ran(backend, cache, |backend| exec::run(backend, &sql)),
        Request::RunWrite { sql } => ran(backend, cache, |backend| exec::run_confirmed_write(backend, &sql)),
        Request::Export { path, format, result } => {
            let written = export::write_file(&path, format, &result);
            Response::Exported { path, result: written }
        }
    }
}

/// List catalog entries, from the cache when allowed and possible.
pub fn children(
    backend: &mut dyn Backend,
    cache: Option<&mut CatalogCache>,
    path: &[String],
    refresh: bool,
) -> Result<Vec<CatalogNode>> {
    let Some(cache) = cache else {
        return backend.children(path);
    };
    // A local file's listing is remembered only while the file is unchanged.
    cache.hold_to(backend.catalog_stamp().as_deref());
    if !refresh && let Some(remembered) = cache.get(path) {
        return Ok(remembered);
    }
    let fresh = backend.children(path)?;
    // A table or view always has columns; an empty list means metadata was not
    // ready yet (for example, a cold Delta Sharing table), so do not cache it.
    // Nor is a listing under something the catalog does not list, such as
    // a scope outside a connection's pins (CAT-002).
    if !(fresh.is_empty() && backend.relation_sql(path).is_some()) && cache.may_list(path) {
        cache.put(path, &fresh);
    }
    Ok(fresh)
}

/// Build a copy-paste-ready `SELECT` skeleton for the table or view at `path`,
/// using cached metadata when available (never waking a warehouse).
pub fn select_skeleton(backend: &mut dyn Backend, cache: Option<&mut CatalogCache>, path: &[String]) -> Result<String> {
    backend.prepare_relation(path)?;
    let relation = backend.relation_sql(path).ok_or("nothing to select here")?;
    let nodes = children(backend, cache, path, false)?;
    let cols: Vec<String> = nodes
        .into_iter()
        .filter(|n| n.kind == NodeKind::Column)
        .map(|n| format_column_ident(backend, &n.name))
        .collect();
    Ok(backend.select_skeleton(&relation, &cols))
}

/// Draw the entity-relationship diagram of `scope` from the same listings
/// the catalog pane shows, remembered ones included, so it never reads more
/// than the tables in it. (MODEL-001)
pub fn draw_erd(backend: &mut dyn Backend, mut cache: Option<&mut CatalogCache>, scope: &Scope) -> Result<Diagram> {
    erd::build(scope, &mut |path| {
        children(&mut *backend, cache.as_deref_mut(), path, false)
    })
}

/// Leave plain SQL identifiers unquoted for readability, but quote anything
/// with spaces/punctuation or words that the read-only guard treats as change
/// keywords so the generated skeleton always runs cleanly.
fn format_column_ident(backend: &dyn Backend, name: &str) -> String {
    let mut chars = name.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    // Only SQL has words that the guard would read as a change keyword.
    let keyword = backend.query_language() == QueryLanguage::Sql
        && guard::classify(&format!("SELECT {name}")).kind != guard::Kind::Read;
    if plain && !backend.ident_needs_quoting(name) && !keyword {
        name.to_string()
    } else {
        backend.quote_ident(name)
    }
}

/// Run a query, timing it, and note whether the server's read-only mode
/// is in force beside the catalog, where `status` looks. (SAFE-004)
fn ran(
    backend: &mut dyn Backend,
    cache: Option<&mut CatalogCache>,
    query: impl FnOnce(&mut dyn Backend) -> Result<ResultSet>,
) -> Response {
    let started = Instant::now();
    let result = query(backend);
    let elapsed = started.elapsed();
    let server_read_only_off = backend.server_read_only_off();
    if let Some(cache) = cache {
        cache.record_server_read_only_off(server_read_only_off.as_deref());
    }
    Response::Ran {
        result,
        elapsed,
        server_read_only_off,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Limits;

    struct FakeBackend;
    impl Backend for FakeBackend {
        fn label(&self) -> String {
            "fake".into()
        }
        fn children(&mut self, _: &[String]) -> Result<Vec<CatalogNode>> {
            Ok(vec![
                CatalogNode {
                    name: "order_id".into(),
                    kind: NodeKind::Column,
                    detail: "bigint".into(),
                    has_children: false,
                },
                CatalogNode {
                    name: "delete".into(),
                    kind: NodeKind::Column,
                    detail: "int".into(),
                    has_children: false,
                },
                CatalogNode {
                    name: "first name".into(),
                    kind: NodeKind::Column,
                    detail: "string".into(),
                    has_children: false,
                },
            ])
        }
        fn quote_ident(&self, name: &str) -> String {
            format!("`{}`", name.replace('`', "``"))
        }
        fn relation_sql(&self, path: &[String]) -> Option<String> {
            (path.len() == 3).then(|| path.iter().map(|s| self.quote_ident(s)).collect::<Vec<_>>().join("."))
        }
        fn query(&mut self, _: &str, _: &Limits) -> Result<ResultSet> {
            Ok(ResultSet::default())
        }
        fn canceller(&self) -> Cancel {
            Box::new(|| {})
        }
    }

    #[test]
    fn select_skeleton_quotes_only_awkward_or_keyword_columns() {
        let mut backend = FakeBackend;
        let path = vec!["main".into(), "sales".into(), "orders".into()];
        let sql = select_skeleton(&mut backend, None, &path).unwrap();
        assert_eq!(
            sql,
            "SELECT\n    order_id,\n    `delete`,\n    `first name`\nFROM `main`.`sales`.`orders`\nLIMIT 100"
        );
        assert!(guard::classify(&sql).allowed_read_only());
    }

    /// A local file's catalog comes from the cache while the file is
    /// unchanged, and from the file once its schema changes (PERF-001).
    #[test]
    fn a_local_files_cached_listing_gives_way_when_the_file_changes() {
        use crate::backend::sqlite::Sqlite;
        let dir = std::env::temp_dir().join(format!("gridpnt-worker-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("people.db");
        let _ = std::fs::remove_file(&path);
        let writer = rusqlite::Connection::open(&path).unwrap();
        writer.execute_batch("CREATE TABLE people (id INTEGER)").unwrap();

        let mut db = Sqlite::open(&path).unwrap();
        let mut cache = CatalogCache::unread(dir.join("catalog.json"));
        let names = |db: &mut Sqlite, cache: &mut CatalogCache| -> Vec<String> {
            children(db, Some(cache), &[], false)
                .unwrap()
                .into_iter()
                .map(|node| node.name)
                .collect()
        };
        assert_eq!(names(&mut db, &mut cache), ["people"]);

        // While the file is unchanged, what the cache holds is what is shown.
        cache.put(
            &[],
            &[CatalogNode {
                name: "from the cache".into(),
                kind: NodeKind::Table,
                detail: String::new(),
                has_children: true,
            }],
        );
        assert_eq!(names(&mut db, &mut cache), ["from the cache"]);

        writer.execute_batch("CREATE TABLE pets (id INTEGER)").unwrap();
        assert_eq!(names(&mut db, &mut cache), ["people", "pets"]);
        drop(writer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A store that samples billed documents to learn a table's fields.
    struct Billed;
    impl Backend for Billed {
        fn label(&self) -> String {
            "billed".into()
        }
        fn children(&mut self, _: &[String]) -> Result<Vec<CatalogNode>> {
            Ok(Vec::new())
        }
        fn sampling_cost(&self, path: &[String]) -> Option<&'static str> {
            (path.len() == 1).then_some(crate::backend::billing::FIRESTORE)
        }
        fn relation_sql(&self, _: &[String]) -> Option<String> {
            None
        }
        fn query(&mut self, _: &str, _: &Limits) -> Result<ResultSet> {
            Ok(ResultSet::default())
        }
        fn canceller(&self) -> Cancel {
            Box::new(|| {})
        }
    }

    /// The grid is told when a listing read billed documents, and not when
    /// it came from the cache or read nothing billed (SAFE-008).
    #[test]
    fn a_listing_says_when_it_read_billed_documents() {
        let billed = |cache: Option<&mut CatalogCache>, path: &[&str], refresh: bool| {
            let path = path.iter().map(|s| s.to_string()).collect();
            match handle(&mut Billed, cache, Request::Children { path, refresh }) {
                Response::Children { billed, .. } => billed,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            billed(None, &["people"], false),
            Some(crate::backend::billing::FIRESTORE)
        );
        assert_eq!(billed(None, &[], false), None);
        let mut cache = CatalogCache::default();
        cache.put(&["people".to_string()], &[]);
        assert_eq!(billed(Some(&mut cache), &["people"], false), None);
        assert!(billed(Some(&mut cache), &["people"], true).is_some());
    }
}
