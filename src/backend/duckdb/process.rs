//! The caller reads stdout. A second reader drains stderr, and a watchdog
//! can kill the child (and its descendants) even while both readers are
//! blocked in the OS.

use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::csv;
use crate::backend::Result;
use crate::backend::process::{read_limited, stop_child};
use crate::config;

const POLL: Duration = Duration::from_millis(10);
const STDERR_LIMIT: u64 = 8192;
const VERSION_STDOUT_LIMIT: u64 = 4096;

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

/// Private temporary directory (`0700` on Unix) for one DuckDB invocation's
/// spill files, removed automatically once the child process has exited.
pub(super) struct TempDir(PathBuf);

impl TempDir {
    pub fn create() -> Result<Self> {
        let base = config::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("duckdb-tmp");
        create_private_dir(&base)?;
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("run-{}-{id}", std::process::id()));
        create_private_dir(&dir)?;
        Ok(Self(dir))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn create_private_dir(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path).map_err(|e| format!("cannot create DuckDB temp directory: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// DESCRIBE and the query share one deadline and one cancellation request.
pub(super) struct Operation<'a> {
    cancelled: &'a AtomicBool,
    /// The cancel counter of the backend that runs this DuckDB on its own
    /// behalf (Delta Sharing), and its value when that backend's query
    /// began: a cancel that came before DuckDB started still counts.
    outer: Option<(&'a AtomicU64, u64)>,
    start: Instant,
    timeout: Duration,
}

impl<'a> Operation<'a> {
    pub fn start(cancelled: &'a AtomicBool, timeout: Duration) -> Self {
        cancelled.store(false, Ordering::SeqCst);
        Self {
            cancelled,
            outer: None,
            start: Instant::now(),
            timeout,
        }
    }

    /// Also stop when `outer`'s counter has moved past its value.
    pub fn watching(mut self, outer: Option<&'a (Arc<AtomicU64>, u64)>) -> Self {
        self.outer = outer.map(|(counter, since)| (counter.as_ref(), *since));
        self
    }

    pub fn remaining(&self) -> Result<Duration> {
        let outer_cancelled = self
            .outer
            .is_some_and(|(counter, since)| counter.load(Ordering::SeqCst) != since);
        if self.cancelled.load(Ordering::SeqCst) || outer_cancelled {
            return Err("cancelled".into());
        }
        self.timeout
            .checked_sub(self.start.elapsed())
            .ok_or_else(|| format!("timed out after {} s", self.timeout.as_secs()))
    }

    /// Run `command`, writing `input` (setup that carries secrets) to its
    /// standard input when there is any.
    pub fn run(
        &self,
        command: Command,
        input: Option<&[u8]>,
        read: impl FnOnce(BufReader<&mut ChildStdout>) -> Result<csv::Output>,
    ) -> Result<csv::Output> {
        super::super::process::run(command, input, || self.remaining(), spawn_error, "DuckDB", read)
    }
}

/// Run a short command (such as `duckdb -version`) with a strict wall-clock
/// timeout and bounded output capture, killing its process tree on timeout.
pub(super) fn run_bounded(mut command: Command, timeout: Duration) -> Result<(ExitStatus, String, String)> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(spawn_error)?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let start = Instant::now();

    thread::scope(|scope| {
        let out_handle = scope.spawn(move || read_limited(stdout, VERSION_STDOUT_LIMIT));
        let err_handle = scope.spawn(move || read_limited(stderr, STDERR_LIMIT));
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            let Some(remaining) = timeout.checked_sub(start.elapsed()) else {
                let _ = stop_child(&mut child);
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(format!("duckdb -version timed out after {} s", timeout.as_secs()));
            };
            thread::sleep(POLL.min(remaining));
        };
        let out = out_handle.join().unwrap().map_err(|e| e.to_string())?;
        let err = err_handle.join().unwrap().map_err(|e| e.to_string())?;
        Ok((status, out, err))
    })
}

fn spawn_error(error: io::Error) -> String {
    #[cfg(windows)]
    if error.raw_os_error() == Some(206) {
        return "DuckDB command line exceeds the Windows limit of 32,767 characters".into();
    }
    if error.kind() == io::ErrorKind::ArgumentListTooLong {
        return "DuckDB query exceeds the operating system command-line argument limit".into();
    }
    if error.kind() == io::ErrorKind::NotFound {
        return super::version::INSTALL.into();
    }
    format!("cannot start DuckDB: {error}")
}
