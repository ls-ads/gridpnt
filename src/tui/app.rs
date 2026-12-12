//! Everything the interface knows, and how keys change it.
//!
//! `App` never touches the terminal or a database. Keys and worker
//! responses go in; requests for the worker and text for the clipboard
//! come out through the `take_*` methods. That keeps it easy to test.
//!
//! Keys are fixed and not configurable. (NAV-004)

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};

use super::catalog::Catalog;
use super::grid::Grid;
use super::text;
use super::theme::Theme;
use crate::audit::{self, AuditEntry, AuditLog};
use crate::backend::ResultSet;
use crate::erd::Diagram;
use crate::export::{self, Format};
use crate::guard::{self, QueryLanguage};
use crate::review::{ProposalStatus, ReviewItem, ReviewSource, ReviewStore};
use crate::worker::{Request, Response};

/// Shown by `?`. Kept in step with `on_key` by hand.
const HELP: &str = "\
Everywhere
  j k            down / up              gg G     first / last row
  Ctrl-d Ctrl-u  half page down / up    5j 12G   counts work
  /              search                 n N      next / previous match
  gt gT 2gt      next, previous, 2nd view (1 data, 2 review)
  Tab Shift-Tab  other pane             Ctrl-w h/l   catalog / result
  : :w FILE      run a query (Ctrl-e: in $EDITOR); export .csv .json .md
  a  g<          agent review queue; show cut-off message   ?  this help
  Ctrl-c Ctrl-l  cancel, else quit; redraw and re-read colours   q  quit

Catalog
  l  h           open / close           Enter    preview table
  y  Y           copy name / SELECT     R        re-read from the database
  E              copy an ERD (Mermaid) of the table, or of a schema's tables

Result
  h l  w b       left / right           0 $      first / last column
  s              sort column (▲/▼/off)  f  F     filter rows / clear
  Enter          show the whole cell    y  Y     copy cell / row

Agent review (a, or 2gt)
  j k / gg G     move                   Enter/r  run (writes ask confirm)
  e              edit in : prompt       x        reject proposal
  y              copy SQL               R        reload    q/Esc  close

Whole cell or message view
  j k            scroll                 y        copy
  q Esc Enter    close";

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

/// A key that is waiting for the key after it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    /// `g` was pressed; `gg` jumps to the top and `g<` shows the status
    /// line in full.
    G,
    /// `Ctrl-w` was pressed; `h`, `l`, or `w` chooses a pane.
    Window,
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
    Help,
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
    Review {
        items: Vec<ReviewItem>,
        cursor: usize,
    },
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
    dialect: Option<&'static crate::lsp::dialect::Dialect>,
    review_store: ReviewStore,
    /// Where the statements this grid runs are recorded (IFACE-020).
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
    pending: Option<Pending>,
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
            dialect: None,
            review_store: ReviewStore::disabled(),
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
            pending: None,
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

    /// The connection's dialect, so the audit log reads its literals the
    /// way the database does (AGENT-006).
    pub fn with_dialect(mut self, dialect: &'static crate::lsp::dialect::Dialect) -> Self {
        self.dialect = Some(dialect);
        self
    }

    /// Record each statement this grid runs in `audit`.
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
        usize::from(matches!(self.overlay, Some(Overlay::Review { .. })))
    }

    /// The pane that has focus in the data view, which it keeps while the
    /// review queue is open.
    pub fn pane(&self) -> &'static str {
        match self.focus {
            Focus::Catalog => "catalog",
            Focus::Grid => "result",
        }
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
                audit::without_literals(dialect, &statement)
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

    pub fn on_key(&mut self, key: KeyEvent) {
        if self.prompt.is_some() {
            self.on_prompt_key(key);
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // A write waiting for its typed confirmation keeps every key.
        let confirming = matches!(self.overlay, Some(Overlay::ConfirmWrite { .. }));

        // Ctrl-c stops what is running, and otherwise quits (IFACE-031).
        if ctrl && key.code == KeyCode::Char('c') && !confirming {
            if self.running {
                self.cancel_requested = true;
            } else {
                self.quit = true;
            }
            return;
        }
        if ctrl && key.code == KeyCode::Char('l') && !confirming {
            self.refresh_local();
            return;
        }
        // `gt`, `gT` and `3gt` move between the views from any of them.
        if self.pending == Some(Pending::G)
            && !confirming
            && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
        {
            self.pending = None;
            let count = self.g_count.take();
            let view = match (key.code, count) {
                (KeyCode::Char('t'), Some(n)) if (1..=VIEWS.len()).contains(&n) => n - 1,
                (KeyCode::Char('t'), Some(_)) => {
                    self.message = Some((format!("there are {} views", VIEWS.len()), true));
                    return;
                }
                (KeyCode::Char('t'), None) => (self.view() + 1) % VIEWS.len(),
                _ => (self.view() + VIEWS.len() - 1) % VIEWS.len(),
            };
            self.switch_view(view);
            return;
        }
        // Counts work in the review queue too, for `1gt`.
        if self.view() == 1
            && let KeyCode::Char(digit @ '0'..='9') = key.code
            && !ctrl
            && (digit != '0' || !self.count.is_empty())
        {
            if self.count.len() < 20 {
                self.count.push(digit);
            }
            return;
        }
        if self.overlay.is_some() {
            self.on_overlay_key(key);
            return;
        }

        let pending = self.pending.take();

        if pending == Some(Pending::Window) {
            match key.code {
                KeyCode::Char('h') => self.focus = Focus::Catalog,
                KeyCode::Char('l') => self.focus = Focus::Grid,
                KeyCode::Char('w') => self.toggle_focus(),
                _ => {}
            }
            return;
        }

        // Digits build up a count. A leading 0 is not a count; in the grid
        // it means "first column".
        if let KeyCode::Char(digit @ '0'..='9') = key.code
            && !ctrl
            && (digit != '0' || !self.count.is_empty())
        {
            if self.count.len() < 20 {
                self.count.push(digit);
            }
            return;
        }
        let raw_count = std::mem::take(&mut self.count);
        let count: Option<usize> = if raw_count.is_empty() {
            None
        } else {
            Some(raw_count.parse::<usize>().unwrap_or(usize::MAX))
        };
        let times = count.unwrap_or(1).min(isize::MAX as usize) as isize;

        match (key.code, ctrl) {
            (KeyCode::Char('q'), false) => self.quit = true,
            (KeyCode::Char('?'), false) => self.overlay = Some(Overlay::Help),
            (KeyCode::Char('a'), false) => self.open_review(),
            (KeyCode::Char(':'), false) => self.open_prompt(PromptKind::Query),
            (KeyCode::Char('/'), false) => self.open_prompt(PromptKind::Search),
            (KeyCode::Char('n'), false) => self.repeat_search(true),
            (KeyCode::Char('N'), false) => self.repeat_search(false),
            (KeyCode::Tab | KeyCode::BackTab, _) => self.toggle_focus(),
            (KeyCode::Char('w'), true) => self.pending = Some(Pending::Window),

            (KeyCode::Char('j') | KeyCode::Down, false) => self.move_rows(times),
            (KeyCode::Char('k') | KeyCode::Up, false) => self.move_rows(times.saturating_neg()),
            (KeyCode::Char('d'), true) => self.move_rows(times.saturating_mul(self.half_page())),
            (KeyCode::Char('u'), true) => self.move_rows(times.saturating_mul(self.half_page()).saturating_neg()),
            (KeyCode::Char('g'), false) if pending == Some(Pending::G) => {
                // `12gg` goes to row 12, as `12G` does.
                let row = self.g_count.take().map_or(0, |n| n.saturating_sub(1));
                self.move_to_row(row);
            }
            (KeyCode::Char('<'), false) if pending == Some(Pending::G) => self.show_status_note(),
            (KeyCode::Char('g'), false) => {
                self.pending = Some(Pending::G);
                self.g_count = count;
            }
            // `G` goes to the last row; `12G` goes to row 12.
            (KeyCode::Char('G'), false) => self.move_to_row(count.map_or(usize::MAX, |n| n.saturating_sub(1))),

            (code, false) => match self.focus {
                Focus::Catalog => self.on_catalog_key(code),
                Focus::Grid => self.on_grid_key(code, times),
            },
            _ => {}
        }
    }

    fn on_catalog_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('l') | KeyCode::Right => {
                if let Some(path) = self.catalog.open() {
                    self.requests.push(Request::Children { path, refresh: false });
                }
            }
            KeyCode::Char('h') | KeyCode::Left => self.catalog.close(),
            KeyCode::Char('R') => {
                if let Some(path) = self.catalog.refresh_target() {
                    self.requests.push(Request::Children { path, refresh: true });
                }
            }
            KeyCode::Char('y') => {
                if let Some(name) = self.catalog.current_name() {
                    self.yank(name);
                }
            }
            KeyCode::Char('Y') => {
                if let Some(path) = self.catalog.current_relation() {
                    self.requests.push(Request::Skeleton { path });
                }
            }
            // A schema's diagram describes each of its tables, so it runs
            // like a query: one at a time, and Ctrl-c stops it.
            KeyCode::Char('E') => {
                if let Some(scope) = self.catalog.erd_scope() {
                    self.start_query(Request::Erd { scope }, false);
                }
            }
            KeyCode::Enter => {
                if let Some(path) = self.catalog.current_relation() {
                    // Focus stays here so several tables can be previewed
                    // one after another.
                    self.start_query(Request::Preview { path }, false);
                }
            }
            _ => {}
        }
    }

    fn on_grid_key(&mut self, code: KeyCode, times: isize) {
        match code {
            KeyCode::Char('l' | 'w') | KeyCode::Right => self.grid.move_cols(times),
            KeyCode::Char('h' | 'b') | KeyCode::Left => self.grid.move_cols(times.saturating_neg()),
            KeyCode::Char('0') => self.grid.move_to_col(0),
            KeyCode::Char('$') => self.grid.move_to_col(usize::MAX),
            KeyCode::Char('s') => {
                if let Some(msg) = self.grid.toggle_sort() {
                    self.message = Some((msg, false));
                }
            }
            KeyCode::Char('f') => {
                if self.grid.has_result() {
                    self.open_prompt(PromptKind::Filter);
                } else {
                    self.message = Some(("nothing to filter yet; run a query first".into(), true));
                }
            }
            KeyCode::Char('F') => {
                if self.grid.clear_filter() {
                    self.message = Some(("filter cleared".into(), false));
                }
            }
            KeyCode::Char('v') => {
                self.message = Some(if self.grid.toggle_selection() {
                    ("selecting: move to grow it, y copies it, v or Esc stops".into(), false)
                } else {
                    ("selection ended".into(), false)
                });
            }
            KeyCode::Esc if self.grid.clear_selection() => {
                self.message = Some(("selection ended".into(), false));
            }
            KeyCode::Char('y') => {
                if let Some(block) = self.grid.selected_block() {
                    self.grid.clear_selection();
                    self.yank(block);
                } else if let Some(cell) = self.grid.current_cell() {
                    self.yank(cell);
                }
            }
            KeyCode::Char('c') => {
                if let Some(name) = self.grid.current_column_name() {
                    self.yank(name);
                }
            }
            KeyCode::Char('Y') => {
                if let Some(row) = self.grid.current_row() {
                    self.yank(row);
                }
            }
            KeyCode::Enter => {
                if let Some(cell) = self.grid.current_cell() {
                    let content = text::clean_lines(&cell, MAX_INSPECT_CHARS);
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

    fn on_overlay_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        enum Action {
            None,
            Close,
            Yank(String),
            RunConfirmed { sql: String, proposal_id: Option<String> },
            SubmitReview { sql: String, proposal_id: Option<String> },
            EditReview(String),
            RejectProposal(String),
            ReloadReview,
            SetMessage(String, bool),
        }

        let action = match &mut self.overlay {
            Some(Overlay::Help) => Action::Close,
            Some(Overlay::Text { content, scroll, .. }) => match (key.code, ctrl) {
                (KeyCode::Char('j') | KeyCode::Down, false) => {
                    *scroll = scroll.saturating_add(1);
                    Action::None
                }
                (KeyCode::Char('k') | KeyCode::Up, false) => {
                    *scroll = scroll.saturating_sub(1);
                    Action::None
                }
                (KeyCode::Char('d'), true) => {
                    *scroll = scroll.saturating_add(10);
                    Action::None
                }
                (KeyCode::Char('u'), true) => {
                    *scroll = scroll.saturating_sub(10);
                    Action::None
                }
                (KeyCode::Char('g'), false) => {
                    *scroll = 0;
                    Action::None
                }
                (KeyCode::Char('y'), false) => Action::Yank(content.clone()),
                (KeyCode::Char('q') | KeyCode::Esc | KeyCode::Enter, _) => Action::Close,
                _ => Action::None,
            },
            Some(Overlay::ConfirmWrite {
                sql,
                expected,
                typed,
                proposal_id,
                ..
            }) => match (key.code, ctrl) {
                (KeyCode::Esc, _) | (KeyCode::Char('c'), true) => Action::SetMessage("write cancelled".into(), false),
                (KeyCode::Backspace, _) => {
                    typed.pop();
                    Action::None
                }
                (KeyCode::Char('u'), true) => {
                    typed.clear();
                    Action::None
                }
                (KeyCode::Enter, _) => {
                    if typed.trim() == expected.as_str() {
                        Action::RunConfirmed {
                            sql: sql.clone(),
                            proposal_id: proposal_id.clone(),
                        }
                    } else {
                        Action::SetMessage(format!("type \"{expected}\" to confirm, or press Esc to cancel"), true)
                    }
                }
                (KeyCode::Char(c), false) => {
                    typed.push(c);
                    Action::None
                }
                _ => Action::None,
            },
            Some(Overlay::Review { items, cursor }) => match (key.code, ctrl) {
                (KeyCode::Char('q') | KeyCode::Esc, _) => Action::Close,
                (KeyCode::Char('j') | KeyCode::Down, false) => {
                    if !items.is_empty() {
                        *cursor = (*cursor + 1).min(items.len() - 1);
                    }
                    Action::None
                }
                (KeyCode::Char('k') | KeyCode::Up, false) => {
                    *cursor = cursor.saturating_sub(1);
                    Action::None
                }
                // `gg` goes to the top; `g` waits, since `gt` and `gT`
                // move to another view.
                (KeyCode::Char('g'), false) if self.pending.take() == Some(Pending::G) => {
                    *cursor = 0;
                    Action::None
                }
                (KeyCode::Char('g'), false) => {
                    self.pending = Some(Pending::G);
                    self.g_count = std::mem::take(&mut self.count).parse().ok();
                    Action::None
                }
                (KeyCode::Char('G'), false) => {
                    if !items.is_empty() {
                        *cursor = items.len() - 1;
                    }
                    Action::None
                }
                (KeyCode::Enter | KeyCode::Char('r'), false) => match items.get(*cursor) {
                    Some(item) => Action::SubmitReview {
                        sql: item.statement.clone(),
                        proposal_id: item.pending_proposal_id().map(str::to_string),
                    },
                    None => Action::None,
                },
                (KeyCode::Char('e'), false) => match items.get(*cursor) {
                    Some(item) => Action::EditReview(item.statement.clone()),
                    None => Action::None,
                },
                (KeyCode::Char('x') | KeyCode::Char('d'), false) => match items.get(*cursor) {
                    Some(item) => match item.pending_proposal_id() {
                        Some(id) => Action::RejectProposal(id.to_string()),
                        None => Action::SetMessage("only pending proposals can be rejected".into(), false),
                    },
                    None => Action::None,
                },
                (KeyCode::Char('y'), false) => match items.get(*cursor) {
                    Some(item) => Action::Yank(item.statement.clone()),
                    None => Action::None,
                },
                (KeyCode::Char('R'), false) => Action::ReloadReview,
                _ => Action::None,
            },
            None => Action::None,
        };

        match action {
            Action::None => {}
            Action::Close => self.overlay = None,
            Action::Yank(copy) => self.yank(copy),
            Action::RunConfirmed { sql, proposal_id } => {
                self.overlay = None;
                if let Some(id) = proposal_id {
                    let _ = self.review_store.set_status(&id, ProposalStatus::Executed);
                }
                self.start_query(Request::RunWrite { sql }, true);
            }
            Action::SubmitReview { sql, proposal_id } => {
                self.overlay = None;
                self.submit_sql(sql, proposal_id);
            }
            Action::EditReview(sql) => match flatten_for_prompt(&sql) {
                Ok(line) => {
                    self.overlay = None;
                    self.prompt = Some(Prompt {
                        kind: PromptKind::Query,
                        line,
                        origin: self.position(),
                        prev_filter: self.grid.filter().to_string(),
                    });
                }
                Err(reason) => {
                    self.message = Some((reason.into(), true));
                }
            },
            Action::RejectProposal(id) => {
                let _ = self.review_store.set_status(&id, ProposalStatus::Rejected);
                self.open_review();
                self.message = Some(("proposal rejected".into(), false));
            }
            Action::ReloadReview => {
                self.open_review();
                self.message = Some(("agent review queue reloaded".into(), false));
            }
            Action::SetMessage(msg, is_err) => {
                if !is_err && matches!(self.overlay, Some(Overlay::ConfirmWrite { .. })) {
                    self.overlay = None;
                }
                self.message = Some((msg, is_err));
            }
        }
    }

    fn open_review(&mut self) {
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

    fn on_prompt_key(&mut self, key: KeyEvent) {
        let Some(prompt) = &mut self.prompt else { return };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let line = &mut prompt.line;
        let mut leaving = false;

        match (key.code, ctrl) {
            (KeyCode::Enter, _) => {
                self.finish_prompt();
                return;
            }
            (KeyCode::Esc, _) | (KeyCode::Char('c'), true) => leaving = true,
            // Backspace on an empty line leaves the prompt, as in vim.
            (KeyCode::Backspace, _) if line.is_empty() => leaving = true,
            (KeyCode::Backspace, _) => {
                line.pop();
            }
            (KeyCode::Char('u'), true) => line.clear(),
            // A long statement is edited in the person's own editor.
            (KeyCode::Char('e'), true) if prompt.kind == PromptKind::Query => {
                self.edit_request = Some(line.clone());
                return;
            }
            (KeyCode::Char('w'), true) => {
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
            (KeyCode::Char(c), false) => line.push(c),
            _ => return,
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

    fn half_page(&self) -> isize {
        (match self.focus {
            Focus::Catalog => self.catalog.half_page(),
            Focus::Grid => self.grid.half_page(),
        }) as isize
    }

    fn move_rows(&mut self, delta: isize) {
        match self.focus {
            Focus::Catalog => self.catalog.move_by(delta),
            Focus::Grid => self.grid.move_rows(delta),
        }
    }

    fn move_to_row(&mut self, index: usize) {
        match self.focus {
            Focus::Catalog if index == usize::MAX => self.catalog.move_to_end(),
            Focus::Catalog => self.catalog.move_to(index),
            Focus::Grid => self.grid.move_to_row(index),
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

        match &self.overlay {
            Some(Overlay::Help) => draw_overlay(frame, panes, &self.help_title, HELP, 0, &self.theme),
            Some(Overlay::Text { title, content, scroll }) => {
                draw_overlay(frame, panes, title, content, *scroll, &self.theme)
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
                draw_review(frame, panes, &self.label, items, *cursor, &self.theme)
            }
            None => {}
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
                // Production is red so it cannot be mistaken for anything else.
                let is_prod = matches!(env.to_lowercase().as_str(), "prod" | "production");
                let colour = if is_prod { self.theme.red } else { self.theme.blue };
                let style = self.theme.badge(colour);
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
        match self.focus {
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
        }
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
fn draw_overlay(frame: &mut Frame, area: Rect, title: &str, content: &str, scroll: u16, theme: &Theme) {
    let margin_x = area.width / 10;
    let margin_y = area.height / 10;
    let boxed = Rect::new(
        area.x + margin_x,
        area.y + margin_y,
        area.width - 2 * margin_x,
        area.height - 2 * margin_y,
    );
    if boxed.width == 0 || boxed.height == 0 {
        return;
    }
    let block = Block::bordered()
        .title(format!(" {title} "))
        .border_style(Style::new().fg(theme.mauve));
    let paragraph = Paragraph::new(content)
        .style(Style::new().fg(theme.text))
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0))
        .block(block);
    frame.render_widget(Clear, boxed);
    frame.render_widget(paragraph, boxed);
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

fn draw_review(frame: &mut Frame, area: Rect, connection: &str, items: &[ReviewItem], cursor: usize, theme: &Theme) {
    let margin_x = area.width / 12;
    let margin_y = area.height / 12;
    let boxed = Rect::new(
        area.x + margin_x,
        area.y + margin_y,
        area.width - 2 * margin_x,
        area.height - 2 * margin_y,
    );
    if boxed.width < 4 || boxed.height < 4 {
        return;
    }

    let block = Block::bordered()
        .title(format!(" agent review: {connection} "))
        .border_style(Style::new().fg(theme.mauve));
    let inner = block.inner(boxed);
    frame.render_widget(Clear, boxed);
    frame.render_widget(block, boxed);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let [hint_area, body_area] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    let hint = Paragraph::new(Line::from(Span::styled(
        "Enter/r run · e edit · x reject · y copy · R reload · q close",
        Style::new().fg(theme.overlay),
    )));
    frame.render_widget(hint, hint_area);

    if items.is_empty() {
        let empty = Paragraph::new("No agent statements or proposals recorded for this connection yet.")
            .style(Style::new().fg(theme.subtext))
            .wrap(Wrap { trim: false });
        frame.render_widget(empty, body_area);
        return;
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
        let short_time = audit::text_time(&item.time).unwrap_or_else(|| item.time.clone());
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
