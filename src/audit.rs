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

/// A statement as the audit log keeps it: its shape, with every literal
/// value replaced by `?`, so a value written in a filter is not stored
/// beside the database. The person may keep full statements instead, with
/// `audit_statements = full`, which only they can turn on at a terminal.
/// (AGENT-006, IFACE-020)
pub fn without_literals(language: guard::QueryLanguage, text: &str) -> String {
    use guard::QueryLanguage as L;
    match language {
        // Double quotes name things; single quotes hold values.
        L::Sql | L::Cql | L::PartiQl | L::Soql | L::InfluxQl => mask(text, Quotes::Single, true),
        // One JSON object: keys stay, values go.
        L::Firestore | L::Mango | L::Vector | L::Etcd | L::AzureTable | L::Meilisearch | L::Rtdb | L::Mql => {
            mask(text, Quotes::JsonValues, false)
        }
        // A command word, then keys and values alike.
        L::Redis => {
            let mut words = text.split_whitespace();
            let command = words.next().unwrap_or_default();
            let rest = words.map(|_| "?").collect::<Vec<_>>().join(" ");
            format!("{command} {rest}").trim_end().to_string()
        }
        // A cell range holds no value.
        L::A1 => text.to_string(),
        // Solr takes SQL or a JSON request.
        L::Solr if text.trim_start().starts_with('{') => mask(text, Quotes::JsonValues, false),
        L::Solr => mask(text, Quotes::Single, true),
        _ => mask(text, Quotes::Both, false),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Quotes {
    /// '...' is a value; "..." and `...` are names.
    Single,
    /// '...' and "..." are values.
    Both,
    /// "..." is a value unless a `:` follows it (then it is a key).
    JsonValues,
}

fn mask(text: &str, quotes: Quotes, sql_comments: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if sql_comments && c == '-' && next == Some('-') {
            // A comment may hold anything: it is left out.
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if sql_comments && c == '/' && next == Some('*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
            continue;
        }
        if c == '"' || c == '\'' || c == '`' {
            let end = closing(&chars, i);
            let value = match (quotes, c) {
                (_, '`') => false,
                (Quotes::Single, '"') => false,
                (Quotes::JsonValues, '"') => !followed_by_colon(&chars, end),
                (Quotes::JsonValues, _) => true,
                _ => true,
            };
            if value {
                out.push_str(if quotes == Quotes::JsonValues { "\"?\"" } else { "?" });
            } else {
                out.extend(&chars[i..end]);
            }
            i = end;
            continue;
        }
        let after_name = i > 0 && (chars[i - 1].is_alphanumeric() || matches!(chars[i - 1], '_' | '$' | '.'));
        if c.is_ascii_digit() && !after_name {
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_') {
                i += 1;
            }
            out.push('?');
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// One past the quote that closes the one at `start` (a doubled quote or a
/// backslash escapes it); the end of the text if it is never closed.
fn closing(chars: &[char], start: usize) -> usize {
    let quote = chars[start];
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == '\\' {
            i += 2;
            continue;
        }
        if chars[i] == quote {
            if chars.get(i + 1) == Some(&quote) {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    chars.len()
}

fn followed_by_colon(chars: &[char], from: usize) -> bool {
    chars[from.min(chars.len())..]
        .iter()
        .find(|c| !c.is_whitespace())
        .is_some_and(|c| *c == ':')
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
    use crate::guard::QueryLanguage;

    #[test]
    fn a_statement_is_kept_without_its_literals() {
        let sql = |s| super::without_literals(QueryLanguage::Sql, s);
        assert_eq!(
            sql("SELECT \"name\", t2.col FROM t2 WHERE ssn = '123-45-6789' AND age > 42 -- ann's\nLIMIT 10"),
            "SELECT \"name\", t2.col FROM t2 WHERE ssn = ? AND age > ? \nLIMIT ?"
        );
        assert_eq!(sql("SELECT 'it''s' /* secret 7 */ FROM x1"), "SELECT ?  FROM x1");
        let json = |s| super::without_literals(QueryLanguage::Mango, s);
        assert_eq!(
            json(r#"{"selector": {"email": "a@b.c", "n": 5}}"#),
            r#"{"selector": {"email": "?", "n": ?}}"#
        );
        assert_eq!(
            super::without_literals(QueryLanguage::Redis, "GET user:42:ssn"),
            "GET ?"
        );
        assert_eq!(
            super::without_literals(QueryLanguage::Spl, r#"index=main user="ann" | head 5"#),
            "index=main user=? | head ?"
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
