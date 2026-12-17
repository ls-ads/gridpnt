//! The Neovim plugin in `editors/nvim`, tested in a headless Neovim against
//! the gridpnt that cargo built. (EDIT-011)
//!
//! Each test runs one case of `editors/nvim/tests/cases.lua` in a fresh
//! Neovim, with a sandbox of its own that the environment points gridpnt
//! at: a `connections.ini` with three connections, a catalog cache for
//! one of them, and the folder where running gridpnt announce themselves.
//! A test can put a stand-in for the gridpnt pane there, as
//! `tests/lsp_features.rs` does, to see what the plugin sends.
//!
//! - `work`: PostgreSQL on a port nothing listens on, with a cached
//!   catalog (`main.sales.orders` and `main.sales.customers`).
//! - `shop`: a SQLite file; the `pane` case opens the real gridpnt on it.
//! - `broken`: a SQLite file that does not exist, so gridpnt stops at once.
//!
//! Neovim 0.10 or newer must be on PATH, or named by GRIDPNT_NVIM. Without
//! it these tests say so and pass, unless GRIDPNT_REQUIRE_NVIM=1, as in
//! CI's Neovim job.

mod common;
#[path = "common/isolated.rs"]
mod isolated;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::TempDb;
use gridpnt::backend::{CatalogNode, NodeKind};
use gridpnt::cache::CatalogCache;
use gridpnt::lsp::dialect::EXTENSIONS;

/// The longest one case may take; the slowest opens gridpnt three times.
const PATIENCE: Duration = Duration::from_secs(180);

/// The Neovim to test with, or `None` (after saying why) to skip.
fn nvim() -> Option<PathBuf> {
    // By its full path: the test runs it with only stand-ins on PATH.
    let program = std::env::var_os("GRIDPNT_NVIM").map_or_else(
        || isolated::find_on_path("nvim").unwrap_or_else(|| PathBuf::from("nvim")),
        PathBuf::from,
    );
    let version = Command::new(&program)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| minor_version(&String::from_utf8_lossy(&output.stdout)));
    let reason = match version {
        Some(version) if version >= (0, 10) => return Some(program),
        Some((major, minor)) => format!("{program:?} is Neovim {major}.{minor}; the plugin needs 0.10 or newer"),
        None => format!("no Neovim runs as {program:?}"),
    };
    assert!(std::env::var("GRIDPNT_REQUIRE_NVIM").as_deref() != Ok("1"), "{reason}");
    eprintln!("skipping the Neovim plugin's tests: {reason}");
    None
}

/// `(0, 10)` from `NVIM v0.10.0`, the first line of `nvim --version`.
fn minor_version(text: &str) -> Option<(u32, u32)> {
    let version = text.lines().next()?.strip_prefix("NVIM v")?;
    let mut parts = version.split(['.', '-', '+']);
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// The folders gridpnt and Neovim use, inside one test's own folder.
struct Sandbox {
    root: PathBuf,
    /// The SQLite file behind `shop`, deleted with the sandbox.
    shop: TempDb,
}

impl Sandbox {
    fn new(case: &str) -> Sandbox {
        // Neovim puts a socket in XDG_RUNTIME_DIR, and a socket's path must
        // stay short, which macOS's temporary folder is not. Windows' may be
        // spelled with 8.3 short names (C:\Users\RUNNER~1\...), and where
        // Neovim expands a path, as :helptags does, it reads that `~` as a
        // wildcard and finds nothing; cargo's folder for test files has no
        // short names.
        let base = if cfg!(unix) {
            PathBuf::from("/tmp")
        } else {
            PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        };
        let root = base.join(format!("gridpnt-nvim-{case}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let sandbox = Sandbox {
            root,
            shop: TempDb::new(0),
        };
        for (_, dir) in sandbox.env() {
            fs::create_dir_all(dir).unwrap();
        }
        for dir in [sandbox.config_dir(), sandbox.cache_dir(), sandbox.files()] {
            fs::create_dir_all(dir).unwrap();
        }
        let ini = format!(
            "[work]\ntype = postgres\nhost = 127.0.0.1\nport = 1\ndatabase = shop\nuser = reader\n\n\
             [shop]\ntype = sqlite\npath = {}\n\n\
             [broken]\ntype = sqlite\npath = {}\n",
            sandbox.shop.path.display(),
            sandbox.root.join("missing.db").display(),
        );
        fs::write(sandbox.config_dir().join("connections.ini"), ini).unwrap();
        seed_work_catalog(sandbox.cache_dir().join("catalog-work.json"));
        sandbox
    }

    /// What gridpnt's `config::config_dir` finds under `env()`.
    fn config_dir(&self) -> PathBuf {
        if cfg!(windows) {
            self.root.join("appdata").join("gridpnt")
        } else {
            self.root.join("config").join("gridpnt")
        }
    }

    /// What gridpnt's `config::cache_dir` finds under `env()`.
    fn cache_dir(&self) -> PathBuf {
        if cfg!(windows) {
            self.root.join("localappdata").join("gridpnt")
        } else {
            self.root.join("cache").join("gridpnt")
        }
    }

    /// Where running gridpnt announce themselves, as `remote` finds it.
    fn instances(&self) -> PathBuf {
        if cfg!(windows) {
            self.cache_dir().join("run")
        } else {
            self.root.join("runtime").join("gridpnt")
        }
    }

    /// Where a case writes the files it edits.
    fn files(&self) -> PathBuf {
        self.root.join("files")
    }

    /// The environment that points gridpnt, and Neovim's own files, here.
    fn env(&self) -> Vec<(&'static str, PathBuf)> {
        [
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_CACHE_HOME", "cache"),
            ("XDG_RUNTIME_DIR", "runtime"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_DATA_HOME", "data"),
            ("APPDATA", "appdata"),
            ("LOCALAPPDATA", "localappdata"),
        ]
        .into_iter()
        .map(|(name, dir)| (name, self.root.join(dir)))
        .collect()
    }

    /// Run `case` in a headless Neovim; panics with its output if it fails.
    fn run(&self, nvim: &Path, case: &str) {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("editors/nvim/tests/run.lua");
        let (stdout, stderr) = (self.root.join("stdout.txt"), self.root.join("stderr.txt"));
        let extensions: Vec<&str> = EXTENSIONS.iter().map(|(extension, _)| *extension).collect();
        // The real Neovim, by its own path (its runtime files sit beside
        // it), with only stand-ins on PATH and a home of the test's own.
        let isolated = isolated::Isolated::new("nvim");
        let mut command = isolated.command(nvim);
        command
            .args(["--headless", "--clean", "-l"])
            .arg(&script)
            .arg(case)
            .env("GRIDPNT_BIN", env!("CARGO_BIN_EXE_gridpnt"))
            .env("GRIDPNT_TEST_DIR", self.files())
            .env("GRIDPNT_TEST_EXTENSIONS", extensions.join(","))
            // Neither the Neovim this may run inside nor tmux has a say.
            .env_remove("NVIM")
            .env_remove("NVIM_LISTEN_ADDRESS")
            .env_remove("VIMINIT")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .stdin(Stdio::null())
            .stdout(File::create(&stdout).unwrap())
            .stderr(File::create(&stderr).unwrap());
        command.envs(self.env());
        let mut child = command.spawn().expect("Neovim starts");
        let deadline = Instant::now() + PATIENCE;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let errors = fs::read_to_string(&stderr).unwrap_or_default();
        let output = format!(
            "--- stdout\n{}\n--- stderr\n{errors}",
            fs::read_to_string(&stdout).unwrap_or_default()
        );
        match status {
            Some(status) => assert!(status.success(), "case `{case}` failed ({status}):\n{output}"),
            None => panic!("case `{case}` took longer than {PATIENCE:?}:\n{output}"),
        }
        // Neovim warns on standard error when a deprecated function is used;
        // the plugin must work on 0.10 and later without one.
        assert!(
            !errors.to_lowercase().contains("deprecated"),
            "case `{case}` used something deprecated:\n{output}"
        );
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// `main.sales.orders` (with columns) and `main.sales.customers`.
fn seed_work_catalog(file: PathBuf) {
    let node = |name: &str, kind: NodeKind, detail: &str| CatalogNode {
        name: name.into(),
        kind,
        detail: detail.into(),
        has_children: kind != NodeKind::Column,
    };
    let path = |parts: &[&str]| parts.iter().map(|part| part.to_string()).collect::<Vec<_>>();
    let mut cache = CatalogCache::at(file);
    cache.put(&[], &[node("main", NodeKind::Catalog, "")]);
    cache.put(&path(&["main"]), &[node("sales", NodeKind::Schema, "")]);
    cache.put(
        &path(&["main", "sales"]),
        &[
            node("customers", NodeKind::Table, ""),
            node("orders", NodeKind::Table, "Orders placed online"),
        ],
    );
    cache.put(
        &path(&["main", "sales", "orders"]),
        &[
            node("order_id", NodeKind::Column, "bigint"),
            node("total", NodeKind::Column, "decimal(10,2)"),
            node("created_at", NodeKind::Column, "timestamp"),
        ],
    );
}

#[test]
fn setup_starts_one_server_for_every_query_language_file() {
    let Some(nvim) = nvim() else { return };
    Sandbox::new("attach").run(&nvim, "attach");
}

#[test]
fn the_help_file_has_a_tag_for_every_command_and_section() {
    let Some(nvim) = nvim() else { return };
    Sandbox::new("help").run(&nvim, "help");
}

#[test]
fn run_sends_the_statement_the_lines_or_the_selection_to_the_pane() {
    let Some(nvim) = nvim() else { return };
    let sandbox = Sandbox::new("run");
    let (delivered, inbox) = mpsc::channel();
    let _pane =
        gridpnt::remote::listen_in(&sandbox.instances(), "work", move |sql| delivered.send(sql).unwrap()).unwrap();
    sandbox.run(&nvim, "run");
    let received: Vec<String> = inbox.try_iter().collect();
    // The statement under the cursor, line 2 as a range, lines 4 and 5
    // through require('gridpnt').send(), then the characters selected; the
    // old run names no longer exist (IFACE-008), the write was refused, and
    // nothing ever carried the directive line.
    assert_eq!(
        received,
        ["SELECT 2\nFROM t", "SELECT 1;", "SELECT 2\nFROM t;", "SELECT 1"]
    );
}

#[test]
fn run_opens_gridpnt_when_none_is_running_then_sends_the_statement() {
    let Some(nvim) = nvim() else { return };
    Sandbox::new("pane").run(&nvim, "pane");
}

#[test]
fn connection_and_dialect_are_picked_and_written_into_the_directive() {
    let Some(nvim) = nvim() else { return };
    Sandbox::new("choose").run(&nvim, "choose");
}

#[test]
fn find_inserts_a_catalog_objects_name_or_shows_its_card() {
    let Some(nvim) = nvim() else { return };
    Sandbox::new("find").run(&nvim, "find");
}

#[test]
fn the_plugin_leaves_completion_formatting_and_hover_to_the_server() {
    let Some(nvim) = nvim() else { return };
    Sandbox::new("hands_off").run(&nvim, "hands_off");
}
