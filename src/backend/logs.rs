//! What the log backends share: the time a query covers, quoting, and log
//! records as a table. (DB-044, DB-045)
//!
//! A table of log records has the time first (ISO 8601 UTC), then the other
//! labels or fields in the order first met, then the message. A record
//! without a field has NULL there. Rows stop at the cap, or once their cells
//! pass 16 MiB, so a reply of huge lines cannot fill the memory.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::enterprise::rows::BYTE_LIMIT;
use super::{ResultSet, Value, cloud_auth};

/// How far back a query reaches without a `# range` line: Loki's own default.
pub(super) const DEFAULT_RANGE: Duration = Duration::from_secs(3600);
/// How far back the catalog looks for labels and fields: the default of
/// Loki's label API.
pub(super) const CATALOG_WINDOW: Duration = Duration::from_secs(6 * 3600);
/// How long one catalog request may take.
pub(super) const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// The most entries listed in one catalog step.
pub(super) const CATALOG_CAP: usize = 10_000;

/// Now, as the time since the Unix epoch.
pub(super) fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// Whether a result was cut off: it has more rows than the cap, or as many
/// as were asked for when the server's own maximum kept the ask at or below
/// the cap (so more may have matched).
pub(super) fn cut_off(rows: usize, cap: usize, asked: usize) -> bool {
    rows > cap || (asked <= cap && rows >= asked)
}

/// Nanoseconds since the epoch as `2024-01-02T03:04:05.123456789Z`.
pub(super) fn iso_nanos(nanos: i128) -> String {
    let secs = nanos.div_euclid(1_000_000_000) as i64;
    let fraction = nanos.rem_euclid(1_000_000_000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = cloud_auth::civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{fraction:09}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// `text` as a double-quoted string with Go's escapes, as LogQL and LogsQL
/// read them. Control characters and line separators become `\uXXXX`, which
/// the guards accept in a string where they would refuse the raw character.
pub(super) fn quote(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Log records as a table: the time first, then the other columns in the
/// order first met, then the message.
pub(super) struct Table {
    time: &'static str,
    message: &'static str,
    /// What the other columns are, such as `label` or `field`.
    kind: &'static str,
    columns: Vec<String>,
    rows: Vec<Vec<(usize, Value)>>,
    bytes: usize,
}

impl Table {
    pub fn new(time: &'static str, message: &'static str, kind: &'static str) -> Self {
        Table {
            time,
            message,
            kind,
            columns: Vec::new(),
            rows: Vec::new(),
            bytes: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Name columns up front, in this order, so they exist even with no rows.
    pub fn declare(&mut self, names: impl IntoIterator<Item = String>) {
        for name in names {
            self.index(name);
        }
    }

    /// Where column `name` is, adding it if it is new.
    fn index(&mut self, name: String) -> usize {
        match self.columns.iter().position(|c| *c == name) {
            Some(index) => index,
            None => {
                self.columns.push(name);
                self.columns.len() - 1
            }
        }
    }

    /// Add one record; false, and nothing added, once the rows hold 16 MiB.
    pub fn push(&mut self, fields: impl IntoIterator<Item = (String, Value)>) -> bool {
        if self.bytes > BYTE_LIMIT {
            return false;
        }
        let mut row = Vec::new();
        for (name, value) in fields {
            let index = self.index(name);
            self.bytes += match &value {
                Value::Text(text) | Value::Decimal(text) => text.len(),
                _ => 8,
            };
            row.push((index, value));
        }
        self.rows.push(row);
        true
    }

    pub fn finish(self, truncated: bool) -> ResultSet {
        let place = |name: &str| {
            if name == self.time {
                0
            } else if name == self.message {
                2
            } else {
                1
            }
        };
        let mut order: Vec<usize> = (0..self.columns.len()).collect();
        order.sort_by_key(|&i| place(&self.columns[i]));
        let mut position = vec![0; order.len()];
        for (new, &old) in order.iter().enumerate() {
            position[old] = new;
        }
        let column_types = order
            .iter()
            .map(|&i| match place(&self.columns[i]) {
                0 => "timestamp".to_string(),
                2 => "text".to_string(),
                _ => self.kind.to_string(),
            })
            .collect();
        let columns = order.iter().map(|&i| self.columns[i].clone()).collect();
        let width = order.len();
        let rows = self
            .rows
            .into_iter()
            .map(|row| {
                let mut out = vec![Value::Null; width];
                for (i, value) in row {
                    out[position[i]] = value;
                }
                out
            })
            .collect();
        ResultSet {
            columns,
            column_types,
            rows,
            truncated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn records_become_rows_with_the_time_first_and_the_message_last() {
        let mut table = Table::new("_time", "_msg", "field");
        table.push([
            ("_msg".into(), text("hi")),
            ("host".into(), text("a")),
            ("_time".into(), text("t1")),
        ]);
        table.push([("level".into(), text("warn")), ("_time".into(), text("t2"))]);
        let rs = table.finish(false);
        assert_eq!(rs.columns, ["_time", "host", "level", "_msg"]);
        assert_eq!(rs.column_types, ["timestamp", "field", "field", "text"]);
        assert_eq!(rs.rows[0], [text("t1"), text("a"), Value::Null, text("hi")]);
        assert_eq!(rs.rows[1], [text("t2"), Value::Null, text("warn"), Value::Null]);
    }

    #[test]
    fn times_quotes_and_cut_offs() {
        assert_eq!(iso_nanos(1_700_000_000_123_456_789), "2023-11-14T22:13:20.123456789Z");
        assert_eq!(iso_nanos(0), "1970-01-01T00:00:00.000000000Z");
        assert_eq!(quote("we\"ird\\\n\u{2028}"), "\"we\\\"ird\\\\\\n\\u2028\"");
        // Asked for cap + 1: only an extra row means more.
        assert!(cut_off(6, 5, 6) && !cut_off(5, 5, 6));
        // The server's maximum kept the ask at the cap or below: a full reply may hide more.
        assert!(cut_off(5000, 10_000, 5000) && !cut_off(4999, 10_000, 5000));
    }
}
