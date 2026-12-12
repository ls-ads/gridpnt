//! Every query runs under a row cap and a timeout unless a caller chooses
//! otherwise: the grid, the command line and an agent each send an ordinary
//! query with gridpnt's own limits, ten minutes and `exec::ROW_CAP` rows,
//! which the backend is handed with the statement. A stand-in backend
//! records the limits it is given, so no test waits ten minutes. (SAFE-005)
//!
//! That hitting either limit is reported, and that cancel reaches the
//! server, is shown per backend: `tests/sqlite.rs` and each backend's own
//! tests.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gridpnt::audit::AuditLog;
use gridpnt::backend::{Backend, Cancel, CatalogNode, Limits, NodeKind, Result as BackendResult, ResultSet, Value};
use gridpnt::cache::CatalogCache;
use gridpnt::config::AgentPolicy;
use gridpnt::exec;
use gridpnt::privacy::AgentSession;
use gridpnt::worker::{Request, Response, Worker};

/// A backend with one table that answers every read with one row and
/// remembers the limits each query came with.
struct Recording {
    seen: Arc<Mutex<Vec<Limits>>>,
}

impl Backend for Recording {
    fn label(&self) -> String {
        "recording".into()
    }

    fn children(&mut self, path: &[String]) -> BackendResult<Vec<CatalogNode>> {
        Ok(match path {
            [] => vec![CatalogNode {
                name: "t".into(),
                kind: NodeKind::Table,
                detail: String::new(),
                has_children: true,
            }],
            _ => vec![CatalogNode {
                name: "x".into(),
                kind: NodeKind::Column,
                detail: "integer".into(),
                has_children: false,
            }],
        })
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match path {
            [table] => Some(format!("\"{table}\"")),
            _ => None,
        }
    }

    fn query(&mut self, _sql: &str, limits: &Limits) -> BackendResult<ResultSet> {
        self.seen.lock().unwrap().push(*limits);
        Ok(ResultSet {
            columns: vec!["x".into()],
            column_types: vec!["integer".into()],
            rows: vec![vec![Value::Integer(1)]],
            truncated: false,
        })
    }

    fn canceller(&self) -> Cancel {
        Box::new(|| {})
    }
}

fn recording() -> (Box<dyn Backend>, Arc<Mutex<Vec<Limits>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    (
        Box::new(Recording {
            seen: Arc::clone(&seen),
        }),
        seen,
    )
}

fn session(backend: Box<dyn Backend>) -> AgentSession {
    AgentSession::with_cache(
        backend,
        "recording".into(),
        None,
        AgentPolicy {
            privacy: false,
            comments: true,
            queries: true,
        },
        CatalogCache::default(),
        AuditLog::disabled(),
    )
}

#[test]
fn the_default_limits_are_ten_minutes_and_the_row_cap() {
    assert_eq!(exec::TIMEOUT, Duration::from_secs(600));
    assert_eq!(
        exec::LIMITS,
        Limits {
            row_cap: exec::ROW_CAP,
            timeout: exec::TIMEOUT
        }
    );
}

/// `exec::run`, the one path every face uses, hands the backend gridpnt's
/// limits; a preview keeps the timeout with a smaller cap.
#[test]
fn exec_runs_every_query_under_the_default_limits() {
    let (mut backend, seen) = recording();
    exec::run(backend.as_mut(), "SELECT x FROM t").unwrap();
    exec::preview(backend.as_mut(), &["t".to_string()]).unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0], exec::LIMITS);
    assert_eq!(seen[1].timeout, exec::TIMEOUT);
    assert_eq!(seen[1].row_cap, exec::PREVIEW_ROWS);
}

/// The grid sends what is typed to its worker, as `gridpnt send` does.
#[test]
fn the_grid_runs_a_query_under_the_default_limits() {
    let (backend, seen) = recording();
    let (tx, rx) = mpsc::channel();
    let worker = Worker::spawn(backend, move |response| {
        let _ = tx.send(response);
    });
    worker.send(Request::Run {
        sql: "SELECT x FROM t".into(),
    });
    match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
        Response::Ran { result, .. } => assert!(result.is_ok(), "{result:?}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(*seen.lock().unwrap(), [exec::LIMITS]);
}

/// An agent's `run_query`, and the same operation on the command line
/// (`gridpnt query run`), which is the person's own session.
#[test]
fn an_agent_and_the_command_line_run_under_the_default_limits() {
    for person in [false, true] {
        let (backend, seen) = recording();
        let mut session = session(backend);
        if person {
            session = session.as_the_person();
        }
        session.run_query("SELECT x FROM t").unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "person: {person}");
        assert_eq!(seen[0].timeout, exec::TIMEOUT, "person: {person}");
        assert_eq!(seen[0].row_cap, exec::ROW_CAP, "person: {person}");
    }
}
