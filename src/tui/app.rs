//! Everything the interface knows, and how keys change it.
//!
//! `App` never touches the terminal or a database. Keys and worker
//! responses go in; requests for the worker and text for the clipboard
//! come out through the `take_*` methods. That keeps it easy to test.
//!
//! Keys are fixed and not configurable. (NAV-004)

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};

use super::catalog::Catalog;
use super::grid::Grid;
use super::keys::{self, Command, Lookup, Pane, Stroke};
use super::nested;
use super::text;
use super::theme::Theme;
#[cfg(not(target_family = "wasm"))]
use crate::audit::{self, AuditEntry, AuditLog};
#[cfg(not(target_family = "wasm"))]
use crate::backend::ResultSet;
use crate::erd::Diagram;
use crate::export::{self, Format};
use crate::guard::{self, QueryLanguage};
use crate::review::{ProposalStatus, ReviewItem, ReviewSource, ReviewStore};
use crate::worker::{Request, Response};

/// The terminal's clipboard takes a limited amount of text.
const MAX_YANK_BYTES: usize = 70_000;
/// The most text the whole-cell view will lay out.
const MAX_INSPECT_CHARS: usize = 200_000;
/// Ends a status line message too long to fit, saying how to read the rest.
const CUT_HINT: &str = " g< shows all";

/// The grid's numbered views (IFACE-021): the data, whose two panes, the
/// catalog and the result, sit side by side and are moved between with
/// `Tab`; and the review queue.
const VIEWS: [&str; 2] = ["data", "review"];

/// Where the colours come from: the theme, and what is wrong with
/// `colors.ini` if anything.
pub type ThemeSource = fn() -> (Theme, Option<String>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Catalog,
    Grid,
}

/// The line being typed at the bottom of the screen.
struct Prompt {
    kind: PromptKind,
    line: String,
    /// Where the cursor was when a search began, to return to on Esc.
    origin: (usize, usize),
    /// Active grid filter before `f` was opened, restored on Esc.
    prev_filter: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PromptKind {
    /// `:` — SQL to run.
    Query,
    /// `/` — text to find in the focused pane.
    Search,
    /// `f` — live in-memory filter on the result grid.
    Filter,
}

/// Something drawn over the panes until dismissed.
enum Overlay {
    /// The keys of the pane `?` was pressed in, over what was open then.
    Help {
        pane: Pane,
        content: String,
        scroll: u16,
        under: Option<Box<Overlay>>,
    },
    /// A whole cell or message, scrolled down by `scroll` lines.
    Text {
        title: &'static str,
        content: String,
        scroll: u16,
    },
    /// Typed confirmation for a single write or DDL statement in write-enabled
    /// mode. (SAFE-006)
    ConfirmWrite {
        sql: String,
        kind_label: &'static str,
        missing_where: bool,
        expected: String,
        typed: String,
        proposal_id: Option<String>,
    },
    /// Agent-proposed and agent-run statements for this connection. (AGENT-007)
    Review { items: Vec<ReviewItem>, cursor: usize },
}

pub struct App {
    /// Connection name shown in the status line.
    label: String,
    /// Why the server's own read-only mode is not in force, when it is not:
    /// the footer says so beside the READ-ONLY badge. (SAFE-004)
    server_read_only_off: Option<String>,
    /// Certificate checks are off for this connection.
    tls_unverified: bool,
    /// The footer has said that browsing this connection reads billed
    /// documents; it says so once (SAFE-008).
    billed_browsing_noted: bool,
    /// Keep whole statements in the audit log (`audit_statements = full`).
    full_statements: bool,
    /// Environment label such as `prod`, always shown. (SAFE-007)
    env: Option<String>,
    /// True only when `write = on` was explicitly enabled in `connections.ini`.
    write_enabled: bool,
    /// Which classifier checks queries typed at `:`. (D-032)
    language: QueryLanguage,
    /// The connection's dialect, which the audit log reads statements in;
    /// by its query language when not set.
    #[cfg(not(target_family = "wasm"))]
    dialect: Option<&'static crate::lsp::dialect::Dialect>,
    review_store: ReviewStore,
    review_stamp: [Option<(std::time::SystemTime, u64)>; 2],
    live: String,
    /// Where the statements this grid runs are recorded (IFACE-020).
    #[cfg(not(target_family = "wasm"))]
    audit: AuditLog,
    /// The statement running now, to record when it finishes; `None` for
    /// browsing, such as a table's preview, which is not recorded.
    logged: Option<String>,
    theme: Theme,
    focus: Focus,
    catalog: Catalog,
    grid: Grid,
    prompt: Option<Prompt>,
    overlay: Option<Overlay>,
    /// Includes the target ID when the editor listener is available.
    pub(super) help_title: String,
    /// The last search, repeated by `n` and `N`.
    last_search: Option<String>,
    /// Latest note for the status line, and whether it is an error.
    message: Option<(String, bool)>,
    /// True while the worker is running a query.
    running: bool,
    /// Whether that query is a confirmed write rather than a read.
    running_write: bool,
    /// Whether focus should move to the result when the query finishes.
    focus_result: bool,
    /// Digits typed before a motion, as in `5j`.
    count: String,
    /// Keys typed so far of a longer binding, such as the `g` of `gg`.
    pending: Vec<Stroke>,
    /// Width and height of the text in the open overlay, or of the review
    /// queue's list, from the last draw.
    overlay_size: (u16, u16),
    requests: Vec<Request>,
    /// The count typed before `g`, for `12gg` and `3gt`.
    g_count: Option<usize>,
    /// `Ctrl-l` asked for the screen to be drawn afresh.
    redraw: bool,
    /// Where the colours come from, to read again on `Ctrl-l`.
    theme_source: Option<ThemeSource>,
    /// A statement to open in the person's editor (`Ctrl-e` at `:`).
    edit_request: Option<String>,
    cancel_requested: bool,
    clipboard: Option<String>,
    pub quit: bool,
}

impl App {
    pub fn new(label: String, env: Option<String>) -> Self {
        Self::with_theme(label, env, Theme::default())
    }

    pub fn with_theme(label: String, env: Option<String>, theme: Theme) -> Self {
        App {
            label,
            env,
            write_enabled: false,
            language: QueryLanguage::Sql,
            #[cfg(not(target_family = "wasm"))]
            dialect: None,
            review_store: ReviewStore::disabled(),
            review_stamp: [None, None],
            live: String::new(),
            #[cfg(not(target_family = "wasm"))]
            audit: AuditLog::disabled(),
            logged: None,
            theme,
            focus: Focus::Catalog,
            catalog: Catalog::default(),
            grid: Grid::default(),
            prompt: None,
            overlay: None,
            help_title: "keys".into(),
            last_search: None,
            message: None,
            running: false,
            running_write: false,
            focus_result: false,
            count: String::new(),
            pending: Vec::new(),
            overlay_size: (0, 0),
            // Ask for the top level of the catalog straight away.
            requests: vec![Request::Children {
                path: Vec::new(),
                refresh: false,
            }],
            g_count: None,
            redraw: false,
            theme_source: None,
            edit_request: None,
            cancel_requested: false,
            clipboard: None,
            quit: false,
            server_read_only_off: None,
            tls_unverified: false,
            billed_browsing_noted: false,
            full_statements: false,
        }
    }

    /// Show from the start that the server's read-only mode was found not
    /// in force on this connection before. (SAFE-004)
    /// The person turned certificate checks off for this connection
    /// (`trust_server_certificate = on`); the footer says so.
    /// The person keeps whole statements in the audit log.
    pub fn with_full_statements(mut self, full: bool) -> Self {
        self.full_statements = full;
        self
    }

    pub fn with_tls_unverified(mut self, unverified: bool) -> Self {
        self.tls_unverified = unverified;
        self
    }

    pub fn with_server_read_only_off(mut self, reason: Option<String>) -> Self {
        self.server_read_only_off = reason;
        self
    }

    pub fn with_write_enabled(mut self, enabled: bool) -> Self {
        self.write_enabled = enabled;
        self
    }

    /// The query language of the connection, so `:` checks the right rules.
    pub fn with_language(mut self, language: QueryLanguage) -> Self {
        self.language = language;
        self
    }

    /// Whether the connection's catalog is a declared schema, whose names
    /// the audit log may keep as known fields (AGENT-006).
    pub fn with_schema_catalog(mut self, schema: bool) -> Self {
        self.catalog.set_schema(schema);
        self
    }

    /// The connection's dialect, so the audit log reads its literals the
    /// way the database does (AGENT-006).
    #[cfg(not(target_family = "wasm"))]
    pub fn with_dialect(mut self, dialect: &'static crate::lsp::dialect::Dialect) -> Self {
        self.dialect = Some(dialect);
        self
    }

    /// Record each statement this grid runs in `audit`.
    #[cfg(not(target_family = "wasm"))]
    pub fn with_audit(mut self, audit: AuditLog) -> Self {
        self.audit = audit;
        self
    }

    pub fn with_review_store(mut self, store: ReviewStore) -> Self {
        self.review_store = store;
        self
    }

    /// Read the colours from `source`, now and again on `Ctrl-l`; a problem
    /// with them shows in the footer and the default colours are used.
    pub fn with_theme_source(mut self, source: ThemeSource) -> Self {
        let (theme, problem) = source();
        self.theme = theme;
        self.theme_source = Some(source);
        if let Some(problem) = problem {
            self.message = Some((problem, true));
        }
        self
    }

    /// Whether `Ctrl-l` asked for a fresh screen since the last call.
    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.redraw)
    }

    /// A statement to open in the person's editor, if one was asked for.
    pub fn take_edit_request(&mut self) -> Option<String> {
        self.edit_request.take()
    }

    /// What the editor gave back: the statement, put back at the `:`
    /// prompt to run with Enter, or why nothing came back.
    pub fn on_edited(&mut self, outcome: Result<String, String>) {
        match outcome {
            Ok(text) => {
                let text = text.trim_end().to_string();
                match &mut self.prompt {
                    Some(prompt) => prompt.line = text,
                    None => {
                        self.prompt = Some(Prompt {
                            kind: PromptKind::Query,
                            line: text,
                            origin: self.position(),
                            prev_filter: self.grid.filter().to_string(),
                        })
                    }
                }
            }
            Err(why) => self.message = Some((why, true)),
        }
    }

    /// The view on screen: 0 the data, 1 the review queue.
    pub fn view(&self) -> usize {
        let review = match &self.overlay {
            Some(Overlay::Review { .. }) => true,
            Some(Overlay::Help { under: Some(under), .. }) => matches!(**under, Overlay::Review { .. }),
            _ => false,
        };
        usize::from(review)
    }

    /// The pane that has focus in the data view, which it keeps while the
    /// review queue is open.
    pub fn pane(&self) -> &'static str {
        match self.focus {
            Focus::Catalog => "catalog",
            Focus::Grid => "result",
        }
    }

    /// The cursor of the focused pane as (row, column), counted from 0.
    /// The status line says the same, but a prompt hides it.
    pub fn cursor(&self) -> (usize, usize) {
        self.position()
    }

    fn switch_view(&mut self, view: usize) {
        match view {
            // Back to the data view, with the pane that last had focus.
            0 if self.view() == 1 => self.overlay = None,
            1 if self.view() == 0 => self.open_review(),
            _ => {}
        }
    }

    /// `Ctrl-l`: draw afresh, and read again what gridpnt keeps on this
    /// machine: the colours and, when it is open, the review queue. Reading
    /// the database again is `R`, its own key (IFACE-030).
    fn refresh_local(&mut self) {
        self.redraw = true;
        if let Some(source) = self.theme_source {
            let (theme, problem) = source();
            self.theme = theme;
            if let Some(problem) = problem {
                self.message = Some((problem, true));
            }
        }
        if self.view() == 1 {
            self.open_review();
        }
    }

    /// Requests queued since the last call, for the worker.
    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    /// Whether the user asked to cancel since the last call.
    pub fn take_cancel(&mut self) -> bool {
        std::mem::take(&mut self.cancel_requested)
    }

    /// Text the user copied since the last call, for the clipboard.
    pub fn take_clipboard(&mut self) -> Option<String> {
        self.clipboard.take()
    }

    pub fn on_response(&mut self, response: Response) {
        match response {
            Response::Children { path, result, billed } => match result {
                Ok(nodes) => {
                    self.catalog.insert_children(&path, nodes);
                    if let Some(reason) = billed
                        && !self.billed_browsing_noted
                    {
                        self.billed_browsing_noted = true;
                        self.message = Some((
                            format!("browsing reads billed documents to learn fields: {reason}"),
                            false,
                        ));
                    }
                }
                Err(error) => self.message = Some((error, true)),
            },
            Response::Skeleton { result } => match result {
                Ok(sql) => self.yank(sql),
                Err(error) => self.message = Some((error, true)),
            },
            Response::Erd { result } => {
                self.running = false;
                match result {
                    Ok(diagram) => self.yank_erd(diagram),
                    Err(error) => self.message = Some((error, true)),
                }
            }
            Response::Ran {
                result,
                elapsed,
                server_read_only_off,
            } => {
                self.running = false;
                self.server_read_only_off = server_read_only_off;
                #[cfg(not(target_family = "wasm"))]
                self.record(&result, elapsed);
                match result {
                    Ok(rows) => {
                        self.grid.set_result(rows, elapsed);
                        self.message = None;
                        if self.focus_result {
                            self.focus = Focus::Grid;
                        }
                    }
                    // The previous result stays on screen after an error.
                    Err(error) => self.message = Some((error, true)),
                }
            }
            Response::Exported { path, result } => match result {
                Ok(rows) => {
                    self.message = Some((format!("exported {rows} rows to {}", path.display()), false));
                }
                Err(error) => self.message = Some((error, true)),
            },
        }
    }

    /// Record the statement that just finished, if it was one the person
    /// ran rather than browsing: its class, row count and outcome, never a
    /// cell value or the database's error text.
    #[cfg(not(target_family = "wasm"))]
    fn record(&mut self, result: &Result<ResultSet, String>, elapsed: std::time::Duration) {
        let Some(statement) = self.logged.take() else {
            return;
        };
        let kind = guard::classify_in(self.language, &statement).kind;
        let entry = AuditEntry {
            time: audit::now_utc(),
            actor: "tui".into(),
            connection: self.label.clone(),
            tool: if self.running_write { "write" } else { "query" },
            statement: if self.full_statements {
                statement
            } else {
                let dialect = self
                    .dialect
                    .unwrap_or_else(|| crate::lsp::dialect::for_language(self.language));
                audit::without_literals_knowing(dialect, &statement, &|collection| self.catalog.names_under(collection))
            },
            classification: audit::kind_name(kind),
            row_count: result.as_ref().ok().map(|rows| rows.rows.len()),
            truncated: result.as_ref().is_ok_and(|rows| rows.truncated),
            elapsed_ms: elapsed.as_millis(),
            outcome: if result.is_ok() { "ok" } else { "error" },
            error: None,
        };
        let _ = self.audit.append(&entry);
    }

    /// SQL sent from another program on this machine, such as an editor.
    /// It is treated exactly like SQL typed at the prompt (writes still require
    /// typed human confirmation in the TUI).
    pub fn on_remote(&mut self, sql: String) {
        self.submit_sql(sql, None);
    }

    /// Where the next key goes: the pane with focus, or what is open over it.
    pub fn focused_pane(&self) -> Pane {
        if self.prompt.is_some() {
            return Pane::Prompt;
        }
        match &self.overlay {
            Some(Overlay::Help { .. }) => Pane::Help,
            Some(Overlay::Text { .. }) => Pane::Cell,
            Some(Overlay::ConfirmWrite { .. }) => Pane::Confirm,
            Some(Overlay::Review { .. }) => Pane::Review,
            None => match self.focus {
                Focus::Catalog => Pane::Catalog,
                Focus::Grid => Pane::Result,
            },
        }
    }

    /// Every key is looked up in the one key table, which the `?`
    /// overlay is written from. (NAV-001, NAV-005)
    pub fn on_key(&mut self, key: KeyEvent) {
        let stroke = Stroke::of(key);
        let pane = self.focused_pane();
        match pane {
            Pane::Prompt => return self.on_prompt_key(stroke),
            Pane::Confirm => return self.on_confirm_key(stroke),
            _ => {}
        }
        // Digits build up a count. A leading 0 is not a count; in the grid
        // it means "first column".
        if self.pending.is_empty()
            && !stroke.ctrl
            && let KeyCode::Char(digit @ '0'..='9') = stroke.code
            && (digit != '0' || !self.count.is_empty())
        {
            if self.count.len() < 20 {
                self.count.push(digit);
            }
            return;
        }
        self.pending.push(stroke);
        let command = match keys::lookup(pane, &self.pending) {
            Lookup::Prefix => {
                // The count typed before `g`, for `12gg` and `2gt`.
                if self.pending.len() == 1 {
                    self.g_count = self.take_count();
                }
                return;
            }
            Lookup::Nothing => {
                self.pending.clear();
                self.count.clear();
                self.g_count = None;
                // Any key the keys overlay does not take closes it.
                if pane == Pane::Help {
                    self.close_overlay();
                }
                return;
            }
            Lookup::Command(command) => command,
        };
        let count = if self.pending.len() > 1 {
            self.g_count.take()
        } else {
            self.take_count()
        };
        self.pending.clear();
        self.perform(pane, command, count);
    }

    /// The count typed so far, if any, and start afresh.
    fn take_count(&mut self) -> Option<usize> {
        let raw = std::mem::take(&mut self.count);
        (!raw.is_empty()).then(|| raw.parse::<usize>().unwrap_or(usize::MAX))
    }

    /// Do what `command` does in `pane`, `count` times where that means
    /// something.
    fn perform(&mut self, pane: Pane, command: Command, count: Option<usize>) {
        let times = count.unwrap_or(1).min(isize::MAX as usize) as isize;
        match command {
            Command::Down => self.move_rows(pane, times),
            Command::Up => self.move_rows(pane, times.saturating_neg()),
            Command::HalfDown => self.move_rows(pane, times.saturating_mul(self.half_page(pane))),
            Command::HalfUp => self.move_rows(pane, times.saturating_mul(self.half_page(pane)).saturating_neg()),
            // `12gg` goes to line 12, as `12G` does.
            Command::Top => self.move_to_row(pane, count.map_or(0, |n| n.saturating_sub(1))),
            Command::Bottom => self.move_to_row(pane, count.map_or(usize::MAX, |n| n.saturating_sub(1))),
            Command::Quit => self.quit = true,
            // Ctrl-c stops what is running, and otherwise quits (IFACE-031).
            Command::CancelOrQuit if self.running => self.cancel_requested = true,
            Command::CancelOrQuit => self.quit = true,
            Command::Refresh => self.refresh_local(),
            Command::Help => self.open_help(pane),
            Command::QueryPrompt => self.open_prompt(PromptKind::Query),
            Command::SearchPrompt => self.open_prompt(PromptKind::Search),
            Command::NextMatch => self.repeat_search(true),
            Command::PrevMatch => self.repeat_search(false),
            Command::OtherPane => self.toggle_focus(),
            Command::CatalogPane => self.focus = Focus::Catalog,
            Command::ResultPane => self.focus = Focus::Grid,
            Command::NextView => self.change_view(true, count),
            Command::PrevView => self.change_view(false, count),
            Command::OpenReview => self.open_review(),
            Command::StatusNote => self.show_status_note(),
            Command::Close => self.close_overlay(),
            Command::Copy => self.copy(pane),
            Command::Reload if pane == Pane::Review => {
                self.open_review();
                self.message = Some(("agent review queue reloaded".into(), false));
            }
            Command::Run | Command::Edit | Command::Reject => self.on_review_command(command),
            _ if pane == Pane::Catalog => self.on_catalog_command(command),
            _ if pane == Pane::Result => self.on_grid_command(command, times),
            _ => {}
        }
    }

    /// `gt`, `gT` and `2gt` move between the views from any of them.
    fn change_view(&mut self, forward: bool, count: Option<usize>) {
        let view = match (forward, count) {
            (true, Some(n)) if (1..=VIEWS.len()).contains(&n) => n - 1,
            (true, Some(_)) => {
                self.message = Some((format!("there are {} views", VIEWS.len()), true));
                return;
            }
            (true, None) => (self.view() + 1) % VIEWS.len(),
            (false, _) => (self.view() + VIEWS.len() - 1) % VIEWS.len(),
        };
        self.switch_view(view);
    }

    /// Show the keys of `pane` over whatever is open, which comes back when
    /// they are closed.
    fn open_help(&mut self, pane: Pane) {
        let under = self.overlay.take().map(Box::new);
        self.overlay = Some(Overlay::Help {
            pane,
            content: keys::help(pane),
            scroll: 0,
            under,
        });
    }

    fn close_overlay(&mut self) {
        self.overlay = match self.overlay.take() {
            Some(Overlay::Help { under, .. }) => under.map(|under| *under),
            _ => None,
        };
    }

    /// `y`: copy what the cursor is on.
    fn copy(&mut self, pane: Pane) {
        let copied = match (pane, &self.overlay) {
            (Pane::Catalog, _) => self.catalog.current_name(),
            (Pane::Result, _) => match self.grid.selected_block() {
                Some(block) => {
                    self.grid.clear_selection();
                    Some(block)
                }
                None => self.grid.current_cell(),
            },
            (Pane::Review, Some(Overlay::Review { items, cursor })) => {
                items.get(*cursor).map(|item| item.statement.clone())
            }
            (Pane::Cell, Some(Overlay::Text { content, .. })) => Some(content.clone()),
            _ => None,
        };
        if let Some(copied) = copied {
            self.yank(copied);
        }
    }

    fn on_catalog_command(&mut self, command: Command) {
        match command {
            Command::Open => {
                if let Some(path) = self.catalog.open() {
                    self.requests.push(Request::Children { path, refresh: false });
                }
            }
            Command::Shut => self.catalog.close(),
            Command::Reload => {
                if let Some(path) = self.catalog.refresh_target() {
                    self.requests.push(Request::Children { path, refresh: true });
                }
            }
            Command::CopyMore => {
                if let Some(path) = self.catalog.current_relation() {
                    self.requests.push(Request::Skeleton { path });
                }
            }
            // A schema's diagram describes each of its tables, so it runs
            // like a query: one at a time, and Ctrl-c stops it.
            Command::Erd => {
                if let Some(scope) = self.catalog.erd_scope() {
                    self.start_query(Request::Erd { scope }, false);
                }
            }
            Command::Preview => {
                if let Some(path) = self.catalog.current_relation() {
                    // Focus stays here so several tables can be previewed
                    // one after another.
                    self.start_query(Request::Preview { path }, false);
                }
            }
            _ => {}
        }
    }

    fn on_grid_command(&mut self, command: Command, times: isize) {
        match command {
            Command::ColRight => self.grid.move_cols(times),
            Command::ColLeft => self.grid.move_cols(times.saturating_neg()),
            Command::FirstCol => self.grid.move_to_col(0),
            Command::LastCol => self.grid.move_to_col(usize::MAX),
            Command::Sort => {
                if let Some(msg) = self.grid.toggle_sort() {
                    self.message = Some((msg, false));
                }
            }
            Command::Filter => {
                if self.grid.has_result() {
                    self.open_prompt(PromptKind::Filter);
                } else {
                    self.message = Some(("nothing to filter yet; run a query first".into(), true));
                }
            }
            Command::ClearFilter => {
                if self.grid.clear_filter() {
                    self.message = Some(("filter cleared".into(), false));
                }
            }
            Command::Select => {
                self.message = Some(if self.grid.toggle_selection() {
                    ("selecting: move to grow it, y copies it, v or Esc stops".into(), false)
                } else {
                    ("selection ended".into(), false)
                });
            }
            Command::EndSelection => {
                if self.grid.clear_selection() {
                    self.message = Some(("selection ended".into(), false));
                }
            }
            Command::CopyColumnName => {
                if let Some(name) = self.grid.current_column_name() {
                    self.yank(name);
                }
            }
            Command::CopyMore => {
                if let Some(row) = self.grid.current_row() {
                    self.yank(row);
                }
            }
            // Nested values are laid out one element to a line. (GRID-002)
            Command::Inspect => {
                if let Some(cell) = self.grid.current_cell() {
                    let laid_out = nested::lay_out(&cell);
                    let content = text::clean_lines(laid_out.as_deref().unwrap_or(&cell), MAX_INSPECT_CHARS);
                    self.overlay = Some(Overlay::Text {
                        title: "cell",
                        content,
                        scroll: 0,
                    });
                }
            }
            _ => {}
        }
    }

    /// Run, edit or reject the review queue's item under the cursor.
    fn on_review_command(&mut self, command: Command) {
        let Some(Overlay::Review { items, cursor }) = &self.overlay else {
            return;
        };
        let Some(item) = items.get(*cursor) else { return };
        let sql = item.statement.clone();
        let proposal_id = item.pending_proposal_id().map(str::to_string);
        match command {
            Command::Run => {
                self.overlay = None;
                self.submit_sql(sql, proposal_id);
            }
            Command::Edit => match flatten_for_prompt(&sql) {
                Ok(line) => {
                    self.overlay = None;
                    self.prompt = Some(Prompt {
                        kind: PromptKind::Query,
                        line,
                        origin: self.position(),
                        prev_filter: self.grid.filter().to_string(),
                    });
                }
                Err(reason) => self.message = Some((reason.into(), true)),
            },
            Command::Reject => match proposal_id {
                Some(id) => {
                    let _ = self.review_store.set_status(&id, ProposalStatus::Rejected);
                    self.open_review();
                    self.message = Some(("proposal rejected".into(), false));
                }
                None => self.message = Some(("only pending proposals can be rejected".into(), false)),
            },
            _ => {}
        }
    }

    /// A write waiting for its typed confirmation keeps every key.
    fn on_confirm_key(&mut self, stroke: Stroke) {
        let Some(Overlay::ConfirmWrite {
            sql,
            expected,
            typed,
            proposal_id,
            ..
        }) = &mut self.overlay
        else {
            return;
        };
        match keys::lookup(Pane::Confirm, &[stroke]) {
            Lookup::Command(Command::Leave) => {
                self.overlay = None;
                self.message = Some(("write cancelled".into(), false));
            }
            Lookup::Command(Command::Backspace) => {
                typed.pop();
            }
            Lookup::Command(Command::Clear) => typed.clear(),
            Lookup::Command(Command::Submit) if typed.trim() == expected.as_str() => {
                let (sql, proposal_id) = (sql.clone(), proposal_id.take());
                self.overlay = None;
                if let Some(id) = proposal_id {
                    let _ = self.review_store.set_status(&id, ProposalStatus::Executed);
                }
                self.start_query(Request::RunWrite { sql }, true);
            }
            Lookup::Command(Command::Submit) => {
                let why = format!("type \"{expected}\" to confirm, or press Esc to cancel");
                self.message = Some((why, true));
            }
            Lookup::Command(_) | Lookup::Prefix => {}
            Lookup::Nothing => {
                if let Stroke {
                    code: KeyCode::Char(c),
                    ctrl: false,
                } = stroke
                {
                    typed.push(c);
                }
            }
        }
    }
    pub(crate) fn follow_review(&mut self) -> bool {
        let Some(Overlay::Review { items, cursor }) = &mut self.overlay else {
            return false;
        };
        let live = self.review_store.running(&self.label);
        let changed = live != self.live;
        self.live = live;
        let stamp = self.review_store.stamp();
        if stamp == self.review_stamp {
            return changed;
        }
        let newer = self.review_store.load_for_connection(&self.label, 100);
        // Never retarget Enter or reject if a selected statement disappears.
        if let Some(selected) = items.get(*cursor) {
            let Some(i) = newer.iter().position(|r| r == selected) else {
                self.overlay = None;
                self.message = Some(("selection changed, reopen agent review".into(), false));
                return true;
            };
            *cursor = i;
        }
        *items = newer;
        self.review_stamp = stamp;
        true
    }
    fn open_review(&mut self) {
        self.live = self.review_store.running(&self.label);
        self.review_stamp = self.review_store.stamp();
        let items = self.review_store.load_for_connection(&self.label, 100);
        self.overlay = Some(Overlay::Review { items, cursor: 0 });
    }

    fn open_prompt(&mut self, kind: PromptKind) {
        let prev_filter = self.grid.filter().to_string();
        let line = if kind == PromptKind::Filter {
            prev_filter.clone()
        } else {
            String::new()
        };
        self.prompt = Some(Prompt {
            kind,
            line,
            origin: self.position(),
            prev_filter,
        });
    }

    fn on_prompt_key(&mut self, stroke: Stroke) {
        let Some(prompt) = &mut self.prompt else { return };
        let line = &mut prompt.line;
        let mut leaving = false;

        match keys::lookup(Pane::Prompt, &[stroke]) {
            Lookup::Command(Command::Submit) => {
                self.finish_prompt();
                return;
            }
            Lookup::Command(Command::Leave) => leaving = true,
            // Backspace on an empty line leaves the prompt, as in vim.
            Lookup::Command(Command::Backspace) if line.is_empty() => leaving = true,
            Lookup::Command(Command::Backspace) => {
                line.pop();
            }
            Lookup::Command(Command::Clear) => line.clear(),
            // A long statement is edited in the person's own editor.
            Lookup::Command(Command::Editor) if prompt.kind == PromptKind::Query => {
                self.edit_request = Some(line.clone());
                return;
            }
            Lookup::Command(Command::DeleteWord) => {
                // Delete back to the start of the previous word. Use the
                // whitespace character's UTF-8 length so multi-byte spaces
                // (e.g. NBSP, ideographic space) never split a codepoint.
                let kept = line
                    .trim_end()
                    .char_indices()
                    .rev()
                    .find(|(_, c)| c.is_whitespace())
                    .map_or(0, |(i, c)| i + c.len_utf8());
                line.truncate(kept);
            }
            Lookup::Nothing => match stroke {
                Stroke {
                    code: KeyCode::Char(c),
                    ctrl: false,
                } => line.push(c),
                _ => return,
            },
            Lookup::Command(_) | Lookup::Prefix => return,
        }
        let (kind, origin, prev_filter, pattern) = (
            prompt.kind,
            prompt.origin,
            prompt.prev_filter.clone(),
            prompt.line.clone(),
        );

        // A search moves the cursor as you type, always starting from
        // where the cursor was when `/` was pressed. Leaving puts it back.
        if kind == PromptKind::Search {
            self.set_position(origin);
            if !leaving && !pattern.is_empty() {
                self.find(&pattern, true, true);
            }
        } else if kind == PromptKind::Filter {
            if leaving {
                self.grid.set_filter(&prev_filter);
                self.set_position(origin);
            } else {
                self.grid.set_filter(&pattern);
            }
        }
        if leaving {
            self.prompt = None;
        }
    }

    fn finish_prompt(&mut self) {
        let Some(prompt) = self.prompt.take() else { return };
        if prompt.kind == PromptKind::Filter {
            self.grid.set_filter(&prompt.line);
            if prompt.line.is_empty() && !prompt.prev_filter.is_empty() {
                self.message = Some(("filter cleared".into(), false));
            } else {
                self.message = None;
            }
            return;
        }
        if prompt.line.trim().is_empty() {
            return;
        }
        match prompt.kind {
            PromptKind::Query => self.run_command(prompt.line),
            PromptKind::Search => {
                self.set_position(prompt.origin);
                if !self.find(&prompt.line, true, true) {
                    self.message = Some((format!("not found: {}", prompt.line), true));
                }
                self.last_search = Some(prompt.line);
            }
            PromptKind::Filter => {}
        }
    }

    /// Handle one line submitted at the `:` prompt: `:w FILE` exports the
    /// current result, and anything else is run as SQL.
    fn run_command(&mut self, line: String) {
        let trimmed = line.trim();
        if trimmed == "w" || trimmed == "write" {
            self.message = Some(("usage: :w FILE (.csv, .json, or .md)".into(), true));
            return;
        }
        if let Some(rest) = trimmed.strip_prefix("w ").or_else(|| trimmed.strip_prefix("write ")) {
            self.start_export(rest.trim());
            return;
        }
        self.submit_sql(line, None);
    }

    /// Route SQL from `:`, `gridpnt send`, or the Agent Review queue through the
    /// guard. Reads execute immediately; in write-enabled mode, single-statement
    /// writes/DDL open the `SAFE-006` typed confirmation dialog.
    fn submit_sql(&mut self, sql: String, proposal_id: Option<String>) {
        if !self.write_enabled {
            let verdict = guard::classify_in(self.language, &sql);
            if verdict.allowed_read_only()
                && let Some(id) = proposal_id
            {
                let _ = self.review_store.set_status(&id, ProposalStatus::Executed);
            }
            self.start_query(Request::Run { sql }, true);
            return;
        }

        let verdict = guard::classify_in(self.language, &sql);
        if verdict.allowed_read_only() {
            if let Some(id) = proposal_id {
                let _ = self.review_store.set_status(&id, ProposalStatus::Executed);
            }
            self.start_query(Request::Run { sql }, true);
        } else if verdict.is_confirmed_write() {
            if self.running {
                self.message = Some(("a query is already running (Ctrl-c cancels it)".into(), true));
                return;
            }
            let kind_label = match verdict.kind {
                guard::Kind::Ddl => "DDL",
                _ => "WRITE",
            };
            let expected = if verdict.missing_where {
                format!("{} ALL ROWS", self.label)
            } else {
                self.label.clone()
            };
            self.overlay = Some(Overlay::ConfirmWrite {
                sql,
                kind_label,
                missing_where: verdict.missing_where,
                expected,
                typed: String::new(),
                proposal_id,
            });
            self.message = None;
        } else {
            self.message = Some((format!("refused: {}", verdict.reason), true));
        }
    }

    fn start_export(&mut self, raw_path: &str) {
        let unquoted = raw_path
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| raw_path.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(raw_path);
        if unquoted.is_empty() {
            self.message = Some(("usage: :w FILE (.csv, .json, or .md)".into(), true));
            return;
        }
        let path = export::expand_path(unquoted);
        let Some(format) = Format::from_path(&path) else {
            self.message = Some(("unknown export format; use .csv, .json, or .md".into(), true));
            return;
        };
        let Some(result) = self.grid.visible_result() else {
            self.message = Some(("nothing to export yet; run a query first".into(), true));
            return;
        };
        self.message = Some((format!("exporting to {}…", path.display()), false));
        self.requests.push(Request::Export { path, format, result });
    }

    fn repeat_search(&mut self, forward: bool) {
        let Some(pattern) = self.last_search.clone() else {
            self.message = Some(("nothing to search for yet; press /".into(), false));
            return;
        };
        if !self.find(&pattern, forward, false) {
            self.message = Some((format!("not found: {pattern}"), true));
        }
    }

    /// Search the focused pane and move its cursor to the match.
    fn find(&mut self, pattern: &str, forward: bool, include_current: bool) -> bool {
        match self.focus {
            Focus::Catalog => match self.catalog.find(pattern, forward, include_current) {
                Some(index) => {
                    self.catalog.move_to(index);
                    true
                }
                None => false,
            },
            Focus::Grid => self.grid.find(pattern, forward, include_current),
        }
    }

    /// The cursor of the focused pane as (row, column).
    fn position(&self) -> (usize, usize) {
        match self.focus {
            Focus::Catalog => (self.catalog.cursor(), 0),
            Focus::Grid => self.grid.position(),
        }
    }

    fn set_position(&mut self, position: (usize, usize)) {
        match self.focus {
            Focus::Catalog => self.catalog.move_to(position.0),
            Focus::Grid => self.grid.set_position(position),
        }
    }

    fn yank(&mut self, content: String) {
        if content.len() > MAX_YANK_BYTES {
            self.message = Some(("too large to copy through the terminal".into(), true));
            return;
        }
        self.message = Some((format!("copied {} characters", content.chars().count()), false));
        self.clipboard = Some(content);
    }

    /// Copy an entity-relationship diagram, saying what it holds. (MODEL-001)
    fn yank_erd(&mut self, diagram: Diagram) {
        if diagram.text.len() > MAX_YANK_BYTES {
            let size = diagram.text.len();
            self.message = Some((
                format!("the ERD is too large to copy through the terminal ({size} bytes); print it with gridpnt erd"),
                true,
            ));
            return;
        }
        self.message = Some((format!("copied the ERD as Mermaid: {}", diagram.summary()), false));
        self.clipboard = Some(diagram.text);
    }

    /// `g<`, as in vim: show in full what the status line says after its
    /// badges, which a narrow screen may cut off.
    fn show_status_note(&mut self) {
        let title = if self.message.is_some() {
            "message"
        } else if self.focus == Focus::Grid {
            "filter"
        } else {
            "comment"
        };
        let Some((note, _)) = self.status_note() else { return };
        let content = text::clean_lines(&note, MAX_INSPECT_CHARS);
        self.overlay = Some(Overlay::Text {
            title,
            content,
            scroll: 0,
        });
    }

    /// Queue a query unless one is already running. One at a time keeps
    /// the load on the database predictable.
    fn start_query(&mut self, request: Request, focus_result: bool) {
        if self.running {
            self.message = Some(("a query is already running (Ctrl-c cancels it)".into(), true));
            return;
        }
        self.running = true;
        self.running_write = matches!(request, Request::RunWrite { .. });
        self.logged = match &request {
            Request::Run { sql } | Request::RunWrite { sql } => Some(sql.clone()),
            _ => None,
        };
        self.focus_result = focus_result;
        self.message = Some(("running… Ctrl-c cancels".into(), false));
        self.requests.push(request);
    }

    /// Whether a read is still running, so quitting can cancel it.
    pub fn read_in_progress(&self) -> bool {
        self.running && !self.running_write
    }

    fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            Focus::Catalog => Focus::Grid,
            Focus::Grid => Focus::Catalog,
        };
    }

    /// Half the height of what `pane` shows, from the last draw.
    fn half_page(&self, pane: Pane) -> isize {
        (match pane {
            Pane::Catalog => self.catalog.half_page(),
            Pane::Result => self.grid.half_page(),
            _ => (self.overlay_size.1 as usize / 2).max(1),
        }) as isize
    }

    fn move_rows(&mut self, pane: Pane, delta: isize) {
        match pane {
            Pane::Catalog => self.catalog.move_by(delta),
            Pane::Result => self.grid.move_rows(delta),
            _ => {
                if let Some(line) = self.overlay_line() {
                    self.overlay_move_to(line.saturating_add_signed(delta));
                }
            }
        }
    }

    /// Move to line `index` of `pane`; `usize::MAX` is the last.
    fn move_to_row(&mut self, pane: Pane, index: usize) {
        match pane {
            Pane::Catalog if index == usize::MAX => self.catalog.move_to_end(),
            Pane::Catalog => self.catalog.move_to(index),
            Pane::Result => self.grid.move_to_row(index),
            _ => self.overlay_move_to(index),
        }
    }

    /// The line the open overlay is at: the review queue's cursor, or the
    /// first line of text shown.
    fn overlay_line(&self) -> Option<usize> {
        match &self.overlay {
            Some(Overlay::Review { cursor, .. }) => Some(*cursor),
            Some(Overlay::Text { scroll, .. } | Overlay::Help { scroll, .. }) => Some(*scroll as usize),
            _ => None,
        }
    }

    fn overlay_move_to(&mut self, index: usize) {
        let (width, height) = self.overlay_size;
        match &mut self.overlay {
            Some(Overlay::Review { items, cursor }) => *cursor = index.min(items.len().saturating_sub(1)),
            Some(Overlay::Text { content, scroll, .. } | Overlay::Help { content, scroll, .. }) => {
                // Text scrolls until its last line is at the bottom.
                let last = text::wrapped_lines(content, width as usize).saturating_sub(height as usize);
                *scroll = index.min(last).min(u16::MAX as usize) as u16;
            }
            _ => {}
        }
    }
    pub fn draw(&mut self, frame: &mut Frame) {
        let [header, panes, status_line] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1), Constraint::Length(1)]).areas(frame.area());
        self.draw_header(frame, header);
        let catalog_width = (frame.area().width / 4).clamp(20, 40);
        let [catalog_area, grid_area] =
            Layout::horizontal([Constraint::Length(catalog_width), Constraint::Min(1)]).areas(panes);

        let catalog_inner = draw_frame(
            frame,
            catalog_area,
            "catalog",
            self.focus == Focus::Catalog,
            &self.theme,
        );
        self.catalog.draw(
            catalog_inner,
            frame.buffer_mut(),
            self.focus == Focus::Catalog,
            &self.theme,
        );

        let grid_inner = draw_frame(frame, grid_area, "result", self.focus == Focus::Grid, &self.theme);
        self.grid
            .draw(grid_inner, frame.buffer_mut(), self.focus == Focus::Grid, &self.theme);

        let mut overlay_size = None;
        match &self.overlay {
            Some(Overlay::Help {
                pane, content, scroll, ..
            }) => {
                let title = format!("{}: {} · j k scroll, other keys close", self.help_title, pane.name());
                overlay_size = Some(draw_overlay(frame, panes, &title, content, *scroll, &self.theme));
            }
            Some(Overlay::Text { title, content, scroll }) => {
                overlay_size = Some(draw_overlay(frame, panes, title, content, *scroll, &self.theme));
            }
            Some(Overlay::ConfirmWrite {
                sql,
                kind_label,
                missing_where,
                expected,
                typed,
                ..
            }) => draw_confirm_write(
                frame,
                panes,
                &self.label,
                self.env.as_deref(),
                kind_label,
                *missing_where,
                sql,
                expected,
                typed,
                &self.theme,
            ),
            Some(Overlay::Review { items, cursor }) => {
                overlay_size = Some(draw_review(
                    frame,
                    panes,
                    &self.label,
                    &self.live,
                    items,
                    *cursor,
                    &self.theme,
                ));
            }
            None => {}
        }
        if let Some(size) = overlay_size {
            self.overlay_size = size;
        }

        match &self.prompt {
            Some(prompt) => draw_prompt(frame, status_line, prompt, &self.theme),
            None => self.draw_status(frame, status_line),
        }
    }

    /// The gridpnt badge and the numbered views, the one on screen picked
    /// out (IFACE-036).
    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let mut spans = vec![
            Span::styled(" gridpnt ", self.theme.badge(self.theme.mauve)),
            Span::raw("   "),
        ];
        for (i, name) in VIEWS.iter().enumerate() {
            let style = if i == self.view() {
                Style::new().fg(self.theme.mauve).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(self.theme.subtext)
            };
            spans.push(Span::styled(format!("{} {name}", i + 1), style));
            // Inside the data view, the pane that has focus.
            if i == 0 {
                spans.push(Span::styled(
                    format!(" ({})", self.pane()),
                    Style::new().fg(self.theme.subtext),
                ));
            }
            spans.push(Span::raw("   "));
        }
        frame.render_widget(Line::from(spans), area);

        // The environment sits at the header's right end, drawn last so
        // nothing covers it: the footer may be full of badges or hidden by
        // a prompt, and overlays cover only the panes. (SAFE-007)
        if let Some(env) = &self.env
            && area.height > 0
        {
            let badge = format!(" {} ", text::clean(env, 20).to_uppercase());
            let width = (text::width(&badge) as u16).min(area.width);
            let x = area.right().saturating_sub(width);
            let style = self.theme.badge(self.env_colour(env));
            frame.buffer_mut().set_stringn(x, area.y, badge, width as usize, style);
        }
    }

    /// Production is red so it cannot be mistaken for anything else.
    fn env_colour(&self, env: &str) -> ratatui::style::Color {
        if matches!(env.to_lowercase().as_str(), "prod" | "production") {
            self.theme.red
        } else {
            self.theme.blue
        }
    }

    fn draw_status(&self, frame: &mut Frame, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let buf = frame.buffer_mut();

        // The mode badge is always visible. (SAFE-001, SAFE-006)
        let (mode_label, mode_colour) = if self.write_enabled {
            let is_prod = self
                .env
                .as_deref()
                .is_some_and(|e| matches!(e.to_lowercase().as_str(), "prod" | "production"));
            (
                " WRITE-ENABLED ",
                if is_prod { self.theme.red } else { self.theme.peach },
            )
        } else {
            (" READ-ONLY ", self.theme.green)
        };
        let badge = self.theme.badge(mode_colour);
        let (mut x, _) = buf.set_stringn(area.x, area.y, mode_label, area.width as usize, badge);
        if !self.write_enabled && self.server_read_only_off.is_some() {
            // gridpnt's own check still holds, but the server's does not.
            let room = area.right().saturating_sub(x) as usize;
            let style = self.theme.badge(self.theme.peach);
            (x, _) = buf.set_stringn(x, area.y, " SERVER NOT READ-ONLY ", room, style);
        }
        if self.tls_unverified {
            let room = area.right().saturating_sub(x) as usize;
            let style = self.theme.badge(self.theme.red);
            (x, _) = buf.set_stringn(x, area.y, " TLS UNVERIFIED ", room, style);
        }

        if let Some(env) = &self.env {
            let room = area.right().saturating_sub(x) as usize;
            if room > 0 {
                let style = self.theme.badge(self.env_colour(env));
                let badge = format!(" {} ", text::clean(env, 20).to_uppercase());
                (x, _) = buf.set_stringn(x, area.y, badge, room, style);
            }
        }
        let room = area.right().saturating_sub(x) as usize;
        if room > 0 {
            let label = format!(" {} ", text::clean(&self.label, 60));
            (x, _) = buf.set_stringn(x, area.y, label, room, Style::new().fg(self.theme.subtext));
        }

        // The result summary sits at the right edge; a truncation warning
        // goes in front of it in a colour that cannot be missed.
        let mut right_edge = area.right();
        if let Some((summary, truncated)) = self.grid.summary() {
            let warning = truncated.map_or(String::new(), |rows| format!(" TRUNCATED at {rows} rows "));
            let needed = (text::width(&summary) + text::width(&warning) + 1) as u16;
            if needed < area.right().saturating_sub(x) {
                right_edge = area.right() - needed;
                let warn_style = self.theme.badge(self.theme.peach);
                let avail = area.right().saturating_sub(right_edge) as usize;
                let (after_warning, _) = buf.set_stringn(right_edge, area.y, warning, avail, warn_style);
                if after_warning + 1 < area.right() {
                    let sum_avail = area.right().saturating_sub(after_warning + 1) as usize;
                    buf.set_stringn(
                        after_warning + 1,
                        area.y,
                        summary,
                        sum_avail,
                        Style::new().fg(self.theme.subtext),
                    );
                }
            }
        }

        if let Some((note, style)) = self.status_note() {
            let room = right_edge.saturating_sub(x.saturating_add(1)) as usize;
            if room == 0 || x >= area.right() {
                return;
            }
            let note = text::clean(&note, room + 1);
            let hint = text::width(CUT_HINT);
            if text::width(&note) > room && room >= hint + 10 {
                // Too long to fit: show the start, and how to read the rest.
                let start = text::fit(&note, room - hint);
                let (after, _) = buf.set_stringn(x, area.y, start, room - hint, style);
                if after < area.right() {
                    let hint_room = area.right().saturating_sub(after) as usize;
                    buf.set_stringn(
                        after,
                        area.y,
                        CUT_HINT,
                        hint.min(hint_room),
                        Style::new().fg(self.theme.overlay),
                    );
                }
            } else {
                buf.set_stringn(x, area.y, text::fit(&note, room), room, style);
            }
        }
    }

    /// What the status line says after its badges: the latest message, or
    /// with none, the comment/detail on the catalog row or the active grid filter.
    fn status_note(&self) -> Option<(std::borrow::Cow<'_, str>, Style)> {
        if let Some((message, is_error)) = &self.message {
            let colour = if *is_error { self.theme.red } else { self.theme.subtext };
            return Some((std::borrow::Cow::Borrowed(message.as_str()), Style::new().fg(colour)));
        }
        let said = match self.focus {
            Focus::Catalog => self
                .catalog
                .current_comment()
                .map(|comment| (std::borrow::Cow::Borrowed(comment), Style::new().fg(self.theme.overlay))),
            Focus::Grid => {
                let filter = self.grid.filter();
                (!filter.is_empty()).then(|| {
                    (
                        std::borrow::Cow::Owned(format!("filter: {filter}")),
                        Style::new().fg(self.theme.overlay),
                    )
                })
            }
        };
        // With nothing else to say, the footer says which keys to start
        // with (IFACE-036).
        said.or_else(|| {
            Some((
                std::borrow::Cow::Owned(keys::hints(self.focused_pane())),
                Style::new().fg(self.theme.overlay),
            ))
        })
    }
}

/// Draw a pane's border and title, and return the area inside it.
fn draw_frame(frame: &mut Frame, area: Rect, title: &str, focused: bool, theme: &Theme) -> Rect {
    let colour = if focused { theme.mauve } else { theme.surface2 };
    let block = Block::bordered()
        .title(format!(" {title} "))
        .border_style(Style::new().fg(colour));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}

/// Draw a box of text over the middle of `area`.
/// Returns the width and height of the text inside the box.
fn draw_overlay(frame: &mut Frame, area: Rect, title: &str, content: &str, scroll: u16, theme: &Theme) -> (u16, u16) {
    let margin_x = area.width / 10;
    let margin_y = area.height / 10;
    let boxed = Rect::new(
        area.x + margin_x,
        area.y + margin_y,
        area.width - 2 * margin_x,
        area.height - 2 * margin_y,
    );
    if boxed.width == 0 || boxed.height == 0 {
        return (0, 0);
    }
    let block = Block::bordered()
        .title(format!(" {title} "))
        .border_style(Style::new().fg(theme.mauve));
    let inner = block.inner(boxed);
    let paragraph = Paragraph::new(content)
        .style(Style::new().fg(theme.text))
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0))
        .block(block);
    frame.render_widget(Clear, boxed);
    frame.render_widget(paragraph, boxed);
    (inner.width, inner.height)
}

#[allow(clippy::too_many_arguments)]
fn draw_confirm_write(
    frame: &mut Frame,
    area: Rect,
    connection: &str,
    env: Option<&str>,
    kind_label: &str,
    missing_where: bool,
    sql: &str,
    expected: &str,
    typed: &str,
    theme: &Theme,
) {
    let margin_x = area.width / 10;
    let margin_y = area.height / 10;
    let boxed = Rect::new(
        area.x + margin_x,
        area.y + margin_y,
        area.width - 2 * margin_x,
        area.height - 2 * margin_y,
    );
    if boxed.width < 4 || boxed.height < 4 {
        return;
    }

    let env_text = env.map(|e| e.to_uppercase()).unwrap_or_else(|| "(unset)".into());
    let is_prod = env.is_some_and(|e| matches!(e.to_lowercase().as_str(), "prod" | "production"));
    let env_style = if is_prod {
        Style::new().fg(theme.red).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(theme.blue).add_modifier(Modifier::BOLD)
    };

    let mut lines: Vec<Line<'_>> = vec![
        Line::from(vec![
            Span::styled("Connection: ", Style::new().fg(theme.subtext)),
            Span::styled(connection, Style::new().fg(theme.text).add_modifier(Modifier::BOLD)),
            Span::raw("   "),
            Span::styled("Environment: ", Style::new().fg(theme.subtext)),
            Span::styled(env_text, env_style),
        ]),
        Line::from(""),
    ];

    if missing_where {
        lines.push(Line::from(Span::styled(
            "WARNING: UPDATE/DELETE without WHERE will affect EVERY row!",
            Style::new().fg(theme.red).add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
    }

    lines.push(Line::from(Span::styled("Statement:", Style::new().fg(theme.subtext))));
    for sql_line in text::clean_lines(sql, 4_000).lines().take(12) {
        lines.push(Line::from(Span::styled(
            format!("  {sql_line}"),
            Style::new().fg(theme.text),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("Type ", Style::new().fg(theme.subtext)),
        Span::styled(
            format!("\"{expected}\""),
            Style::new().fg(theme.peach).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            " and press Enter to execute (Esc to cancel):",
            Style::new().fg(theme.subtext),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("> ", Style::new().fg(theme.red).add_modifier(Modifier::BOLD)),
        Span::styled(
            format!("{typed}_"),
            Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
    ]));

    let block = Block::bordered()
        .title(format!(" CONFIRM {kind_label} "))
        .border_style(Style::new().fg(theme.red));
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false }).block(block);
    frame.render_widget(Clear, boxed);
    frame.render_widget(paragraph, boxed);
}

/// Returns the width and height of the list.
fn draw_review(
    frame: &mut Frame,
    area: Rect,
    connection: &str,
    live: &str,
    items: &[ReviewItem],
    cursor: usize,
    theme: &Theme,
) -> (u16, u16) {
    let margin_x = area.width / 12;
    let margin_y = area.height / 12;
    let boxed = Rect::new(
        area.x + margin_x,
        area.y + margin_y,
        area.width - 2 * margin_x,
        area.height - 2 * margin_y,
    );
    if boxed.width < 4 || boxed.height < 4 {
        return (0, 0);
    }

    let block = Block::bordered()
        .title(format!(" agent review: {connection} "))
        .border_style(Style::new().fg(theme.mauve));
    let inner = block.inner(boxed);
    frame.render_widget(Clear, boxed);
    frame.render_widget(block, boxed);
    if inner.width == 0 || inner.height == 0 {
        return (0, 0);
    }

    let [hint_area, body_area] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    let hint = Paragraph::new(Line::from(Span::styled(
        "Enter/r run · e edit · x reject · y copy · R reload · q close",
        Style::new().fg(theme.overlay),
    )));
    frame.render_widget(hint, hint_area);

    let [running, body_area] = Layout::vertical([
        Constraint::Length(live.lines().count().min(4) as u16),
        Constraint::Min(1),
    ])
    .areas(body_area);
    frame.render_widget(Paragraph::new(live).style(Style::new().fg(theme.teal)), running);
    if items.is_empty() {
        let empty = Paragraph::new("No agent statements or proposals recorded for this connection yet.")
            .style(Style::new().fg(theme.subtext))
            .wrap(Wrap { trim: false });
        frame.render_widget(empty, body_area);
        return (body_area.width, body_area.height);
    }

    let preview_height = (body_area.height / 3).clamp(3, 8).min(body_area.height);
    let [list_area, preview_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(preview_height)]).areas(body_area);

    let visible_rows = list_area.height as usize;
    let top = if cursor >= visible_rows && visible_rows > 0 {
        cursor + 1 - visible_rows
    } else {
        0
    };

    let mut list_lines = Vec::with_capacity(visible_rows);
    for (idx, item) in items.iter().enumerate().skip(top).take(visible_rows) {
        let (tag, tag_colour) = match &item.source {
            ReviewSource::Proposed {
                status: ProposalStatus::Pending,
                ..
            } => (
                format!("PROPOSED {}", item.classification.to_uppercase()),
                if item.classification == "read" {
                    theme.teal
                } else {
                    theme.peach
                },
            ),
            ReviewSource::Proposed {
                status: ProposalStatus::Executed,
                ..
            } => ("EXECUTED".into(), theme.green),
            ReviewSource::Proposed {
                status: ProposalStatus::Rejected,
                ..
            } => ("REJECTED".into(), theme.overlay),
            ReviewSource::AgentRun { outcome, .. } => (
                format!("RAN {outcome}"),
                if outcome == "ok" { theme.blue } else { theme.red },
            ),
        };
        #[cfg(not(target_family = "wasm"))]
        let short_time = audit::text_time(&item.time).unwrap_or_else(|| item.time.clone());
        #[cfg(target_family = "wasm")]
        let short_time = &item.time;
        let one_line = text::clean(&item.statement, list_area.width as usize);
        let mut spans = vec![Span::styled(
            format!("[{tag}] "),
            Style::new().fg(tag_colour).add_modifier(Modifier::BOLD),
        )];
        if item.missing_where {
            spans.push(Span::styled(
                "[NO WHERE] ",
                Style::new().fg(theme.red).add_modifier(Modifier::BOLD),
            ));
        }
        spans.push(Span::styled(format!("{short_time} "), Style::new().fg(theme.overlay)));
        spans.push(Span::styled(one_line, Style::new().fg(theme.text)));

        let mut line = Line::from(spans);
        if idx == cursor {
            line = line.style(theme.cursor_style(true));
        }
        list_lines.push(line);
    }
    frame.render_widget(Paragraph::new(list_lines), list_area);

    if let Some(selected) = items.get(cursor) {
        let mut detail = vec![Line::from(Span::styled(
            "─".repeat(preview_area.width as usize),
            Style::new().fg(theme.surface2),
        ))];
        if let Some(note) = &selected.note {
            detail.push(Line::from(Span::styled(
                format!("Note: {}", text::clean(note, 200)),
                Style::new().fg(theme.subtext),
            )));
        }
        for line in text::clean_lines(&selected.statement, 4_000).lines() {
            detail.push(Line::from(Span::styled(line.to_string(), Style::new().fg(theme.text))));
        }
        frame.render_widget(Paragraph::new(detail).wrap(Wrap { trim: false }), preview_area);
    }
    (list_area.width, list_area.height)
}

fn draw_prompt(frame: &mut Frame, area: Rect, prompt: &Prompt, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let sign = match prompt.kind {
        PromptKind::Query => ":",
        PromptKind::Search => "/",
        PromptKind::Filter => "filter: ",
    };
    let sign_w = text::width(sign);
    // When the line is longer than the screen, show its end.
    let room = (area.width as usize).saturating_sub(sign_w + 1);
    let chars: Vec<char> = text::clean(&prompt.line, usize::MAX).chars().collect();
    let mut start = chars.len();
    let mut used = 0;
    while start > 0 {
        let w = text::width(&chars[start - 1].to_string());
        if used + w > room {
            break;
        }
        used += w;
        start -= 1;
    }
    let shown: String = chars[start..].iter().collect();

    let buf = frame.buffer_mut();
    buf.set_stringn(area.x, area.y, sign, area.width as usize, Style::new().fg(theme.mauve));
    if (area.width as usize) > sign_w {
        let shown_room = (area.width as usize).saturating_sub(sign_w);
        buf.set_stringn(
            area.x + sign_w as u16,
            area.y,
            shown,
            shown_room,
            Style::new().fg(theme.text),
        );
    }
    let cursor_x = area
        .x
        .saturating_add(sign_w as u16)
        .saturating_add(used as u16)
        .min(area.right().saturating_sub(1));
    frame.set_cursor_position((cursor_x, area.y));
}

/// Flatten multiline SQL for the single-line `:` prompt only when doing so
/// cannot change its meaning (no `--` comment preceding further SQL, and no
/// newline inside a quoted literal).
fn flatten_for_prompt(sql: &str) -> Result<String, &'static str> {
    if !sql.contains(['\r', '\n']) {
        return Ok(sql.to_string());
    }
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            q @ ('\'' | '"' | '`') => {
                i += 1;
                while i < chars.len() {
                    if matches!(chars[i], '\r' | '\n') {
                        return Err("multiline string literal cannot be edited in : — press y to copy to your editor");
                    }
                    if chars[i] == q {
                        if chars.get(i + 1) == Some(&q) {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            '-' if chars.get(i + 1) == Some(&'-') => {
                i += 2;
                while i < chars.len() && !matches!(chars[i], '\r' | '\n') {
                    i += 1;
                }
                if chars[i..].iter().any(|c| !c.is_whitespace()) {
                    return Err("multiline SQL has '--' before a newline — press y to copy to your editor");
                }
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                i += 2;
                while i < chars.len() {
                    if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    Ok(sql.replace(['\r', '\n'], " "))
}

#[cfg(test)]
mod tests {
    use super::flatten_for_prompt;

    #[test]
    fn flatten_for_prompt_refuses_comments_before_code_and_multiline_strings() {
        assert_eq!(
            flatten_for_prompt("UPDATE users\nSET active = false\nWHERE id = 1").unwrap(),
            "UPDATE users SET active = false WHERE id = 1"
        );
        assert_eq!(
            flatten_for_prompt("SELECT 1 -- trailing comment\n").unwrap(),
            "SELECT 1 -- trailing comment "
        );
        assert!(flatten_for_prompt("UPDATE users SET active = false -- note\nWHERE id = 1").is_err());
        assert!(flatten_for_prompt("SELECT 'line1\nline2'").is_err());
        assert_eq!(
            flatten_for_prompt("SELECT '-- not a comment'\nFROM t").unwrap(),
            "SELECT '-- not a comment' FROM t"
        );
    }
}
