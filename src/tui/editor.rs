//! Handing a long statement to the person's own editor and taking back what
//! was saved (IFACE-038, convention §11.7): `Ctrl-e` at the `:` prompt
//! opens `$VISUAL` or `$EDITOR` on a private temporary file.
//!
//! The editor is run through the shell, as git runs it, so the variable can
//! hold a program with its arguments (`code --wait`) or a script such as
//! the `code.cmd` VS Code installs on Windows. The file is readable only by
//! its owner where the system allows it, and is removed as soon as what it
//! holds is in hand.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// The editor to run, from `$VISUAL`, then `$EDITOR`, then the one every
/// system has. Whichever it is, it is a line for the shell.
pub fn chosen(var: &dyn Fn(&str) -> Option<String>) -> String {
    for name in ["VISUAL", "EDITOR"] {
        if let Some(value) = var(name)
            && !value.trim().is_empty()
        {
            return value.trim().to_string();
        }
    }
    if cfg!(windows) { "notepad" } else { "vi" }.to_string()
}

/// Open `text` in the person's editor and give back what it saved, or why
/// nothing came back. The caller hands the terminal over before and takes
/// it back after.
pub fn edit(text: &str) -> Result<String, String> {
    edit_with(&chosen(&|name| std::env::var(name).ok()), text)
}

/// Open `text` in `editor`, a line for the shell.
pub fn edit_with(editor: &str, text: &str) -> Result<String, String> {
    // The shell is the system's own; the editor it runs is the person's,
    // so a test build lets it be only a stand-in (`host_program`).
    let line = crate::host_program::editor_line(editor).map_err(|error| error.to_string())?;
    let path = scratch_path();
    let result = write_private(&path, text).and_then(|()| {
        let status = shell(&line, &path)
            .status()
            .map_err(|error| format!("cannot start a shell to run the editor: {error}"))?;
        if !status.success() {
            return Err(format!(
                "the editor {editor} would not start or ended with an error; nothing was changed"
            ));
        }
        fs::read_to_string(&path).map_err(|error| format!("cannot read what the editor saved: {error}"))
    });
    // What the file held is in hand, or nothing came back: either way it
    // must not stay behind in a temporary folder.
    let _ = fs::remove_file(&path);
    result
}

/// `sh -c '<editor> "$@"' <editor> <path>`, as git does it: the path is the
/// shell's first argument, so nothing in it is read as shell syntax.
#[cfg(not(windows))]
fn shell(editor: &str, path: &Path) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(format!("{editor} \"$@\"")).arg(editor).arg(path);
    command
}

/// `cmd /S /C "<editor> "<path>""`. With `/S`, cmd drops the outer quotes
/// and runs what is between them as it stands, so quotes inside are kept.
/// A Windows path cannot hold a quote itself.
#[cfg(windows)]
fn shell(editor: &str, path: &Path) -> Command {
    use std::os::windows::process::CommandExt;

    let cmd = std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into());
    let mut command = Command::new(cmd);
    command.raw_arg(format!("/S /C \"{editor} \"{}\"\"", path.display()));
    command
}

/// A fresh name in the temporary folder; `.sql` tells the editor what the
/// text is.
fn scratch_path() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("gridpnt-{}-{n}.sql", std::process::id()))
}

/// Make the file new (never replacing one), readable only by its owner on
/// systems that have owners, and write `text` to it.
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| format!("cannot make a file for the editor: {error}"))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.flush())
        .map_err(|error| format!("cannot write the file for the editor: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stand-in editors, `keeps` (changes nothing) and `fails`, in a folder
    /// of their own that the test build may start programs from.
    fn stand_in_editors() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gridpnt-editor-stand-ins-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        #[cfg(windows)]
        for (name, code) in [("keeps", 0), ("fails", 1)] {
            fs::write(dir.join(format!("{name}.cmd")), format!("@exit /b {code}\r\n")).unwrap();
        }
        // A child writes the scripts: one this process held open for
        // writing could be inherited by a program another test starts,
        // and then could not run ("Text file busy").
        #[cfg(unix)]
        for (name, code) in [("keeps", 0), ("fails", 1)] {
            let script = format!("printf '#!/bin/sh\\nexit {code}\\n' > \"$1\" && chmod 755 \"$1\"");
            let status = Command::new("/bin/sh")
                .args(["-c", &script, "sh"])
                .arg(dir.join(name))
                .status()
                .unwrap();
            assert!(status.success());
        }
        crate::host_program::allow_for_tests(&dir);
        dir
    }

    #[test]
    fn what_the_editor_saved_comes_back_and_the_file_goes() {
        let stand_ins = stand_in_editors();
        let before = std::fs::read_dir(std::env::temp_dir()).unwrap().count();
        assert_eq!(
            edit_with("keeps", "select 1\n-- a note\n").unwrap(),
            "select 1\n-- a note\n"
        );
        let error = edit_with("fails", "select 1").unwrap_err();
        assert!(error.contains("nothing was changed"), "{error}");
        let _ = fs::remove_dir_all(stand_ins);
        let left: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("gridpnt-{}-", std::process::id()))
            })
            .collect();
        assert!(left.is_empty(), "a temporary file stayed behind ({before} before)");
    }

    #[test]
    fn the_editor_is_visual_then_editor_then_the_systems_own() {
        let both = |name: &str| Some(format!("{name}-editor"));
        assert_eq!(chosen(&both), "VISUAL-editor");
        let editor_only = |name: &str| (name == "EDITOR").then(|| "nvim".to_string());
        assert_eq!(chosen(&editor_only), "nvim");
        let blank = |_: &str| Some("  ".to_string());
        assert_eq!(chosen(&blank), if cfg!(windows) { "notepad" } else { "vi" });
    }
}
