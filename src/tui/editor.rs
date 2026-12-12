//! Handing a long statement to the person's own editor and taking back what
//! was saved (IFACE-038, convention §11.7): `Ctrl-e` at the `:` prompt
//! opens `$VISUAL` or `$EDITOR` on a private temporary file.
//!
//! The editor is run through the shell, as git runs it, so the variable can
//! hold a program with its arguments (`code --wait`) or a script such as
//! the `code.cmd` VS Code installs on Windows. The file is a
//! `private_file::TempFile`: readable only by its owner where the system
//! allows it, and removed as soon as what it holds is in hand.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::private_file::TempFile;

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
    // The same private file `gridpnt config edit` uses: made new under a
    // random name, owner-only on Unix, never written through a file or a
    // link already there, and removed when dropped, whatever happens.
    let file = TempFile::create(
        &std::env::temp_dir(),
        &format!("gridpnt-{}", std::process::id()),
        "sql",
        text,
    )
    .map_err(|error| format!("cannot make a file for the editor: {error}"))?;
    let path = file.path();
    // The shell is the system's own; the editor it runs is the person's,
    // so a test build lets it be only a stand-in (`host_program`).
    let line = crate::host_program::editor_line(editor).map_err(|error| error.to_string())?;
    let status = shell(&line, path)
        .status()
        .map_err(|error| format!("cannot start a shell to run the editor: {error}"))?;
    if !status.success() {
        return Err(format!(
            "the editor {editor} would not start or ended with an error; nothing was changed"
        ));
    }
    fs::read_to_string(path).map_err(|error| format!("cannot read what the editor saved: {error}"))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Stand-in editors in a folder of their own, the only programs a
    /// test build lets these tests start (src/host_program.rs): `keeps`
    /// changes nothing, `fails` fails, `shows` writes the file's own path
    /// into it, and (on Unix) `mode` writes the file's permissions into it.
    fn stand_in_editors(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gridpnt-editor-stand-ins-{tag}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        #[cfg(windows)]
        for (name, body) in [
            ("keeps", "@exit /b 0"),
            ("fails", "@exit /b 1"),
            ("shows", "@echo %~1> \"%~1\""),
        ] {
            fs::write(dir.join(format!("{name}.cmd")), format!("{body}\r\n")).unwrap();
        }
        // A child writes the scripts: one this process held open for
        // writing could be inherited by a program another test starts,
        // and then could not run ("Text file busy").
        #[cfg(unix)]
        for (name, body) in [
            ("keeps", "exit 0"),
            ("fails", "exit 1"),
            ("shows", "echo \"$1\" > \"$1\""),
            ("mode", "ls -l \"$1\" | cut -c1-10 > \"$1\""),
        ] {
            let status = Command::new("/bin/sh")
                .args([
                    "-c",
                    "printf '#!/bin/sh\\n%s\\n' \"$2\" > \"$1\" && chmod 755 \"$1\"",
                    "sh",
                ])
                .arg(dir.join(name))
                .arg(body)
                .status()
                .unwrap();
            assert!(status.success());
        }
        crate::host_program::allow_for_tests(&dir);
        dir
    }

    /// Held by each test here while it has a file open, so one test's
    /// file is not taken for another's leftover.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn what_the_editor_saved_comes_back_and_the_file_goes() {
        let _turn = one_at_a_time();
        let stand_ins = stand_in_editors("keeps");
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

    /// The editor is given a file only its owner can read (IFACE-038). A
    /// file or link already at the path is refused, not written through:
    /// `private_file`'s own tests show that.
    #[cfg(unix)]
    #[test]
    fn the_editor_is_given_a_private_file() {
        let _turn = one_at_a_time();
        let stand_ins = stand_in_editors("mode");
        let seen = edit_with("mode", "select 1").unwrap();
        let _ = fs::remove_dir_all(stand_ins);
        assert_eq!(seen.trim(), "-rw-------");
    }

    /// The file is made where temporary files go, under a name no one can
    /// guess in advance to plant something there first (IFACE-038).
    #[test]
    fn the_file_has_a_name_no_one_can_guess() {
        let _turn = one_at_a_time();
        // An editor that writes the file's own path into it.
        let stand_ins = stand_in_editors("shows");
        let first = edit_with("shows", "").unwrap();
        let second = edit_with("shows", "").unwrap();
        let _ = fs::remove_dir_all(stand_ins);
        let (first, second) = (first.trim(), second.trim());
        assert_ne!(first, second);
        let name = std::path::Path::new(first)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(name.starts_with(&format!("gridpnt-{}-", std::process::id())), "{name}");
        // A random part, not a count: 32 hex digits before `.sql`.
        let random = name.trim_end_matches(".sql").rsplit('-').next().unwrap();
        assert_eq!(random.len(), 32, "{name}");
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
