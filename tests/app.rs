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
