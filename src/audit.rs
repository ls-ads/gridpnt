//! Append-only local audit log of what was done to a database, and by
//! whom (AGENT-006, IFACE-020, D-024): every operation an agent calls over
//! MCP or the person runs on the command line, with the statement where
//! there is one, and every statement the grid runs. Each entry names its
//! actor: `mcp:CLIENTNAME`, `cli:terminal` or `cli:script`, or `tui`. The
//! language server runs no statement and records nothing.
//!
//! The log is bounded: past [`MAX_BYTES`] the file is moved to
//! `audit.jsonl.1`, replacing the one before, and a new one is started.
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
use crate::lsp::dialect::Dialect;

#[derive(Debug, Clone, Serialize)]
pub struct AuditEntry {
    pub time: String,
    /// Who acted: see the module documentation.
    pub actor: String,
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

mod literals;

pub use literals::MASKED_SQL;

/// A statement as the audit log keeps it for a connection in `dialect`:
/// its shape, with every literal value replaced by `?`, where gridpnt can
/// read that dialect's literals for certain; otherwise only its kind, the
/// first keyword or command word and its length, such as
/// `SELECT (63 characters)`. A statement that sets, attaches, connects,
/// carries a credential or loads data inline keeps its kind, and the name
/// of what it sets or makes where that is kept, with no length, such as
/// `SET fs.s3a.access.key`. So a value written in a filter is not stored
/// beside the database. The person may keep full statements instead, with
/// `audit_statements = full`, which only they can turn on at a terminal.
/// (AGENT-006, IFACE-020)
pub fn without_literals(dialect: &Dialect, text: &str) -> String {
    literals::shape(dialect, text, &|_| Vec::new())
}

/// The same, where the catalog already knows some fields: `fields` gives
/// the names cached for a collection (table, index ...), or for every
/// cached one when the statement names none, and a JSON key
/// that is one of the fields of the collection the statement reads is
/// kept, as a key the language itself defines is. Any other key may be a
/// value, such as a map keyed by e-mail address, and is `?`. (AGENT-006)
pub fn without_literals_knowing(dialect: &Dialect, text: &str, fields: &dyn Fn(Option<&str>) -> Vec<String>) -> String {
    literals::shape(dialect, text, fields)
}

/// How large the log grows before it is moved aside.
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;

pub struct AuditLog {
    file: Option<PathBuf>,
    max_bytes: u64,
}

impl AuditLog {
    /// Open the default audit log in gridpnt's state directory.
    pub fn default_location() -> Self {
        AuditLog {
            file: config::state_dir().map(|dir| dir.join("audit.jsonl")),
            max_bytes: MAX_BYTES,
        }
    }

    /// Open an audit log at an explicit file path (for tests).
    pub fn at(file: PathBuf) -> Self {
        AuditLog {
            file: Some(file),
            max_bytes: MAX_BYTES,
        }
    }

    /// Discard audit entries (for tests that do not check the log).
    pub fn disabled() -> Self {
        AuditLog {
            file: None,
            max_bytes: MAX_BYTES,
        }
    }

    /// The size past which the log is moved aside (for tests).
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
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

        // Keep the log bounded: one full file aside, one being written.
        if std::fs::metadata(file).is_ok_and(|meta| meta.len() + line.len() as u64 > self.max_bytes) {
            let mut aside = file.clone().into_os_string();
            aside.push(".1");
            std::fs::rename(file, aside)?;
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

/// The actor for an MCP client by the name it gave in `initialize`: at
/// most 64 characters, nothing that could start a line or a field of its
/// own, and `mcp:unknown` when it gave none (convention A10).
pub fn mcp_actor(client_name: Option<&str>) -> String {
    let name: String = client_name
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control() && *c != '"' && *c != '\\')
        .take(64)
        .collect();
    match name.trim() {
        "" => "mcp:unknown".to_string(),
        name => format!("mcp:{name}"),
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

/// A time as text shows it, `YYYY-MM-DD HH:MM:SS` in UTC, from the RFC 3339
/// form JSON and gridpnt's files hold (IFACE-032). Anything else, such as
/// a date the person wrote, is left as it is.
pub fn text_time(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let shaped = value.len() == 20
        && value.ends_with('Z')
        && bytes[10] == b'T'
        && [4, 7].iter().all(|&i| bytes[i] == b'-')
        && [13, 16].iter().all(|&i| bytes[i] == b':')
        && value
            .char_indices()
            .all(|(i, c)| [4, 7, 10, 13, 16, 19].contains(&i) || c.is_ascii_digit());
    shaped.then(|| format!("{} {}", &value[..10], &value[11..19]))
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
pub fn format_utc(unix_secs: u64) -> String {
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
    use crate::lsp::dialect::by_name;

    #[test]
    fn a_statement_is_kept_without_its_literals() {
        let log = |id: &str, s: &str| super::without_literals(by_name(id).unwrap(), s);
        assert_eq!(
            log(
                "postgres",
                "SELECT \"name\", t2.col FROM t2 WHERE ssn = '123-45-6789' AND age > 42 -- ann's\nLIMIT 10"
            ),
            "SELECT \"name\", t2.col FROM t2 WHERE ssn = ? AND age > ?  \nLIMIT ?"
        );
        assert_eq!(
            log("sqlite", "SELECT 'it''s' /* secret 7 */ FROM x1"),
            "SELECT ?   FROM x1"
        );
        assert_eq!(
            log("mango", r#"{"selector": {"email": "a@b.c", "n": 5, "$or": []}}"#),
            r#"{"selector":{"?":"?","?":?,"$or":[]}}"#
        );
        assert_eq!(log("redis", "GET user:42:ssn"), "GET ?");
        assert_eq!(
            log("spl", r#"index=main user="ann" | head 5"#),
            "search (30 characters)"
        );
    }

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
