//! The single path by which a query reaches a backend. Every face of gridpnt
//! (the interface, agents, the command line) calls `run`, so the safety rules
//! cannot differ between them. The guard checks each query in the language
//! the backend speaks. (D-032)

use std::time::Duration;

use crate::backend::{Backend, Limits, Result, ResultSet};
use crate::guard;

/// The most rows held in memory for one result. Hitting it is always
/// reported to the user, never silent.
pub const ROW_CAP: usize = 10_000;

/// The longest a query may run before gridpnt cancels it. Long enough for
/// a cold warehouse to start; short enough that a forgotten query does not
/// run all night.
pub const TIMEOUT: Duration = Duration::from_secs(600);

/// The most rows fetched when a table is previewed from the catalog. A
/// preview is a glance, so it should be quick and cheap; a typed query
/// gets the full `ROW_CAP`.
pub const PREVIEW_ROWS: usize = 1_000;

pub const LIMITS: Limits = Limits {
    row_cap: ROW_CAP,
    timeout: TIMEOUT,
};

/// Check `sql` with the guard, then run it. Connections are read-only;
/// there is no way to turn that off yet.
pub fn run(backend: &mut dyn Backend, sql: &str) -> Result<ResultSet> {
    run_within(backend, sql, &LIMITS)
}

/// Show the first rows of the table or view at `path`.
pub fn preview(backend: &mut dyn Backend, path: &[String]) -> Result<ResultSet> {
    backend.prepare_relation(path)?;
    let sql = backend.preview_sql(path).ok_or("nothing to preview here")?;
    let limits = Limits {
        row_cap: PREVIEW_ROWS,
        timeout: TIMEOUT,
    };
    let sql = checked_read(backend, &sql)?;
    backend.query_preview(path, sql, &limits)
}

/// `run` with explicit limits, for tests that need small ones.
pub fn run_within(backend: &mut dyn Backend, sql: &str, limits: &Limits) -> Result<ResultSet> {
    let sql = checked_read(backend, sql)?;
    backend.query(sql, limits)
}

fn checked_read<'a>(backend: &dyn Backend, sql: &'a str) -> Result<&'a str> {
    let sql = sql.strip_prefix('\u{feff}').unwrap_or(sql);
    let verdict = guard::classify_in(backend.query_language(), sql);
    if !verdict.allowed_read_only() {
        return Err(format!("refused (read-only): {}", verdict.reason));
    }
    Ok(sql)
}

/// Run a single human-confirmed write or DDL statement on a write-enabled
/// connection. Multi-statement, session, empty, and unknown inputs remain
/// refused fail-closed. (SAFE-003, SAFE-006)
pub fn run_confirmed_write(backend: &mut dyn Backend, sql: &str) -> Result<ResultSet> {
    run_confirmed_write_within(backend, sql, &LIMITS)
}

pub fn run_confirmed_write_within(backend: &mut dyn Backend, sql: &str, limits: &Limits) -> Result<ResultSet> {
    let sql = sql.strip_prefix('\u{feff}').unwrap_or(sql);
    let verdict = guard::classify_in(backend.query_language(), sql);
    if verdict.allowed_read_only() {
        return backend.query(sql, limits);
    }
    if !verdict.is_confirmed_write() {
        return Err(format!("refused: {}", verdict.reason));
    }
    backend.execute_write(sql, limits)
}
