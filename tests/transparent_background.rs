//! With the default theme the background is the terminal's own: gridpnt
//! paints no cell's background except the highlights it means (the cursor,
//! the grid's current row) and the badges in the header and footer, so a
//! transparent terminal stays transparent (LOOK-003).

mod common;

use common::TempDb;
use gridpnt::backend::Backend;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::exec;
use gridpnt::tui::{App, Theme};
use gridpnt::worker::{Request, Response};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Color;
use std::time::Duration;

const WIDTH: u16 = 100;
const HEIGHT: u16 = 20;

/// Answer the app's catalog and preview requests from `sqlite`.
fn settle(app: &mut App, sqlite: &mut Sqlite) {
    for request in app.take_requests() {
        let response = match request {
            Request::Children { path, .. } => {
                let result = sqlite.children(&path);
                Response::Children {
                    path,
                    result,
                    billed: None,
                }
            }
            Request::Preview { path } => Response::Ran {
                result: exec::preview(sqlite, &path),
                server_read_only_off: None,
                elapsed: Duration::from_millis(1),
            },
            other => panic!("not expected here: {other:?}"),
        };
        app.on_response(response);
    }
}

fn key(app: &mut App, sqlite: &mut Sqlite, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    settle(app, sqlite);
}

/// Every cell with a painted background, as (x, y, colour), that is not
/// one of the intended highlights.
fn painted_where_not_meant(terminal: &mut Terminal<TestBackend>, app: &mut App) -> Vec<(u16, u16, Color)> {
    let theme = Theme::default();
    terminal.draw(|frame| app.draw(frame)).unwrap();
    let buffer = terminal.backend().buffer();
    let mut wrong = Vec::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            let bg = buffer[(x, y)].bg;
            if bg == Color::Reset {
                continue;
            }
            // The cursor and the current grid row, anywhere.
            let highlight = bg == theme.surface0 || bg == theme.surface2;
            // Solid badges live only in the header and the footer.
            let badge_row = y == 0 || y == buffer.area.height - 1;
            if !(highlight || badge_row) {
                wrong.push((x, y, bg));
            }
        }
    }
    wrong
}

#[test]
fn the_default_theme_leaves_the_background_unpainted() {
    let db = TempDb::new(5);
    let mut sqlite = Sqlite::open(&db.path).unwrap();
    let mut app = App::new(sqlite.label(), None);
    assert_eq!(Theme::default(), Theme::catppuccin_mocha());
    let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT)).unwrap();
    settle(&mut app, &mut sqlite);

    // The catalog, with the cursor on its first entry.
    assert_eq!(painted_where_not_meant(&mut terminal, &mut app), []);

    // Preview `people` into the grid; the grid's cursor and row show.
    key(&mut app, &mut sqlite, KeyCode::Char('G'));
    key(&mut app, &mut sqlite, KeyCode::Enter);
    assert_eq!(painted_where_not_meant(&mut terminal, &mut app), []);
    let shown: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(shown.contains("Grace"), "the preview did not draw");

    // Most of the screen is still the terminal's own background.
    let buffer = terminal.backend().buffer();
    let unpainted = buffer.content().iter().filter(|cell| cell.bg == Color::Reset).count();
    assert!(
        unpainted * 2 > buffer.content().len(),
        "only {unpainted} of {} cells unpainted",
        buffer.content().len()
    );

    // The help overlay and the prompt paint nothing either.
    key(&mut app, &mut sqlite, KeyCode::Char('?'));
    assert_eq!(painted_where_not_meant(&mut terminal, &mut app), []);
    key(&mut app, &mut sqlite, KeyCode::Esc);
    key(&mut app, &mut sqlite, KeyCode::Char(':'));
    for c in "select 1".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(painted_where_not_meant(&mut terminal, &mut app), []);
}
