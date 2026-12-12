//! The person's own config folder, as the operating system reports it.
//! (IFACE-011, convention A12)
//!
//! An agent's allowance is trusted only from here. The folder gridpnt
//! otherwise uses comes from APPDATA, XDG_CONFIG_HOME or HOME, and a
//! project's MCP configuration can set those for the server it starts, so
//! a launch flag and a planted file beside it could grant an agent power
//! the person never gave. This module asks the operating system instead,
//! through its own programs at fixed paths (PATH is never searched, and
//! gridpnt has no `unsafe` code to call the system directly), and reads no
//! environment variable. When the answer cannot be had, no allowance is
//! honoured: a program missing from its usual place (Windows installed
//! somewhere other than C:\Windows, say) means no power is granted.
//!
//! A test build alone takes the folder from GRIDPNT_TEST_OWN_FOLDER, so the
//! tests can grant a power end to end. A release build has no such code.

use std::path::PathBuf;
use std::process::Command;

/// The folder holding the person's own `connections.ini`, or why it could
/// not be found.
pub fn config_dir() -> Result<PathBuf, String> {
    #[cfg(debug_assertions)]
    if let Some(folder) = std::env::var_os("GRIDPNT_TEST_OWN_FOLDER") {
        return Ok(PathBuf::from(folder));
    }
    home_config().map(|base| base.join("gridpnt"))
}

#[cfg(windows)]
fn home_config() -> Result<PathBuf, String> {
    // Explorer's "Shell Folders" key holds the Roaming AppData folder
    // already expanded. "User Shell Folders" would need %USERPROFILE%
    // expanded, which is an environment variable.
    const REG: &str = r"C:\Windows\System32\reg.exe";
    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders";
    let text = run(REG, &["query", KEY, "/v", "AppData"])?;
    // The answer's line reads `    AppData    REG_SZ    C:\Users\...`.
    let folder = text
        .lines()
        .filter(|line| line.trim_start().starts_with("AppData"))
        .find_map(|line| line.split_once("REG_SZ"))
        .map(|(_, value)| value.trim().to_string())
        .ok_or("the registry gave no AppData folder")?;
    absolute(folder)
}

#[cfg(target_os = "macos")]
fn home_config() -> Result<PathBuf, String> {
    let uid = own_uid()?;
    let found = run(
        "/usr/bin/dscl",
        &[".", "-search", "/Users", "UniqueID", &uid.to_string()],
    )?;
    let user = found
        .split_whitespace()
        .next()
        .ok_or("the directory service knows no user with this process's id")?;
    let home = run(
        "/usr/bin/dscl",
        &[".", "-read", &format!("/Users/{user}"), "NFSHomeDirectory"],
    )?;
    let home = home
        .split_once(':')
        .map(|(_, value)| value.trim().to_string())
        .ok_or("the directory service gave no home folder")?;
    absolute(home).map(|home| home.join(".config"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn home_config() -> Result<PathBuf, String> {
    let uid = own_uid()?;
    // getent asks every user database the system uses (LDAP and SSSD
    // included); /etc/passwd alone is the fallback.
    let entry = ["/usr/bin/getent", "/run/current-system/sw/bin/getent"]
        .iter()
        .find_map(|getent| run(getent, &["passwd", &uid.to_string()]).ok())
        .or_else(|| {
            let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
            passwd
                .lines()
                .find(|line| line.split(':').nth(2) == Some(uid.to_string().as_str()))
                .map(str::to_string)
        })
        .ok_or("no user database lists this process's user")?;
    let home = entry
        .lines()
        .next()
        .and_then(|line| line.split(':').nth(5))
        .ok_or("the user database gave no home folder")?;
    absolute(home.to_string()).map(|home| home.join(".config"))
}

/// This process's user id: /proc/self belongs to it.
#[cfg(all(unix, not(target_os = "macos")))]
fn own_uid() -> Result<u32, String> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self")
        .map(|meta| meta.uid())
        .map_err(|e| format!("cannot learn this process's user from /proc/self: {e}"))
}

/// This process's user id, from the system's own `id`.
#[cfg(target_os = "macos")]
fn own_uid() -> Result<u32, String> {
    run("/usr/bin/id", &["-u"])?
        .trim()
        .parse()
        .map_err(|_| "/usr/bin/id gave no user id".to_string())
}

/// Run a system program by its full path, never one found on PATH.
fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if !output.status.success() {
        return Err(format!("{program} could not answer"));
    }
    String::from_utf8(output.stdout).map_err(|_| format!("{program} gave an answer that is not text"))
}

fn absolute(folder: String) -> Result<PathBuf, String> {
    let path = PathBuf::from(&folder);
    if folder.contains('%') || folder.contains('$') || !path.is_absolute() {
        return Err(format!(
            "the operating system gave `{folder}`, which is not a full path"
        ));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_absolute_and_ends_in_gridpnt() {
        let dir = config_dir().expect("the test machine reports a config folder");
        assert!(dir.is_absolute(), "{}", dir.display());
        assert!(dir.ends_with("gridpnt"), "{}", dir.display());
    }

    #[test]
    fn half_answers_are_refused() {
        assert!(absolute("%USERPROFILE%\\AppData".into()).is_err());
        assert!(absolute("$HOME/.config".into()).is_err());
        assert!(absolute("relative/folder".into()).is_err());
    }
}
