//! The catalog behind completion, hover and workspace symbols. (EDIT-003,
//! EDIT-010)
//!
//! Each connection is a `Source`: the catalog cache the TUI keeps on disk
//! (CAT-003), and an in-memory index of it built on a background thread so
//! a search over 100,000 tables answers in a few milliseconds. When the
//! cache file changes the index is rebuilt; a request that notices waits a
//! little for the new one rather than answer from the old.
//!
//! Requests never talk to a database. When a request needs a listing that
//! is not cached (a table's columns), it asks the source's fetch thread,
//! which owns the connection, and waits a bounded time for the answer;
//! what arrives later lands in the cache for the next request. Only what
//! is asked for is fetched, as before (PERF-005).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use super::functions::{self, FunctionList};
use crate::backend::{Backend, CatalogNode, NodeKind};
use crate::cache::CatalogCache;

/// Opens a connection by name. Given by `main`, so this module never
/// imports a backend.
pub type Opener = Arc<dyn Fn(&str) -> Result<Box<dyn Backend>, String> + Send + Sync>;

/// How long a request waits for the index to be rebuilt from a cache file
/// that changed.
const RELOAD_WAIT: Duration = Duration::from_secs(2);
/// How long a request waits for a local file to list something.
const LOCAL_WAIT: Duration = Duration::from_secs(2);
/// How long a request waits for a network connection to list something.
/// A cold listing from a quick server lands in the same answer, a slow one
/// in the next; before M5 a request waited as long as the server took.
const REMOTE_WAIT: Duration = Duration::from_millis(750);
/// Most functions one session asks a connection to describe, for engines
/// whose list gives names alone (Databricks, Spark, Hive).
const MAX_DESCRIBED: usize = 32;

type Listings = BTreeMap<Vec<String>, Arc<Vec<CatalogNode>>>;

/// One entry of the index: a catalog node and the listing it is in.
#[derive(Debug, Clone)]
struct Entry {
    lower: Box<str>,
    parent: Arc<[String]>,
    listing: Arc<Vec<CatalogNode>>,
    at: usize,
}

impl Entry {
    fn node(&self) -> &CatalogNode {
        &self.listing[self.at]
    }
}

/// An immutable index of one catalog cache.
#[derive(Debug, Default)]
struct Index {
    listings: Listings,
    /// Positions in large listings, sorted stably by ASCII-folded name. Keep
    /// listing order intact and avoid duplicating node names or metadata.
    positions: BTreeMap<Vec<String>, Vec<usize>>,
    /// Tables and views, sorted by lower-case name.
    relations: Vec<Entry>,
    /// Columns, sorted by lower-case name.
    columns: Vec<Entry>,
}

// Match eq_ignore_ascii_case without allocating a string per lookup.
fn compare_names(a: &str, b: &str) -> std::cmp::Ordering {
    a.bytes()
        .map(|c| c.to_ascii_lowercase())
        .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

impl Index {
    fn build<'a>(listings: impl Iterator<Item = (Vec<String>, &'a [CatalogNode])>) -> Index {
        let mut index = Index::default();
        for (parent, nodes) in listings {
            let listing = Arc::new(nodes.to_vec());
            let shared: Arc<[String]> = parent.clone().into();
            for (at, node) in listing.iter().enumerate() {
                let entry = Entry {
                    lower: node.name.to_lowercase().into(),
                    parent: Arc::clone(&shared),
                    listing: Arc::clone(&listing),
                    at,
                };
                match node.kind {
                    NodeKind::Table | NodeKind::View => index.relations.push(entry),
                    NodeKind::Column => index.columns.push(entry),
                    NodeKind::Catalog | NodeKind::Schema => {}
                }
            }
            // Short column lists are cheaper to walk directly. A missing
            // table in a large schema can be checked once per SQL expression.
            if listing.len() >= 128 {
                let mut positions: Vec<usize> = (0..listing.len()).collect();
                positions.sort_by(|&a, &b| compare_names(&listing[a].name, &listing[b].name));
                index.positions.insert(parent.clone(), positions);
            }
            index.listings.insert(parent, listing);
        }
        index.relations.sort_by(|a, b| a.lower.cmp(&b.lower));
        index.columns.sort_by(|a, b| a.lower.cmp(&b.lower));
        index
    }
}

/// How well a name matches what was typed, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Exact,
    Prefix,
    Substring,
    Subsequence,
}

/// How `query` matches `name`: smartcase, so a query with a capital
/// letter matches case for case.
pub fn rank(name: &str, query: &str) -> Option<Rank> {
    if query.is_empty() {
        return Some(Rank::Prefix);
    }
    let owned;
    let (name, query) = if query.chars().any(char::is_uppercase) {
        (name, query)
    } else {
        owned = name.to_lowercase();
        (owned.as_str(), query)
    };
    if name == query {
        Some(Rank::Exact)
    } else if name.starts_with(query) {
        Some(Rank::Prefix)
    } else if name.contains(query) {
        Some(Rank::Substring)
    } else if is_subsequence(name, query) {
        Some(Rank::Subsequence)
    } else {
        None
    }
}

fn is_subsequence(name: &str, query: &str) -> bool {
    let mut wanted = query.chars().peekable();
    for c in name.chars() {
        if wanted.peek() == Some(&c) {
            wanted.next();
        }
    }
    wanted.peek().is_none()
}

/// One search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// The full path, the node's own name last.
    pub path: Vec<String>,
    pub node: CatalogNode,
    pub rank: Rank,
}

/// The best `cap` matches for `query` in `entries` (sorted by lower-case
/// name), best first, and whether there were more.
fn search<'a>(entries: &'a [Entry], query: &str, cap: usize) -> (Vec<(Rank, &'a Entry)>, bool) {
    if query.chars().any(char::is_uppercase) {
        return search_case_sensitive(entries, query, cap);
    }
    // Prefix matches are one run of the sorted entries, in name order.
    let start = entries.partition_point(|e| &*e.lower < query);
    let mut prefixed = entries[start..].iter().take_while(|e| e.lower.starts_with(query));
    let mut hits: Vec<(Rank, &Entry)> = prefixed
        .by_ref()
        .take(cap)
        .map(|e| (if &*e.lower == query { Rank::Exact } else { Rank::Prefix }, e))
        .collect();
    if prefixed.next().is_some() {
        return (hits, true);
    }
    if query.is_empty() {
        return (hits, false);
    }
    // The rest needs a scan. Substring matches outrank subsequences, so the
    // scan stops once there are more substring matches than room.
    let room = cap - hits.len();
    let mut substrings = Vec::new();
    let mut subsequences = Vec::new();
    for entry in entries {
        if entry.lower.starts_with(query) {
            continue;
        }
        if entry.lower.contains(query) {
            substrings.push((Rank::Substring, entry));
            if substrings.len() > room {
                break;
            }
        } else if subsequences.len() <= room && is_subsequence(&entry.lower, query) {
            subsequences.push((Rank::Subsequence, entry));
        }
    }
    let more = substrings.len() + subsequences.len() > room;
    hits.extend(substrings.into_iter().chain(subsequences).take(room));
    (hits, more)
}

/// `search` for a query with a capital letter, which must match case for
/// case, so the sorted lower-case names do not help.
fn search_case_sensitive<'a>(entries: &'a [Entry], query: &str, cap: usize) -> (Vec<(Rank, &'a Entry)>, bool) {
    let mut hits: Vec<(Rank, &Entry)> = entries
        .iter()
        .filter_map(|entry| rank(&entry.node().name, query).map(|r| (r, entry)))
        .collect();
    hits.sort_by_key(|(rank, _)| *rank);
    let more = hits.len() > cap;
    hits.truncate(cap);
    (hits, more)
}

/// How a request may fetch a listing that is not cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetch {
    Never,
    Always,
    /// Only when the connection says the path is a table or view.
    IfRelation,
}

enum Job {
    Children {
        path: Vec<String>,
        require_relation: bool,
    },
    Functions,
    /// Ask the connection to describe one function it listed by name.
    Describe(String),
}

/// What the fetch thread starts from: a connection already open, or a
/// way to open one.
enum Connection {
    Open(Box<dyn Backend>),
    ToOpen(Opener),
}

/// What requests and the background threads share.
struct Shared {
    name: String,
    dialect: &'static super::dialect::Dialect,
    cache: Mutex<CatalogCache>,
    file: Option<PathBuf>,
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    index: Arc<Index>,
    /// Listings fetched since the index was built.
    extra: Arc<Listings>,
    /// The cache file as the index last saw it.
    seen: Option<Stamp>,
    building: bool,
    pending: HashSet<Vec<String>>,
    failed: HashSet<Vec<String>>,
    functions: Arc<FunctionList>,
    functions_asked: bool,
    functions_pending: bool,
    /// The connection answered for its function list this session. Until
    /// it has, nothing is described.
    functions_live: bool,
    /// A function read (the list, or describing one) failed this session,
    /// so nothing more is asked, not even what is already waiting. The
    /// failure may be a stopped warehouse refusing the statement, and
    /// gridpnt's Databricks and Snowflake connections run whatever they are
    /// sent next, which starts the warehouse. (SAFE-008)
    functions_failed: bool,
    /// Functions asked to be described, in lower case, and those still
    /// being described.
    described: HashSet<String>,
    describing: HashSet<String>,
}

/// A file's modification time and length, to notice it changed.
type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// The catalog of one connection.
pub struct Source {
    shared: Arc<Shared>,
    /// Whether the connection is a local file that answers at once.
    local: bool,
    /// Whether the connection has `pin`, so it lists only the parts of the
    /// catalog the pins name.
    pinned: AtomicBool,
    jobs: Mutex<Option<Sender<Job>>>,
    connection: Mutex<Option<Connection>>,
}

impl Source {
    /// A source for the connection called `name`, its index built in the
    /// background. `backend` is an open connection, if there is one.
    pub fn new(
        name: &str,
        dialect: &'static super::dialect::Dialect,
        cache: CatalogCache,
        backend: Option<Box<dyn Backend>>,
        local: bool,
    ) -> Arc<Source> {
        let file = cache.path().map(Path::to_path_buf);
        // A cache handed in unread (`CatalogCache::unread`) is read by the
        // thread that builds the index, not by whoever made the source.
        let unread = cache.is_empty() && file.is_some();
        let functions = functions::stored(file.as_deref())
            .filter(|list| list.dialect == dialect.id)
            .unwrap_or_else(|| functions::built_in(dialect));
        let shared = Arc::new(Shared {
            name: name.to_string(),
            dialect,
            cache: Mutex::new(cache),
            file,
            state: Mutex::new(State {
                index: Arc::new(Index::default()),
                extra: Arc::new(Listings::new()),
                seen: None,
                building: true,
                pending: HashSet::new(),
                failed: HashSet::new(),
                functions: Arc::new(functions),
                functions_asked: false,
                functions_pending: false,
                functions_live: false,
                functions_failed: false,
                described: HashSet::new(),
                describing: HashSet::new(),
            }),
            changed: Condvar::new(),
        });
        spawn_rebuild(Arc::clone(&shared), unread);
        Arc::new(Source {
            shared,
            local,
            pinned: AtomicBool::new(false),
            jobs: Mutex::new(None),
            connection: Mutex::new(backend.map(Connection::Open)),
        })
    }

    /// Say whether the connection has `pin` (see `View::complete`).
    pub fn set_pinned(&self, pinned: bool) {
        self.pinned.store(pinned, Ordering::Relaxed);
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned.load(Ordering::Relaxed)
    }

    /// Let this source open its connection when it first needs to fetch.
    pub fn allow_opening(&self, opener: Opener) {
        let started = lock(&self.jobs).is_some();
        let mut slot = lock(&self.connection);
        if slot.is_none() && !started {
            *slot = Some(Connection::ToOpen(opener));
        }
    }

    pub fn name(&self) -> &str {
        &self.shared.name
    }

    /// The dialect of the connection's database.
    pub fn dialect(&self) -> &'static super::dialect::Dialect {
        self.shared.dialect
    }

    pub fn can_fetch(&self) -> bool {
        lock(&self.connection).is_some() || lock(&self.jobs).is_some()
    }

    pub fn is_local(&self) -> bool {
        self.local
    }

    /// The catalog as it stands, rebuilding the index first (waiting a
    /// little) if the cache file changed since it was built.
    pub fn view(self: &Arc<Self>) -> View {
        let current = self.shared.file.as_deref().and_then(stamp);
        let mut state = lock(&self.shared.state);
        if self.shared.file.is_some() && current != state.seen && !state.building {
            state.building = true;
            spawn_rebuild(Arc::clone(&self.shared), true);
        }
        let deadline = Instant::now() + RELOAD_WAIT;
        while state.building {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
        }
        View {
            index: Arc::clone(&state.index),
            extra: Arc::clone(&state.extra),
            source: Some(Arc::clone(self)),
        }
    }

    /// The function list for completion, signature help and hover. The
    /// first call asks the connection for its own list in the background
    /// (EDIT-008); until it arrives the stored or built-in list answers.
    pub fn functions(&self) -> Arc<FunctionList> {
        let mut state = lock(&self.shared.state);
        let read_live = functions::reader(self.shared.dialect.id).is_some() && self.can_fetch();
        if read_live && !state.functions_asked && !state.functions_failed {
            state.functions_asked = true;
            state.functions_pending = true;
            drop(state);
            self.send(Job::Functions);
            state = lock(&self.shared.state);
        }
        if self.local {
            state = wait_while(&self.shared, state, LOCAL_WAIT, |s| s.functions_pending);
        }
        Arc::clone(&state.functions)
    }

    /// The function list once the connection has described `name`, for
    /// engines whose list gives names alone (EDIT-008): each function is
    /// asked about once a session, at most `MAX_DESCRIBED` of them, and a
    /// request waits no longer than for a catalog listing; a slower answer
    /// serves the next one. Nothing is asked once a function read failed.
    pub fn describe_function(&self, name: &str) -> Arc<FunctionList> {
        let key = name.to_lowercase();
        let mut state = lock(&self.shared.state);
        let ask = functions::describes(self.shared.dialect.id)
            && self.can_fetch()
            && state.functions_live
            && !state.functions_failed
            && !state.described.contains(&key)
            && state.described.len() < MAX_DESCRIBED;
        if ask {
            state.described.insert(key.clone());
            state.describing.insert(key.clone());
            drop(state);
            self.send(Job::Describe(name.to_string()));
            state = lock(&self.shared.state);
        }
        let limit = if self.local { LOCAL_WAIT } else { REMOTE_WAIT };
        state = wait_while(&self.shared, state, limit, |s| s.describing.contains(&key));
        Arc::clone(&state.functions)
    }

    /// Fetch the listing at `path` through the connection, waiting a
    /// bounded time for the answer.
    fn fetch(&self, path: &[String], require_relation: bool) -> Option<Arc<Vec<CatalogNode>>> {
        let mut state = lock(&self.shared.state);
        if state.failed.contains(path) {
            return None;
        }
        if let Some(found) = state.extra.get(path) {
            return Some(Arc::clone(found));
        }
        if !state.pending.contains(path) {
            state.pending.insert(path.to_vec());
            drop(state);
            self.send(Job::Children {
                path: path.to_vec(),
                require_relation,
            });
            state = lock(&self.shared.state);
        }
        let limit = if self.local { LOCAL_WAIT } else { REMOTE_WAIT };
        state = wait_while(&self.shared, state, limit, |s| s.pending.contains(path));
        state.extra.get(path).cloned()
    }

    fn send(&self, job: Job) {
        let mut jobs = lock(&self.jobs);
        if jobs.is_none() {
            let Some(connection) = lock(&self.connection).take() else {
                // Nothing to fetch with: settle the job at once.
                drop(jobs);
                settle_without_connection(&self.shared, job);
                return;
            };
            let (sender, receiver) = mpsc::channel();
            let shared = Arc::clone(&self.shared);
            thread::spawn(move || run_fetcher(shared, connection, receiver));
            *jobs = Some(sender);
        }
        if let Some(sender) = jobs.as_ref() {
            let _ = sender.send(job);
        }
    }
}

fn settle_without_connection(shared: &Shared, job: Job) {
    let mut state = lock(&shared.state);
    match job {
        Job::Children { path, .. } => {
            state.pending.remove(&path);
            state.failed.insert(path);
        }
        Job::Functions => state.functions_pending = false,
        Job::Describe(name) => {
            state.describing.remove(&name.to_lowercase());
        }
    }
    shared.changed.notify_all();
}

fn wait_while<'a>(
    shared: &'a Shared,
    mut state: MutexGuard<'a, State>,
    limit: Duration,
    busy: impl Fn(&State) -> bool,
) -> MutexGuard<'a, State> {
    let deadline = Instant::now() + limit;
    while busy(&state) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        state = shared
            .changed
            .wait_timeout(state, left)
            .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
    }
    state
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere must not take the language server down with it.
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Rebuild the index from the cache, on a thread of its own.
fn spawn_rebuild(shared: Arc<Shared>, reload: bool) {
    thread::spawn(move || {
        let (index, seen) = {
            let mut cache = lock(&shared.cache);
            if reload {
                cache.reload();
            }
            let seen = shared.file.as_deref().and_then(stamp);
            (Index::build(cache.entries()), seen)
        };
        let mut state = lock(&shared.state);
        // Keep listings fetched while the index was being built.
        let extra: Listings = state
            .extra
            .iter()
            .filter(|(path, _)| !index.listings.contains_key(*path))
            .map(|(path, nodes)| (path.clone(), Arc::clone(nodes)))
            .collect();
        state.index = Arc::new(index);
        state.extra = Arc::new(extra);
        state.seen = seen;
        state.building = false;
        shared.changed.notify_all();
    });
}

/// The fetch thread: the only place the language server talks to a
/// database, and only for catalog listings and the function list.
fn run_fetcher(shared: Arc<Shared>, connection: Connection, jobs: mpsc::Receiver<Job>) {
    let mut backend = match connection {
        Connection::Open(backend) => Some(backend),
        Connection::ToOpen(open) => open(&shared.name).ok(),
    };
    // The language server reads no billed sample of documents to learn a
    // table's fields: completion is not worth a bill (SAFE-008).
    if let Some(backend) = backend.as_mut() {
        backend.set_sampling(false);
    }
    for job in jobs {
        match job {
            Job::Children { path, require_relation } => {
                let listed = match backend.as_mut() {
                    Some(backend) => list(&shared, backend.as_mut(), &path, require_relation),
                    None => None,
                };
                let mut state = lock(&shared.state);
                state.pending.remove(&path);
                match listed {
                    Some(nodes) => {
                        let mut extra = (*state.extra).clone();
                        extra.insert(path, Arc::new(nodes));
                        state.extra = Arc::new(extra);
                        // Our own write must not look like someone else's.
                        state.seen = shared.file.as_deref().and_then(stamp);
                    }
                    None => {
                        state.failed.insert(path);
                    }
                }
                shared.changed.notify_all();
            }
            Job::Functions => {
                // A list stored from an earlier session is kept while the
                // server's version is the same.
                let (known, failed) = function_state(&shared);
                let list = match backend.as_mut() {
                    Some(backend) if !failed => functions::read_live(backend.as_mut(), shared.dialect, Some(&known)),
                    _ => Err("not read".to_string()),
                };
                if let Ok(list) = list.as_ref()
                    && *list != *known
                {
                    functions::store(shared.file.as_deref(), list);
                }
                let mut state = lock(&shared.state);
                match list {
                    Ok(list) => {
                        state.functions = Arc::new(list);
                        state.functions_live = true;
                    }
                    Err(_) => state.functions_failed = true,
                }
                state.functions_pending = false;
                shared.changed.notify_all();
            }
            Job::Describe(name) => {
                // A description asked for before an earlier read failed is
                // dropped here, unsent.
                let (known, failed) = function_state(&shared);
                let described = match backend.as_mut() {
                    _ if failed => Ok(None),
                    Some(backend) => functions::describe_live(backend.as_mut(), &known, &name),
                    None => Err("no connection".to_string()),
                };
                if let Ok(Some(list)) = &described {
                    functions::store(shared.file.as_deref(), list);
                }
                let mut state = lock(&shared.state);
                match described {
                    Ok(Some(list)) => state.functions = Arc::new(list),
                    Ok(None) => {}
                    Err(_) => state.functions_failed = true,
                }
                state.describing.remove(&name.to_lowercase());
                shared.changed.notify_all();
            }
        }
    }
}

/// The function list as it stands, and whether a function read has failed
/// this session.
fn function_state(shared: &Shared) -> (Arc<FunctionList>, bool) {
    let state = lock(&shared.state);
    (Arc::clone(&state.functions), state.functions_failed)
}

/// List `path` and remember it in the cache, as `worker::children` does.
fn list(
    shared: &Shared,
    backend: &mut dyn Backend,
    path: &[String],
    require_relation: bool,
) -> Option<Vec<CatalogNode>> {
    if require_relation && backend.relation_sql(path).is_none() {
        return None;
    }
    let fresh = backend.children(path).ok()?;
    // Fields listed without their billed sample are what needs no billed
    // read: kept for this session only, never in the cache the grid and
    // agents share, which would then never sample them. With none at all
    // there is nothing to keep.
    if backend.sampling_cost(path).is_some() {
        return (!fresh.is_empty()).then_some(fresh);
    }
    // A table always has columns: an empty list means its metadata was not
    // ready yet, so it is not remembered (see `worker::children`).
    if !(fresh.is_empty() && backend.relation_sql(path).is_some()) {
        let mut cache = lock(&shared.cache);
        cache.reload_if_changed();
        cache.put(path, &fresh);
    }
    Some(fresh)
}

/// One request's view of a catalog.
#[derive(Clone)]
pub struct View {
    index: Arc<Index>,
    extra: Arc<Listings>,
    source: Option<Arc<Source>>,
}

impl View {
    /// A view with nothing in it, for documents with no connection.
    pub fn empty() -> View {
        View {
            index: Arc::new(Index::default()),
            extra: Arc::new(Listings::new()),
            source: None,
        }
    }

    pub fn source(&self) -> Option<&Arc<Source>> {
        self.source.as_ref()
    }

    /// The cached listing at `path`, without fetching.
    pub fn cached(&self, path: &[String]) -> Option<Arc<Vec<CatalogNode>>> {
        self.extra.get(path).or_else(|| self.index.listings.get(path)).cloned()
    }

    /// The cached listing at `path` when it holds every name there is:
    /// what every check for unknown names judges a name against, so one
    /// rule decides for every language. It never fetches. A connection
    /// with `pin` lists only the parts of its catalog the pins name, so
    /// there a listing of schemas, tables, labels or the like may leave
    /// names out and does not count; a listing of columns, which pins never
    /// cut, still does.
    pub fn complete(&self, path: &[String]) -> Option<Arc<Vec<CatalogNode>>> {
        let listing = self.cached(path)?;
        let pinned = self.source.as_ref().is_some_and(|source| source.is_pinned());
        let columns = |nodes: &[CatalogNode]| !nodes.is_empty() && nodes.iter().all(|n| n.kind == NodeKind::Column);
        (!pinned || columns(&listing)).then_some(listing)
    }

    /// The listing at `path`: cached, or fetched as `fetch` allows. Shared,
    /// not copied, so a schema of 100,000 tables costs nothing to hand out.
    pub fn listing(&self, path: &[String], fetch: Fetch) -> Option<Arc<Vec<CatalogNode>>> {
        if let Some(found) = self.cached(path) {
            return Some(found);
        }
        let source = self.source.as_ref()?;
        if fetch == Fetch::Never || !source.can_fetch() {
            return None;
        }
        source.fetch(path, fetch == Fetch::IfRelation)
    }

    /// The listing at `path` as a list of its own, for small listings such
    /// as a table's columns.
    pub fn children(&self, path: &[String], fetch: Fetch) -> Vec<CatalogNode> {
        self.listing(path, fetch)
            .map(|nodes| (*nodes).clone())
            .unwrap_or_default()
    }

    /// Every cached listing, as the old cache iteration gave them.
    pub fn listings(&self) -> impl Iterator<Item = (&Vec<String>, &Arc<Vec<CatalogNode>>)> {
        self.index
            .listings
            .iter()
            .filter(|(path, _)| !self.extra.contains_key(*path))
            .chain(self.extra.iter())
    }

    /// First matching node in its parent's original listing order. An
    /// overlay from a fetch replaces the indexed listing, even when empty.
    pub fn cached_child(&self, parent: &[String], name: &str, case_sensitive: bool) -> Option<&CatalogNode> {
        let matches = |node: &&CatalogNode| {
            if case_sensitive {
                node.name == name
            } else {
                node.name.eq_ignore_ascii_case(name)
            }
        };
        if let Some(nodes) = self.extra.get(parent) {
            return nodes.iter().find(matches);
        }
        let nodes = self.index.listings.get(parent)?;
        let Some(positions) = self.index.positions.get(parent) else {
            return nodes.iter().find(matches);
        };
        let start = positions.partition_point(|&i| compare_names(&nodes[i].name, name).is_lt());
        positions[start..]
            .iter()
            .map(|&i| &nodes[i])
            .take_while(|node| node.name.eq_ignore_ascii_case(name))
            .find(matches)
    }

    /// Match `raw` path segments without regard to case against cached
    /// names, so `MAIN.SALES.ORDERS` resolves to `main.sales.orders`.
    pub fn canonical(&self, raw: &[String]) -> Vec<String> {
        let mut resolved: Vec<String> = Vec::with_capacity(raw.len());
        for segment in raw {
            let matched = self.cached_child(&resolved, segment, false);
            resolved.push(matched.map_or_else(|| segment.clone(), |n| n.name.clone()));
        }
        resolved
    }

    /// Whether `path` is listed in its cached parent.
    pub fn is_cached_child(&self, path: &[String]) -> bool {
        let Some((name, parent)) = path.split_last() else {
            return true;
        };
        self.cached_child(parent, name, false).is_some()
    }

    /// Tables and views anywhere in the catalog whose names match `query`,
    /// best first, at most `cap`, and whether there were more.
    pub fn search_relations(&self, query: &str, cap: usize) -> (Vec<Hit>, bool) {
        self.search(
            query,
            cap,
            |kind| matches!(kind, NodeKind::Table | NodeKind::View),
            |index| &index.relations,
        )
    }

    /// The full paths of the cached tables and views called `name`, in any
    /// case: a lookup in the sorted index, so checking every table a long
    /// document names stays quick with 100,000 tables cached.
    pub fn relation_paths(&self, name: &str) -> Vec<Vec<String>> {
        let lower = name.to_lowercase();
        let entries = &self.index.relations;
        let start = entries.partition_point(|e| *e.lower < *lower);
        let path = |parent: &[String], node: &CatalogNode| {
            parent.iter().cloned().chain([node.name.clone()]).collect::<Vec<_>>()
        };
        let mut out: Vec<Vec<String>> = entries[start..]
            .iter()
            .take_while(|e| *e.lower == *lower)
            .filter(|e| !self.extra.contains_key(&*e.parent))
            .map(|e| path(&e.parent, e.node()))
            .collect();
        // Listings fetched since the index was built are few: scan them.
        let same = |name: &str| {
            if name.is_ascii() {
                name.eq_ignore_ascii_case(&lower)
            } else {
                name.to_lowercase() == lower
            }
        };
        for (parent, nodes) in self.extra.iter() {
            for node in nodes.iter() {
                if matches!(node.kind, NodeKind::Table | NodeKind::View) && same(&node.name) {
                    out.push(path(parent, node));
                }
            }
        }
        out
    }

    /// Tables, views and columns matching `query`, for workspace symbols.
    pub fn search_symbols(&self, query: &str, cap: usize) -> (Vec<Hit>, bool) {
        let (mut hits, mut more) = self.search_relations(query, cap);
        let (columns, more_columns) = self.search(query, cap, |kind| kind == NodeKind::Column, |index| &index.columns);
        hits.extend(columns);
        more |= more_columns;
        hits.sort_by(|a, b| {
            a.rank
                .cmp(&b.rank)
                .then_with(|| a.node.name.to_lowercase().cmp(&b.node.name.to_lowercase()))
        });
        more |= hits.len() > cap;
        hits.truncate(cap);
        (hits, more)
    }

    fn search(
        &self,
        query: &str,
        cap: usize,
        wanted: impl Fn(NodeKind) -> bool,
        entries: impl Fn(&Index) -> &Vec<Entry>,
    ) -> (Vec<Hit>, bool) {
        let (found, mut more) = search(entries(&self.index), query, cap);
        let mut hits: Vec<Hit> = found
            .into_iter()
            .filter(|(_, entry)| !self.extra.contains_key(&*entry.parent))
            .map(|(rank, entry)| Hit {
                path: entry
                    .parent
                    .iter()
                    .cloned()
                    .chain([entry.node().name.clone()])
                    .collect(),
                node: entry.node().clone(),
                rank,
            })
            .collect();
        // Listings fetched since the index was built are few: scan them.
        for (parent, nodes) in self.extra.iter() {
            for node in nodes.iter().filter(|n| wanted(n.kind)) {
                if let Some(rank) = rank(&node.name, query) {
                    let mut path = parent.clone();
                    path.push(node.name.clone());
                    hits.push(Hit {
                        path,
                        node: node.clone(),
                        rank,
                    });
                }
            }
        }
        hits.sort_by(|a, b| {
            a.rank
                .cmp(&b.rank)
                .then_with(|| a.node.name.to_lowercase().cmp(&b.node.name.to_lowercase()))
        });
        more |= hits.len() > cap;
        hits.truncate(cap);
        (hits, more)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, kind: NodeKind) -> CatalogNode {
        CatalogNode {
            name: name.into(),
            kind,
            detail: String::new(),
            has_children: kind != NodeKind::Column,
        }
    }

    fn view_of(listings: &[(&[&str], &[&str])]) -> View {
        let owned: Vec<(Vec<String>, Vec<CatalogNode>)> = listings
            .iter()
            .map(|(path, names)| {
                (
                    path.iter().map(|s| s.to_string()).collect(),
                    names.iter().map(|n| node(n, NodeKind::Table)).collect(),
                )
            })
            .collect();
        let index = Index::build(owned.iter().map(|(p, n)| (p.clone(), n.as_slice())));
        View {
            index: Arc::new(index),
            extra: Arc::new(Listings::new()),
            source: None,
        }
    }

    #[test]
    fn ranks_go_exact_prefix_substring_subsequence() {
        assert_eq!(rank("orders", "orders"), Some(Rank::Exact));
        assert_eq!(rank("Orders", "ord"), Some(Rank::Prefix));
        assert_eq!(rank("old_orders", "ord"), Some(Rank::Substring));
        assert_eq!(rank("other_reading_data", "ord"), Some(Rank::Subsequence));
        assert_eq!(rank("customers", "ord"), None);
        // A capital letter makes the match case-sensitive.
        assert_eq!(rank("orders", "Ord"), None);
        assert_eq!(rank("Orders", "Ord"), Some(Rank::Prefix));
    }

    #[test]
    fn relation_search_ranks_and_caps() {
        let view = view_of(&[
            (
                &["main", "sales"],
                &["orders", "order_items", "customers", "old_orders", "o_r_d"],
            ),
            (&["main", "hr"], &["ord"]),
        ]);
        let (hits, more) = view.search_relations("ord", 10);
        let names: Vec<String> = hits.iter().map(|h| h.path.join(".")).collect();
        assert_eq!(
            names,
            [
                "main.hr.ord",
                "main.sales.order_items",
                "main.sales.orders",
                "main.sales.old_orders",
                "main.sales.o_r_d"
            ]
        );
        assert!(!more);
        let (capped, more) = view.search_relations("ord", 2);
        assert_eq!(capped.len(), 2);
        assert!(more);
    }

    #[test]
    fn a_pinned_connection_lists_only_its_columns_completely() {
        let mut cache = CatalogCache::default();
        cache.put(&[], &[node("sales", NodeKind::Schema)]);
        cache.put(&["sales".to_string()], &[node("orders", NodeKind::Table)]);
        cache.put(
            &["sales".to_string(), "orders".to_string()],
            &[node("id", NodeKind::Column)],
        );
        let source = Source::new("test", super::super::dialect::generic(), cache, None, false);
        let view = source.view();
        let schemas: &[String] = &[];
        let tables = ["sales".to_string()];
        let columns = ["sales".to_string(), "orders".to_string()];
        assert!(view.complete(schemas).is_some() && view.complete(&tables).is_some());
        source.set_pinned(true);
        let view = source.view();
        assert!(view.complete(schemas).is_none() && view.complete(&tables).is_none());
        assert!(view.cached(&tables).is_some());
        assert_eq!(view.complete(&columns).map(|c| c.len()), Some(1));
        assert!(View::empty().complete(schemas).is_none());
    }

    #[test]
    fn paths_resolve_without_regard_to_case() {
        let view = view_of(&[(&[], &["Main"]), (&["Main"], &["Sales"])]);
        assert_eq!(view.canonical(&["MAIN".into(), "sales".into()]), ["Main", "Sales"]);
        assert!(view.is_cached_child(&["Main".into(), "SALES".into()]));
    }

    #[test]
    fn indexed_names_preserve_original_order_case_and_fetched_overrides() {
        let mut names = vec!["other"; 150];
        names[9] = "Sales";
        names[30] = "SALES";
        names[140] = "Æon";
        let mut view = view_of(&[(&[], &names)]);
        assert!(view.index.positions.contains_key(&Vec::new()));
        assert_eq!(view.canonical(&["SALES".into()]), ["Sales"]);
        assert_eq!(view.cached_child(&[], "SALES", true).unwrap().name, "SALES");
        assert!(view.cached_child(&[], "sales", true).is_none());
        assert!(view.cached_child(&[], "æon", false).is_none());
        assert!(!view.is_cached_child(&["absent".into()]));
        Arc::make_mut(&mut view.extra).insert(Vec::new(), Arc::new(vec![node("New", NodeKind::View)]));
        assert!(!view.is_cached_child(&["Sales".into()]));
        assert_eq!(view.canonical(&["new".into()]), ["New"]);
    }

    /// A schema of `count` tables, `table_000000` on.
    fn tables(count: usize) -> View {
        let names: Vec<String> = (0..count).map(|i| format!("table_{i:06}")).collect();
        let nodes: Vec<CatalogNode> = names.iter().map(|n| node(n, NodeKind::Table)).collect();
        let index = Index::build([(vec!["main".to_string(), "big".to_string()], nodes.as_slice())].into_iter());
        View {
            index: Arc::new(index),
            extra: Arc::new(Listings::new()),
            source: None,
        }
    }

    #[test]
    fn a_large_catalog_answers_quickly() {
        let view = tables(100_000);
        // The 100 prefix matches come first, then names that hold the
        // letters in order, such as `table_009099`.
        let (hits, more) = view.search_relations("table_0999", 200);
        assert_eq!(hits.len(), 200);
        assert!(more);
        assert!(hits[..100].iter().all(|h| h.rank == Rank::Prefix));
        assert_eq!(hits[100].rank, Rank::Subsequence);
        let (hits, more) = view.search_relations("zzz", 200);
        assert!(hits.is_empty() && !more);
        // Searching grows linearly with the catalog: a sixteenth of it,
        // searched sixteen times, takes about as long.
        let sixteenth = tables(100_000 / 16);
        let search = |view: &View| {
            view.search_relations("table_0999", 200);
            view.search_relations("zzz", 200);
        };
        crate::lsp::timing::assert_linear("searching 100,000 tables", 16, || search(&sixteenth), || search(&view));
    }

    /// A connection to a stopped warehouse, as gridpnt's Databricks
    /// connection behaves: it refuses the first statement with a warning
    /// and starts the warehouse for the next. It does not say it warned
    /// (`Backend::start_announced`), so only the rule that a failed read
    /// ends every read keeps the next statement from being sent.
    struct Stopped {
        asked: Arc<Mutex<Vec<String>>>,
        announced: bool,
    }

    impl Backend for Stopped {
        fn label(&self) -> String {
            "stopped".into()
        }
        fn children(&mut self, _: &[String]) -> crate::backend::Result<Vec<CatalogNode>> {
            Ok(Vec::new())
        }
        fn relation_sql(&self, _: &[String]) -> Option<String> {
            None
        }
        fn query(
            &mut self,
            sql: &str,
            _: &crate::backend::Limits,
        ) -> crate::backend::Result<crate::backend::ResultSet> {
            lock(&self.asked).push(sql.to_string());
            if !self.announced {
                self.announced = true;
                return Err("warehouse \"w\" is stopped. Run again to go ahead.".into());
            }
            Ok(crate::backend::ResultSet::default())
        }
        fn canceller(&self) -> crate::backend::Cancel {
            Box::new(|| {})
        }
    }

    #[test]
    fn functions_waiting_to_be_described_are_dropped_once_a_function_read_fails() {
        use super::super::functions::{Function, FunctionKind, Origin, Signature};
        let bare = |name: &str| Function {
            name: name.into(),
            schema: Some("main.default".into()),
            kind: FunctionKind::Scalar,
            signatures: vec![Signature {
                parameters: vec!["...".into()],
                returns: String::new(),
            }],
            description: String::new(),
            user_defined: true,
        };
        let asked = Arc::new(Mutex::new(Vec::new()));
        let backend = Stopped {
            asked: Arc::clone(&asked),
            announced: false,
        };
        let spark = super::super::dialect::by_name("databricks").unwrap();
        let source = Source::new("w", spark, CatalogCache::default(), Some(Box::new(backend)), false);
        {
            // The list was read while the warehouse ran; then two requests
            // asked for descriptions at once.
            let mut state = lock(&source.shared.state);
            state.functions = Arc::new(FunctionList {
                dialect: "spark".into(),
                server_version: Some("3.5.0".into()),
                origin: Origin::Connection,
                functions: vec![bare("tax"), bare("vat")],
            });
            state.functions_live = true;
            for name in ["tax", "vat"] {
                state.described.insert(name.into());
                state.describing.insert(name.into());
            }
        }
        source.send(Job::Describe("tax".into()));
        source.send(Job::Describe("vat".into()));
        let state = wait_while(
            &source.shared,
            lock(&source.shared.state),
            Duration::from_secs(10),
            |s| !s.describing.is_empty(),
        );
        assert!(state.describing.is_empty());
        drop(state);
        // The first was refused, so the second was never sent: it would
        // have started the warehouse. Nor is anything asked afterwards.
        let _ = source.describe_function("other");
        let _ = source.functions();
        assert_eq!(*lock(&asked), ["DESCRIBE FUNCTION `main`.`default`.`tax`"]);
    }

    /// A document store that learns a table's fields from a billed sample
    /// of its documents, as Firestore or DynamoDB do.
    struct Sampler {
        sampling: bool,
        sampled: Arc<AtomicBool>,
    }

    impl Backend for Sampler {
        fn label(&self) -> String {
            "billed".into()
        }
        fn children(&mut self, path: &[String]) -> crate::backend::Result<Vec<CatalogNode>> {
            let node = |name: &str, kind| CatalogNode {
                name: name.into(),
                kind,
                detail: String::new(),
                has_children: kind == NodeKind::Table,
            };
            if path.is_empty() {
                return Ok(vec![node("people", NodeKind::Table)]);
            }
            let mut fields = vec![node("id", NodeKind::Column)];
            if self.sampling {
                self.sampled.store(true, Ordering::SeqCst);
                fields.push(node("name", NodeKind::Column));
            }
            Ok(fields)
        }
        fn sampling_cost(&self, path: &[String]) -> Option<&'static str> {
            (path.len() == 1).then_some(crate::backend::billing::FIRESTORE)
        }
        fn set_sampling(&mut self, allowed: bool) {
            self.sampling = allowed;
        }
        fn relation_sql(&self, path: &[String]) -> Option<String> {
            (path.len() == 1).then(|| path[0].clone())
        }
        fn query(&mut self, _: &str, _: &crate::backend::Limits) -> crate::backend::Result<crate::backend::ResultSet> {
            Ok(crate::backend::ResultSet::default())
        }
        fn canceller(&self) -> crate::backend::Cancel {
            Box::new(|| {})
        }
    }

    /// The language server never reads billed documents to learn fields:
    /// it lists what needs no billed read, and keeps that out of the cache
    /// the grid and agents share, so they still sample when they may
    /// (SAFE-008).
    #[test]
    fn the_language_server_never_samples_billed_documents() {
        let sampled = Arc::new(AtomicBool::new(false));
        let backend = Sampler {
            sampling: true,
            sampled: Arc::clone(&sampled),
        };
        let source = Source::new(
            "billed",
            super::super::dialect::generic(),
            CatalogCache::default(),
            Some(Box::new(backend)),
            true,
        );
        let path = vec!["people".to_string()];
        let fields = source.view().children(&path, Fetch::Always);
        let names: Vec<&str> = fields.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["id"]);
        assert!(!sampled.load(Ordering::SeqCst), "no billed sample was read");
        assert!(
            lock(&source.shared.cache).get(&path).is_none(),
            "nothing unsampled was cached"
        );
    }
}
