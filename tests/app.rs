//! The interface, driven by keys and drawn to an in-memory screen.
//!
//! `Session` stands in for the real event loop: it passes the app's
//! requests to a real SQLite backend and feeds the answers straight back,
//! so each key press is fully handled before the next.

mod common;

use common::TempDb;
use gridpnt::backend::Backend;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::tui::App;
use gridpnt::tui::theme::{ColorDepth, Theme};
use gridpnt::worker::{self, Request, Response};
use gridpnt::{exec, export};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Color;
use std::time::Duration;

struct Session {
    app: App,
    sqlite: Sqlite,
    terminal: Terminal<TestBackend>,
    _db: TempDb,
}

impl Session {
    fn new(rows: usize) -> Self {
        let db = TempDb::new(rows);
        let sqlite = Sqlite::open(&db.path).unwrap();
        let mut session = Session {
            app: App::new(sqlite.label(), None),
            sqlite,
            terminal: Terminal::new(TestBackend::new(100, 20)).unwrap(),
            _db: db,
        };
        session.settle();
        session
    }

    /// Answer every request the app has queued.
    fn settle(&mut self) {
        for request in self.app.take_requests() {
            let ran = |result| Response::Ran {
                result,
                elapsed: Duration::from_millis(7),
            };
            let response = match request {
                Request::Children { path, .. } => {
                    let result = self.sqlite.children(&path);
                    Response::Children { path, result }
                }
                Request::Skeleton { path } => Response::Skeleton {
                    result: worker::select_skeleton(&mut self.sqlite, None, &path),
                },
                Request::Preview { path } => ran(exec::preview(&mut self.sqlite, &path)),
                Request::Run { sql } => ran(exec::run(&mut self.sqlite, &sql)),
                Request::Export { path, format, result } => {
                    let written = export::write_file(&path, format, &result);
                    Response::Exported { path, result: written }
                }
            };
            self.app.on_response(response);
        }
    }

    fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.app.on_key(KeyEvent::new(code, modifiers));
        self.settle();
    }

    /// Type plain characters. `\n` is Enter and `\t` is Tab.
    fn keys(&mut self, keys: &str) {
        for c in keys.chars() {
            let code = match c {
                '\n' => KeyCode::Enter,
                '\t' => KeyCode::Tab,
                c => KeyCode::Char(c),
            };
            self.press(code, KeyModifiers::NONE);
        }
    }

    fn ctrl(&mut self, c: char) {
        self.press(KeyCode::Char(c), KeyModifiers::CONTROL);
    }

    /// Draw and return the screen as lines of text.
    fn screen(&mut self) -> Vec<String> {
        self.terminal.draw(|frame| self.app.draw(frame)).unwrap();
        let buffer = self.terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| (0..buffer.area.width).map(|x| buffer[(x, y)].symbol()).collect())
            .collect()
    }

    fn status(&mut self) -> String {
        self.screen().last().unwrap().clone()
    }

    fn shows(&mut self, needle: &str) -> bool {
        self.screen().iter().any(|line| line.contains(needle))
    }
}

#[test]
fn starts_with_the_catalog_loaded_and_read_only_shown() {
    let mut s = Session::new(0);
    assert!(s.shows("▸ adults"));
    assert!(s.shows("▸ people"));
    assert!(s.status().contains("READ-ONLY"));
}

#[test]
fn catalog_opens_and_closes_with_l_and_h() {
    let mut s = Session::new(0);
    s.keys("G"); // last row: people
    s.keys("l");
    assert!(s.shows("▾ people"));
    assert!(s.shows("name text not null"));

    s.keys("l"); // steps onto the first column
    s.keys("h"); // back to the table
    s.keys("h"); // closes it
    assert!(s.shows("▸ people"));
    assert!(!s.shows("name text not null"));
}

#[test]
fn enter_previews_a_table() {
    let mut s = Session::new(0);
    s.keys("G\n");
    assert!(s.shows("Grace"));
    assert!(s.shows("NULL"));
    assert!(s.shows("<blob 2 bytes>"));
    assert!(s.status().contains("row 1/3 · col 1/5 · 7 ms"));
    // A line break inside a value must not break the grid.
    assert!(s.shows("Li↵nus"));
}

#[test]
fn prompt_runs_a_query_and_moves_to_the_grid() {
    let mut s = Session::new(0);
    s.keys(":select name, age from people order by age\n");
    assert!(s.shows("Linus") || s.shows("Li↵nus"));
    assert!(s.status().contains("row 1/3 · col 1/2"));

    // Focus is now on the grid, so motions move the cell cursor.
    s.keys("jl");
    assert!(s.status().contains("row 2/3 · col 2/2"));
    s.keys("gg0");
    assert!(s.status().contains("row 1/3 · col 1/2"));
    s.keys("G$");
    assert!(s.status().contains("row 3/3 · col 2/2"));
}

#[test]
fn counts_and_paging_move_the_grid_cursor() {
    let mut s = Session::new(500);
    s.keys(":select n from numbers\n");
    s.keys("12j");
    assert!(s.status().contains("row 13/500"));
    s.keys("100G");
    assert!(s.status().contains("row 100/500"));
    s.screen(); // paging uses the height from the last draw
    s.ctrl('d');
    assert!(s.status().contains("row 108/500"));
    s.ctrl('u');
    assert!(s.status().contains("row 100/500"));
    s.keys("G");
    assert!(s.shows("500"));
}

#[test]
fn writes_are_refused_and_reported() {
    let mut s = Session::new(0);
    s.keys(":delete from people\n");
    assert!(s.status().contains("refused (read-only)"));
    assert!(!s.status().contains("g< shows all")); // it fits, so no hint
    s.keys(":select count(*) from people\n");
    assert!(s.shows("3"));
}

#[test]
fn truncation_is_announced() {
    let mut s = Session::new(exec::ROW_CAP + 1);
    s.keys(":select n from numbers\n");
    assert!(s.status().contains(&format!("TRUNCATED at {} rows", exec::ROW_CAP)));
}

#[test]
fn a_preview_fetches_fewer_rows_than_a_query() {
    let mut s = Session::new(exec::PREVIEW_ROWS + 1);
    s.keys("/numbers\n\n");
    assert!(
        s.status()
            .contains(&format!("TRUNCATED at {} rows", exec::PREVIEW_ROWS))
    );
}

#[test]
fn an_error_keeps_the_previous_result() {
    let mut s = Session::new(0);
    s.keys(":select name from people\n");
    s.keys(":select nope from nowhere\n");
    assert!(s.status().contains("no such table"));
    assert!(s.shows("Grace"));
}

#[test]
fn prompt_editing_and_escape() {
    let mut s = Session::new(0);
    s.keys(":select 1 junk");
    s.ctrl('w');
    assert!(s.status().starts_with(":select 1 "));
    s.ctrl('u');
    assert_eq!(s.status().trim_end(), ":");
    s.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(s.status().contains("READ-ONLY"));
}

#[test]
fn panes_switch_with_tab_and_ctrl_w() {
    let mut s = Session::new(0);
    s.keys(":select n from (select 1 as n union all select 2)\n");
    s.ctrl('w');
    s.keys("h"); // catalog
    s.keys("j");
    assert!(s.status().contains("row 1/2")); // grid cursor did not move
    s.keys("\tj"); // back to the grid
    assert!(s.status().contains("row 2/2"));
}

#[test]
fn q_quits() {
    let mut s = Session::new(0);
    assert!(!s.app.quit);
    s.keys("q");
    assert!(s.app.quit);
}

#[test]
fn slash_searches_the_catalog_as_you_type() {
    let mut s = Session::new(0);
    s.keys("/peo");
    // The cursor has already moved, before Enter.
    s.keys("\nl");
    assert!(s.shows("▾ people"));

    // Esc puts the cursor back where the search began.
    s.keys("gg/numb");
    s.press(KeyCode::Esc, KeyModifiers::NONE);
    s.keys("l");
    assert!(s.shows("▾ adults"));
}

#[test]
fn search_in_the_grid_finds_cells_and_n_repeats() {
    let mut s = Session::new(0);
    s.keys(":select name, age from people order by id\n");
    s.keys("/8\n"); // only Grace's age, 85, contains an 8
    assert!(s.status().contains("row 2/3 · col 2/2"));

    s.keys("gg0/a\n"); // Ada, Grace: lower-case pattern ignores case
    assert!(s.status().contains("row 1/3 · col 1/2"));
    s.keys("n");
    assert!(s.status().contains("row 2/3 · col 1/2"));
    s.keys("n"); // wraps round to Ada
    assert!(s.status().contains("row 1/3 · col 1/2"));
    s.keys("N");
    assert!(s.status().contains("row 2/3 · col 1/2"));

    s.keys("/zzz\n");
    assert!(s.status().contains("not found: zzz"));
    assert!(s.status().contains("row 2/3")); // and the cursor stayed put
}

#[test]
fn question_mark_shows_the_keys_until_any_key() {
    let mut s = Session::new(0);
    s.keys("?");
    assert!(s.shows("re-read from the database"));
    s.keys("j");
    assert!(!s.shows("re-read from the database"));
}

#[test]
fn enter_in_the_grid_shows_the_whole_cell() {
    let mut s = Session::new(0);
    let long = "x".repeat(60);
    s.keys(&format!(":select '{long}' as v\n"));
    assert!(!s.shows(&long)); // cut short in the grid
    s.keys("\n");
    assert!(s.shows(&long));
    s.keys("q");
    assert!(!s.shows(&long));
    assert!(!s.app.quit); // q closed the cell view, not gridpnt
}

#[test]
fn a_cut_off_message_can_be_read_in_full() {
    let mut s = Session::new(0);
    let table = format!("t_{}_end", "x".repeat(120));
    s.keys(&format!(":select * from {table}\n"));
    // Only the start fits, so the status line says how to see the rest.
    assert!(s.status().contains("no such table"));
    assert!(s.status().contains("g< shows all"));
    assert!(!s.shows("_end"));

    s.keys("g<");
    assert!(s.shows("_end"));
    s.keys("y");
    assert!(s.app.take_clipboard().unwrap().contains("_end"));
    s.keys("q");
    assert!(!s.shows("_end"));
    assert!(!s.app.quit); // q closed the message, not gridpnt
}

#[test]
fn infinity_is_spelled_out() {
    let mut s = Session::new(0);
    s.keys(":select 1e999 as up, -1e999 as down\n");
    assert!(s.shows("Infinity"));
    assert!(s.shows("-Infinity"));
}

#[test]
fn y_copies_cells_rows_and_names() {
    let mut s = Session::new(0);
    s.keys("Gy");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("people"));

    s.keys("Y");
    let skeleton = s.app.take_clipboard().unwrap();
    assert_eq!(
        skeleton,
        "SELECT\n    id,\n    name,\n    age,\n    score,\n    photo\nFROM \"people\"\nLIMIT 100"
    );
    assert!(exec::run(&mut s.sqlite, &skeleton).is_ok());

    s.keys(":select name, age from people order by id\n");
    s.keys("y");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("Ada"));
    s.keys("jY");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("Grace\t85"));
    assert!(s.status().contains("copied 8 characters"));
}

#[test]
fn sql_sent_from_an_editor_runs_like_typed_sql() {
    let mut s = Session::new(0);
    s.app.on_remote("select name from people where age > 80".into());
    s.settle();
    assert!(s.shows("Grace"));
    assert!(s.status().contains("row 1/1"));

    s.app.on_remote("delete from people".into());
    s.settle();
    assert!(s.status().contains("refused (read-only)"));
}

#[test]
fn colon_w_exports_current_result_to_csv_json_and_markdown() {
    let mut s = Session::new(0);
    let base = std::env::temp_dir().join(format!("gridpnt-export-{}", std::process::id()));

    // Before any query, exporting reports that there is nothing to export.
    let csv = base.with_extension("csv");
    s.keys(&format!(":w {}\n", csv.display()));
    assert!(s.status().contains("nothing to export"));

    // Run a query, then export all three formats.
    s.keys(":select id, name, age from people order by id\n");
    for (ext, check) in [
        ("csv", "1,Ada,36"),
        ("json", "\"name\": \"Ada\""),
        ("md", "| id | name | age |"),
    ] {
        let file = base.with_extension(ext);
        let _ = std::fs::remove_file(&file);
        s.keys(&format!(":w {}\n", file.display()));
        assert!(s.status().contains("exported 3 rows"), "{}", s.status());
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.contains(check), "{ext}:\n{written}");
        std::fs::remove_file(&file).unwrap();
    }

    // Unknown extension is refused clearly.
    s.keys(":w /tmp/nope.txt\n");
    assert!(s.status().contains("unknown export format"));
}

#[test]
fn no_color_theme_never_paints_rgb_or_indexed_colors() {
    let db = TempDb::new(0);
    let sqlite = Sqlite::open(&db.path).unwrap();
    let plain = Theme::default().for_depth(ColorDepth::None);
    let mut app = App::with_theme(sqlite.label(), Some("prod".into()), plain);
    let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
    terminal.draw(|frame| app.draw(frame)).unwrap();

    let buf = terminal.backend().buffer();
    for cell in buf.content() {
        assert_eq!(cell.fg, Color::Reset, "unexpected fg colour in NO_COLOR mode");
        assert_eq!(cell.bg, Color::Reset, "unexpected bg colour in NO_COLOR mode");
    }
}

#[test]
fn huge_vim_counts_clamp_instead_of_overflowing() {
    let mut s = Session::new(50);
    s.keys(":select n from numbers\n");
    s.screen();

    // Exceeds `isize::MAX / half_page` and `isize::MAX` and `usize::MAX`.
    s.keys("999999999999999999");
    s.ctrl('d');
    assert!(s.status().contains("row 50/50"), "{}", s.status());

    s.keys("999999999999999999");
    s.ctrl('u');
    assert!(s.status().contains("row 1/50"), "{}", s.status());

    s.keys("9999999999999999999j");
    assert!(s.status().contains("row 50/50"), "{}", s.status());

    s.keys("99999999999999999999999k");
    assert!(s.status().contains("row 1/50"), "{}", s.status());

    s.keys("99999999999999999999999G");
    assert!(s.status().contains("row 50/50"), "{}", s.status());
}

#[test]
fn ctrl_w_in_prompt_handles_multibyte_whitespace() {
    let mut s = Session::new(0);
    // U+00A0 (2-byte NBSP) and U+3000 (3-byte ideographic space) must not panic.
    s.keys(":select\u{00a0}junk");
    s.ctrl('w');
    s.keys("1");
    s.keys("\u{3000}日本語");
    s.ctrl('w');
    s.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(s.status().contains("READ-ONLY"));
}

#[test]
fn tiny_terminals_draw_without_panicking() {
    let db = TempDb::new(5);
    let mut sqlite = Sqlite::open(&db.path).unwrap();
    let mut app = App::new(sqlite.label(), Some("prod".into()));
    // Load root catalog and a query result so both panes have content.
    for req in app.take_requests() {
        if let Request::Children { path, .. } = req {
            let result = sqlite.children(&path);
            app.on_response(Response::Children { path, result });
        }
    }
    let result = exec::run(&mut sqlite, "SELECT id, name FROM people");
    app.on_response(Response::Ran {
        result,
        elapsed: Duration::from_millis(2),
    });

    for (w, h) in [(1, 1), (1, 2), (2, 1), (2, 2), (5, 2), (5, 3), (10, 4), (11, 2)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        app.on_key(KeyEvent::new(KeyCode::Char(':'), KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        terminal.draw(|frame| app.draw(frame)).unwrap();
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        terminal.draw(|frame| app.draw(frame)).unwrap();
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    }
}
