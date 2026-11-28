//! Append-only local audit log for statements executed through `gridpnt mcp`.
//! (AGENT-006, D-024)
//!
//! Each line is one JSON object written to a user-private file outside any
//! project directory (`$XDG_STATE_HOME/gridpnt/audit.jsonl` on Unix,
//! `%LOCALAPPDATA%\gridpnt\audit.jsonl` on Windows).
//!
//! Callers in privacy mode must pass only scrubbed errors (`SafeError`) here,
//! never raw database error text, so an agent with filesystem access cannot
//! read leaked cell values out of the audit log.

use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::config;
use crate::guard;

#[derive(Debug, Clone, Serialize)]
pub struct AuditEntry {
    pub time: String,
    pub connection: String,
    pub tool: &'static str,
    pub statement: String,
    pub classification: &'static str,
    pub row_count: Option<usize>,
    pub truncated: bool,
    pub elapsed_ms: u128,
    pub outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct AuditLog {
    file: Option<PathBuf>,
}

impl AuditLog {
    /// Open the default audit log in gridpnt's state directory.
    pub fn default_location() -> Self {
        AuditLog {
            file: config::state_dir().map(|dir| dir.join("audit.jsonl")),
        }
    }

    /// Open an audit log at an explicit file path (for tests).
    pub fn at(file: PathBuf) -> Self {
        AuditLog { file: Some(file) }
    }

    /// Discard audit entries (for tests that do not check the log).
    pub fn disabled() -> Self {
        AuditLog { file: None }
    }

    pub fn append(&self, entry: &AuditEntry) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let mut line = serde_json::to_string(entry).map_err(io::Error::other)?;
        line.push('\n');

        if let Some(dir) = file.parent() {
            let mut make_dir = DirBuilder::new();
            make_dir.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                make_dir.mode(0o700);
            }
            make_dir.create(dir)?;
        }

        let mut open = OpenOptions::new();
        open.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        open.open(file)?.write_all(line.as_bytes())
    }
}

pub fn kind_name(kind: guard::Kind) -> &'static str {
    match kind {
        guard::Kind::Read => "read",
        guard::Kind::Write => "write",
        guard::Kind::Ddl => "ddl",
        guard::Kind::Session => "session",
        guard::Kind::Multiple => "multiple",
        guard::Kind::Empty => "empty",
        guard::Kind::Unknown => "unknown",
    }
}

/// Current UTC time as an RFC-3339 timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc(secs)
}

/// Convert Unix seconds to `YYYY-MM-DDTHH:MM:SSZ` without pulling in a date crate.
fn format_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's Gregorian calendar conversion from days since 1970-01-01.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_timestamp_matches_known_dates() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_709_251_199), "2024-02-29T23:59:59Z");
        assert_eq!(format_utc(1_795_824_000), "2026-11-28T00:00:00Z");
        assert_eq!(format_utc(4_107_542_400), "2100-03-01T00:00:00Z");
    }
}
