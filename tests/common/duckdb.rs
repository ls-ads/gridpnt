//! Real DuckDB fixtures shared by the backend and conformance suites.

#[path = "dir.rs"]
mod dir;

use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

use dir::Dir;

// An aggregate must examine the input before it can emit its first row.
pub const SLOW: &str = "SELECT sum(sin(i)) FROM range(1000000000000) AS numbers(i)";

pub fn workspace(name: &str) -> Option<Dir> {
    match Command::new("duckdb")
        .args(["-no-init", "-no-agent", "-version"])
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) => assert!(output.status.success(), "duckdb -version failed: {}", output.status),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let reason = "DuckDB CLI is absent from PATH (install DuckDB 2.0.1+)";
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
    let output = Command::new("duckdb")
        .arg(path)
        .args(["-no-init", "-no-agent", "-bail", "-c", sql])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "DuckDB fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
