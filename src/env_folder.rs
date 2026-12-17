//! Folders and files the environment names: HOME, USERPROFILE, APPDATA,
//! LOCALAPPDATA, the XDG folders, GRIDPNT_HOME, and the variables that
//! name a cloud or database tool's credential file. gridpnt reads every
//! one of them through `var`, so that a test build can keep them inside
//! the test's own folders.
//!
//! Why: `host_program` keeps a test from starting the person's programs,
//! and `.cargo/config.toml` points the credential variables at empty test
//! folders, but a test that calls the library in its own process still
//! got HOME, APPDATA and LOCALAPPDATA as the shell gave them, and so the
//! person's real settings, catalog cache, audit log and proposals.
//!
//! The rule, in a test or debug build with the guard on (the same switch
//! as `host_program`: `GRIDPNT_TEST_STANDINS` set): a value is honoured
//! only when it is a full path, written without `..`, that lies inside
//! one of a test's own areas:
//!
//! - the system's temporary folder (`std::env::temp_dir`), and on Unix
//!   `/tmp`, where tests make the folders they give gridpnt
//!   (`tests/common/dir.rs`, `tests/common/isolated.rs`);
//! - this repository's own folder, which holds `.cargo/test-folders`
//!   (`.cargo/config.toml`) and cargo's `target/tmp` (the Neovim tests).
//!
//! Anything else, which in practice is the person's own profile as the
//! shell gave it, is replaced by a folder of this process's own sandbox,
//! `<temp>/gridpnt-test-sandbox-<pid>/<variable>`, made on first use. A
//! test that points a variable at its own folder keeps it; a test that
//! forgets falls into the sandbox, never into the person's files.
//!
//! Why test areas rather than a list of the person's folders: a list would
//! have to know every place a profile can be, and miss one; "only the
//! test's own places" fails closed. The paths are compared part by part
//! (ignoring case on Windows) without asking the filesystem, since the
//! folders need not exist yet. `..` is refused so a value cannot climb out
//! of an area it starts in.
//!
//! A release build has none of this code, and CI checks that the
//! sandbox's name is absent from the release binary.

use std::path::PathBuf;

/// The folder or file the environment variable `name` names, or `None`
/// when it is unset or empty. In a test build with the guard on, a value
/// outside the test areas becomes a folder of the sandbox instead.
pub(crate) fn var(name: &str) -> Option<PathBuf> {
    let value = PathBuf::from(std::env::var_os(name).filter(|v| !v.is_empty())?);
    #[cfg(debug_assertions)]
    if crate::host_program::confined() && !sandbox::honoured(&value) {
        return Some(sandbox::folder(name));
    }
    Some(value)
}

#[cfg(debug_assertions)]
pub(crate) mod sandbox {
    use std::path::{Component, Path, PathBuf};
    use std::sync::OnceLock;

    /// The sandbox folder's name, before the process id.
    #[cfg(debug_assertions)]
    const NAME: &str = "gridpnt-test-sandbox";

    /// This repository's folder, where `.cargo/test-folders` lives.
    const REPO: &str = env!("CARGO_MANIFEST_DIR");

    /// This process's sandbox, made the first time it is asked for.
    pub(crate) fn root() -> PathBuf {
        static ROOT: OnceLock<PathBuf> = OnceLock::new();
        ROOT.get_or_init(|| {
            let root = std::env::temp_dir().join(format!("{NAME}-{}", std::process::id()));
            // If it cannot be made, callers that write there fail and say
            // so, which is still nothing of the person's.
            let _ = std::fs::create_dir_all(&root);
            root
        })
        .clone()
    }

    /// The sandbox's stand-in for what the variable `name` named.
    pub(super) fn folder(name: &str) -> PathBuf {
        root().join(name.to_ascii_lowercase())
    }

    /// Whether `value` lies inside one of a test's own areas.
    pub(crate) fn honoured(value: &Path) -> bool {
        if !value.is_absolute() || value.components().any(|part| part == Component::ParentDir) {
            return false;
        }
        let mut areas = vec![std::env::temp_dir(), PathBuf::from(REPO)];
        if cfg!(unix) {
            areas.push(PathBuf::from("/tmp"));
            areas.push(PathBuf::from("/private/tmp"));
        }
        areas.iter().any(|area| inside(value, area))
    }

    /// `path` is `area` or below it, part by part.
    fn inside(path: &Path, area: &Path) -> bool {
        let (path, area) = (parts(path), parts(area));
        !area.is_empty() && path.len() >= area.len() && path[..area.len()] == area[..]
    }

    fn parts(path: &Path) -> Vec<String> {
        path.components()
            .filter(|part| *part != Component::CurDir)
            .map(|part| {
                let text = part.as_os_str().to_string_lossy();
                if cfg!(windows) {
                    text.to_lowercase()
                } else {
                    text.into_owned()
                }
            })
            .collect()
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::sandbox;
    use crate::config;
    use std::path::{Path, PathBuf};

    /// The variables naming the person's folders, with the values this
    /// test process got from the shell that ran `cargo test`.
    const PROFILE: &[&str] = &[
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "XDG_RUNTIME_DIR",
        "GRIDPNT_HOME",
    ];

    /// The values outside the test areas: the person's real folders.
    fn real_values() -> Vec<(&'static str, PathBuf)> {
        PROFILE
            .iter()
            .filter_map(|name| Some((*name, PathBuf::from(std::env::var_os(name).filter(|v| !v.is_empty())?))))
            .filter(|(_, value)| !sandbox::honoured(value))
            .collect()
    }

    /// Every folder lookup an in-process test reaches resolves inside the
    /// sandbox, never where the shell's variables point.
    #[test]
    fn in_process_lookups_never_reach_the_persons_folders() {
        let root = sandbox::root();
        let found: Vec<(&str, Option<PathBuf>)> = vec![
            ("config_dir", config::config_dir()),
            ("cache_dir", config::cache_dir()),
            ("state_dir", config::state_dir()),
            ("home_dir", config::home_dir()),
            ("app_data_dir", config::app_data_dir()),
            ("expand_home", Some(config::expand_home("~/x"))),
            ("remote instances", crate::remote::instance_dir()),
        ];
        let real = real_values();
        let mut wrong = Vec::new();
        for (what, path) in &found {
            let Some(path) = path else {
                // No variable set means no folder: nothing to reach.
                continue;
            };
            let in_sandbox = path.starts_with(&root);
            let at_real = real.iter().any(|(_, value)| {
                // The sandbox lies in the temporary folder, which may itself
                // be inside the profile (Windows); that much is allowed.
                path.starts_with(value) && !path.starts_with(&root)
            });
            if !in_sandbox || at_real {
                wrong.push(format!("{what} -> {}", path.display()));
            }
        }
        assert!(
            wrong.is_empty(),
            "outside the sandbox {}:\n{}\n(the shell's own values: {:?})",
            root.display(),
            wrong.join("\n"),
            real.iter().map(|(name, _)| *name).collect::<Vec<_>>()
        );
        // On every machine at least HOME or USERPROFILE comes from the shell,
        // so the check above had something to refuse.
        assert!(!real.is_empty(), "the shell gave no home folder to test against");
    }

    #[test]
    fn only_the_test_areas_are_honoured() {
        let temp = std::env::temp_dir();
        assert!(sandbox::honoured(&temp.join("gridpnt-x").join("AppData")));
        assert!(sandbox::honoured(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join(".cargo/test-folders/home")
        ));
        assert!(!sandbox::honoured(&temp.join("..").join("gridpnt")));
        assert!(!sandbox::honoured(Path::new("relative/folder")));
        let elsewhere = if cfg!(windows) {
            Path::new(r"Z:\Users\someone\AppData\Roaming")
        } else {
            Path::new("/home/someone/.config")
        };
        assert!(!sandbox::honoured(elsewhere));
        if cfg!(windows) {
            let shouted = PathBuf::from(temp.to_string_lossy().to_uppercase()).join("x");
            assert!(sandbox::honoured(&shouted), "{}", shouted.display());
        }
    }
}
