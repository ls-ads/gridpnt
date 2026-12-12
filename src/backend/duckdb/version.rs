//! Which DuckDB is installed. gridpnt's arguments depend on it.

use std::time::Duration;

use super::process;
use crate::backend::Result;

pub(super) type Version = (u64, u64, u64);

/// Older releases cannot be locked down: in 1.0 and 1.1 any query can read
/// and write any file (`readfile`, `writefile`), and nothing turns that off.
pub(super) const MINIMUM: Version = (1, 2, 0);

pub(super) const INSTALL: &str = "install DuckDB 1.2.0 or newer and put duckdb on PATH";

/// The empty file the operating system provides.
pub(super) const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn check() -> Result<Version> {
    // `-init` keeps a ~/.duckdbrc from running; every release accepts it.
    let mut cmd =
        crate::backend::proxy::command("duckdb").map_err(|e| format!("cannot run duckdb -version: {e}. {INSTALL}"))?;
    cmd.args(["-init", NULL_DEVICE, "-version"]);
    let (status, stdout, stderr) =
        process::run_bounded(cmd, CHECK_TIMEOUT).map_err(|e| format!("cannot run duckdb -version: {e}. {INSTALL}"))?;
    let found = parse(&stdout).or_else(|| parse(&stderr));
    match found {
        Some(version) if status.success() && version >= MINIMUM => Ok(version),
        Some((major, minor, patch)) if status.success() => Err(format!(
            "found DuckDB v{major}.{minor}.{patch}, which lets any query read and write files. Please {INSTALL}"
        )),
        _ => Err(format!("could not verify the DuckDB version. Please {INSTALL}")),
    }
}

/// The first `vX.Y.Z` in the output.
fn parse(output: &str) -> Option<Version> {
    fn number(input: &str) -> Option<(u64, &str)> {
        let end = input.find(|c: char| !c.is_ascii_digit()).unwrap_or(input.len());
        Some((input[..end].parse().ok()?, &input[end..]))
    }

    output.split('v').skip(1).find_map(|suffix| {
        let (major, rest) = number(suffix)?;
        let (minor, rest) = number(rest.strip_prefix('.')?)?;
        let (patch, _) = number(rest.strip_prefix('.')?)?;
        Some((major, minor, patch))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_complete_version_wins() {
        assert_eq!(parse("DuckDB v2.0.1 (build abc)\n"), Some((2, 0, 1)));
        assert_eq!(parse("v1.2.0 5f5512b827\n"), Some((1, 2, 0)));
        assert_eq!(parse("version v2.0, v1.12.13-dev (v3.0.0)"), Some((1, 12, 13)));
        assert_eq!(parse("duckdb agent mode on\nv2.0.1 (Cyanoptera)"), Some((2, 0, 1)));
        assert_eq!(parse("v2.x.1 2.0.1 V9.1.2 v+3.0.0"), None);
    }
}
