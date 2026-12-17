//! The interface, driven by keys and drawn to an in-memory screen.
//!
//! `Session` stands in for the real event loop: it passes the app's
//! requests to a real SQLite backend and feeds the answers straight back,
//! so each key press is fully handled before the next.

mod common;

use common::TempDb;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::backend::{Backend, CatalogNode, NodeKind};
use gridpnt::erd::{Diagram, Scope};
use gridpnt::tui::App;
use gridpnt::tui::keys::{self, BINDINGS, Command, Lookup, Pane};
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
        Self::open(TempDb::new(rows))
    }

    /// A session on `db`, with its catalog loaded.
    fn open(db: TempDb) -> Self {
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
                server_read_only_off: None,
                elapsed: Duration::from_millis(7),
            };
            let response = match request {
                Request::Children { path, .. } => {
                    let result = self.sqlite.children(&path);
                    Response::Children {
                        path,
                        result,
                        billed: None,
                    }
                }
                Request::Skeleton { path } => Response::Skeleton {
                    result: worker::select_skeleton(&mut self.sqlite, None, &path),
                },
                Request::Erd { scope } => Response::Erd {
                    result: worker::draw_erd(&mut self.sqlite, None, &scope),
                },
                Request::Preview { path } => ran(exec::preview(&mut self.sqlite, &path)),
                Request::Run { sql } => ran(exec::run(&mut self.sqlite, &sql)),
                Request::RunWrite { sql } => ran(exec::run_confirmed_write(&mut self.sqlite, &sql)),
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

/// When the server refused gridpnt's read-only mode, the footer says so
/// beside the READ-ONLY badge (SAFE-004).
#[test]
fn the_footer_says_when_the_server_is_not_read_only() {
    let mut s = Session::new(1);
    assert!(!s.status().contains("SERVER NOT READ-ONLY"));
    let result = exec::run(&mut s.sqlite, "SELECT 1");
    s.app.on_response(Response::Ran {
        result,
        server_read_only_off: Some("the server refused it".into()),
        elapsed: Duration::from_millis(1),
    });
    assert!(s.status().contains("SERVER NOT READ-ONLY"), "{}", s.status());
}

/// A connection whose certificate checks the person turned off says so in
/// the footer, always (DIST-003).
#[test]
fn the_footer_says_when_certificates_are_not_checked() {
    let mut s = Session::new(1);
    assert!(!s.status().contains("TLS UNVERIFIED"));
    s.app = std::mem::replace(&mut s.app, App::new("x".into(), None)).with_tls_unverified(true);
    assert!(s.status().contains("TLS UNVERIFIED"), "{}", s.status());
}

/// On a document store billed per read, opening a table reads a sample of
/// its documents to learn the fields. The footer says so the first time
/// on the connection, and not again (SAFE-008).
#[test]
fn the_footer_says_once_that_browsing_reads_billed_documents() {
    let mut s = Session::new(1);
    let notice = "browsing reads billed documents";
    assert!(!s.status().contains(notice));
    let field = |name: &str| CatalogNode {
        name: name.into(),
        kind: NodeKind::Column,
        detail: "string".into(),
        has_children: false,
    };
    let reason = gridpnt::backend::billing::FIRESTORE;
    s.app.on_response(Response::Children {
        path: vec!["people".into()],
        result: Ok(vec![field("name")]),
        billed: Some(reason),
    });
    let status = s.status();
    assert!(status.contains(notice), "{status}");

    // A later message replaces it, and the next billed listing on the same
    // connection does not bring it back.
    s.keys(":SELECT 1\n");
    s.app.on_response(Response::Children {
        path: vec!["orders".into()],
        result: Ok(vec![field("total")]),
        billed: Some(reason),
    });
    assert!(!s.status().contains(notice), "{}", s.status());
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
    assert!(s.status().contains("row 107/500"));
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
fn a_running_read_is_noticed_so_quitting_can_cancel_it() {
    let mut s = Session::new(0);
    // Queue a query without answering it, as if it were still running.
    s.app.on_remote("select 1".into());
    assert!(s.app.read_in_progress());
    s.settle();
    assert!(!s.app.read_in_progress());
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

/// `?` shows the keys until a key it does not take for scrolling.
#[test]
fn question_mark_shows_the_keys_until_another_key() {
    let mut s = Session::new(0);
    s.keys("?");
    assert!(s.shows("re-read from the database"));
    s.keys("j");
    assert!(s.shows("re-read from the database"), "j scrolls the keys");
    s.keys("x");
    assert!(!s.shows("re-read from the database"));
    assert!(!s.app.quit);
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
            app.on_response(Response::Children {
                path,
                result,
                billed: None,
            });
        }
    }
    let result = exec::run(&mut sqlite, "SELECT id, name FROM people");
    app.on_response(Response::Ran {
        result,
        server_read_only_off: None,
        elapsed: Duration::from_millis(2),
    });

    for (w, h) in [(1, 1), (1, 2), (2, 1), (2, 2), (5, 2), (5, 3), (10, 4), (11, 2)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        app.on_key(KeyEvent::new(KeyCode::Char(':'), KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        terminal.draw(|frame| app.draw(frame)).unwrap();
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        terminal.draw(|frame| app.draw(frame)).unwrap();
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        terminal.draw(|frame| app.draw(frame)).unwrap();
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        terminal.draw(|frame| app.draw(frame)).unwrap();
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    }
}

#[test]
fn s_cycles_column_sort_with_typed_order_and_nulls_last() {
    let mut s = Session::new(0);
    s.keys(":select name, age, score from people order by id\n");

    // Move to `score` (col 3: 9.5, NULL, 7.0) and sort ascending -> 7.0, 9.5, NULL.
    s.keys("2ls");
    assert!(s.shows("score ▲"), "{}", s.screen().join("\n"));
    assert!(s.status().contains("sorted by score asc"), "{}", s.status());
    s.keys("ggY");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("Li\nnus\t17\t7.0"));
    s.keys("GY");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("Grace\t85\tNULL"));

    // Press `s` again -> descending: 9.5, 7.0, NULL (NULL still last!).
    s.keys("s");
    assert!(s.shows("score ▼"), "{}", s.screen().join("\n"));
    assert!(s.status().contains("sorted by score desc"), "{}", s.status());
    s.keys("ggY");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("Ada\t36\t9.5"));
    s.keys("GY");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("Grace\t85\tNULL"));

    // Press `s` a third time -> cleared back to original query order (Ada, Grace, Li\nnus).
    s.keys("s");
    assert!(!s.shows("score ▲") && !s.shows("score ▼"));
    assert!(s.status().contains("sort cleared"), "{}", s.status());
    s.keys("ggY");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("Ada\t36\t9.5"));
    s.keys("GY");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("Li\nnus\t17\t7.0"));

    // Numeric ordering sorts 2 < 10 < 100 rather than lexicographically.
    s.keys(":select 100 as n union all select 2 union all select 10\n");
    s.keys("s");
    s.keys("ggy");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("2"));
    s.keys("Gy");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("100"));
}

#[test]
fn f_filters_rows_live_restores_on_escape_clears_with_shift_f_and_exports_visible_view() {
    let mut s = Session::new(0);
    s.keys(":select id, name, age from people order by id\n");

    // Start typing a filter: rows update live before Enter.
    s.keys("fa");
    assert!(s.shows("Ada") && s.shows("Grace") && !s.shows("Li↵nus"));
    // Esc cancels and restores all 3 rows.
    s.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(s.shows("Li↵nus"));
    assert!(s.status().contains("row 1/3 · col 1/3"), "{}", s.status());

    // Apply filter with Enter: smartcase `a` matches Ada and Grace; status shows `(of 3)` and active filter.
    s.keys("fa\n");
    assert!(s.status().contains("row 1/2 (of 3)"), "{}", s.status());
    assert!(s.status().contains("filter: a"), "{}", s.status());

    // Sort by `age` desc (col 3) while filtered: Grace (85) then Ada (36).
    s.keys("2ls");
    s.keys("s");
    assert!(s.shows("age ▼"));

    // `:w FILE` exports the active sorted and filtered view, not raw unsorted rows.
    let file = std::env::temp_dir().join(format!("gridpnt-filtered-export-{}.csv", std::process::id()));
    let _ = std::fs::remove_file(&file);
    s.keys(&format!(":w {}\n", file.display()));
    assert!(s.status().contains("exported 2"), "{}", s.status());
    let csv = std::fs::read_to_string(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(csv, "id,name,age\n2,Grace,85\n1,Ada,36\n");

    // Re-opening `f` prefills the active filter; typing an unmatched pattern shows `0/3 filtered`
    // and grid actions (`y`, `Y`, `Enter`, `/`) stay safe without panicking.
    s.keys("fzzz\n");
    assert!(s.status().contains("0/3 filtered"), "{}", s.status());
    s.keys("yY\n");
    assert!(s.app.take_clipboard().is_none());
    s.keys("/x\n");
    assert!(s.status().contains("not found: x"), "{}", s.status());

    // `F` clears the filter and brings all rows back.
    s.keys("F");
    assert!(s.status().contains("filter cleared"), "{}", s.status());
    assert!(s.status().contains("row 1/3 ·"), "{}", s.status());
    assert!(s.shows("Li↵nus"));
}

#[test]
fn shift_e_copies_an_erd_of_the_table_under_the_cursor() {
    let db = TempDb::new(0);
    rusqlite::Connection::open(&db.path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL);
             CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL REFERENCES customers(id));",
        )
        .unwrap();
    let mut s = Session::open(db);
    let diagram = "\
erDiagram
    %% 1 foreign key points at a table outside this diagram; its column says where.
    orders {
        integer id PK
        integer customer_id FK \"-> customers.id\"
    }
";
    s.keys("/orders\nE");
    assert_eq!(s.app.take_clipboard().as_deref(), Some(diagram));
    assert!(s.status().contains("copied the ERD as Mermaid"));
    assert!(!s.app.read_in_progress());
    s.keys("g<");
    assert!(s.shows("copied the ERD as Mermaid: 1 table, 0 relationships, 1 foreign key"));
    assert!(s.shows("not shown"));
    s.keys("q");

    // On a column, it is the column's table.
    s.keys("lj");
    assert!(s.shows("▾ orders"));
    s.keys("E");
    assert_eq!(s.app.take_clipboard().as_deref(), Some(diagram));

    // The key is in the help.
    s.keys("?");
    assert!(s.shows("copy an ERD (Mermaid) of the table, or of a schema's tables"));
}

#[test]
fn shift_e_on_a_schema_draws_all_its_tables_like_a_query() {
    let mut app = App::new("warehouse".into(), None);
    let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
    let mut status = |app: &mut App| {
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let y = buffer.area.height - 1;
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect::<String>()
    };
    let shift_e = KeyEvent::new(KeyCode::Char('E'), KeyModifiers::SHIFT);
    let _ = app.take_requests();
    app.on_response(Response::Children {
        path: Vec::new(),
        result: Ok(vec![CatalogNode {
            name: "sales".into(),
            kind: NodeKind::Schema,
            detail: String::new(),
            has_children: true,
        }]),
        billed: None,
    });

    app.on_key(shift_e);
    assert_eq!(
        app.take_requests(),
        [Request::Erd {
            scope: Scope::Schema(vec!["sales".into()])
        }]
    );
    // It may describe many tables, so it runs like a query: Ctrl-c cancels
    // it, quitting stops it, and a second waits for the first.
    assert!(app.read_in_progress());
    assert!(status(&mut app).contains("running"));
    app.on_key(shift_e);
    assert!(app.take_requests().is_empty());
    assert!(status(&mut app).contains("a query is already running"));

    let refusal = "sales has 250 tables, more than the 200 an ERD takes";
    app.on_response(Response::Erd {
        result: Err(refusal.into()),
    });
    assert!(!app.read_in_progress());
    assert!(status(&mut app).contains(refusal));
    assert!(app.take_clipboard().is_none());

    // A diagram too large for the terminal to copy is not copied.
    app.on_key(shift_e);
    let _ = app.take_requests();
    app.on_response(Response::Erd {
        result: Ok(Diagram {
            text: "erDiagram\n".repeat(8_000),
            tables: 200,
            relationships: 0,
            outside: 0,
            declares_foreign_keys: false,
        }),
    });
    assert!(app.take_clipboard().is_none());
    assert!(status(&mut app).contains("the ERD is too large to copy through the terminal"));
}

#[test]
fn catalog_column_detail_shows_in_status_line_and_g_less_overlay() {
    let path = std::env::temp_dir().join(format!("gridpnt-cat-detail-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE very_long_parent_table_name_for_fk_detail (parent_identifier_col INTEGER PRIMARY KEY);
             CREATE TABLE child_items (
                 id INTEGER PRIMARY KEY,
                 parent_ref INTEGER NOT NULL REFERENCES very_long_parent_table_name_for_fk_detail(parent_identifier_col)
             );",
        )
        .unwrap();
    }

    let sqlite = Sqlite::open(&path).unwrap();
    let mut app = App::new(sqlite.label(), None);
    let mut terminal = Terminal::new(TestBackend::new(80, 15)).unwrap();
    let mut sqlite = sqlite;
    // Settle initial root catalog.
    for req in app.take_requests() {
        if let Request::Children { path, .. } = req {
            let result = sqlite.children(&path);
            app.on_response(Response::Children {
                path,
                result,
                billed: None,
            });
        }
    }
    // Open `child_items` (first table alphabetically) and move down to `parent_ref`.
    for c in ['l', 'l', 'j'] {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        for req in app.take_requests() {
            if let Request::Children { path, .. } = req {
                let result = sqlite.children(&path);
                app.on_response(Response::Children {
                    path,
                    result,
                    billed: None,
                });
            }
        }
    }
    // Status line shows column detail (cut with `g< shows all`), and `g<` opens full FK target.
    terminal.draw(|frame| app.draw(frame)).unwrap();
    let buf = terminal.backend().buffer();
    let status: String = (0..buf.area.width)
        .map(|x| buf[(x, buf.area.height - 1)].symbol())
        .collect();
    assert!(status.contains("fk ->"), "{status}");
    assert!(status.contains("g< shows all"), "{status}");

    app.on_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Char('<'), KeyModifiers::NONE));
    terminal.draw(|frame| app.draw(frame)).unwrap();
    let buf = terminal.backend().buffer();
    let all_text: String = (0..buf.area.height)
        .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all_text.contains("very_long_parent_table_name_for_fk_detail"),
        "{all_text}"
    );
    app.on_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(
        app.take_clipboard().as_deref(),
        Some("integer not null fk -> very_long_parent_table_name_for_fk_detail.parent_identifier_col")
    );

    drop(sqlite);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn guarded_write_mode_requires_typed_confirmation_and_warns_without_where() {
    let db = TempDb::new(0);
    let sqlite = Sqlite::open_writable(&db.path).unwrap().with_label("dev_db".into());
    let mut s = Session {
        app: App::new(sqlite.label(), Some("prod".into())).with_write_enabled(true),
        sqlite,
        terminal: Terminal::new(TestBackend::new(100, 24)).unwrap(),
        _db: db,
    };
    s.settle();

    assert!(s.status().contains("WRITE-ENABLED"), "{}", s.status());
    assert!(s.status().contains("PROD"), "{}", s.status());

    // Scoped UPDATE opens CONFIRM WRITE showing connection, env, and statement.
    s.keys(":update people set age = 42 where id = 1\n");
    assert!(s.shows("CONFIRM WRITE"));
    assert!(s.shows("dev_db") && s.shows("PROD"));
    assert!(s.shows("update people set age = 42 where id = 1"));
    assert!(!s.shows("affect EVERY row"));

    // Wrong confirmation does NOT run the write.
    s.keys("wrong\n");
    assert!(s.shows("CONFIRM WRITE"));
    assert!(s.status().contains("type \"dev_db\" to confirm"), "{}", s.status());

    // Clear and type the exact connection name -> executes and commits.
    s.ctrl('u');
    s.keys("dev_db\n");
    assert!(!s.shows("CONFIRM WRITE"));
    assert!(s.shows("rows_affected"));
    s.keys(":select age from people where id = 1\n");
    assert!(s.shows("42"));

    // Remote writes also open CONFIRM WRITE and never auto-execute.
    s.app.on_remote("DELETE FROM people WHERE id = 3".into());
    s.settle();
    assert!(s.shows("CONFIRM WRITE"));
    s.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(s.status().contains("write cancelled"));

    // Unguarded DELETE without WHERE shows distinct red warning and requires `<conn> ALL ROWS`.
    s.keys(":delete from people\n");
    assert!(s.shows("WARNING: UPDATE/DELETE without WHERE will affect EVERY row!"));
    s.keys("dev_db\n"); // plain connection name is NOT enough!
    assert!(s.shows("CONFIRM WRITE"));
    assert!(s.status().contains("dev_db ALL ROWS"), "{}", s.status());

    s.ctrl('u');
    s.keys("dev_db ALL ROWS\n");
    assert!(!s.shows("CONFIRM WRITE"));
    s.keys(":select count(*) as n from people\n");
    assert!(s.shows("0"));

    // Multi-statement input stays refused even in write-enabled mode.
    s.keys(":delete from people where id = 1; drop table people\n");
    assert!(s.status().contains("refused:"), "{}", s.status());
    assert!(!s.shows("CONFIRM WRITE"));
}

#[test]
fn agent_review_overlay_shows_proposals_and_runs_edits_or_rejects_them() {
    use gridpnt::audit::{AuditEntry, AuditLog};
    use gridpnt::review::ReviewStore;

    let state_dir = std::env::temp_dir().join(format!("gridpnt-app-review-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state_dir);
    let store = ReviewStore::in_dir(state_dir.clone());
    let audit = AuditLog::at(state_dir.join("audit.jsonl"));

    audit
        .append(&AuditEntry {
            time: "2026-11-29T10:00:00Z".into(),
            actor: "mcp:test".into(),
            connection: "dev_db".into(),
            tool: "run_query",
            statement: "SELECT name FROM people WHERE id = 2".into(),
            classification: "read",
            row_count: Some(1),
            truncated: false,
            elapsed_ms: 3,
            outcome: "ok",
            error: None,
        })
        .unwrap();
    store
        .propose(
            "dev_db",
            "UPDATE people SET age = 50 WHERE id = 1",
            "write",
            false,
            Some("fix Ada age".into()),
        )
        .unwrap();
    store
        .propose("dev_db", "DELETE FROM people", "write", true, Some("bad wipe".into()))
        .unwrap();

    let db = TempDb::new(0);
    let sqlite = Sqlite::open_writable(&db.path).unwrap().with_label("dev_db".into());
    let mut s = Session {
        app: App::new(sqlite.label(), Some("dev".into()))
            .with_write_enabled(true)
            .with_review_store(store.clone()),
        sqlite,
        terminal: Terminal::new(TestBackend::new(110, 24)).unwrap(),
        _db: db,
    };
    s.settle();

    // Press `a` to open Agent Review overlay.
    s.keys("a");
    assert!(s.shows("agent review: dev_db"));
    assert!(s.shows("[PROPOSED WRITE]") && s.shows("[NO WHERE]"));
    assert!(s.shows("[RAN ok]"));

    // Reject the top unguarded DELETE proposal with `x`.
    s.keys("x");
    assert!(s.status().contains("proposal rejected"));
    assert!(s.shows("[REJECTED]"));

    // Top item is now the remaining pending UPDATE proposal; run it with Enter -> opens CONFIRM WRITE.
    s.keys("\n");
    assert!(s.shows("CONFIRM WRITE"));
    assert!(s.shows("UPDATE people SET age = 50 WHERE id = 1"));
    s.keys("dev_db\n");
    s.keys(":select age from people where id = 1\n");
    assert!(s.shows("50"));

    // Re-open `a`, navigate down to the agent-run SELECT, edit (`e`) and re-run it.
    s.keys("aG");
    s.keys("e\n");
    assert!(s.shows("Grace"));

    let _ = std::fs::remove_dir_all(&state_dir);
}

/// The header shows the gridpnt badge and the two views, the data (with
/// the pane that has focus) and the review queue; `gt`, `gT`, `1gt` and
/// `2gt` move between views and `Tab` and `Shift-Tab` between the data
/// view's panes; bare digits stay counts (IFACE-021, IFACE-036).
#[test]
fn views_are_numbered_and_moved_between_with_gt() {
    let mut s = Session::new(20);
    let header = s.screen()[0].clone();
    assert!(
        header.contains("gridpnt") && header.contains("1 data (catalog)") && header.contains("2 review"),
        "{header}"
    );
    assert_eq!((s.app.view(), s.app.pane()), (0, "catalog"));
    s.keys("\t");
    assert_eq!(
        (s.app.view(), s.app.pane()),
        (0, "result"),
        "Tab moves between panes, not views"
    );
    assert!(s.screen()[0].contains("1 data (result)"));
    s.press(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(s.app.pane(), "catalog");
    s.keys("\t");

    s.keys("gt");
    assert_eq!(s.app.view(), 1, "the review queue is view 2");
    assert!(s.shows("review"));
    s.keys("gt");
    assert_eq!(
        (s.app.view(), s.app.pane()),
        (0, "result"),
        "back to the pane that last had focus"
    );
    s.keys("gT");
    assert_eq!(s.app.view(), 1);
    s.keys("1gt");
    assert_eq!(s.app.view(), 0);
    s.keys("2gt");
    assert_eq!(s.app.view(), 1);
    s.keys("2gt");
    assert_eq!(s.app.view(), 1);
    s.keys("9gt");
    assert_eq!(s.app.view(), 1);
    s.keys("1gt");
    assert_eq!(s.app.view(), 0);
    s.keys("9gt");
    assert!(s.status().contains("there are 2 views"), "{}", s.status());

    // Digits are counts: `12gg` goes to row 12, as `12G` does.
    s.keys(":select n from numbers\n");
    s.keys("12gg");
    assert!(s.status().contains("row 12/20"), "{}", s.status());
}

/// `Ctrl-c` stops running work if there is any, and otherwise quits
/// (IFACE-031).
#[test]
fn ctrl_c_cancels_work_and_otherwise_quits() {
    let mut s = Session::new(3);
    // A query is running while its request is still with the worker.
    s.app.on_key(KeyEvent::new(KeyCode::Char(':'), KeyModifiers::NONE));
    for c in "select 1".chars() {
        s.app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    s.app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    s.app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(s.app.take_cancel());
    assert!(!s.app.quit);
    s.settle();
    s.ctrl('c');
    assert!(s.app.quit);
}

/// `Ctrl-l` redraws and re-reads local state, here the colours; a bad
/// `colors.ini` falls back to the default and says so in the footer
/// (IFACE-030, IFACE-036).
#[test]
fn ctrl_l_redraws_and_a_bad_colors_file_is_reported_in_the_footer() {
    fn bad_colours() -> (Theme, Option<String>) {
        (
            Theme::default(),
            Some("colors.ini: line 2: no such colour; using the default colours".into()),
        )
    }
    let mut s = Session::new(3);
    s.app = App::new("testdb".into(), None).with_theme_source(bad_colours);
    s.settle();
    assert!(s.status().contains("using the default colours"), "{}", s.status());
    s.keys("x");
    assert!(!s.app.take_redraw());
    s.ctrl('l');
    assert!(s.app.take_redraw());
    assert!(s.status().contains("using the default colours"));
}

/// `Ctrl-e` at the `:` prompt hands the statement to the person's editor,
/// and what comes back waits at the prompt, lines and comments kept, to be
/// run with Enter (IFACE-038).
#[test]
fn ctrl_e_edits_the_statement_in_the_persons_editor() {
    let mut s = Session::new(3);
    s.keys(":select");
    s.ctrl('e');
    assert_eq!(s.app.take_edit_request().as_deref(), Some("select"));
    s.app.on_edited(Ok("select n -- the numbers\nfrom numbers\n".into()));
    assert!(s.app.take_requests().is_empty(), "nothing runs until Enter");
    s.keys("\n");
    assert!(s.status().contains("row 1/3"), "{}", s.status());

    s.keys(":x");
    s.ctrl('e');
    let _ = s.app.take_edit_request();
    s.app.on_edited(Err(
        "the editor vi would not start or ended with an error; nothing was changed".into(),
    ));
    // The line typed so far stays at the prompt; leaving it shows why.
    s.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(s.status().contains("the editor vi would not"), "{}", s.status());
}

/// `v` selects a block of cells, `y` copies it as tab-separated lines and
/// ends the selection, `c` copies the column's name, and `Esc` drops a
/// selection without copying (NAV-006).
#[test]
fn v_selects_a_block_and_c_copies_the_column_name() {
    let mut s = Session::new(0);
    s.keys(":select id, name, age from people order by id\n");
    s.keys("lc");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("name"));

    s.keys("vjly");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("Ada\t36\nGrace\t85"));
    s.keys("y");
    assert_eq!(
        s.app.take_clipboard().as_deref(),
        Some("85"),
        "the selection ended with the copy"
    );

    s.keys("vk");
    s.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(s.status().contains("selection ended"));
    s.keys("y");
    assert_eq!(s.app.take_clipboard().as_deref(), Some("36"));
}

/// A session on `db` drawn `width` by `height`, with `app` in place of the
/// plain read-only one.
fn session_with(db: TempDb, app: impl FnOnce(String) -> App, width: u16, height: u16) -> Session {
    let sqlite = Sqlite::open(&db.path).unwrap();
    let mut session = Session {
        app: app(sqlite.label()),
        sqlite,
        terminal: Terminal::new(TestBackend::new(width, height)).unwrap(),
        _db: db,
    };
    session.settle();
    session
}

/// Show `rows` under `columns` in the result pane, as if a query returned
/// them, and move focus there.
fn show_result(s: &mut Session, columns: &[&str], rows: Vec<Vec<gridpnt::backend::Value>>) {
    s.app.on_response(Response::Ran {
        result: Ok(gridpnt::backend::ResultSet {
            columns: columns.iter().map(|c| c.to_string()).collect(),
            column_types: vec![String::new(); columns.len()],
            rows,
            truncated: false,
        }),
        server_read_only_off: None,
        elapsed: Duration::from_millis(1),
    });
    if s.app.pane() != "result" {
        s.keys("\t");
    }
}

/// The screen as rows of characters, so a column can be read by its index.
fn grid_of(screen: &[String]) -> Vec<Vec<char>> {
    screen.iter().map(|line| line.chars().collect()).collect()
}

/// The results grid keeps its header row on screen while the rows scroll
/// under it; numbers sit at the right of their column and text at the
/// left; a NULL is written out; and when the columns are wider than the
/// pane, moving sideways scrolls a whole column at a time, so the first
/// column drawn always starts at the pane's left edge (GRID-001).
#[test]
fn the_grid_has_a_fixed_header_typed_alignment_visible_nulls_and_scrolls_by_column() {
    // Fixed header: at the last of 500 rows, the header is still the top line.
    let mut s = Session::new(500);
    s.keys(":select n from numbers\n");
    let header_row = |s: &mut Session| -> (usize, usize) {
        let screen = s.screen();
        let row = screen.iter().position(|l| l.contains("│n  ")).expect("header row");
        let col = grid_of(&screen)[row].iter().position(|&c| c == 'n').unwrap();
        (row, col)
    };
    let top = header_row(&mut s);
    s.keys("G");
    assert!(s.shows("500"));
    assert_eq!(header_row(&mut s), top, "the header did not stay put");
    // The line under the header is a late row, not row 1.
    let screen = s.screen();
    let under: String = grid_of(&screen)[top.0 + 1][top.1..top.1 + 3].iter().collect();
    assert!(under.trim().parse::<u32>().unwrap() > 400, "{under}");

    // Typed alignment and visible NULLs.
    use gridpnt::backend::Value;
    show_result(
        &mut s,
        &["amount", "label", "missing"],
        vec![
            vec![Value::Integer(7), Value::Text("ab".into()), Value::Null],
            vec![Value::Integer(1234567), Value::Text("abcdefg".into()), Value::Null],
            vec![Value::Real(2.5), Value::Text("x".into()), Value::Null],
        ],
    );
    let screen = s.screen();
    let cells = grid_of(&screen);
    let header = screen.iter().position(|l| l.contains("amount")).unwrap();
    let at = |name: &str| cells[header].iter().collect::<String>().find(name).unwrap();
    // `find` gives a byte offset; the borders before it are 3 bytes each.
    let col = |name: &str| {
        let byte = at(name);
        screen[header][..byte].chars().count()
    };
    let (amount, label) = (col("amount"), col("label"));
    // `amount` is 7 wide (1234567): 7 is drawn in its last place, 2.5 ends there too.
    assert_eq!(cells[header + 1][amount + 6], '7', "{}", screen[header + 1]);
    assert_eq!(cells[header + 1][amount], ' ');
    assert_eq!(cells[header + 3][amount + 6], '5', "{}", screen[header + 3]);
    assert_eq!(cells[header + 3][amount + 4], '2');
    // Text starts at the left of its column.
    assert_eq!(cells[header + 1][label], 'a');
    assert_eq!(cells[header + 3][label], 'x');
    assert_eq!(cells[header + 3][label + 1], ' ');
    // NULL is shown, not left blank.
    let missing = col("missing");
    for row in 1..=3 {
        let shown: String = cells[header + row][missing..missing + 4].iter().collect();
        assert_eq!(shown, "NULL");
    }

    // Horizontal scrolling by whole column: six columns 30 wide, a pane 73 wide.
    let names = ["c_one", "c_two", "c_three", "c_four", "c_five", "c_six"];
    let row = names
        .iter()
        .enumerate()
        .map(|(i, _)| Value::Text(((b'a' + i as u8) as char).to_string().repeat(30)))
        .collect();
    show_result(&mut s, &names, vec![row]);
    let first_drawn = |s: &mut Session| -> String {
        let screen = s.screen();
        let header = screen.iter().position(|l| l.contains("c_")).unwrap();
        // The grid's left border is the third `│` on the line, after the
        // catalog's two.
        let line: Vec<char> = screen[header].chars().collect();
        let left = line.iter().enumerate().filter(|(_, c)| **c == '│').nth(2).unwrap().0;
        line[left + 1..]
            .iter()
            .collect::<String>()
            .split_whitespace()
            .next()
            .unwrap()
            .to_string()
    };
    assert_eq!(first_drawn(&mut s), "c_one");
    s.keys("l");
    assert_eq!(first_drawn(&mut s), "c_one", "the second column still fits");
    s.keys("l");
    assert_eq!(first_drawn(&mut s), "c_two", "scrolled by exactly one column");
    assert!(!s.shows(&"a".repeat(30)), "the first column is gone entirely");
    assert!(s.shows(&"b".repeat(30)), "the second column is whole");
    s.keys("$");
    assert_eq!(first_drawn(&mut s), "c_five");
    assert!(s.shows(&"f".repeat(30)));
    s.keys("0");
    assert_eq!(first_drawn(&mut s), "c_one");
}

/// Enter on a cell holding nested data lays it out, one element to a line
/// and indented by depth: JSON objects and arrays, and the struct and list
/// text DuckDB, ClickHouse and Spark write; text that only looks bracketed
/// is left alone (GRID-002).
#[test]
fn the_cell_inspector_lays_out_nested_values() {
    use gridpnt::backend::Value;
    let mut s = Session::new(0);
    let cases = [
        (
            r#"{"a":1,"b":[1,2],"c":{"d":"x, y"},"e":[]}"#,
            "{\n  \"a\": 1,\n  \"b\": [\n    1,\n    2\n  ],\n  \"c\": {\n    \"d\": \"x, y\"\n  },\n  \"e\": []\n}",
        ),
        ("[1, 2, 3]", "[\n  1,\n  2,\n  3\n]"),
        (
            "{'name': Ada, 'tags': [x, y], 'home': {'city': 'Lon, don'}}",
            "{\n  'name': Ada,\n  'tags': [\n    x,\n    y\n  ],\n  'home': {\n    'city': 'Lon, don'\n  }\n}",
        ),
        // Already laid out JSON is laid out the same way, not doubled up.
        ("{\n    \"a\": [ 1 ]\n}", "{\n  \"a\": [\n    1\n  ]\n}"),
        // Not nested values: shown as they are.
        ("[WIP] fix it, later", "[WIP] fix it, later"),
        ("[a] and [b]", "[a] and [b]"),
        ("{unclosed, 'quote}", "{unclosed, 'quote}"),
        ("plain, text", "plain, text"),
    ];
    for (value, shown) in cases {
        show_result(&mut s, &["v"], vec![vec![Value::Text(value.into())]]);
        s.keys("\n");
        // The whole cell view holds the laid-out text, and `y` copies it.
        s.keys("y");
        assert_eq!(s.app.take_clipboard().as_deref(), Some(shown), "for {value}");
        if shown.contains('\n') {
            let first_inner = shown.lines().nth(1).unwrap();
            assert!(
                s.shows(first_inner),
                "{first_inner} not on screen:\n{}",
                s.screen().join("\n")
            );
        }
        s.keys("q");
        // In the grid itself the value stays on one line.
        s.keys("y");
        assert_eq!(s.app.take_clipboard().as_deref(), Some(value));
    }
}

/// A catalog with many tables, to page through.
fn many_tables() -> TempDb {
    let db = TempDb::new(0);
    let conn = rusqlite::Connection::open(&db.path).unwrap();
    for i in 0..40 {
        conn.execute_batch(&format!("CREATE TABLE t{i:02} (id INTEGER);"))
            .unwrap();
    }
    db
}

/// The vim motions work in every pane: counts, `gg` and `G`, `Ctrl-d` and
/// `Ctrl-u` move the catalog's cursor as they do the grid's, `w` and `b`
/// move across the grid's columns, and the review queue and the whole-cell
/// view take the same motions (NAV-002).
#[test]
fn vim_motions_work_in_every_pane() {
    let mut s = Session::open(many_tables());
    s.screen(); // paging uses the height from the last draw
    assert_eq!(s.app.pane(), "catalog");
    // 43 rows: adults, numbers, people, t00..t39.
    s.keys("5j");
    assert_eq!(s.app.cursor().0, 5);
    s.keys("2k");
    assert_eq!(s.app.cursor().0, 3);
    s.ctrl('d');
    let half = s.app.cursor().0 - 3;
    assert!(half > 1, "Ctrl-d moved {half}");
    s.ctrl('u');
    assert_eq!(s.app.cursor().0, 3);
    s.keys("2");
    s.ctrl('d');
    assert_eq!(s.app.cursor().0, 3 + 2 * half);
    s.keys("2");
    s.ctrl('u');
    assert_eq!(s.app.cursor().0, 3);
    s.keys("G");
    assert_eq!(s.app.cursor().0, 42);
    s.keys("gg");
    assert_eq!(s.app.cursor().0, 0);
    s.keys("12G");
    assert_eq!(s.app.cursor().0, 11);
    s.keys("7gg");
    assert_eq!(s.app.cursor().0, 6);
    s.keys("l"); // opens t03
    assert!(s.shows("▾ t03"));
    s.keys("h");
    assert!(s.shows("▸ t03"));

    // w and b across the grid's columns, with counts.
    s.keys(":select 1 as a, 2 as b, 3 as c, 4 as d\n");
    assert_eq!(s.app.pane(), "result");
    s.keys("w");
    assert_eq!(s.app.cursor(), (0, 1));
    s.keys("2w");
    assert_eq!(s.app.cursor(), (0, 3));
    s.keys("w");
    assert_eq!(s.app.cursor(), (0, 3), "w stops at the last column");
    s.keys("b");
    assert_eq!(s.app.cursor(), (0, 2));
    s.keys("5b");
    assert_eq!(s.app.cursor(), (0, 0));
    s.keys("3l");
    assert_eq!(s.app.cursor(), (0, 3));
    s.keys("2h");
    assert_eq!(s.app.cursor(), (0, 1));

    // The whole-cell view: counts, Ctrl-d/u, gg and G scroll it.
    let mut s2 = Session::new(100);
    s2.keys(":select group_concat(printf('line %03d', n), char(10)) as v from (select n from numbers order by n)\n");
    s2.keys("\n");
    let s = &mut s2;
    assert!(s.shows("line 001"));
    s.keys("5j");
    assert!(s.shows("line 006") && !s.shows("line 005"), "{}", s.screen().join("\n"));
    s.keys("2k");
    assert!(s.shows("line 004") && !s.shows("line 003"));
    s.ctrl('d');
    assert!(!s.shows("line 004"), "Ctrl-d scrolled down");
    s.ctrl('u');
    assert!(s.shows("line 004") && !s.shows("line 003"));
    s.keys("G");
    assert!(s.shows("line 100"), "{}", s.screen().join("\n"));
    s.keys("gg");
    assert!(s.shows("line 001"));
    s.keys("q");
}

/// The review queue (view 2) takes counts, `Ctrl-d`/`Ctrl-u`, `gg` and
/// `G` like the other panes (NAV-002).
#[test]
fn vim_motions_work_in_the_review_queue() {
    use gridpnt::review::ReviewStore;
    let dir = std::env::temp_dir().join(format!("gridpnt-app-review-motions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = ReviewStore::in_dir(dir.clone());
    let db = TempDb::new(0);
    let label = Sqlite::open(&db.path).unwrap().label();
    for i in 0..30 {
        store
            .propose(&label, &format!("SELECT {i} AS n"), "read", false, None)
            .unwrap();
    }
    let mut s = session_with(db, |label| App::new(label, None).with_review_store(store), 100, 30);
    s.keys("a");
    s.screen();
    // The statements in the order the queue lists them.
    let mut order = Vec::new();
    for _ in 0..30 {
        s.keys("y");
        order.push(s.app.take_clipboard().unwrap());
        s.keys("j");
    }
    let here = |s: &mut Session| {
        s.keys("y");
        s.app.take_clipboard().unwrap()
    };
    s.keys("gg");
    assert_eq!(here(&mut s), order[0]);
    s.keys("5j");
    assert_eq!(here(&mut s), order[5]);
    s.keys("2k");
    assert_eq!(here(&mut s), order[3]);
    s.ctrl('d');
    let moved = order.iter().position(|o| *o == here(&mut s)).unwrap();
    assert!(moved > 4, "Ctrl-d moved to {moved}");
    s.ctrl('u');
    assert_eq!(here(&mut s), order[3]);
    s.keys("G");
    assert_eq!(here(&mut s), order[29]);
    s.keys("10gg");
    assert_eq!(here(&mut s), order[9]);
    s.keys("20G");
    assert_eq!(here(&mut s), order[19]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `/` searches whichever pane has focus as each character is typed, the
/// grid included, and `n`/`N` repeat the search in the catalog as they do
/// in the grid (NAV-003).
#[test]
fn slash_searches_the_focused_pane_as_you_type_and_n_repeats_in_both() {
    let mut s = Session::new(0);
    // Catalog: adults, numbers, people. `e` is in numbers and people.
    s.keys("/e");
    assert_eq!(s.app.cursor().0, 1, "moved before Enter");
    s.keys("o");
    assert_eq!(s.app.cursor().0, 2, "people, the first with `eo`");
    s.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(s.app.cursor().0, 0, "Esc returns to where the search began");
    s.keys("/e\n");
    assert_eq!(s.app.cursor().0, 1);
    s.keys("n");
    assert_eq!(s.app.cursor().0, 2);
    s.keys("n");
    assert_eq!(s.app.cursor().0, 1, "wraps round");
    s.keys("N");
    assert_eq!(s.app.cursor().0, 2);
    s.keys("N");
    assert_eq!(s.app.cursor().0, 1);

    // Grid: the cell cursor follows each character typed.
    s.keys(":select name, age from people order by id\n");
    assert_eq!(s.app.pane(), "result");
    s.keys("/8");
    assert_eq!(s.app.cursor(), (1, 1), "85, before Enter");
    s.press(KeyCode::Backspace, KeyModifiers::NONE);
    s.keys("gr");
    assert_eq!(s.app.cursor(), (1, 0), "Grace, before Enter");
    s.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(s.app.cursor(), (0, 0));
    s.keys("/a\n");
    assert_eq!(s.app.cursor(), (0, 0));
    s.keys("n");
    assert_eq!(s.app.cursor(), (1, 0));
    s.keys("N");
    assert_eq!(s.app.cursor(), (0, 0));
}

/// In a catalog of more than one level, `y` on a table copies its
/// qualified name and `Y` asks for a SELECT of it by its whole path, which
/// is what is copied (EDIT-004).
#[test]
fn the_catalog_copies_a_qualified_name_or_a_select_skeleton() {
    let node = |name: &str, kind: NodeKind, has_children: bool| CatalogNode {
        name: name.into(),
        kind,
        detail: String::new(),
        has_children,
    };
    let mut app = App::new("warehouse".into(), None);
    let _ = app.take_requests();
    app.on_response(Response::Children {
        path: Vec::new(),
        result: Ok(vec![node("analytics", NodeKind::Catalog, true)]),
        billed: None,
    });
    let key = |app: &mut App, c: char| app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    let open = |app: &mut App, children: Vec<CatalogNode>| {
        key(app, 'l');
        let Some(Request::Children { path, .. }) = app.take_requests().pop() else {
            panic!("no listing asked for")
        };
        app.on_response(Response::Children {
            path,
            result: Ok(children),
            billed: None,
        });
        key(app, 'j');
    };
    open(&mut app, vec![node("sales", NodeKind::Schema, true)]);
    open(&mut app, vec![node("orders", NodeKind::Table, true)]);
    key(&mut app, 'y');
    assert_eq!(app.take_clipboard().as_deref(), Some("analytics.sales.orders"));

    key(&mut app, 'Y');
    assert_eq!(
        app.take_requests(),
        [Request::Skeleton {
            path: vec!["analytics".into(), "sales".into(), "orders".into()]
        }]
    );
    let skeleton = "SELECT\n    id\nFROM analytics.sales.orders\nLIMIT 100";
    app.on_response(Response::Skeleton {
        result: Ok(skeleton.into()),
    });
    assert_eq!(app.take_clipboard().as_deref(), Some(skeleton));

    // A column's name is qualified by its table's.
    open(&mut app, vec![node("id", NodeKind::Column, false)]);
    key(&mut app, 'y');
    assert_eq!(app.take_clipboard().as_deref(), Some("analytics.sales.orders.id"));
}

/// The connection's environment label is in the header row in read-only
/// and in write mode, under every overlay, while a prompt is open, and on
/// a terminal 40 columns wide even when the footer is full of other badges
/// (SAFE-007).
#[test]
fn the_environment_label_is_always_visible() {
    use gridpnt::review::ReviewStore;
    // In the header row, above every pane, overlay and prompt: never only
    // in the footer, which a prompt takes over, nor inside an overlay.
    fn env_shown(s: &mut Session) -> bool {
        s.screen()[0].contains("PROD")
    }
    fn every_state(s: &mut Session, write: bool) {
        assert!(env_shown(s), "at rest:\n{}", s.screen().join("\n"));
        s.keys("?");
        assert!(env_shown(s), "with ? open:\n{}", s.screen().join("\n"));
        s.press(KeyCode::Esc, KeyModifiers::NONE);
        s.keys(":select 'a long value' as v\n");
        s.keys("\n");
        assert!(env_shown(s), "with the cell open:\n{}", s.screen().join("\n"));
        s.keys("q");
        s.keys("a");
        assert!(env_shown(s), "with the review open:\n{}", s.screen().join("\n"));
        s.press(KeyCode::Esc, KeyModifiers::NONE);
        s.keys(":select");
        assert!(env_shown(s), "while typing a query:\n{}", s.screen().join("\n"));
        s.press(KeyCode::Esc, KeyModifiers::NONE);
        s.keys("/x");
        assert!(env_shown(s), "while searching:\n{}", s.screen().join("\n"));
        s.press(KeyCode::Esc, KeyModifiers::NONE);
        if write {
            s.keys(":update people set age = 1 where id = 1\n");
            assert!(s.shows("CONFIRM"));
            assert!(env_shown(s), "while confirming a write:\n{}", s.screen().join("\n"));
            s.press(KeyCode::Esc, KeyModifiers::NONE);
        }
    }
    let dir = std::env::temp_dir().join(format!("gridpnt-app-env-{}", std::process::id()));
    for width in [100, 40] {
        let read_only =
            |label| App::new(label, Some("prod".into())).with_review_store(ReviewStore::in_dir(dir.clone()));
        let mut s = session_with(TempDb::new(0), read_only, width, 20);
        every_state(&mut s, false);

        // Every other footer badge at once.
        let crowded = |label| {
            App::new(label, Some("prod".into()))
                .with_tls_unverified(true)
                .with_server_read_only_off(Some("refused".into()))
        };
        let mut s = session_with(TempDb::new(0), crowded, width, 20);
        every_state(&mut s, false);

        let db = TempDb::new(0);
        let sqlite = Sqlite::open_writable(&db.path).unwrap();
        let mut s = Session {
            app: App::new(sqlite.label(), Some("prod".into())).with_write_enabled(true),
            sqlite,
            terminal: Terminal::new(TestBackend::new(width, 20)).unwrap(),
            _db: db,
        };
        s.settle();
        every_state(&mut s, true);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Put a fresh session's focus in `pane`, one of those `?` works in.
fn session_in(pane: Pane) -> Session {
    let mut s = session_with(TempDb::new(0), |label| App::new(label, None), 110, 80);
    match pane {
        Pane::Catalog => {}
        Pane::Result => s.keys(":select 1 as v\n"),
        Pane::Cell => s.keys(":select 1 as v\n\n"),
        Pane::Review => s.keys("a"),
        other => panic!("? is not pressed in {other:?}"),
    }
    assert_eq!(s.app.focused_pane(), pane);
    s
}

/// The panes `?` can be pressed in.
const LISTED: [Pane; 4] = [Pane::Catalog, Pane::Result, Pane::Review, Pane::Cell];

/// `?` lists every binding of the pane it is pressed in, and none of any
/// other pane's. The bindings come from the key table the handlers look
/// keys up in, so a key that works cannot be missing (NAV-005).
#[test]
fn question_mark_lists_every_binding_of_the_focused_pane_and_only_those() {
    // Each line of the list says something different.
    let mut lines: Vec<String> = BINDINGS.iter().map(keys::help_line).collect();
    lines.sort();
    let count = lines.len();
    lines.dedup();
    assert_eq!(lines.len(), count, "two bindings read the same in the list");

    for pane in LISTED {
        let mut s = session_in(pane);
        s.keys("?");
        assert_eq!(s.app.focused_pane(), Pane::Help);
        let screen = s.screen().join("\n");
        assert!(screen.contains(pane.name()), "the title names the pane:\n{screen}");
        for binding in BINDINGS {
            // A pane's own keys and the ones it shares; in the data view,
            // also the prompt's, which `:`, `/` and `f` open from there.
            let in_pane = binding.panes.contains(&pane)
                || (binding.panes == [Pane::Prompt] && matches!(pane, Pane::Catalog | Pane::Result));
            let line = keys::help_line(binding);
            assert_eq!(
                screen.contains(&line),
                in_pane,
                "{pane:?}: {line:?} should {}be listed:\n{screen}",
                if in_pane { "" } else { "not " }
            );
        }
        // Closing it brings back what was open.
        s.press(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(s.app.focused_pane(), pane);
    }
}

/// Every command in the key table has a key, every key in it reaches its
/// command in each pane it is listed for (none is hidden behind another),
/// and every pane is reached by keys alone (NAV-001).
#[test]
fn every_command_is_reachable_by_a_key() {
    for command in Command::ALL {
        assert!(
            BINDINGS
                .iter()
                .any(|b| b.command == command && b.keys.iter().any(|k| !k.is_empty())),
            "{command:?} has no key"
        );
    }
    for binding in BINDINGS {
        assert!(!binding.panes.is_empty(), "{} works nowhere", binding.what);
        for pane in binding.panes {
            for strokes in binding.keys {
                assert_eq!(
                    keys::lookup(*pane, strokes),
                    Lookup::Command(binding.command),
                    "{pane:?}: {}",
                    keys::label(binding)
                );
                for typed in 1..strokes.len() {
                    assert_eq!(keys::lookup(*pane, &strokes[..typed]), Lookup::Prefix);
                }
            }
        }
    }

    // Every pane is reached from the start by keys.
    let mut s = session_in(Pane::Catalog);
    let reach = |s: &mut Session, typed: &str, pane: Pane| {
        s.keys(typed);
        assert_eq!(s.app.focused_pane(), pane, "after {typed:?}");
    };
    reach(&mut s, "?", Pane::Help);
    reach(&mut s, "x", Pane::Catalog);
    reach(&mut s, ":", Pane::Prompt);
    reach(&mut s, "select 1 as v\n", Pane::Result);
    reach(&mut s, "\n", Pane::Cell);
    reach(&mut s, "q", Pane::Result);
    reach(&mut s, "a", Pane::Review);
    reach(&mut s, "q\t", Pane::Catalog);
    let db = TempDb::new(0);
    let sqlite = Sqlite::open_writable(&db.path).unwrap();
    let mut s = Session {
        app: App::new(sqlite.label(), None).with_write_enabled(true),
        sqlite,
        terminal: Terminal::new(TestBackend::new(100, 20)).unwrap(),
        _db: db,
    };
    s.settle();
    reach(&mut s, ":delete from people where id = 1\n", Pane::Confirm);

    // Pressing any listed key in its pane is handled without harm.
    for pane in LISTED {
        for binding in BINDINGS.iter().filter(|b| b.panes.contains(&pane)) {
            for strokes in binding.keys {
                let mut s = session_in(pane);
                s.screen();
                for stroke in *strokes {
                    s.app.on_key(stroke.event());
                    s.settle();
                }
                s.screen();
            }
        }
    }
}

/// Which theme `changing_colours` gives: the default until a test moves it.
static COLOURS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn changing_colours() -> (Theme, Option<String>) {
    match COLOURS.load(std::sync::atomic::Ordering::SeqCst) {
        0 => (Theme::default(), None),
        _ => (Theme::by_name("nord").unwrap(), None),
    }
}

/// `Ctrl-l` reads the colours again, so a theme changed meanwhile is drawn,
/// and with the review queue open reads the queue again; `R` asks the
/// worker to read the catalog again from the database (IFACE-030).
#[test]
fn ctrl_l_rereads_colours_and_the_queue_and_r_reloads_the_catalog() {
    use gridpnt::review::ReviewStore;
    let state = std::env::temp_dir().join(format!("gridpnt-app-ctrl-l-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let store = ReviewStore::in_dir(state.clone());
    let mut s = Session::new(3);
    s.app = App::new("testdb".into(), None)
        .with_theme_source(changing_colours)
        .with_review_store(store.clone());
    s.settle();
    let badge = |s: &mut Session| {
        s.screen();
        s.terminal.backend().buffer()[(1, 0)].bg
    };
    assert_eq!(badge(&mut s), Theme::default().mauve);
    COLOURS.store(1, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(badge(&mut s), Theme::default().mauve, "nothing re-read unasked");
    s.ctrl('l');
    assert_eq!(badge(&mut s), Theme::by_name("nord").unwrap().mauve);

    s.keys("gt");
    assert!(!s.shows("SELECT 42"));
    store
        .propose("testdb", "SELECT 42", "read", false, Some("meanwhile".into()))
        .unwrap();
    assert!(!s.shows("SELECT 42"), "nothing re-read unasked");
    s.ctrl('l');
    assert!(s.shows("SELECT 42"), "{}", s.screen().join("\n"));
    let _ = std::fs::remove_dir_all(&state);

    // `R` on the catalog asks the database again.
    let mut s = Session::new(3);
    s.app.on_key(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::NONE));
    let asked = s.app.take_requests();
    assert!(
        asked
            .iter()
            .any(|request| matches!(request, Request::Children { refresh: true, .. })),
        "{asked:?}"
    );
}

/// The review queue shows each time as `YYYY-MM-DD HH:MM:SS` (IFACE-032).
#[test]
fn the_review_queue_shows_times_as_text() {
    use gridpnt::audit::{AuditEntry, AuditLog};
    use gridpnt::review::ReviewStore;
    let state = std::env::temp_dir().join(format!("gridpnt-app-review-time-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    AuditLog::at(state.join("audit.jsonl"))
        .append(&AuditEntry {
            time: "2026-11-29T10:04:05Z".into(),
            actor: "mcp:test".into(),
            connection: "testdb".into(),
            tool: "run_query",
            statement: "SELECT 1".into(),
            classification: "read",
            row_count: Some(1),
            truncated: false,
            elapsed_ms: 1,
            outcome: "ok",
            error: None,
        })
        .unwrap();
    let mut s = Session::new(0);
    s.app = App::new("testdb".into(), None).with_review_store(ReviewStore::in_dir(state.clone()));
    s.settle();
    s.keys("gt");
    assert!(s.shows("2026-11-29 10:04:05"), "{}", s.screen().join("\n"));
    assert!(!s.shows("2026-11-29T10:04:05Z"));
    let _ = std::fs::remove_dir_all(&state);
}

/// With nothing else to say, the footer shows key hints for the pane in
/// focus, taken from the key table (IFACE-036).
#[test]
fn the_footer_shows_key_hints_when_it_has_nothing_else_to_say() {
    let mut s = Session::new(3);
    let footer = s.status();
    for hint in ["? keys", ": query", "/ search", "q quit"] {
        assert!(footer.contains(hint), "{footer}");
    }
    // A message takes their place, and a prompt takes the footer.
    s.keys(":select nope\n");
    assert!(!s.status().contains("? keys"), "{}", s.status());
    s.keys(":sel");
    assert!(s.status().contains(":sel"), "{}", s.status());
}

/// Every command in the key table is presentation (moving, sorting,
/// filtering, inspecting or copying what is on screen), one of the
/// operations the command line has, or the write confirmed by the
/// connection's typed name; the grid offers nothing else (IFACE-037).
#[test]
fn every_grid_command_is_presentation_an_operation_or_the_typed_write() {
    use gridpnt::operations::OPERATIONS;
    enum Class {
        Presentation,
        /// The operation's tool name in the table; the command line has it.
        Operation(&'static str),
        TypedWrite,
    }
    // A match with no catch-all, so a new command must be classed here.
    let class = |pane: Pane, command: Command| -> Class {
        use Class::*;
        match command {
            Command::Down
            | Command::Up
            | Command::HalfDown
            | Command::HalfUp
            | Command::Top
            | Command::Bottom
            | Command::Quit
            | Command::CancelOrQuit
            | Command::Help
            | Command::SearchPrompt
            | Command::NextMatch
            | Command::PrevMatch
            | Command::OtherPane
            | Command::CatalogPane
            | Command::ResultPane
            | Command::NextView
            | Command::PrevView
            | Command::StatusNote
            | Command::Shut
            | Command::Copy
            | Command::ColLeft
            | Command::ColRight
            | Command::FirstCol
            | Command::LastCol
            | Command::Inspect
            | Command::CopyColumnName
            | Command::Select
            | Command::EndSelection
            | Command::Sort
            | Command::Filter
            | Command::ClearFilter
            | Command::Close
            | Command::Leave
            | Command::Backspace
            | Command::DeleteWord
            | Command::Clear
            | Command::Editor
            // Puts a proposal's statement at the prompt.
            | Command::Edit => Presentation,
            // Redraws and re-reads gridpnt's own files on this machine.
            Command::Refresh => Presentation,
            // Copies a row of what is on screen; in the catalog, a SELECT
            // naming the table's columns, which `table show` gives.
            Command::CopyMore if pane == Pane::Result => Presentation,
            Command::CopyMore => Operation("show_table"),
            Command::Open => Operation("list_catalog"),
            Command::Reload if pane == Pane::Review => Operation("list_proposals"),
            Command::Reload => Operation("list_catalog"),
            Command::Preview => Operation("run_query"),
            Command::Erd => Operation("show_erd"),
            // `:` runs a query; `:w FILE` writes what is on screen to a
            // file, which is copying it.
            Command::QueryPrompt => Operation("run_query"),
            Command::OpenReview => Operation("list_proposals"),
            Command::Run => Operation("apply_proposal"),
            Command::Reject => Operation("reject_proposal"),
            Command::Submit if pane == Pane::Confirm => TypedWrite,
            Command::Submit => Operation("run_query"),
        }
    };
    let mut seen = 0;
    for binding in BINDINGS {
        for &pane in binding.panes {
            seen += 1;
            match class(pane, binding.command) {
                Class::Presentation => {}
                Class::Operation(tool) => assert!(
                    OPERATIONS.iter().any(|op| op.tool == tool),
                    "{:?} in the {} pane is `{tool}`, which the command line lacks",
                    binding.command,
                    pane.name()
                ),
                Class::TypedWrite => assert_eq!(pane, Pane::Confirm, "{:?}", binding.command),
            }
        }
    }
    assert!(seen >= Command::ALL.len());
}

/// A bad `colors.ini`, read from gridpnt's own folder by `theme::load`, the
/// loader the grid starts with, falls back to the default colours and says
/// so in the footer (IFACE-036). The folder comes from `GRIDPNT_HOME`, so
/// the test runs itself again as a child process with it set.
#[test]
fn a_bad_colors_file_read_by_the_grid_falls_back_and_says_so() {
    const CHILD: &str = "GRIDPNT_TEST_COLORS_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let dir = std::env::temp_dir().join(format!("gridpnt-app-colors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("colors.ini"), "theme = nord\nmauve = not-a-colour\n").unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "a_bad_colors_file_read_by_the_grid_falls_back_and_says_so",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("GRIDPNT_HOME", &dir)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env_remove("NO_COLOR")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let mut s = Session::new(0);
    s.terminal = Terminal::new(TestBackend::new(300, 12)).unwrap();
    s.app = App::new("testdb".into(), None).with_theme_source(gridpnt::tui::theme::load);
    s.settle();
    let footer = s.status();
    assert!(footer.contains("colors.ini"), "{footer}");
    assert!(footer.contains("using the default colours"), "{footer}");
    // The default theme, not the one the bad file named.
    assert_eq!(s.terminal.backend().buffer()[(1, 0)].bg, Theme::default().mauve);
}
