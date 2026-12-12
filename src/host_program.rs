//! The one door through which gridpnt starts a program of the person's: a
//! cloud or vendor command-line tool (`az`, `aws`, `gcloud`, `databricks`,
//! `sf`, SQLcl, the Db2 CLP, `hdbsql`), DuckDB, mdbtools, an agent host
//! (`claude`), their editor, or tmux.
//!
//! Those programs carry the person's real credentials and settings, so a
//! test must never start the real ones: a test of `install` once ran a
//! real `claude` and changed its settings. In a test or debug build, when
//! `GRIDPNT_TEST_STANDINS` is set, a program starts only if it is one of
//! the stand-ins that variable names: a list, as PATH is written, of
//! folders of stand-ins and of single programs (a file entry allows exactly
//! that program). A name is looked up there and nowhere else, PATH
//! included; a path must lie inside one of the folders or be one of the
//! programs. Anything else is refused with an error that says so, before
//! it starts. `.cargo/config.toml` sets the variable for every `cargo test`
//! to a folder that does not exist, so a test that forgets to give a
//! stand-in starts nothing. A release build has none of this code, and CI
//! checks the variable's name is absent from the release binary.
//!
//! Programs the system itself provides, run by their full path to ask the
//! operating system a question (`os_folder`) or to stop a child gridpnt
//! started (`backend::process`), do not come here: they hold nothing of
//! the person's.

use std::ffi::OsStr;
use std::io;
use std::path::PathBuf;
use std::process::Command;

/// A command for `program` (a name to find on PATH, or a path), or, in a
/// test build with the guard on, the refusal to start it.
pub fn command(program: impl AsRef<OsStr>) -> io::Result<Command> {
    let program = program.as_ref();
    #[cfg(debug_assertions)]
    if let Some(stand_in) = test_guard::resolve(program)? {
        return Ok(Command::new(stand_in));
    }
    Ok(Command::new(program))
}

/// The line for the shell that runs the person's editor (`code --wait`).
/// In a test build with the guard on, its first word must be a stand-in,
/// and is replaced by the stand-in's path, so the shell searches nothing.
pub(crate) fn editor_line(line: &str) -> io::Result<String> {
    #[cfg(debug_assertions)]
    {
        let line = line.trim_start();
        let first = line.split_whitespace().next().unwrap_or_default();
        if let Some(stand_in) = test_guard::resolve(OsStr::new(first))? {
            return Ok(format!("\"{}\"{}", stand_in.display(), &line[first.len()..]));
        }
    }
    Ok(line.to_string())
}

/// For tests that start programs in their own process: allow `entry` (a
/// folder of stand-ins, or exactly one program) as if
/// `GRIDPNT_TEST_STANDINS` named it too, for the rest of the process. A
/// release build ignores it.
#[doc(hidden)]
pub fn allow_for_tests(entry: impl Into<PathBuf>) {
    #[cfg(debug_assertions)]
    test_guard::allow(entry.into());
    #[cfg(not(debug_assertions))]
    let _ = entry;
}

/// Whether this test build's guard is on: `GRIDPNT_TEST_STANDINS` set, or
/// an entry allowed by `allow_for_tests`. `env_folder` keeps the folders
/// the environment names inside the test's own areas on the same switch,
/// so a manual debug run without the variable is not confined.
#[cfg(debug_assertions)]
pub(crate) fn confined() -> bool {
    test_guard::on()
}

#[cfg(debug_assertions)]
mod test_guard {
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    #[cfg(debug_assertions)]
    const VARIABLE: &str = "GRIDPNT_TEST_STANDINS";

    /// Why, and how to lift it; CONTRIBUTING.md says the same.
    const CONFINED: &str = "A debug build run through cargo (cargo run, cargo test) is confined to the \
        stand-ins GRIDPNT_TEST_STANDINS names; for a manual run, start target/debug/gridpnt from a shell \
        where GRIDPNT_TEST_STANDINS is unset, or set it in the shell to the folders or programs to allow \
        (cargo keeps a value already set).";

    /// Entries allowed by `allow_for_tests` in this process.
    static ALLOWED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    pub(super) fn allow(entry: PathBuf) {
        let mut allowed = ALLOWED.lock().unwrap_or_else(|e| e.into_inner());
        if !allowed.contains(&entry) {
            allowed.push(entry);
        }
    }

    /// Whether the guard is on: the variable is set, or a test allowed an
    /// entry itself.
    pub(super) fn on() -> bool {
        std::env::var_os(VARIABLE).is_some() || !ALLOWED.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Where `program` may start from: `None` when the guard is off,
    /// `Some(stand-in)` when it is one, else the refusal.
    pub(super) fn resolve(program: &OsStr) -> io::Result<Option<PathBuf>> {
        let named = std::env::var_os(VARIABLE);
        let mut entries: Vec<PathBuf> = named.iter().flat_map(std::env::split_paths).collect();
        entries.extend(ALLOWED.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned());
        if !on() {
            return Ok(None);
        }
        let path = Path::new(program);
        // A program named by a path that holds nothing cannot start either
        // way: say so as starting it would, so the caller's install hint is
        // what the test sees.
        if (path.components().count() > 1 || path.is_absolute()) && !path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} not found", path.display()),
            ));
        }
        let found = if path.components().count() > 1 || path.is_absolute() {
            inside(path, &entries)
        } else {
            entries.iter().find_map(|entry| by_name(program, entry))
        };
        found.map(Some).ok_or_else(|| {
            let shown: Vec<String> = entries.iter().map(|e| e.display().to_string()).collect();
            io::Error::other(format!(
                "test build: no host program may start here: `{}` is not one of the stand-ins \
                 {VARIABLE} allows ({}). {CONFINED}",
                program.to_string_lossy(),
                shown.join(", ")
            ))
        })
    }

    /// `path` itself, if it is an allowed program or lies in an allowed folder.
    fn inside(path: &Path, entries: &[PathBuf]) -> Option<PathBuf> {
        let real = path.canonicalize().ok()?;
        entries
            .iter()
            .filter_map(|entry| entry.canonicalize().ok())
            .any(|entry| {
                if entry.is_dir() {
                    real.starts_with(&entry)
                } else {
                    real == entry
                }
            })
            .then(|| path.to_path_buf())
    }

    /// The stand-in for the bare name `name` that `entry` provides.
    fn by_name(name: &OsStr, entry: &Path) -> Option<PathBuf> {
        if entry.is_dir() {
            return candidates(name)
                .into_iter()
                .map(|file| entry.join(file))
                .find(|path| path.is_file());
        }
        let file = entry.file_name()?;
        candidates(name)
            .iter()
            .any(|candidate| same(candidate, file))
            .then(|| entry.to_path_buf())
    }

    /// The file names a name may have: on Windows, as the shell finds a
    /// program, with the usual extensions when it has none.
    fn candidates(name: &OsStr) -> Vec<OsString> {
        let mut names = vec![name.to_os_string()];
        if cfg!(windows) && Path::new(name).extension().is_none() {
            for extension in [".exe", ".cmd", ".bat", ".com"] {
                let mut with = name.to_os_string();
                with.push(extension);
                names.push(with);
            }
        }
        names
    }

    fn same(a: &OsStr, b: &OsStr) -> bool {
        if cfg!(windows) {
            a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
        } else {
            a == b
        }
    }
}
