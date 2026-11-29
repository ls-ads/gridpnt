//! Real DuckDB fixtures shared by the backend and conformance suites.

#![allow(dead_code)]

#[path = "dir.rs"]
mod dir;

use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

use dir::Dir;

// An aggregate must examine the input before it can emit its first row.
pub const SLOW: &str = "SELECT sum(sin(i)) FROM range(1000000000000) AS numbers(i)";

const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

pub fn version() -> Option<(u64, u64, u64)> {
    let output = Command::new("duckdb")
        .args(["-init", NULL_DEVICE, "-version"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_version(&String::from_utf8_lossy(&output.stdout))
        .or_else(|| parse_version(&String::from_utf8_lossy(&output.stderr)))
}

fn parse_version(output: &str) -> Option<(u64, u64, u64)> {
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

pub fn workspace(name: &str) -> Option<Dir> {
    match Command::new("duckdb")
        .args(["-init", NULL_DEVICE, "-version"])
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) => assert!(output.status.success(), "duckdb -version failed: {}", output.status),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let reason = "DuckDB CLI is absent from PATH (install DuckDB 1.2.0+)";
            assert!(
                std::env::var("GRIDPNT_REQUIRE_DUCKDB").as_deref() != Ok("1"),
                "{reason}"
            );
            eprintln!("skipping {name}: {reason}");
            return None;
        }
        Err(e) => panic!("cannot run duckdb -version: {e}"),
    }
    let dir = Dir::new(name);
    std::fs::create_dir_all(&dir.0).unwrap();
    Some(dir)
}

pub fn setup(path: &Path, sql: &str) {
    let v = version().unwrap_or((2, 0, 1));
    let mut cmd = Command::new("duckdb");
    cmd.arg(path);
    if v >= (1, 5, 1) {
        cmd.arg("-no-init");
    } else {
        cmd.args(["-init", NULL_DEVICE]);
    }
    if v >= (2, 0, 0) {
        cmd.arg("-no-agent");
    }
    let output = cmd.args(["-bail", "-c", sql]).stdin(Stdio::null()).output().unwrap();
    assert!(
        output.status.success(),
        "DuckDB fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
