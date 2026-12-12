//! The person's own config folder and home folder, as the operating
//! system reports them. (IFACE-011, convention A12)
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
//! The home folder is asked for the same way: an allowed connection's
//! `~/` paths and default credential files (`~/.pgpass`, `~/.aws/...`) are
//! read from it, never from HOME or USERPROFILE (`config::pin_os_home`).
//! So is the folder an allowed connection's catalog cache is kept in
//! (`config::pin_os_cache`), so a catalog planted where GRIDPNT_HOME or
//! XDG_CACHE_HOME point cannot feed an agent names.
//!
//! A test build alone takes the folder from GRIDPNT_TEST_OWN_FOLDER, and
//! the home from GRIDPNT_TEST_OWN_HOME, so the tests can grant a power end
//! to end without touching the machine's own files; an empty
//! GRIDPNT_TEST_OWN_FOLDER stands for the system giving no answer. A
//! release build has no such code, which CI checks.

use std::path::PathBuf;
use std::process::Command;

/// The folder holding the person's own `connections.ini`, or why it could
/// not be found.
pub fn config_dir() -> Result<PathBuf, String> {
    #[cfg(debug_assertions)]
    if let Some(folder) = std::env::var_os("GRIDPNT_TEST_OWN_FOLDER") {
        // Empty, it stands for the system giving no answer, so a test can
        // follow that failure end to end (IFACE-034).
        if folder.is_empty() {
            return Err("the test build was told the system gave no folder".into());
        }
        return Ok(PathBuf::from(folder));
    }
    home_config().map(|base| base.join("gridpnt"))
}

/// The folder for the person's own catalog cache: on Windows the Local
/// AppData folder the registry gives, elsewhere `.cache` in the home folder
/// the system reports (on macOS too, where gridpnt has always kept it).
/// An allowed connection's cache is read only from here (`config::pin_os_cache`).
pub fn cache_dir() -> Result<PathBuf, String> {
    #[cfg(debug_assertions)]
    if let Some(home) = std::env::var_os("GRIDPNT_TEST_OWN_HOME") {
        let home = PathBuf::from(home);
        let base = if cfg!(windows) {
            home.join("AppData").join("Local")
        } else {
            home.join(".cache")
        };
        return Ok(base.join("gridpnt"));
    }
    home_cache().map(|base| base.join("gridpnt"))
}

/// The person's home folder and, on Windows, their Roaming AppData folder:
/// where the default credential files of an allowed connection are read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnHome {
    pub home: PathBuf,
    /// Windows only: where `postgresql\pgpass.conf` and `gcloud` live.
    pub app_data: Option<PathBuf>,
}

/// The person's home folder, or why it could not be found.
pub fn home() -> Result<OwnHome, String> {
    #[cfg(debug_assertions)]
    if let Some(home) = std::env::var_os("GRIDPNT_TEST_OWN_HOME") {
        let home = PathBuf::from(home);
        let app_data = cfg!(windows).then(|| home.join("AppData").join("Roaming"));
        return Ok(OwnHome { home, app_data });
    }
    own_home()
}

#[cfg(windows)]
const REG: &str = r"C:\Windows\System32\reg.exe";

/// Explorer's key of the person's folders, already expanded.
#[cfg(windows)]
const SHELL_FOLDERS: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders";

#[cfg(windows)]
fn home_config() -> Result<PathBuf, String> {
    // Explorer's "Shell Folders" key holds the Roaming AppData folder
    // already expanded. "User Shell Folders" would need %USERPROFILE%
    // expanded, which is an environment variable.
    let text = run(REG, &["query", SHELL_FOLDERS, "/v", "AppData"])?;
    let folder = registry_value(&text, "AppData").ok_or("the registry gave no AppData folder")?;
    absolute(folder)
}

/// The Local AppData folder, from the same registry key as `home_config`.
#[cfg(windows)]
fn home_cache() -> Result<PathBuf, String> {
    let text = run(REG, &["query", SHELL_FOLDERS, "/v", "Local AppData"])?;
    let folder = registry_value(&text, "Local AppData").ok_or("the registry gave no Local AppData folder")?;
    absolute(folder)
}

/// The profile folder Windows keeps for this process's account, found by
/// its security id: the same answer USERPROFILE starts from, without
/// reading USERPROFILE.
#[cfg(windows)]
fn own_home() -> Result<OwnHome, String> {
    const WHOAMI: &str = r"C:\Windows\System32\whoami.exe";
    const PROFILES: &str = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList";
    // The answer reads `"machine\user","S-1-5-21-..."`; the id is last, and
    // holds no comma.
    let answer = run(WHOAMI, &["/user", "/fo", "csv", "/nh"])?;
    let sid = answer
        .trim()
        .rsplit_once(',')
        .map(|(_, sid)| sid.trim().trim_matches('"').to_string())
        .filter(|sid| sid.starts_with("S-1-") && sid.chars().all(|c| c.is_ascii_digit() || c == '-' || c == 'S'))
        .ok_or("whoami gave no security id for this process's account")?;
    let text = run(REG, &["query", &format!(r"{PROFILES}\{sid}"), "/v", "ProfileImagePath"])?;
    let folder = registry_value(&text, "ProfileImagePath").ok_or("the registry gave no profile folder")?;
    let home = absolute(system_drive(&folder))?;
    let app_data = home_config()?;
    Ok(OwnHome {
        home,
        app_data: Some(app_data),
    })
}

/// A profile path written from `%SystemDrive%` names the drive Windows is
/// on, which is C: for every program this module runs, so it is read as C:
/// rather than from the environment. Any other `%...%` is refused later.
#[cfg(any(windows, test))]
fn system_drive(folder: &str) -> String {
    const NAME: &str = "%systemdrive%";
    match folder.get(..NAME.len()) {
        Some(head) if head.eq_ignore_ascii_case(NAME) => format!("C:{}", &folder[NAME.len()..]),
        _ => folder.to_string(),
    }
}

/// The value of `name` in `reg query` output, whose line reads
/// `    Name    REG_SZ    value`; the value may hold spaces.
#[cfg(any(windows, test))]
fn registry_value(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix(name)?;
        let rest = rest.strip_prefix(char::is_whitespace)?.trim_start();
        let (kind, value) = rest.split_once(char::is_whitespace)?;
        kind.starts_with("REG_").then(|| value.trim().to_string())
    })
}

#[cfg(target_os = "macos")]
fn home_config() -> Result<PathBuf, String> {
    user_home().map(|home| home.join(".config"))
}

#[cfg(unix)]
fn home_cache() -> Result<PathBuf, String> {
    user_home().map(|home| home.join(".cache"))
}

#[cfg(unix)]
fn own_home() -> Result<OwnHome, String> {
    user_home().map(|home| OwnHome { home, app_data: None })
}

/// The home folder the directory service gives this process's user.
#[cfg(target_os = "macos")]
fn user_home() -> Result<PathBuf, String> {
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
    absolute(home)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn home_config() -> Result<PathBuf, String> {
    user_home().map(|home| home.join(".config"))
}

/// The home folder the user database gives this process's user.
#[cfg(all(unix, not(target_os = "macos")))]
fn user_home() -> Result<PathBuf, String> {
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
    absolute(home.to_string())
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

    // These ask the system itself: every test run sets GRIDPNT_TEST_OWN_FOLDER
    // and GRIDPNT_TEST_OWN_HOME (.cargo/config.toml), which the public
    // functions would answer with instead.

    #[test]
    fn the_folder_is_absolute_and_ends_in_gridpnt() {
        let dir = home_config()
            .map(|base| base.join("gridpnt"))
            .expect("the test machine reports a config folder");
        assert!(dir.is_absolute(), "{}", dir.display());
        assert!(dir.ends_with("gridpnt"), "{}", dir.display());
    }

    #[test]
    fn the_home_is_absolute() {
        let own = own_home().expect("the test machine reports a home folder");
        assert!(own.home.is_absolute(), "{}", own.home.display());
        assert_eq!(own.app_data.is_some(), cfg!(windows));
    }

    #[test]
    fn the_cache_folder_is_absolute_and_ends_in_gridpnt() {
        let dir = home_cache()
            .map(|base| base.join("gridpnt"))
            .expect("the test machine reports a cache folder");
        assert!(dir.is_absolute(), "{}", dir.display());
        assert!(dir.ends_with("gridpnt"), "{}", dir.display());
    }

    #[test]
    fn registry_answers_are_read_with_their_spaces() {
        let text = "\r\nHKEY_LOCAL_MACHINE\\...\r\n    ProfileImagePath    REG_EXPAND_SZ    C:\\Users\\Ann Lee\r\n";
        assert_eq!(
            registry_value(text, "ProfileImagePath").as_deref(),
            Some("C:\\Users\\Ann Lee")
        );
        let shell = "\r\n    Local AppData    REG_SZ    C:\\Users\\Ann Lee\\AppData\\Local\r\n";
        assert_eq!(
            registry_value(shell, "Local AppData").as_deref(),
            Some("C:\\Users\\Ann Lee\\AppData\\Local")
        );
        assert_eq!(registry_value(text, "Profile"), None);
        assert_eq!(system_drive("%SystemDrive%\\Users\\ann"), "C:\\Users\\ann");
        assert!(absolute(system_drive("%HOMEDRIVE%\\Users\\ann")).is_err());
    }

    #[test]
    fn half_answers_are_refused() {
        assert!(absolute("%USERPROFILE%\\AppData".into()).is_err());
        assert!(absolute("$HOME/.config".into()).is_err());
        assert!(absolute("relative/folder".into()).is_err());
    }
}
