//! The terminal interface.
//!
//! One loop, one channel. Key presses (from a small input thread) and
//! worker responses arrive on the same channel; the loop sleeps until one
//! does, updates `App`, and redraws. Only an open review checks local activity. An idle gridpnt
//! uses no CPU. (PERF-002, PERF-004)

mod app;
mod catalog;
mod editor;
mod grid;
pub mod keys;
mod nested;
mod text;
pub mod theme;

use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};

pub use app::App;
pub use theme::Theme;

use crate::backend::Backend;
use crate::remote;
use crate::review::ReviewStore;
use crate::worker::{Response, Worker};

enum Message {
    Input(Event),
    Worker(Response),
    /// SQL sent by `gridpnt send`.
    Remote(String),
}

/// Run the interface until the user quits.
/// `env` is the connection's environment label, if it has one.
pub fn run(
    backend: Box<dyn Backend>,
    env: Option<String>,
    write_enabled: bool,
    tls_unverified: bool,
    full_statements: bool,
    dialect: &'static crate::lsp::dialect::Dialect,
) -> io::Result<()> {
    let label = backend.label();
    let language = backend.query_language();
    let schema_catalog = backend.catalog_is_schema();
    let local_file = backend.catalog_stamp().is_some();
    let server_read_only_off = backend
        .cache_name()
        .and_then(|name| crate::cache::CatalogCache::for_connection(&name).server_read_only_off());
    let (sender, inbox) = mpsc::channel::<Message>();

    // The worker starts on the catalog's top level at once, so a database
    // that is slow to list (SQLite parses its whole schema first) does
    // that while the rest of the grid and the terminal are set up; the
    // app's own request for it is dropped below. (PERF-001)
    let worker = {
        let sender = sender.clone();
        Worker::spawn(backend, move |response| {
            let _ = sender.send(Message::Worker(response));
        })
    };
    worker.send(crate::worker::Request::Children {
        path: Vec::new(),
        refresh: false,
    });
    // A local file's listing may have come from the cache; read the file
    // again once the grid is drawn, so a change the stamp missed still
    // shows. A server is not asked again unprompted: that can cost money
    // or wake a warehouse, and `R` refreshes it.
    if local_file {
        worker.send(crate::worker::Request::Children {
            path: Vec::new(),
            refresh: true,
        });
    }

    let mut app = App::new(label.clone(), env)
        .with_theme_source(theme::load)
        .with_write_enabled(write_enabled)
        .with_tls_unverified(tls_unverified)
        .with_full_statements(full_statements)
        .with_language(language)
        .with_schema_catalog(schema_catalog)
        .with_dialect(dialect)
        .with_review_store(ReviewStore::default_location())
        .with_server_read_only_off(server_read_only_off)
        .with_audit(crate::audit::AuditLog::default_location());
    // The top level is already asked for, above.
    app.take_requests();

    // Accept statements from `gridpnt send`. If listening is not possible
    // gridpnt still works; only the editor hand-off is unavailable.
    let listener = {
        let sender = sender.clone();
        remote::listen_with_write(&label, write_enabled, language, move |sql| {
            let _ = sender.send(Message::Remote(sql));
        })
        .ok()
    };
    if listener.is_some() {
        app.help_title = format!("keys | --to {}", remote::target_id(std::process::id()));
    }

    // `init` switches the terminal to full-screen raw mode and makes sure
    // it is put back even if gridpnt panics.
    let mut terminal = ratatui::init();

    // The input thread reads one key at a time and waits for the loop's
    // go-ahead before the next, so while the person's editor has the
    // terminal nothing here takes its keys, and nothing polls.
    let (go, go_ahead) = mpsc::channel::<()>();
    thread::spawn(move || {
        while let Ok(input) = event::read() {
            if sender.send(Message::Input(input)).is_err() || go_ahead.recv().is_err() {
                break;
            }
        }
    });

    let outcome = main_loop(&mut terminal, &mut app, &worker, &inbox, &go);
    ratatui::restore();

    // Quitting must not leave a read running behind: on a server it costs
    // money, and DuckDB's own process would keep a CPU busy. A write that was
    // confirmed is left to finish.
    if app.read_in_progress() {
        worker.cancel();
        wait_until_stopped(&inbox);
    }
    outcome
}

/// Wait briefly for the cancelled query to stop before gridpnt exits.
fn wait_until_stopped(inbox: &Receiver<Message>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Ok(message) = inbox.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if matches!(message, Message::Worker(Response::Ran { .. })) {
            return;
        }
    }
}

fn main_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    worker: &Worker,
    inbox: &Receiver<Message>,
    go: &Sender<()>,
) -> io::Result<()> {
    let interval = std::time::Duration::from_secs(1);
    let mut tick = std::time::Instant::now();
    loop {
        for request in app.take_requests() {
            worker.send(request);
        }
        if app.take_cancel() {
            worker.cancel();
        }
        if let Some(copied) = app.take_clipboard() {
            copy_to_clipboard(&copied)?;
        }
        if app.quit {
            return Ok(());
        }
        if app.take_redraw() {
            terminal.clear()?;
        }
        terminal.draw(|frame| app.draw(frame))?;

        // Sleep until something happens, then handle everything that has
        // queued up before drawing once.
        let first = if app.view() == 1 {
            loop {
                if tick.elapsed() >= interval {
                    tick = std::time::Instant::now();
                    if app.follow_review() {
                        terminal.draw(|frame| app.draw(frame))?;
                    }
                    if app.view() != 1 {
                        break inbox.recv().ok();
                    }
                }
                match inbox.recv_timeout(interval.saturating_sub(tick.elapsed())) {
                    Ok(m) => break Some(m),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break None,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        } else {
            inbox.recv().ok()
        };
        let Some(first) = first else { return Ok(()) };
        for message in std::iter::once(first).chain(inbox.try_iter()) {
            match message {
                // Windows reports key releases too; only presses count.
                Message::Input(event) => {
                    if let Event::Key(key) = event
                        && key.kind == KeyEventKind::Press
                    {
                        app.on_key(key);
                    }
                    // Anything else, such as a resize, just needs the redraw.
                    if let Some(text) = app.take_edit_request() {
                        ratatui::restore();
                        let outcome = editor::edit(&text);
                        *terminal = ratatui::init();
                        terminal.clear()?;
                        app.on_edited(outcome);
                    }
                    let _ = go.send(());
                }
                Message::Worker(response) => app.on_response(response),
                Message::Remote(sql) => app.on_remote(sql),
            }
        }
    }
}

/// Ask the terminal to put `content` on the system clipboard, using the
/// OSC 52 escape sequence. It travels through SSH, which a local clipboard
/// tool could not. Inside tmux it needs `set -g set-clipboard on`.
fn copy_to_clipboard(content: &str) -> io::Result<()> {
    let in_tmux = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
    let mut out = io::stdout();
    out.write_all(text::osc52(content, in_tmux).as_bytes())?;
    out.flush()
}
