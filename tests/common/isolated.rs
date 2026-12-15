//! A place of a test's own to start gridpnt, or a program a test needs, so
//! that a mistake cannot reach the person's real programs, settings or
//! credentials.
//!
//! The command gets PATH set to a folder holding only stand-ins, and HOME,
//! USERPROFILE, APPDATA, LOCALAPPDATA and the XDG folders (and the folders
//! a test build of gridpnt takes in place of the person's own) pointing
//! into the test's temporary folder. `GRIDPNT_TEST_STANDINS` names the
//! same stand-in folder, so a gridpnt started here starts nothing else
//! (src/host_program.rs).
//!
//! A stand-in is a small script (`.cmd` on Windows, `sh` elsewhere) that
//! records its arguments, one call to a line, and prints what the test
//! says. A test that checks gridpnt against a real program (DuckDB, tmux)
//! may put exactly that one program among the stand-ins with `real`; its
//! home folders stay the test's own.

#![allow(dead_code)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// Variables naming where a cloud or database tool keeps its settings and
/// credentials, which .cargo/config.toml sets for every test process.
const CONFIG_PATHS: &[&str] = &[
    "AWS_CONFIG_FILE",
    "AWS_SHARED_CREDENTIALS_FILE",
    "CLOUDSDK_CONFIG",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "AZURE_CONFIG_DIR",
    "DATABRICKS_CONFIG_FILE",
    "PGPASSFILE",
    "MYSQL_CNF",
    "SNOWFLAKE_HOME",
    // Claude Code's own config folder: unset, a stand-in `claude` and
    // gridpnt both find `.claude.json` in the test's own home.
    "CLAUDE_CONFIG_DIR",
];

pub struct Isolated {
    root: PathBuf,
    /// The only folder on PATH: stand-ins, and nothing else.
    pub stand_ins: PathBuf,
    /// HOME and USERPROFILE; the other config folders are inside it.
    pub home: PathBuf,
}

impl Isolated {
    pub fn new(name: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let suite = env!("CARGO_CRATE_NAME");
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("gridpnt-isolated-{suite}-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let isolated = Isolated {
            stand_ins: root.join("stand-ins"),
            home: root.join("home"),
            root,
        };
        for dir in [
            isolated.stand_ins.clone(),
            isolated.calls_dir(),
            isolated.root.join("runtime"),
        ]
        .into_iter()
        .chain(isolated.homes().into_iter().map(|(_, dir)| dir))
        {
            fs::create_dir_all(dir).unwrap();
        }
        isolated
    }

    /// The test's own folder, for files it makes.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn calls_dir(&self) -> PathBuf {
        self.root.join("calls")
    }

    /// Every home and config folder a program may read, by variable, each
    /// the test's own.
    pub fn homes(&self) -> Vec<(&'static str, PathBuf)> {
        let home = &self.home;
        vec![
            ("HOME", home.clone()),
            ("USERPROFILE", home.clone()),
            ("APPDATA", home.join("AppData").join("Roaming")),
            ("LOCALAPPDATA", home.join("AppData").join("Local")),
            ("XDG_CONFIG_HOME", home.join(".config")),
            ("XDG_DATA_HOME", home.join(".local").join("share")),
            ("XDG_CACHE_HOME", home.join(".cache")),
            ("XDG_STATE_HOME", home.join(".local").join("state")),
            // A test build of gridpnt takes these in place of what the
            // system reports (src/os_folder.rs); the own folder is empty,
            // as for a person who has allowed nothing.
            ("GRIDPNT_TEST_OWN_HOME", home.clone()),
            ("GRIDPNT_TEST_OWN_FOLDER", home.join("own-config").join("gridpnt")),
        ]
    }

    /// `program` with only stand-ins on PATH and every home folder the
    /// test's own. A test may set any of them again after this.
    pub fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program);
        command
            .env("PATH", &self.stand_ins)
            .env("GRIDPNT_TEST_STANDINS", &self.stand_ins)
            .env("XDG_RUNTIME_DIR", self.root.join("runtime"))
            .envs(self.homes());
        // .cargo/config.toml points these at empty test folders for the
        // test process; here the home is the test's own, so the tools'
        // usual places inside it are used instead, and a test can put a
        // file there.
        for name in CONFIG_PATHS {
            command.env_remove(name);
        }
        command
    }

    /// The gridpnt under test, isolated.
    pub fn gridpnt(&self) -> Command {
        self.command(env!("CARGO_BIN_EXE_gridpnt"))
    }

    /// Make a stand-in `name` that records its arguments and prints `prints`.
    pub fn stand_in(&self, name: &str, prints: &str) {
        let calls = self.calls_dir().join(format!("{name}.txt"));
        if cfg!(windows) {
            let out = self.calls_dir().join(format!("{name}.out"));
            fs::write(&out, prints).unwrap();
            let script = format!(
                "@echo off\r\necho(%*>>\"{}\"\r\ntype \"{}\"\r\nexit /b 0\r\n",
                calls.display(),
                out.display()
            );
            fs::write(self.stand_ins.join(format!("{name}.cmd")), script).unwrap();
        } else {
            let script = format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\nprintf '%s' {}\n",
                quoted(&calls.display().to_string()),
                quoted(prints)
            );
            write_script(&self.stand_ins.join(name), &script);
        }
    }

    /// What the stand-in `name` was called with, one call to a line.
    pub fn calls(&self, name: &str) -> String {
        fs::read_to_string(self.calls_dir().join(format!("{name}.txt")))
            .unwrap_or_default()
            .replace("\r\n", "\n")
    }

    /// The exception: put exactly the real `program`, found on the test's
    /// own PATH, among the stand-ins, for a test that checks gridpnt
    /// against it. Its folder is never put on PATH, only it. `None` when it
    /// is not installed.
    pub fn real(&self, program: &str) -> Option<PathBuf> {
        let found = find_on_path(program)?;
        let link = self.stand_ins.join(found.file_name()?);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&found, &link).unwrap();
        #[cfg(windows)]
        if fs::hard_link(&found, &link).is_err() {
            fs::copy(&found, &link).unwrap();
        }
        Some(found)
    }
}

impl Drop for Isolated {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Where the test's own PATH finds `program`, as the shell would.
pub fn find_on_path(program: &str) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) && Path::new(program).extension().is_none() {
        [".exe", ".cmd", ".bat"]
            .iter()
            .map(|ext| format!("{program}{ext}"))
            .collect()
    } else {
        vec![program.to_string()]
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|path| path.is_file())
}

/// `text` in single quotes for `sh`.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Write an executable script. A child writes it, not this process: a
/// program another test starts meanwhile could inherit the file while this
/// process held it open for writing, and running the script would then fail
/// with "Text file busy" (see mdbtools_fake.rs).
#[cfg(unix)]
fn write_script(path: &Path, body: &str) {
    use std::io::Write;
    use std::process::Stdio;
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = writer.stdin.take().unwrap();
    stdin.write_all(body.as_bytes()).unwrap();
    drop(stdin);
    assert!(writer.wait().unwrap().success(), "writing {}", path.display());
}

#[cfg(windows)]
fn write_script(_: &Path, _: &str) {
    unreachable!("Windows stand-ins are .cmd files")
}
