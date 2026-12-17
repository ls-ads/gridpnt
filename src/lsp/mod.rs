//! The language server: `gridpnt lsp [<target>]` on stdio, giving language
//! features to every query language gridpnt connects to. (EDIT-003,
//! EDIT-005..EDIT-010, D-051, D-052)
//!
//! How it fits together:
//!
//! - `rpc`: JSON-RPC framing, and the outbox that keeps answers in order.
//! - `requests`, `publish`: answering requests on the workers, and
//!   publishing diagnostics.
//! - `document`, `position`, `uri`: open documents and their positions.
//! - `context`, `dialect`: the connection, language and dialect of each
//!   document (EDIT-006).
//! - `lexical`, `statements`, `analysis`: statements, the guard's verdict
//!   on each, and the syntax tree, reused across edits.
//! - `syntax` (with `parser`), `basic`, `features`: the shared syntax
//!   toolkit and what every language gets from it.
//! - `service`, `sql`, `json`, `text`, `names`: the language services, one
//!   per engine.
//! - `catalog`, `functions`: the catalog index and function lists.
//! - `diagnostics`, `commands`, `sniff`: guard warnings, commands, lenses.
//! - `words`: wording every language's messages share.
//!
//! Threads: the main thread reads messages and applies document changes in
//! the order they come; requests run on a few worker threads, and their
//! answers are written in request order; diagnostics are published from a
//! thread of their own a moment after the last change. No request touches
//! the network or a database: catalog listings come from an in-memory
//! index, and anything missing is fetched by the catalog's own thread,
//! which completion and hover may wait on for a moment and diagnostics
//! never do (`catalog::View::complete`).
//!
//! This module never imports a concrete database backend. It reads the
//! catalog cache the TUI keeps, and reaches a database only through a
//! `Backend` handed to it (or opened by the `Opener` `main` gives it), and
//! only through `exec`. It never runs a user's statement and never logs a
//! document's text; nothing here reaches `gridpnt mcp`.

pub mod analysis;
pub mod basic;
pub mod catalog;
pub mod commands;
pub mod complete;
pub mod context;
pub mod diagnostics;
pub mod dialect;
pub mod document;
pub mod features;
pub mod functions;
pub mod headless;
pub mod json;
pub mod lexical;
pub mod names;
pub mod position;
mod publish;
mod requests;
pub mod rpc;
pub mod service;
pub mod sniff;
pub mod sql;
pub mod statements;
pub mod syntax;
pub mod text;
/// Timing checks for the slow tests, shared with the integration tests.
#[cfg(test)]
#[path = "../../tests/common/timing.rs"]
mod timing;
pub mod uri;
pub mod words;

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread;
use std::time::Duration;

use serde_json::{Value as Json, json};

use self::analysis::Analysis;
use self::catalog::{Opener, Source, View};
use self::context::{Choice, ConnectionInfo, Context, Inputs};
use self::dialect::Dialect;
use self::document::{Change, Document, Documents};
use self::features::TokenType;
use self::position::{Encoding, Position};
use self::rpc::Outbox;
use self::service::{Cancel, Features};
use crate::backend::Backend;
use crate::cache::CatalogCache;

pub use self::diagnostics::guard_verdicts;
pub use self::rpc::{read_message, write_message};

/// How long diagnostics wait after a change, so a burst of keystrokes is
/// checked once. Short enough to keep within EDIT-009's 50 ms.
// Coalesce bursts without spending a second coarse OS timer tick waiting.
const DEBOUNCE: Duration = Duration::from_millis(5);
/// Most results for one workspace symbol search.
const MAX_SYMBOLS: usize = 200;

/// A connection from `connections.ini`.
#[derive(Debug, Clone)]
pub struct Configured {
    pub name: String,
    pub dialect: &'static Dialect,
    /// `write = on`.
    pub write: bool,
    /// A local file (SQLite, DuckDB, Access), which lists instantly and so
    /// keeps no catalog cache.
    pub local: bool,
    /// Where its catalog cache is kept; `None` for the usual place.
    pub cache: Option<PathBuf>,
    /// It has `pin`, so its catalog lists only what the pins name.
    pub pinned: bool,
    /// Which of the databases that share its dialect it is, where that
    /// matters (`dialect::store_for_connection`).
    pub store: Option<&'static str>,
}

/// The language server for one session.
pub struct LspServer {
    shared: Shared,
    shutdown_requested: bool,
}

struct Shared {
    state: RwLock<State>,
    catalogs: Catalogs,
    /// Where `gridpnt.send` looks for running instances; `None` for the
    /// usual place.
    run_dir: Option<PathBuf>,
}

#[derive(Default)]
struct State {
    documents: Documents,
    entries: HashMap<String, Entry>,
    choices: HashMap<String, Choice>,
    encoding: Encoding,
    initialized: bool,
    /// Whether the editor takes snippets in completion items.
    snippets: bool,
    /// Whether the editor takes a signature's parameters as offsets into
    /// its label (`labelOffsetSupport`), not only as text.
    label_offsets: bool,
}

/// What the server keeps for one open document besides its text.
#[derive(Clone)]
struct Entry {
    context: Arc<Context>,
    /// Worked out on first use, once per version.
    analysis: Arc<OnceLock<Arc<Analysis>>>,
    /// An earlier version's analysis, whose unchanged statements are reused.
    previous: Option<Arc<Analysis>>,
}

/// Every connection's catalog.
struct Catalogs {
    launch: Option<(ConnectionInfo, Arc<Source>)>,
    configured: Vec<Configured>,
    sources: Mutex<HashMap<String, Arc<Source>>>,
    opener: Option<Opener>,
}

impl Catalogs {
    fn infos(&self) -> Vec<ConnectionInfo> {
        self.configured
            .iter()
            .map(|c| ConnectionInfo {
                name: c.name.clone(),
                dialect: c.dialect,
                write: c.write,
                store: c.store,
            })
            .collect()
    }

    /// The source for `name`, made the first time it is asked for.
    fn source(&self, name: &str) -> Option<Arc<Source>> {
        if let Some((info, source)) = &self.launch
            && info.name == name
        {
            return Some(Arc::clone(source));
        }
        let configured = self.configured.iter().find(|c| c.name == name)?;
        let mut sources = self.sources.lock().unwrap_or_else(|p| p.into_inner());
        let source = sources.entry(name.to_string()).or_insert_with(|| {
            // Read on the index's own thread: a large cache must not hold
            // up the request that first names its connection.
            let file = configured.cache.clone().or_else(|| CatalogCache::file_for(name));
            let cache = match file {
                Some(file) if !configured.local => CatalogCache::unread(file),
                _ => CatalogCache::default(),
            };
            let source = Source::new(name, configured.dialect, cache, None, configured.local);
            source.set_pinned(configured.pinned);
            // A local file keeps no cache and opening it costs nothing, so it
            // may open however the document named it; a network connection
            // opens only when chosen by hand (see `gridpnt.useConnection`).
            if configured.local
                && let Some(opener) = &self.opener
            {
                source.allow_opening(Arc::clone(opener));
            }
            source
        });
        Some(Arc::clone(source))
    }

    /// The catalog a document with `context` completes from.
    fn view_for(&self, context: &Context) -> View {
        match context.connection_name().and_then(|name| self.source(name)) {
            Some(source) => source.view(),
            None => View::empty(),
        }
    }

    fn all_sources(&self) -> Vec<Arc<Source>> {
        let mut out: Vec<Arc<Source>> = self.launch.iter().map(|(_, s)| Arc::clone(s)).collect();
        for configured in &self.configured {
            if let Some(source) = self.source(&configured.name)
                && !out.iter().any(|s| Arc::ptr_eq(s, &source))
            {
                out.push(source);
            }
        }
        out
    }
}

impl LspServer {
    /// A server whose launch target is `backend` (when there is one) with
    /// its catalog `cache`. Without a backend the cache is all there is.
    pub fn new(backend: Option<Box<dyn Backend>>, cache: CatalogCache) -> Self {
        // Only the language is known of a backend handed in this way, so
        // the dialect is that language's first profile (generic SQL for
        // SQL). `main` says which dialect through `launched`.
        let dialect = backend.as_ref().map_or_else(dialect::generic, |backend| {
            let language = backend.query_language();
            dialect::DIALECTS
                .iter()
                .find(|d| d.language == language)
                .unwrap_or_else(dialect::generic)
        });
        let name = backend.as_ref().map(|b| b.label()).unwrap_or_default();
        let local = backend.as_ref().is_some_and(|b| b.cache_name().is_none());
        Self::launched(&name, dialect, false, backend, cache, local)
    }

    /// A server with no launch target: documents find their connection
    /// through a directive or a command.
    pub fn without_target() -> Self {
        Self::build(None)
    }

    /// A server launched for the connection `name`.
    pub fn launched(
        name: &str,
        dialect: &'static Dialect,
        write: bool,
        backend: Option<Box<dyn Backend>>,
        cache: CatalogCache,
        local: bool,
    ) -> Self {
        let info = ConnectionInfo {
            name: name.to_string(),
            dialect,
            write,
            store: None,
        };
        let source = Source::new(name, dialect, cache, backend, local);
        Self::build(Some((info, source)))
    }

    fn build(launch: Option<(ConnectionInfo, Arc<Source>)>) -> Self {
        LspServer {
            shared: Shared {
                state: RwLock::new(State::default()),
                catalogs: Catalogs {
                    launch,
                    configured: Vec::new(),
                    sources: Mutex::new(HashMap::new()),
                    opener: None,
                },
                run_dir: None,
            },
            shutdown_requested: false,
        }
    }

    /// The connections in `connections.ini`, whose catalogs workspace
    /// symbols search and documents may name. `opener` opens one when a
    /// document is set to it with `gridpnt.useConnection`.
    pub fn with_connections(mut self, configured: Vec<Configured>, opener: Option<Opener>) -> Self {
        // The launch target, when it is one of them, takes its pins and its
        // store from its section too.
        if let Some((info, source)) = &mut self.shared.catalogs.launch
            && let Some(own) = configured.iter().find(|c| c.name == info.name)
        {
            info.store = own.store;
            source.set_pinned(own.pinned);
        }
        self.shared.catalogs.configured = configured;
        self.shared.catalogs.opener = opener;
        self
    }

    /// Look for running instances in `dir` instead of the usual place.
    pub fn with_run_dir(mut self, dir: PathBuf) -> Self {
        self.shared.run_dir = Some(dir);
        self
    }

    /// Run on standard input and output. Returns the exit code: 0 when
    /// `shutdown` came before `exit`, 1 otherwise, as LSP asks.
    pub fn run(mut self) -> io::Result<u8> {
        let stdin = io::stdin();
        self.serve(stdin.lock(), io::stdout())
    }

    /// Serve messages from `input`, writing to `output`, until `exit` or
    /// the end of the input.
    pub fn serve<W: Write + Send>(&mut self, mut input: impl BufRead, output: W) -> io::Result<u8> {
        let outbox = Outbox::new(output);
        let (jobs, inbox) = mpsc::channel::<Job>();
        let inbox = Mutex::new(inbox);
        let (dirty, changes) = mpsc::channel::<Changed>();
        let in_flight: Mutex<HashMap<String, Cancel>> = Mutex::new(HashMap::new());
        let shared = &self.shared;
        let workers = thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4));

        let (code, shutdown, read_error) = thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| requests::work(shared, &inbox, &outbox, &in_flight));
            }
            scope.spawn(|| publish::publish_diagnostics(shared, changes, &outbox));
            let mut reader = Reader {
                shared,
                outbox: &outbox,
                jobs: &jobs,
                dirty: &dirty,
                in_flight: &in_flight,
                sequence: 0,
                shutdown: self.shutdown_requested,
            };
            let outcome = reader.read_all(&mut input);
            // Ending the channels lets the threads finish what is queued.
            drop(jobs);
            let _ = dirty.send(Changed::Stop);
            drop(dirty);
            match outcome {
                Ok((code, shutdown)) => (code, shutdown, None),
                Err(error) => (1, false, Some(error)),
            }
        });
        self.shutdown_requested = shutdown;
        outbox.finish()?;
        match read_error {
            Some(error) => Err(error),
            None => Ok(code),
        }
    }
}

/// A request handed to a worker.
struct Job {
    sequence: u64,
    id: Json,
    method: String,
    params: Json,
    cancel: Cancel,
    /// The document the request is about, as it stood when the request
    /// arrived: the main thread may apply later changes before a worker
    /// gets to it.
    document: Option<Captured>,
}

/// One document's state at a moment.
#[derive(Clone)]
struct Captured {
    document: Arc<Document>,
    entry: Entry,
    encoding: Encoding,
}

/// The document a request names, wherever its method keeps the URI.
fn request_uri<'a>(method: &str, params: &'a Json) -> Option<&'a str> {
    match method {
        "completionItem/resolve" => params.pointer("/data/uri").and_then(Json::as_str),
        "workspace/executeCommand" => params.pointer("/arguments/0").and_then(Json::as_str),
        _ => uri_of(params),
    }
}

fn capture(shared: &Shared, uri: &str) -> Option<Captured> {
    let state = read(&shared.state);
    Some(Captured {
        document: state.documents.get(uri)?,
        entry: state.entries.get(uri)?.clone(),
        encoding: state.encoding,
    })
}

/// What the diagnostics thread hears about.
enum Changed {
    Document(String),
    Closed(String),
    Stop,
}

/// The main thread: reads messages, applies document changes in order and
/// hands requests to the workers.
struct Reader<'a, W: Write> {
    shared: &'a Shared,
    outbox: &'a Outbox<W>,
    jobs: &'a Sender<Job>,
    dirty: &'a Sender<Changed>,
    in_flight: &'a Mutex<HashMap<String, Cancel>>,
    sequence: u64,
    shutdown: bool,
}

impl<W: Write> Reader<'_, W> {
    /// Returns the exit code and whether `shutdown` was asked for.
    fn read_all(&mut self, input: &mut impl BufRead) -> io::Result<(u8, bool)> {
        while let Some(message) = read_message(input)? {
            let method = message.get("method").and_then(Json::as_str).unwrap_or("");
            // Requests already queued are still answered before `serve`
            // returns; a client sends `exit` only after their answers.
            if method == "exit" {
                return Ok((if self.shutdown { 0 } else { 1 }, self.shutdown));
            }
            self.handle(message);
        }
        Ok((0, self.shutdown))
    }

    fn handle(&mut self, message: Json) {
        let id = message.get("id").cloned();
        let method = message.get("method").and_then(Json::as_str).map(str::to_string);
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        let Some(id) = id else {
            if let Some(method) = method {
                self.notification(&method, &params);
            }
            return;
        };
        let sequence = self.sequence;
        self.sequence += 1;
        let Some(method) = method else {
            self.outbox.answer(
                sequence,
                rpc::error(id, rpc::INVALID_REQUEST, "invalid request: missing method"),
            );
            return;
        };
        match method.as_str() {
            "initialize" => {
                let result = self.initialize(&params);
                self.outbox.answer(sequence, rpc::ok(id, result));
            }
            "shutdown" => {
                self.shutdown = true;
                self.outbox.answer(sequence, rpc::ok(id, Json::Null));
            }
            _ if !is_known(&method) => {
                let message = format!("method not found: {method}");
                self.outbox
                    .answer(sequence, rpc::error(id, rpc::METHOD_NOT_FOUND, &message));
            }
            _ => {
                let cancel = Cancel::default();
                lock(self.in_flight).insert(id.to_string(), cancel.clone());
                let document = request_uri(&method, &params).and_then(|uri| capture(self.shared, uri));
                let job = Job {
                    sequence,
                    id,
                    method,
                    params,
                    cancel,
                    document,
                };
                if let Err(mpsc::SendError(job)) = self.jobs.send(job) {
                    self.outbox.answer(
                        job.sequence,
                        rpc::error(job.id, rpc::REQUEST_FAILED, "server is stopping"),
                    );
                }
            }
        }
    }

    fn notification(&mut self, method: &str, params: &Json) {
        match method {
            "textDocument/didOpen" => {
                let Some(doc) = params.get("textDocument") else { return };
                let (Some(uri), Some(text)) = (str_at(doc, "uri"), str_at(doc, "text")) else {
                    return;
                };
                let language_id = str_at(doc, "languageId").unwrap_or("");
                let version = doc.get("version").and_then(Json::as_i64).unwrap_or(0);
                let mut state = write(&self.shared.state);
                let document = state
                    .documents
                    .open(Document::new(uri, language_id, version, text.to_string()));
                let entry = new_entry(self.shared, &state, &document, None);
                state.entries.insert(uri.to_string(), entry);
                drop(state);
                let _ = self.dirty.send(Changed::Document(uri.to_string()));
            }
            "textDocument/didChange" => {
                let Some(uri) = params.pointer("/textDocument/uri").and_then(Json::as_str) else {
                    return;
                };
                let version = params
                    .pointer("/textDocument/version")
                    .and_then(Json::as_i64)
                    .unwrap_or(0);
                let changes: Vec<Change> = params
                    .get("contentChanges")
                    .and_then(Json::as_array)
                    .map(|changes| changes.iter().filter_map(change).collect())
                    .unwrap_or_default();
                let mut state = write(&self.shared.state);
                let encoding = state.encoding;
                let Some(document) = state.documents.change(uri, version, &changes, encoding) else {
                    return;
                };
                let previous = state
                    .entries
                    .get(uri)
                    .and_then(|entry| entry.analysis.get().cloned().or_else(|| entry.previous.clone()));
                let entry = new_entry(self.shared, &state, &document, previous);
                state.entries.insert(uri.to_string(), entry);
                drop(state);
                let _ = self.dirty.send(Changed::Document(uri.to_string()));
            }
            "textDocument/didClose" => {
                let Some(uri) = params.pointer("/textDocument/uri").and_then(Json::as_str) else {
                    return;
                };
                let mut state = write(&self.shared.state);
                state.documents.close(uri);
                state.entries.remove(uri);
                drop(state);
                let _ = self.dirty.send(Changed::Closed(uri.to_string()));
            }
            "$/cancelRequest" => {
                if let Some(id) = params.get("id")
                    && let Some(cancel) = lock(self.in_flight).get(&id.to_string())
                {
                    cancel.cancel();
                }
            }
            // `initialized`, `didSave`, configuration and trace changes need
            // nothing from gridpnt.
            _ => {}
        }
    }

    fn initialize(&mut self, params: &Json) -> Json {
        let offered: Vec<&str> = params
            .pointer("/capabilities/general/positionEncodings")
            .and_then(Json::as_array)
            .map(|list| list.iter().filter_map(Json::as_str).collect())
            .unwrap_or_default();
        let encoding = Encoding::negotiate(offered.iter().copied());
        let snippets = params
            .pointer("/capabilities/textDocument/completion/completionItem/snippetSupport")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let label_offsets = params
            .pointer(
                "/capabilities/textDocument/signatureHelp/signatureInformation/parameterInformation/labelOffsetSupport",
            )
            .and_then(Json::as_bool)
            .unwrap_or(false);
        {
            let mut state = write(&self.shared.state);
            state.encoding = encoding;
            state.initialized = true;
            state.snippets = snippets;
            state.label_offsets = label_offsets;
        }
        let mut capabilities = capabilities();
        if !offered.is_empty() {
            capabilities["positionEncoding"] = json!(encoding.name());
        }
        // Making each connection's source starts indexing its catalog in
        // the background, so the first search does not wait for it.
        self.shared.catalogs.all_sources();
        json!({
            "capabilities": capabilities,
            "serverInfo": { "name": "gridpnt", "version": env!("CARGO_PKG_VERSION") }
        })
    }
}

/// The server's capabilities: the generic features every language has,
/// and the optional ones any language service answers.
fn capabilities() -> Json {
    let offered = service::all()
        .iter()
        .fold(Features::NONE, |all, service| all.union(service.features()));
    let mut caps = json!({
        "textDocumentSync": { "openClose": true, "change": 2 },
        "codeActionProvider": { "codeActionKinds": ["quickfix", "refactor"] },
        "documentSymbolProvider": true,
        "workspaceSymbolProvider": true,
        "codeLensProvider": { "resolveProvider": true },
        "semanticTokensProvider": {
            "legend": { "tokenTypes": TokenType::LEGEND, "tokenModifiers": [] },
            "full": true,
            "range": true
        },
        "foldingRangeProvider": true,
        "selectionRangeProvider": true,
        "executeCommandProvider": { "commands": commands::ALL }
    });
    let optional: [(Features, &str, Json); 10] = [
        (
            Features::COMPLETION,
            "completionProvider",
            json!({ "triggerCharacters": [".", "`", "\""], "resolveProvider": true }),
        ),
        (Features::HOVER, "hoverProvider", json!(true)),
        (
            Features::SIGNATURE_HELP,
            "signatureHelpProvider",
            json!({ "triggerCharacters": ["(", ","] }),
        ),
        (Features::DEFINITION, "definitionProvider", json!(true)),
        (Features::REFERENCES, "referencesProvider", json!(true)),
        (Features::HIGHLIGHT, "documentHighlightProvider", json!(true)),
        (Features::RENAME, "renameProvider", json!({ "prepareProvider": true })),
        (Features::FORMATTING, "documentFormattingProvider", json!(true)),
        (
            Features::RANGE_FORMATTING,
            "documentRangeFormattingProvider",
            json!(true),
        ),
        (Features::INLAY_HINTS, "inlayHintProvider", json!(true)),
    ];
    for (feature, key, value) in optional {
        if offered.contains(feature) {
            caps[key] = value;
        }
    }
    caps
}

/// The requests the workers answer.
fn is_known(method: &str) -> bool {
    matches!(
        method,
        "textDocument/completion"
            | "completionItem/resolve"
            | "textDocument/hover"
            | "textDocument/signatureHelp"
            | "textDocument/definition"
            | "textDocument/references"
            | "textDocument/documentHighlight"
            | "textDocument/prepareRename"
            | "textDocument/rename"
            | "textDocument/codeAction"
            | "textDocument/formatting"
            | "textDocument/rangeFormatting"
            | "textDocument/documentSymbol"
            | "workspace/symbol"
            | "textDocument/codeLens"
            | "codeLens/resolve"
            | "textDocument/semanticTokens/full"
            | "textDocument/semanticTokens/range"
            | "textDocument/foldingRange"
            | "textDocument/selectionRange"
            | "textDocument/inlayHint"
            | "workspace/executeCommand"
    )
}

fn new_entry(shared: &Shared, state: &State, document: &Document, previous: Option<Arc<Analysis>>) -> Entry {
    let connections = shared.catalogs.infos();
    let launch = shared.catalogs.launch.as_ref().map(|(info, _)| info);
    let context = context::resolve(&Inputs {
        text: &document.text,
        uri: &document.uri,
        language_id: &document.language_id,
        session: state.choices.get(&document.uri),
        launch,
        connections: &connections,
    });
    Entry {
        context: Arc::new(context),
        analysis: Arc::new(OnceLock::new()),
        previous,
    }
}

fn change(value: &Json) -> Option<Change> {
    let text = value.get("text")?.as_str()?.to_string();
    let range = value
        .get("range")
        .and_then(|range| Some((position(range.get("start")?)?, position(range.get("end")?)?)));
    Some(Change { range, text })
}

fn position(value: &Json) -> Option<Position> {
    Some(Position {
        line: u32::try_from(value.get("line")?.as_u64()?).ok()?,
        character: u32::try_from(value.get("character")?.as_u64()?).ok()?,
    })
}

fn str_at<'a>(value: &'a Json, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Json::as_str)
}

fn uri_of(params: &Json) -> Option<&str> {
    params.pointer("/textDocument/uri").and_then(Json::as_str)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn read(lock: &RwLock<State>) -> std::sync::RwLockReadGuard<'_, State> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write(lock: &RwLock<State>) -> std::sync::RwLockWriteGuard<'_, State> {
    lock.write().unwrap_or_else(|poisoned| poisoned.into_inner())
}
