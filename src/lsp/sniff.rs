//! A guess at which dialect a statement is written in, from unmistakable
//! signs only. The guess is offered as a code action and never applied on
//! its own (EDIT-006, D-052): looking like another language is a hint,
//! not a decision.

use super::dialect::{self, Dialect};

/// The dialect `statement` looks written in, if the signs are clear.
pub fn guess(statement: &str) -> Option<&'static Dialect> {
    let code = without_comment_lines(statement);
    let trimmed = code.trim();
    let upper = trimmed.to_ascii_uppercase();
    // A JSON object starts `{"`; LogQL's `{app="x"}` does not.
    let looks_json = trimmed
        .strip_prefix('{')
        .is_some_and(|rest| rest.trim_start().starts_with('"'));
    let id = if trimmed.starts_with("db.") {
        "mql"
    } else if let Some(id) = looks_json.then(|| json(trimmed)).flatten() {
        id
    } else if let Some(id) = text_language(trimmed, &upper) {
        id
    } else {
        sql_dialect(trimmed, &upper)?
    };
    dialect::by_name(id)
}

fn without_comment_lines(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let line = line.trim_start();
            !(line.starts_with("--") || line.starts_with("//") || line.starts_with('#'))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The JSON languages, told apart by keys only one of them uses.
fn json(text: &str) -> Option<&'static str> {
    let has = |key: &str| text.contains(&format!("\"{key}\""));
    Some(if has("selector") {
        "mango"
    } else if has("vector") || has("include_vectors") {
        "vector"
    } else if has("keys_only") || has("prefix") || has("revision") {
        "etcd"
    } else if has("limitToFirst") || has("limitToLast") || has("equalTo") || has("startAt") {
        "rtdb"
    } else if has("collectionGroup") || (has("collection") && has("where")) {
        "firestore"
    } else if has("table") && (has("filter") || has("top")) {
        "azuretable"
    } else if has("index") && has("q") {
        "meilisearch"
    } else if has("find") || has("aggregate") {
        "mql"
    } else {
        return None;
    })
}

fn text_language(text: &str, upper: &str) -> Option<&'static str> {
    let first_word = upper.split_whitespace().next().unwrap_or("");
    let pipes = |words: &[&str]| words.iter().any(|w| upper.contains(&format!("| {w}")));
    if upper.starts_with("PREFIX ")
        || upper.starts_with("BASE ")
        || text.contains("SELECT ?")
        || text.contains("select ?")
    {
        return Some("sparql");
    }
    if matches!(first_word, "MATCH" | "MERGE" | "UNWIND" | "OPTIONAL") || text.contains("]->(") || text.contains(")-[")
    {
        return Some("cypher");
    }
    if first_word == "FOR" && upper.contains(" IN ") && upper.contains("RETURN") {
        return Some("aql");
    }
    if text.starts_with('{') && (text.contains("|=") || text.contains("|~") || pipes(&["JSON", "LOGFMT"])) {
        return Some("logql");
    }
    if ["rate(", "irate(", "histogram_quantile(", "increase("]
        .iter()
        .any(|f| text.contains(f))
    {
        return Some("promql");
    }
    if first_word == "FROM" && pipes(&["KEEP", "EVAL", "STATS", "DISSECT", "GROK"]) {
        return Some("esql");
    }
    if text.contains("index=") || text.contains("sourcetype=") || first_word == "SEARCH" {
        return Some("spl");
    }
    if pipes(&["WHERE", "PROJECT", "SUMMARIZE", "EXTEND", "TAKE", "RENDER"])
        && first_word != "FROM"
        && first_word != "SELECT"
    {
        return Some("kql");
    }
    if matches!(first_word, "FIELDS" | "FILTER") || text.contains("parse @message") {
        return Some("logs-insights");
    }
    if text.contains("_time:") || text.contains("_stream:") {
        return Some("logsql");
    }
    None
}

fn sql_dialect(text: &str, upper: &str) -> Option<&'static str> {
    let has = |sign: &str| upper.contains(sign);
    if has("SELECT TOP ") || has("GETDATE()") || has("NVARCHAR") || has("[DBO].") {
        Some("tsql")
    } else if has(" FROM DUAL") || has("ROWNUM") || has("NVL(") {
        Some("oracle")
    } else if has("LATERAL VIEW") || has("DISTRIBUTE BY") {
        Some("spark")
    } else if has(" FINAL") || has("ARRAYJOIN(") || has("TOSTARTOF") {
        Some("clickhouse")
    } else if has("READ_PARQUET(") || has("READ_CSV(") {
        Some("duckdb")
    } else if text.contains('`')
        && text
            .split('`')
            .nth(1)
            .is_some_and(|quoted| quoted.matches('.').count() >= 2)
    {
        Some("googlesql")
    } else if text.contains("::") || has(" ILIKE ") {
        Some("postgres")
    } else if text.contains('`') {
        Some("mysql")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> Option<&'static str> {
        guess(text).map(|d| d.id)
    }

    #[test]
    fn clear_signs_are_recognised() {
        assert_eq!(id("MATCH (n:Person) RETURN n"), Some("cypher"));
        assert_eq!(id("StormEvents\n| where State == 'TX'\n| take 5"), Some("kql"));
        assert_eq!(id("FROM logs | KEEP host | LIMIT 5"), Some("esql"));
        assert_eq!(id("sum(rate(http_requests_total[5m])) by (job)"), Some("promql"));
        assert_eq!(id("{app=\"api\"} |= \"error\""), Some("logql"));
        assert_eq!(
            id("PREFIX ex: <http://ex/>\nSELECT ?s WHERE { ?s ?p ?o }"),
            Some("sparql")
        );
        assert_eq!(id("{\"selector\": {\"type\": \"user\"}}"), Some("mango"));
        assert_eq!(id("db.people.find({})"), Some("mql"));
        assert_eq!(id("SELECT TOP 10 * FROM dbo.orders"), Some("tsql"));
        assert_eq!(id("SELECT a::int FROM t"), Some("postgres"));
        assert_eq!(id("SELECT * FROM `proj.ds.orders`"), Some("googlesql"));
    }

    #[test]
    fn plain_sql_and_unclear_text_guess_nothing() {
        assert_eq!(id("SELECT a, b FROM t WHERE c = 1"), None);
        assert_eq!(id("-- MATCH (n) in a comment\nSELECT 1"), None);
        assert_eq!(id("{\"a\": 1}"), None);
    }
}
