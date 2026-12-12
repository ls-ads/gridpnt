//! Supervise database clients without leaving descendants or blocked pipe writers.
use super::{Result, csv};
use std::io::{self, BufReader, Read, Write};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(10);
const STDERR_LIMIT: u64 = 8192;

pub(super) fn run(
    mut command: Command,
    input: Option<&[u8]>,
    remaining: impl Fn() -> Result<Duration> + Sync,
    spawn_error: impl FnOnce(io::Error) -> String,
    client: &str,
    read: impl FnOnce(BufReader<&mut ChildStdout>) -> Result<csv::Output>,
) -> Result<csv::Output> {
    remaining()?;
    // Intentionally stay in gridpnt's process group (no `process_group(0)`)
    // so closing the terminal sends SIGHUP to the database client too instead of
    // orphaning it; tree cleanup on cancel/timeout stops the parent and
    // kills its descendants explicitly.
    let mut child = command
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(spawn_error)?;
    let mut stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    let stdin = child.stdin.take();
    thread::scope(|scope| {
        let writer = scope.spawn(move || match (stdin, input) {
            (Some(mut pipe), Some(input)) => pipe.write_all(input),
            _ => Ok(()),
        });
        let errors = scope.spawn(move || read_stderr(stderr));
        let (finished, reader) = mpsc::channel();
        let time_left = &remaining;
        let watchdog = scope.spawn(move || watch(&mut child, reader, time_left));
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
                format!("{client} exited with {status}")
            } else {
                error
            });
        }
        remaining()?;
        if !killed {
            writer
                .join()
                .unwrap()
                .map_err(|e| format!("cannot write to {client}: {e}"))?;
        }
        result
    })
}
fn watch(
    child: &mut Child,
    reader: Receiver<bool>,
    time_left: &impl Fn() -> Result<Duration>,
) -> Result<(ExitStatus, bool)> {
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Ok((status, false));
        }
        let remaining = match time_left() {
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

pub(super) fn stop_child(child: &mut Child) -> io::Result<(ExitStatus, bool)> {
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
    cmd.arg(signal); // All following arguments are positive numeric PIDs.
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
    let Ok(output) = Command::new("/bin/ps")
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

pub(super) fn read_limited(mut pipe: impl Read, limit: u64) -> io::Result<String> {
    let mut prefix = Vec::new();
    pipe.by_ref().take(limit).read_to_end(&mut prefix)?;
    let omitted = io::copy(&mut pipe, &mut io::sink())?;
    let mut text = String::from_utf8_lossy(&prefix).trim().to_string();
    if omitted > 0 {
        text.push('…');
    }
    Ok(text)
}
