//! The real grid in a terminal, measured by the kernel: idle, it wakes
//! almost never and uses almost no CPU, since nothing polls (PERF-004); with
//! a query running that never ends, keys are still handled and drawn, and
//! Ctrl-c stops the query (PERF-002).
//!
//! Linux only: it reads each thread's CPU time and wake-ups from `/proc`,
//! which other systems do not offer in a form a test can read without a new
//! dependency, and it drives the grid in tmux as `tests/terminal.rs` does.
//! Where tmux is missing the test says so and passes, except in CI.
#![cfg(target_os = "linux")]

mod common;
#[path = "common/isolated.rs"]
mod isolated;

use common::TempDb;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// A tmux server of the test's own, so the person's sessions are never
/// touched.
struct Tmux {
    socket: String,
    /// The home folders the server, and all it runs, gets: the test's own.
    /// PATH stays the test's, since the windows run tmux, sleep and ssh
    /// (the exception for tests that need the real tmux).
    isolated: isolated::Isolated,
}

impl Tmux {
    fn start(name: &str) -> Option<Self> {
        let installed = Command::new("tmux")
            .arg("-V")
            .output()
            .is_ok_and(|o| o.status.success());
        if !installed {
            assert!(std::env::var_os("CI").is_none(), "CI must have tmux for this test");
            eprintln!("tmux is not installed; skipping");
            return None;
        }
        let tmux = Tmux {
            socket: format!("gridpnt-{name}-{}", std::process::id()),
            isolated: isolated::Isolated::new(name),
        };
        let out = tmux.run(&["new-session", "-d", "-x", "120", "-y", "30", "-s", "t", "sleep 600"]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        Some(tmux)
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        Command::new("tmux")
            .args(["-L", &self.socket, "-f", "/dev/null"])
            .args(args)
            .envs(self.isolated.homes())
            .env_remove("TMUX")
            .output()
            .unwrap()
    }

    fn screen(&self, window: &str) -> String {
        String::from_utf8_lossy(&self.run(&["capture-pane", "-p", "-t", window]).stdout).to_string()
    }

    /// Wait until `window` shows `text`, or fail after a while.
    fn wait_for(&self, window: &str, text: &str) {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(15) {
            if self.screen(window).contains(text) {
                return;
            }
            sleep(Duration::from_millis(10));
        }
        panic!("{window} never showed {text:?}:\n{}", self.screen(window));
    }

    fn keys(&self, window: &str, keys: &[&str]) {
        let mut args = vec!["send-keys", "-t", window];
        args.extend_from_slice(keys);
        assert!(self.run(&args).status.success());
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        let _ = self.run(&["kill-server"]);
    }
}

/// What the kernel has counted for a process, summed over its threads.
#[derive(Debug, Clone, Copy)]
struct Usage {
    /// User and system CPU time, in clock ticks (a hundredth of a second
    /// on every common Linux).
    ticks: u64,
    /// Times a thread was put to sleep or taken off the CPU.
    switches: u64,
}

fn usage(pid: &str) -> Usage {
    // Fields 14 and 15 of `stat` are utime and stime, for all threads; the
    // name in brackets may hold spaces, so count from after it.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<&str> = stat[stat.rfind(')').unwrap() + 2..].split(' ').collect();
    let ticks = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
    let mut switches = 0;
    for task in std::fs::read_dir(format!("/proc/{pid}/task")).unwrap() {
        let status = std::fs::read_to_string(task.unwrap().path().join("status")).unwrap_or_default();
        for line in status.lines() {
            if let Some(count) = line
                .strip_prefix("voluntary_ctxt_switches:")
                .or_else(|| line.strip_prefix("nonvoluntary_ctxt_switches:"))
            {
                switches += count.trim().parse::<u64>().unwrap();
            }
        }
    }
    Usage { ticks, switches }
}

/// How much `pid` did over `window`.
fn over(pid: &str, window: Duration) -> Usage {
    let before = usage(pid);
    sleep(window);
    let after = usage(pid);
    Usage {
        ticks: after.ticks - before.ticks,
        switches: after.switches - before.switches,
    }
}

/// Idle for two seconds, the grid's threads woke at most a few times and
/// used at most a few hundredths of a second of CPU; a redraw loop at even
/// 10 frames a second would wake 20 times.
fn assert_idle(pid: &str, when: &str) {
    let idle = over(pid, Duration::from_secs(2));
    eprintln!("idle {when}: {idle:?}");
    assert!(idle.switches <= 6, "{when}: woke {} times in 2 s idle", idle.switches);
    assert!(idle.ticks <= 3, "{when}: used {} ticks of CPU in 2 s idle", idle.ticks);
}

#[test]
fn an_idle_grid_sleeps_and_a_stuck_query_never_holds_up_keys() {
    let Some(tmux) = Tmux::start("idle") else { return };
    let db = TempDb::new(3);
    let home = std::env::temp_dir().join(format!("gridpnt-idle-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    // `exec`, so the pane's process is gridpnt itself.
    let command = format!(
        "exec env GRIDPNT_HOME={} {} view {}",
        home.display(),
        env!("CARGO_BIN_EXE_gridpnt"),
        db.path.display()
    );
    let out = tmux.run(&["new-window", "-t", "t:", "-n", "grid", &command]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let window = "t:grid";
    tmux.wait_for(window, "people");
    let pid = String::from_utf8_lossy(&tmux.run(&["display", "-p", "-t", window, "#{pane_pid}"]).stdout)
        .trim()
        .to_string();
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap();
    assert_eq!(name.trim(), "gridpnt");

    // Let the start-up work (the file's catalog read again) finish.
    sleep(Duration::from_millis(500));
    assert_idle(&pid, "after start");

    // A query that never ends keeps a CPU busy, and the measure sees it.
    tmux.keys(window, &[":"]);
    tmux.keys(
        window,
        &[
            "-l",
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c",
        ],
    );
    tmux.keys(window, &["Enter"]);
    tmux.wait_for(window, "Ctrl-c cancels");
    let busy = over(&pid, Duration::from_secs(1));
    eprintln!("running: {busy:?}");
    assert!(busy.ticks >= 30, "the query does not seem to run: {busy:?}");

    // While it runs, keys are handled and drawn.
    tmux.keys(window, &["?"]);
    tmux.wait_for(window, "other keys close");
    tmux.keys(window, &["Escape"]);
    let started = Instant::now();
    while tmux.screen(window).contains("other keys close") {
        assert!(started.elapsed() < Duration::from_secs(15), "the help never closed");
        sleep(Duration::from_millis(10));
    }

    // One key stops it, and the grid goes back to sleep.
    tmux.keys(window, &["C-c"]);
    tmux.wait_for(window, "cancelled");
    assert!(!tmux.screen(window).contains("Ctrl-c cancels"));
    sleep(Duration::from_millis(200));
    assert_idle(&pid, "after the cancel");

    tmux.keys(window, &["q"]);
    let _ = std::fs::remove_dir_all(&home);
}
