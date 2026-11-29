use std::process::{Command, Stdio};

use crate::backend::Result;

pub(super) const INSTALL: &str = "install DuckDB 2.0.1+ and put it on PATH";

pub(super) fn check() -> Result<()> {
    let output = Command::new("duckdb")
        .args(["-no-init", "-no-agent", "-version"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run duckdb -version: {e}. {INSTALL}"))?;
    let found =
        version(&String::from_utf8_lossy(&output.stdout)).or_else(|| version(&String::from_utf8_lossy(&output.stderr)));
    match found {
        Some(v) if output.status.success() && v >= (2, 0, 1) => Ok(()),
        Some((major, minor, patch)) if output.status.success() => {
            Err(format!("found DuckDB v{major}.{minor}.{patch}. {INSTALL}"))
        }
        _ => Err(format!("could not verify the DuckDB version. {INSTALL}")),
    }
}

fn version(output: &str) -> Option<(u64, u64, u64)> {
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
        assert_eq!(version("DuckDB v2.0.1 (build abc)\n"), Some((2, 0, 1)));
        assert_eq!(version("version v2.0, v1.12.13-dev (v3.0.0)"), Some((1, 12, 13)));
        assert_eq!(version("v2.x.1 2.0.1 V9.1.2 v+3.0.0"), None);
    }
}
