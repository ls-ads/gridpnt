//! The caller reads stdout. A second reader drains stderr, and a watchdog
//! can kill the child even while both readers are blocked in the OS.

use std::io::{self, BufReader, Read};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use super::csv;
use crate::backend::Result;

const POLL: Duration = Duration::from_millis(10);
const STDERR_LIMIT: u64 = 8192;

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
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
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

// The packaged CLI can be a launcher that waits for a second process. Killing
// only the launcher leaves the engine holding its file lock and both pipes.
fn kill_tree(child: &mut Child) -> io::Result<()> {
    #[cfg(unix)]
    let mut kill = {
        let mut cmd = Command::new("/bin/kill");
        cmd.args(["-KILL", "--"]).arg(format!("-{}", child.id()));
        cmd
    };
    #[cfg(windows)]
    let mut kill = {
        let mut cmd = Command::new("taskkill.exe");
        cmd.args(["/F", "/T", "/PID"]).arg(child.id().to_string());
        cmd
    };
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

fn read_stderr(mut pipe: impl Read) -> io::Result<String> {
    let mut prefix = Vec::new();
    pipe.by_ref().take(STDERR_LIMIT).read_to_end(&mut prefix)?;
    let omitted = io::copy(&mut pipe, &mut io::sink())?;
    let mut error = String::from_utf8_lossy(&prefix).trim().to_string();
    if omitted > 0 {
        error.push('…');
    }
    Ok(error)
}

fn spawn_error(error: io::Error) -> String {
    #[cfg(windows)]
    if error.raw_os_error() == Some(206) {
        return "DuckDB command line exceeds the Windows limit of 32,767 characters".into();
    }
    if error.kind() == io::ErrorKind::NotFound {
        return super::version::INSTALL.into();
    }
    format!("cannot start DuckDB: {error}")
}
