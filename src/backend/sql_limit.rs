//! A row limit for SQL sent to an HTTP API that answers with a whole result
//! at once and has no row limit of its own (Solr's SQL handler, TDengine,
//! rqlite), so the server stops one row past gridpnt's cap instead of
//! sending everything. (SAFE-005)

use crate::guard;

/// `sql` with `LIMIT rows` added when it has no top-level `LIMIT` (or
/// `FETCH`) of its own, on a line of its own so a trailing comment cannot
/// swallow it.
pub(crate) fn limited(sql: &str, rows: usize) -> String {
    if guard::has_top_level_limit(sql) {
        return sql.to_string();
    }
    let body = sql.trim_end().trim_end_matches(';').trim_end();
    format!("{body}\nLIMIT {rows}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_gets_a_limit_only_when_it_has_none() {
        assert_eq!(limited("SELECT a FROM b", 6), "SELECT a FROM b\nLIMIT 6");
        assert_eq!(limited("SELECT a FROM b;  ", 6), "SELECT a FROM b\nLIMIT 6");
        assert_eq!(
            limited("SELECT a FROM b -- note", 6),
            "SELECT a FROM b -- note\nLIMIT 6"
        );
        assert_eq!(limited("SELECT a FROM b LIMIT 3", 6), "SELECT a FROM b LIMIT 3");
        assert_eq!(
            limited("SELECT a FROM (SELECT a FROM b LIMIT 3) c", 6),
            "SELECT a FROM (SELECT a FROM b LIMIT 3) c\nLIMIT 6"
        );
        assert_eq!(limited("SELECT 'LIMIT' FROM b", 6), "SELECT 'LIMIT' FROM b\nLIMIT 6");
    }
}
