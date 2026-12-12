//! The grid in a real terminal: tmux, and tmux inside tmux (DIST-004), and
//! how soon it is ready to use (PERF-001). Unix only, since tmux is; where
//! tmux is missing the test says so and passes, except in CI, which must
//! have it.
#![cfg(unix)]

#[path = "common/isolated.rs"]
mod isolated;

use std::path::{Path, PathBuf};

use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use std::process::Command;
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
        Command::new("tmux")
            .arg("-V")
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        let tmux = Tmux {
            socket: format!("gridpnt-{name}-{}", std::process::id()),
            isolated: isolated::Isolated::new(name),
        };
        // The server and a first window, started before anything is timed.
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

    /// A new window in the test's session. `t:` names the session, so
    /// every tmux version picks the next free window rather than window 0.
    fn new_window(&self, name: &str, command: &str) {
        let out = self.run(&["new-window", "-t", "t:", "-n", name, command]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    /// How long a new window running `command` takes to show `text`; the
    /// window is closed again afterwards.
    fn time_window(&self, name: &str, command: &str, text: &str) -> Duration {
        let started = Instant::now();
        self.new_window(name, command);
        let target = format!("t:{name}");
        self.wait_for(&target, text);
        let took = started.elapsed();
        let _ = self.run(&["kill-window", "-t", &target]);
        took
    }

    fn screen(&self, window: &str) -> String {
        String::from_utf8_lossy(&self.run(&["capture-pane", "-p", "-t", window]).stdout).to_string()
    }

    /// Wait until `window` shows `text`; how long that took.
    fn wait_for(&self, window: &str, text: &str) -> Duration {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(15) {
            if self.screen(window).contains(text) {
                return started.elapsed();
            }
            std::thread::sleep(Duration::from_millis(2));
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

fn tmux_or_skip(name: &str) -> Option<Tmux> {
    let tmux = Tmux::start(name);
    if tmux.is_none() {
        assert!(std::env::var_os("CI").is_none(), "CI must have tmux for this test");
        eprintln!("tmux is not installed; skipping");
    }
    tmux
}

/// A database with `tables` tables, `t00000` first.
fn database(dir: &Path, tables: usize) -> PathBuf {
    let path = dir.join("many.db");
    let _ = std::fs::remove_file(&path);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let mut sql = String::from("BEGIN;");
    for i in 0..tables {
        sql.push_str(&format!("CREATE TABLE t{i:05} (id INTEGER PRIMARY KEY, name TEXT);"));
    }
    sql.push_str("COMMIT;");
    conn.execute_batch(&sql).unwrap();
    path
}

fn home(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gridpnt-terminal-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn command(db: &Path, home: &Path) -> String {
    format!(
        "GRIDPNT_HOME={} {} view {}",
        home.display(),
        env!("CARGO_BIN_EXE_gridpnt"),
        db.display()
    )
}

/// How long `command` takes to show the catalog's first entry, `t00000`,
/// without tmux's own share: a window whose command prints at once is timed
/// the same way, and what is left is gridpnt's. Each is the best of three,
/// since a shared CI machine only ever adds delay; `before` runs ahead of
/// each launch. Printed, and in a release build it must be under `limit`
/// (PERF-001).
fn assert_ready_within(tmux: &Tmux, what: &str, command: &str, limit: Duration, before: impl Fn()) {
    let overhead = (0..3)
        .map(|_| tmux.time_window("echo", "printf 'ready\\n'; sleep 30", "ready"))
        .min()
        .unwrap();
    let launch = (0..3)
        .map(|_| {
            before();
            tmux.time_window("first", command, "t00000")
        })
        .min()
        .unwrap();
    let ready = launch.saturating_sub(overhead);
    eprintln!(
        "{what}: launch to catalog on screen: {} ms ({} ms with tmux, which alone takes {} ms)",
        ready.as_millis(),
        launch.as_millis(),
        overhead.as_millis()
    );
    if !cfg!(debug_assertions) {
        assert!(ready < limit, "{what} took {} ms", ready.as_millis());
    }
}

/// Under 100 ms with a warm catalog cache, as PERF-001 says.
fn assert_ready_at_once(tmux: &Tmux, what: &str, command: &str) {
    assert_ready_within(tmux, what, command, Duration::from_millis(100), || {});
}

/// A network database with a warm catalog cache of 20,000 entries draws its
/// tree from the cache at once, without waiting on the network (PERF-001).
/// The connection points at a closed local port, so nothing could come from
/// the database itself.
#[test]
fn a_network_catalog_draws_from_its_warm_cache_at_once() {
    let Some(tmux) = tmux_or_skip("warm") else { return };
    let home = home("warm");
    std::fs::write(
        home.join("connections.ini"),
        "[warm]\ntype = clickhouse\nhost = http://127.0.0.1:9\n",
    )
    .unwrap();
    let nodes: Vec<CatalogNode> = (0..20_000)
        .map(|i| CatalogNode {
            name: format!("t{i:05}"),
            kind: NodeKind::Schema,
            detail: String::new(),
            has_children: true,
        })
        .collect();
    CatalogCache::at(home.join("cache").join("catalog-warm.json")).put(&[], &nodes);
    let command = format!(
        "GRIDPNT_HOME={} {} view warm",
        home.display(),
        env!("CARGO_BIN_EXE_gridpnt")
    );
    assert_ready_at_once(&tmux, "warm cache", &command);
    let _ = std::fs::remove_dir_all(&home);
}

/// In tmux the grid draws, takes keys, runs a query and quits (DIST-004).
/// The time from launch until the catalog's first table is on screen is
/// printed without tmux's own share, with a file of 20,000 tables. The first
/// open, with no catalog cache, must parse the whole schema and is held
/// only to 250 ms, so a slowdown still fails; a relaunch draws from the
/// warm cache and must be under 100 ms (PERF-001).
#[test]
fn the_grid_works_in_tmux_and_is_ready_at_once() {
    let Some(tmux) = tmux_or_skip("plain") else { return };
    let home = home("plain");
    let db = database(&home, 20_000);

    let cache = home.join("cache");
    assert_ready_within(
        &tmux,
        "local file, first open",
        &command(&db, &home),
        Duration::from_millis(250),
        || {
            let _ = std::fs::remove_dir_all(&cache);
        },
    );
    assert_ready_at_once(&tmux, "local file, warm cache", &command(&db, &home));

    tmux.new_window("grid", &command(&db, &home));
    tmux.wait_for("t:grid", "t00000");
    assert!(tmux.screen("t:grid").contains("1 data"));

    tmux.keys("t:grid", &[":select 6 * 7", "Enter"]);
    tmux.wait_for("t:grid", "42");
    tmux.keys("t:grid", &["q"]);
    let started = Instant::now();
    while tmux
        .run(&["list-windows", "-t", "t"])
        .stdout
        .windows(4)
        .any(|w| w == b"grid")
    {
        assert!(started.elapsed() < Duration::from_secs(10), "q did not quit");
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&home);
}

/// The same inside a tmux that runs inside tmux: keys pass through both and
/// the screen draws whole (DIST-004).
#[test]
fn the_grid_works_in_nested_tmux() {
    let Some(tmux) = tmux_or_skip("nested") else { return };
    let home = home("nested");
    let db = database(&home, 3);
    let inner = format!(
        "tmux -L gridpnt-inner-{} -f /dev/null new-session '{}'",
        std::process::id(),
        command(&db, &home)
    );
    tmux.new_window("outer", &inner);
    tmux.wait_for("t:outer", "t00000");
    tmux.keys("t:outer", &[":select 'nested ' || 'ok'", "Enter"]);
    tmux.wait_for("t:outer", "nested ok");
    tmux.keys("t:outer", &["q"]);
    let _ = Command::new("tmux")
        .args(["-L", &format!("gridpnt-inner-{}", std::process::id()), "kill-server"])
        .output();
    let _ = std::fs::remove_dir_all(&home);
}

/// Over SSH inside tmux: the grid runs on the far side of `ssh -tt`, which
/// gives it a pseudo-terminal of its own, and draws, takes keys and quits
/// (DIST-004). It needs an SSH server on localhost that takes a key made
/// for the test, named by GRIDPNT_SSH_TEST_KEY, without a prompt; CI starts
/// one and sets GRIDPNT_SSH_TEST, and elsewhere the test says so and
/// passes. The client reads nothing of the person's: an empty config file,
/// only that key, no agent, and known hosts in the test's own folder. On
/// the far side the grid gets a home of the test's own as well.
#[test]
fn the_grid_works_over_ssh_in_tmux() {
    if std::env::var_os("GRIDPNT_SSH_TEST").is_none() {
        // CI's Linux job starts the SSH server, so there it must not skip.
        assert!(
            !(cfg!(target_os = "linux") && std::env::var_os("CI").is_some()),
            "CI on Linux must start an SSH server and set GRIDPNT_SSH_TEST"
        );
        eprintln!("GRIDPNT_SSH_TEST is not set; skipping");
        return;
    }
    let Some(tmux) = tmux_or_skip("ssh") else { return };
    let home = home("ssh");
    let db = database(&home, 3);
    let key = std::env::var("GRIDPNT_SSH_TEST_KEY").expect("GRIDPNT_SSH_TEST_KEY names the test's own key");
    let config = home.join("ssh_config");
    std::fs::write(&config, "").unwrap();
    let far_home = home.join("far-home");
    std::fs::create_dir_all(&far_home).unwrap();
    let remote = format!(
        "ssh -tt -F '{config}' -o BatchMode=yes -o IdentitiesOnly=yes -i '{key}' -o IdentityAgent=none \
         -o UserKnownHostsFile='{known}' -o GlobalKnownHostsFile=/dev/null \
         -o StrictHostKeyChecking=accept-new localhost 'HOME={far} XDG_CONFIG_HOME={far} \
         XDG_CACHE_HOME={far} XDG_STATE_HOME={far} XDG_DATA_HOME={far} {}'",
        command(&db, &home),
        config = config.display(),
        known = home.join("known_hosts").display(),
        far = far_home.display(),
    );
    tmux.new_window("ssh", &remote);
    tmux.wait_for("t:ssh", "t00000");
    assert!(tmux.screen("t:ssh").contains("1 data"));
    tmux.keys("t:ssh", &[":select 'over ' || 'ssh'", "Enter"]);
    tmux.wait_for("t:ssh", "over ssh");
    tmux.keys("t:ssh", &["q"]);
    let started = Instant::now();
    while tmux
        .run(&["list-windows", "-t", "t"])
        .stdout
        .windows(3)
        .any(|w| w == b"ssh")
    {
        assert!(started.elapsed() < Duration::from_secs(10), "q did not quit over ssh");
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&home);
}

/// A command run by the person at a terminal is recorded as `cli:terminal`
/// in the audit log; tests/audit_actor.rs covers `cli:script`.
#[test]
fn the_command_line_is_named_cli_terminal_at_a_terminal() {
    let Some(tmux) = tmux_or_skip("actor") else { return };
    let home = home("actor");
    let db = database(&home, 1);
    tmux.new_window(
        "actor",
        &format!(
            "GRIDPNT_HOME={} {} catalog list {}; echo FINISHED; sleep 30",
            home.display(),
            env!("CARGO_BIN_EXE_gridpnt"),
            db.display()
        ),
    );
    tmux.wait_for("t:actor", "FINISHED");
    let log = std::fs::read_to_string(home.join("state").join("audit.jsonl")).unwrap();
    assert!(log.contains("\"actor\":\"cli:terminal\""), "{log}");
    assert!(!log.contains("cli:script"), "{log}");
    let _ = std::fs::remove_dir_all(&home);
}

/// Whether the person is there is told by standard input alone: a proposal
/// is applied at a terminal even with standard error sent to a file
/// (convention A16). A script with no terminal on standard input is still
/// refused (tests/proposals.rs).
#[test]
fn a_proposal_is_applied_at_a_terminal_with_errors_sent_to_a_file() {
    let Some(tmux) = tmux_or_skip("apply") else { return };
    let home = home("apply");
    let db = database(&home, 1);
    let gridpnt = env!("CARGO_BIN_EXE_gridpnt");
    let added = tmux
        .isolated
        .gridpnt()
        .args(["proposal", "add", db.to_str().unwrap(), "SELECT 6 * 7", "--json"])
        .env("GRIDPNT_HOME", &home)
        .output()
        .unwrap();
    assert!(added.status.success(), "{}", String::from_utf8_lossy(&added.stderr));
    let receipt: serde_json::Value = serde_json::from_slice(&added.stdout).unwrap();
    let id = receipt["proposal_id"].as_str().unwrap();
    tmux.new_window(
        "apply",
        &format!(
            "GRIDPNT_HOME={home} {gridpnt} proposal apply {db} {id} 2>{home}/errors.txt; echo FINISHED $?; sleep 30",
            home = home.display(),
            db = db.display()
        ),
    );
    tmux.wait_for("t:apply", "FINISHED");
    let screen = tmux.screen("t:apply");
    let errors = std::fs::read_to_string(home.join("errors.txt")).unwrap_or_default();
    assert!(
        screen.contains("FINISHED 0") && screen.contains("42"),
        "{screen}\n{errors}"
    );
    let _ = std::fs::remove_dir_all(&home);
}
