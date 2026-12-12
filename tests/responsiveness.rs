//! A backend call that does not return never holds up the interface: keys
//! are handled and the screen redrawn while it runs, and one key, Ctrl-c,
//! cancels it (PERF-002).
//!
//! The pieces are wired as `tui::run` wires them: the real `Worker` runs the
//! backend on its own thread and posts each response to a channel, and this
//! test plays the event loop, handling keys and drawing in between.

use gridpnt::backend::{Backend, Cancel, CatalogNode, Limits, Result, ResultSet};
use gridpnt::tui::App;
use gridpnt::worker::{Response, Worker};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Whether a query is running, and whether it has been cancelled.
#[derive(Default)]
struct State {
    running: bool,
    cancelled: bool,
}

/// A database whose every query waits until it is cancelled, like a slow
/// warehouse or a lost network connection.
struct Stuck {
    state: Arc<(Mutex<State>, Condvar)>,
}

impl Backend for Stuck {
    fn label(&self) -> String {
        "stuck".into()
    }
    fn children(&mut self, _: &[String]) -> Result<Vec<CatalogNode>> {
        Ok(Vec::new())
    }
    fn relation_sql(&self, _: &[String]) -> Option<String> {
        None
    }
    fn query(&mut self, sql: &str, _: &Limits) -> Result<ResultSet> {
        // One quick query, so there is a result to export.
        if sql.contains("quick") {
            return Ok(ResultSet {
                columns: vec!["n".into()],
                column_types: vec!["int".into()],
                rows: vec![vec![gridpnt::backend::Value::Integer(1)]],
                truncated: false,
            });
        }
        let (lock, changed) = &*self.state;
        let mut state = lock.lock().unwrap();
        state.running = true;
        changed.notify_all();
        while !state.cancelled {
            state = changed.wait(state).unwrap();
        }
        state.running = false;
        changed.notify_all();
        Err("query cancelled".into())
    }
    fn canceller(&self) -> Cancel {
        let state = Arc::clone(&self.state);
        Box::new(move || {
            let (lock, changed) = &*state;
            lock.lock().unwrap().cancelled = true;
            changed.notify_all();
        })
    }
}

fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.on_key(KeyEvent::new(code, modifiers));
}

fn screen(terminal: &mut Terminal<TestBackend>, app: &mut App) -> String {
    terminal.draw(|frame| app.draw(frame)).unwrap();
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                + "\n"
        })
        .collect()
}

/// Wait, with a limit, until `done` says the state is as expected.
fn wait_until(state: &Arc<(Mutex<State>, Condvar)>, done: impl Fn(&State) -> bool) {
    let (lock, changed) = &**state;
    let (guard, timeout) = changed
        .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(10), |s| !done(s))
        .unwrap();
    drop(guard);
    assert!(!timeout.timed_out(), "the backend never reached the expected state");
}

#[test]
fn keys_and_redraws_go_on_while_a_query_runs_and_ctrl_c_cancels_it() {
    let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
    let (sender, responses) = mpsc::channel::<Response>();
    let worker = Worker::spawn(
        Box::new(Stuck {
            state: Arc::clone(&state),
        }),
        move |response| {
            let _ = sender.send(response);
        },
    );
    let mut app = App::new("stuck".into(), None);
    let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
    let hand_over = |app: &mut App| {
        for request in app.take_requests() {
            worker.send(request);
        }
        if app.take_cancel() {
            worker.cancel();
        }
    };

    // The empty catalog loads; then a query is started and gets stuck.
    hand_over(&mut app);
    app.on_response(responses.recv_timeout(Duration::from_secs(10)).unwrap());
    press(&mut app, KeyCode::Char(':'), KeyModifiers::NONE);
    for c in "select 1".chars() {
        press(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
    }
    press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    hand_over(&mut app);
    wait_until(&state, |s| s.running);
    assert!(app.read_in_progress());
    assert!(screen(&mut terminal, &mut app).contains("Ctrl-c cancels"));

    // While it runs, keys are handled and each one is drawn at once.
    let started = Instant::now();
    press(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
    hand_over(&mut app);
    let help = screen(&mut terminal, &mut app);
    assert!(help.contains("cancel, else quit"), "help not drawn:\n{help}");
    press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    hand_over(&mut app);
    assert!(!screen(&mut terminal, &mut app).contains("cancel, else quit"));
    press(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    hand_over(&mut app);
    let pane_after_tab = app.pane();
    press(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    hand_over(&mut app);
    assert_ne!(app.pane(), pane_after_tab, "Tab was not handled");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "keys waited on the query: {:?}",
        started.elapsed()
    );
    assert!(state.0.lock().unwrap().running, "the query should still be running");
    assert!(responses.try_recv().is_err(), "the query should not have answered yet");

    // One key cancels it, and the interface hears that it stopped.
    press(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(!app.quit, "Ctrl-c during a query must cancel, not quit");
    hand_over(&mut app);
    wait_until(&state, |s| !s.running);
    app.on_response(responses.recv_timeout(Duration::from_secs(10)).unwrap());
    assert!(!app.read_in_progress());
    let after = screen(&mut terminal, &mut app);
    assert!(after.contains("cancelled"), "no word of the cancel:\n{after}");
}

#[test]
fn an_export_asked_for_during_a_stuck_query_never_holds_up_keys_and_runs_after_the_cancel() {
    // PERF-002: writing a file is disk work; it runs on the worker, so it
    // waits behind the stuck query without holding up keys or redraws, and
    // is written once the query is cancelled.
    let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
    let (sender, responses) = mpsc::channel::<Response>();
    let worker = Worker::spawn(
        Box::new(Stuck {
            state: Arc::clone(&state),
        }),
        move |response| {
            let _ = sender.send(response);
        },
    );
    let mut app = App::new("stuck".into(), None);
    let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
    let hand_over = |app: &mut App| {
        for request in app.take_requests() {
            worker.send(request);
        }
        if app.take_cancel() {
            worker.cancel();
        }
    };
    let type_line = |app: &mut App, line: &str| {
        press(app, KeyCode::Char(':'), KeyModifiers::NONE);
        for c in line.chars() {
            press(app, KeyCode::Char(c), KeyModifiers::NONE);
        }
        press(app, KeyCode::Enter, KeyModifiers::NONE);
    };

    hand_over(&mut app);
    app.on_response(responses.recv_timeout(Duration::from_secs(10)).unwrap());
    // A quick query leaves a result to export.
    type_line(&mut app, "select quick");
    hand_over(&mut app);
    app.on_response(responses.recv_timeout(Duration::from_secs(10)).unwrap());
    // Then a query that never answers.
    type_line(&mut app, "select 2");
    hand_over(&mut app);
    wait_until(&state, |s| s.running);

    // The export is asked for while the query hangs.
    let file = std::env::temp_dir().join(format!("gridpnt-responsive-{}.csv", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let started = Instant::now();
    type_line(&mut app, &format!("w {}", file.display()));
    hand_over(&mut app);
    press(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
    hand_over(&mut app);
    let help = screen(&mut terminal, &mut app);
    assert!(help.contains("cancel, else quit"), "help not drawn:\n{help}");
    press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "keys waited on the export: {:?}",
        started.elapsed()
    );
    assert!(!file.exists(), "the export ran ahead of the stuck query");

    // Ctrl-c stops the query; the export then runs and is written.
    press(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
    hand_over(&mut app);
    wait_until(&state, |s| !s.running);
    for _ in 0..2 {
        app.on_response(responses.recv_timeout(Duration::from_secs(10)).unwrap());
    }
    let written = std::fs::read_to_string(&file).expect("the export was not written after the cancel");
    assert!(written.contains('1'), "{written}");
    std::fs::remove_file(&file).unwrap();
}
