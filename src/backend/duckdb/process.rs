//! The caller reads stdout. A second reader drains stderr, and a watchdog
//! can kill the child (and its descendants) even while both readers are
//! blocked in the OS.

use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use super::csv;
use crate::backend::Result;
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
    start: Instant,
    timeout: Duration,
}

impl<'a> Operation<'a> {
    pub fn start(cancelled: &'a AtomicBool, timeout: Duration) -> Self {
        cancelled.store(false, Ordering::SeqCst);
        Self {
            cancelled,
            start: Instant::now(),
            timeout,
        }
    }

    pub fn remaining(&self) -> Result<Duration> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        self.timeout
            .checked_sub(self.start.elapsed())
            .ok_or_else(|| format!("timed out after {} s", self.timeout.as_secs()))
    }

    pub fn run(
        &self,
        mut command: Command,
        read: impl FnOnce(BufReader<&mut ChildStdout>) -> Result<csv::Output>,
    ) -> Result<csv::Output> {
        self.remaining()?;
        // Intentionally stay in gridpnt's process group (no `process_group(0)`)
        // so closing the terminal sends SIGHUP to DuckDB too instead of
        // orphaning it; tree cleanup on cancel/timeout stops the parent and
        // kills its descendants explicitly.
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(spawn_error)?;
        let mut stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();

        thread::scope(|scope| {
            let errors = scope.spawn(move || read_stderr(stderr));
            let (finished, reader) = mpsc::channel();
            let watchdog = scope.spawn(move || self.watch(&mut child, reader));
            // Keep the pipe open until the watchdog has the exit status. Otherwise
            // dropping the reader at the cap could give the writer a broken pipe.
            let result = read(BufReader::new(&mut stdout));
            let stop = match &result {
                Ok(output) => output.truncated,
                Err(_) => true,
            };
            let _ = finished.send(stop);
            let (status, killed) = watchdog.join().unwrap()?;
            let error = errors.join().unwrap().map_err(|e| e.to_string())?;
            if !status.success() && !(killed && killed_status(status, &error)) {
                return Err(if error.is_empty() {
                    format!("DuckDB exited with {status}")
                } else {
                    error
                });
            }
            self.remaining()?;
            result
        })
    }

    fn watch(&self, child: &mut Child, reader: Receiver<bool>) -> Result<(ExitStatus, bool)> {
        loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                return Ok((status, false));
            }
            let remaining = match self.remaining() {
                Ok(time) => time,
                Err(reason) => {
                    stop_child(child).map_err(|e| e.to_string())?;
                    return Err(reason);
                }
            };
            match reader.recv_timeout(POLL.min(remaining)) {
                Ok(true) | Err(RecvTimeoutError::Disconnected) => return stop_child(child).map_err(|e| e.to_string()),
                Ok(false) | Err(RecvTimeoutError::Timeout) => {}
            }
        }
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

fn stop_child(child: &mut Child) -> io::Result<(ExitStatus, bool)> {
    if let Some(status) = child.try_wait()? {
        return Ok((status, false));
    }
    if let Err(error) = kill_tree(child) {
        // The process may have exited between try_wait and kill.
        return child.try_wait()?.map(|status| (status, false)).ok_or(error);
    }
    Ok((child.wait()?, true))
}

// Packaged installs such as `uv` can be a launcher that spawns the real engine
// as a child. On Unix, freeze the parent first so it cannot fork another child,
// discover all descendants, and SIGKILL the whole subtree.
#[cfg(unix)]
fn kill_tree(child: &mut Child) -> io::Result<()> {
    let root = child.id();
    let _ = signal_pids("-STOP", &[root]);
    let mut pids = descendants_of(root);
    pids.push(root);
    if signal_pids("-KILL", &pids) {
        Ok(())
    } else {
        child.kill()
    }
}

#[cfg(unix)]
fn signal_pids(signal: &str, pids: &[u32]) -> bool {
    if pids.is_empty() {
        return false;
    }
    let mut cmd = Command::new("/bin/kill");
    cmd.args([signal, "--"]);
    for pid in pids {
        cmd.arg(pid.to_string());
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(unix)]
fn descendants_of(root: u32) -> Vec<u32> {
    let Ok(output) = Command::new("ps")
        .args(["-eo", "pid=,ppid="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut pairs = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(p), Some(pp)) = (parts.next(), parts.next())
            && let (Ok(pid), Ok(ppid)) = (p.parse::<u32>(), pp.parse::<u32>())
        {
            pairs.push((pid, ppid));
        }
    }
    let mut found = Vec::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for &(pid, ppid) in &pairs {
            if ppid == parent && pid != root && !found.contains(&pid) {
                found.push(pid);
                frontier.push(pid);
            }
        }
    }
    found
}

#[cfg(windows)]
fn kill_tree(child: &mut Child) -> io::Result<()> {
    let mut kill = Command::new("taskkill.exe");
    kill.args(["/F", "/T", "/PID"]).arg(child.id().to_string());
    if kill
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success()
    {
        Ok(())
    } else {
        child.kill()
    }
}

#[cfg(unix)]
fn killed_status(status: ExitStatus, _error: &str) -> bool {
    use std::os::unix::process::ExitStatusExt;
    status.signal() == Some(9)
}

#[cfg(not(unix))]
fn killed_status(status: ExitStatus, error: &str) -> bool {
    // On Windows TerminateProcess uses exit code 1, also used for SQL errors.
    status.code().is_some() && error.is_empty()
}

fn read_stderr(pipe: impl Read) -> io::Result<String> {
    read_limited(pipe, STDERR_LIMIT)
}

fn read_limited(mut pipe: impl Read, limit: u64) -> io::Result<String> {
    let mut prefix = Vec::new();
    pipe.by_ref().take(limit).read_to_end(&mut prefix)?;
    let omitted = io::copy(&mut pipe, &mut io::sink())?;
    let mut text = String::from_utf8_lossy(&prefix).trim().to_string();
    if omitted > 0 {
        text.push('…');
    }
    Ok(text)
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
