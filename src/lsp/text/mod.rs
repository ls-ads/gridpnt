//! The text languages with grammars of their own, D-052's third engine:
//! each has a tolerant parser on the shared toolkit (`syntax::parser`) and
//! answers every feature its language has. (EDIT-005)
//!
//! - `cypher`: Cypher, for Neo4j and Aura, Amazon Neptune and FalkorDB.
//! - `kql`: KQL, for Azure Data Explorer, Eventhouse, Azure Monitor Logs
//!   and Application Insights.
//! - `promql`: PromQL, and MetricsQL on VictoriaMetrics.
//! - `logql`, `logsql`, `logs_insights`: Loki, VictoriaLogs and CloudWatch
//!   Logs Insights.
//! - `spl`: Splunk's search language.
//! - `esql`: Elasticsearch's ES|QL.
//! - `sparql`: SPARQL 1.1 queries, for every SPARQL endpoint.
//! - `aql`: ArangoDB's AQL.
//! - `surrealql`: SurrealDB's SurrealQL.
//! - `redis`: Redis commands and FalkorDB's graph commands; the query of a
//!   `GRAPH.RO_QUERY` is read by `cypher`.
//! - `a1`: A1 ranges of Google Sheets and Excel Online.
//!
//! What the first six share: `kinds` (token and node kinds), `lex` (the
//! lexers' scanner), `parse` (the parser grammars are written with), `docs`
//! (functions and commands as completion, hover and signature help),
//! `printer` (formatting), `binding` (names a query binds: definition,
//! references, rename), `header` (the `# range` and `-- log groups:` lines
//! gridpnt reads before a query) and `support` (the statement at the
//! cursor, diagnostics and quick fixes, catalog listings). For tests:
//! `testing` (fixtures) and `corpus` (valid queries per dialect, and what
//! must hold for each).
//!
//! The other seven, built beside them, share `toolkit` instead: their
//! kinds, the statement at the cursor, completion, hover and signature
//! help helpers, function tables, bindings, the formatter's printer,
//! diagnostics, and (for tests) fixtures, a corpus check and robustness
//! checks.

pub mod a1;
pub mod aql;
pub mod binding;
#[cfg(test)]
mod corpus;
pub mod cypher;
pub mod docs;
pub mod esql;
pub mod header;
pub mod kinds;
pub mod kql;
pub mod lex;
pub mod logql;
pub mod logs_insights;
pub mod logsql;
pub mod parse;
pub mod printer;
pub mod promql;
pub mod redis;
pub mod sparql;
pub mod spl;
pub mod support;
pub mod surrealql;
#[cfg(test)]
pub mod testing;
pub mod toolkit;

use super::service::LanguageService;
use crate::guard::QueryLanguage;

/// The service for a dialect of a text language this module reads.
pub fn service(dialect: &str, language: QueryLanguage) -> Option<&'static dyn LanguageService> {
    Some(match language {
        QueryLanguage::Cypher => &cypher::CypherService,
        QueryLanguage::Kql => &kql::KqlService,
        QueryLanguage::PromQl if dialect == "metricsql" => &promql::METRICSQL,
        QueryLanguage::PromQl => &promql::PROMQL,
        QueryLanguage::LogQl => &logql::LogQlService,
        QueryLanguage::LogsQl => &logsql::LogsQlService,
        QueryLanguage::LogsInsights => &logs_insights::LogsInsightsService,
        QueryLanguage::Spl => &spl::SplService,
        QueryLanguage::EsQl => &esql::EsqlService,
        QueryLanguage::Sparql => &sparql::SparqlService,
        QueryLanguage::Aql => &aql::AqlService,
        QueryLanguage::SurrealQl => &surrealql::SurrealService,
        QueryLanguage::Redis => &redis::RedisService,
        QueryLanguage::A1 => &a1::A1Service,
        _ => return None,
    })
}

/// Every service here, so the server advertises what they answer.
pub fn all() -> Vec<&'static dyn LanguageService> {
    vec![
        &cypher::CypherService,
        &kql::KqlService,
        &promql::PROMQL,
        &promql::METRICSQL,
        &logql::LogQlService,
        &logsql::LogsQlService,
        &logs_insights::LogsInsightsService,
        &spl::SplService,
        &esql::EsqlService,
        &sparql::SparqlService,
        &aql::AqlService,
        &surrealql::SurrealService,
        &redis::RedisService,
        &a1::A1Service,
    ]
}

#[cfg(test)]
mod tests {
    use super::testing::{Fixture, Listing};
    use crate::backend::NodeKind::{Schema, Table, View};

    /// The code of the one diagnostic of `text` whose message holds
    /// `fragment`.
    fn code_of(dialect: &str, text: &str, listings: &[Listing<'_>], fragment: &str) -> String {
        let f = Fixture::with_catalog(dialect, text, listings);
        let found = f.service().diagnostics(&f.query());
        let matching: Vec<_> = found.iter().filter(|d| d.message.contains(fragment)).collect();
        assert_eq!(matching.len(), 1, "{dialect}: {fragment:?} in {found:?}");
        matching[0].code.clone().unwrap_or_default()
    }

    /// Typing an opening bracket in the middle statement of a document
    /// changes that statement alone: the ones after it keep their own
    /// diagnostics, and the bracket is a syntax error where it is.
    #[test]
    fn an_opening_bracket_typed_mid_document_keeps_diagnostics_local() {
        for (dialect, first, middle, last) in [
            ("kql", "T | take 1", "T | where (x > 1", "T | count"),
            ("promql", "up", "sum(rate(up[5m])", "up"),
            ("metricsql", "up", "sum(rate(up[5m])", "up"),
            (
                "logql",
                "{app=\"api\"}",
                "count_over_time({app=\"api\"}[5m]",
                "{app=\"web\"}",
            ),
            ("logsql", "error", "error | stats count(", "warn"),
            ("logs-insights", "fields @message", "stats count(", "fields @timestamp"),
            ("spl", "index=web", "index=web | eval x=round(", "index=app"),
            ("esql", "FROM logs", "FROM logs | EVAL x = ROUND(", "FROM other"),
            (
                "sparql",
                "SELECT ?s WHERE { ?s ?p ?o }",
                "SELECT ?s WHERE {",
                "ASK { ?s ?p ?o }",
            ),
            (
                "aql",
                "FOR o IN orders RETURN o",
                "FOR o IN orders FILTER (",
                "RETURN 1",
            ),
            (
                "surrealql",
                "SELECT * FROM person",
                "SELECT * FROM person WHERE (",
                "SELECT * FROM pet",
            ),
            ("mql", "db.a.find({})", "db.b.find({", "db.c.find({})\ndb.d.find({})"),
        ] {
            let text = format!("{first}\n\n{middle}\n\n{last}");
            let f = Fixture::new(dialect, &text);
            let middle_at = first.len() + 2;
            let middle_range = middle_at..middle_at + middle.len();
            let statements: Vec<&str> = f.analysis.statements.iter().map(|s| &*s.text).collect();
            assert_eq!(&statements[..2], [first, middle], "{dialect}: {statements:?}");
            assert!(
                f.analysis.statements[2..]
                    .iter()
                    .all(|s| s.range.start > middle_range.end),
                "{dialect}: {statements:?}"
            );
            let found = f.service().diagnostics(&f.query());
            let syntax: Vec<_> = found.iter().filter(|d| d.code.as_deref() == Some("syntax")).collect();
            assert!(!syntax.is_empty(), "{dialect}: the bracket is not reported");
            for d in syntax {
                assert!(
                    middle_range.start <= d.range.start && d.range.end <= middle_range.end + 1,
                    "{dialect}: {d:?} is outside {middle:?}"
                );
            }
        }
    }

    /// Formatting reads a statement's tree; while the statement does not
    /// parse, the tree is a guess, so every engine leaves it as written:
    /// the text languages, the JSON languages, and every SQL dialect.
    #[test]
    fn a_statement_with_a_syntax_error_is_left_as_written_in_every_engine() {
        let sql = crate::lsp::dialect::DIALECTS
            .iter()
            .filter(|d| d.engine == crate::lsp::dialect::Engine::Sql)
            .map(|d| (d.id, "SELECT   a,   b   FROM"));
        for (dialect, text) in [
            ("spl", "index=web   | stats count(  by host"),
            ("esql", "FROM logs   |  EVAL x = ROUND("),
            ("sparql", "SELECT ?s   WHERE { ?s ?p"),
            ("aql", "FOR o IN orders   RETURN (o"),
            ("surrealql", "SELECT *   FROM person WHERE (age"),
            ("redis", "GET   \"a\"b"),
            ("cypher", "MATCH (n   RETURN n"),
            ("kql", "T  |  where (x"),
            ("promql", "sum(rate(up[5m])"),
            ("logql", "{app=\"api\"}   |  "),
            ("logsql", "error   | stats count("),
            ("logs-insights", "fields   @message | stats count("),
            ("mql", "db.orders.find({status:   'A'"),
        ]
        .into_iter()
        .chain(sql)
        {
            let f = Fixture::new(dialect, text);
            let q = f.query();
            let errors: usize = f.analysis.statements.iter().map(|s| s.errors.len()).sum();
            assert!(errors > 0, "{dialect}: {text:?} should not parse");
            let edits = f.service().format(&q, None);
            assert!(edits.is_empty(), "{dialect}: {text:?} was formatted: {edits:?}");
        }
    }

    /// `unknown-name` is for names the catalog does not have; every other
    /// problem beyond syntax says what kind it is, with the codes other
    /// engines use for the same thing.
    #[test]
    fn diagnostics_beyond_syntax_say_what_kind_of_problem_they_are() {
        let graph: Vec<Listing<'_>> = vec![
            (&[], &[("Node labels", Schema, ""), ("Relationship types", Schema, "")]),
            (&["Node labels"], &[("Person", Table, "label")]),
            (&["Relationship types"], &[("KNOWS", View, "relationship type")]),
        ];
        let cypher = "MATCH (p:Persn) WHERE p.name = $name RETURN substring(p.name), q";
        assert_eq!(code_of("cypher", cypher, &graph, "`Persn`"), "unknown-name");
        assert_eq!(code_of("cypher", cypher, &graph, "takes"), "arity");
        assert_eq!(code_of("cypher", cypher, &graph, "`$name`"), "unset-parameter");
        assert_eq!(code_of("cypher", cypher, &graph, "`q`"), "unbound-variable");

        let cluster: Vec<Listing<'_>> = vec![
            (&[], &[("Samples", Schema, "")]),
            (&["Samples"], &[("StormEvents", Table, "")]),
            (
                &["Samples", "StormEvents"],
                &[("State", crate::backend::NodeKind::Column, "string")],
            ),
        ];
        let kql = "StormEvent | Where State == 'x'\n\nStormEvents | where Sate == 'x' | extend n = strlen()";
        assert_eq!(code_of("kql", kql, &cluster, "`StormEvent`"), "unknown-name");
        assert_eq!(code_of("kql", kql, &cluster, "case-sensitive"), "case");
        assert_eq!(code_of("kql", kql, &cluster, "`Sate`"), "unknown-name");
        assert_eq!(code_of("kql", kql, &cluster, "takes"), "arity");

        let metrics: Vec<Listing<'_>> = vec![(&[], &[("up", Table, "gauge")])];
        let promql = "rate(up)\n\nrat(up[5m])\n\nhistogram_quantile(0.9)\n\nupp\n\nrollup(up[5m])\n\n1 > 2";
        assert_eq!(code_of("promql", promql, &metrics, "range vector"), "type");
        assert_eq!(code_of("promql", promql, &metrics, "`rat`"), "unknown-function");
        assert_eq!(code_of("promql", promql, &metrics, "takes"), "arity");
        assert_eq!(code_of("promql", promql, &metrics, "`upp`"), "unknown-name");
        assert_eq!(code_of("promql", promql, &metrics, "MetricsQL"), "unknown-function");
        assert_eq!(code_of("promql", promql, &metrics, "bool"), "type");

        let loki: Vec<Listing<'_>> = vec![(&[], &[("app", Schema, "label")])];
        let logql = "rate({app=\"api\"})\n\nquantile_over_time({app=\"a\"} | unwrap x [1m])\n\n{aps=\"x\"}";
        assert_eq!(code_of("logql", logql, &loki, "needs a range"), "refused");
        assert_eq!(code_of("logql", logql, &loki, "takes"), "arity");
        assert_eq!(code_of("logql", logql, &loki, "`aps`"), "unknown-name");

        let streams: Vec<Listing<'_>> = vec![(&[], &[("app", Schema, "stream field")])];
        let logsql = "_stream:{ap=\"nginx\"}\n\nerror | limit\n\nx:range(1)";
        assert_eq!(code_of("logsql", logsql, &streams, "`ap`"), "unknown-name");
        assert_eq!(code_of("logsql", logsql, &streams, "needs a number"), "refused");
        assert_eq!(code_of("logsql", logsql, &streams, "takes"), "arity");

        let groups: Vec<Listing<'_>> = vec![(&[], &[("/aws/lambda/api", Table, "log group")])];
        let insights = "-- log groups: /aws/lambda/apo\nfields count(*)\n\nstats pct(@duration)";
        assert_eq!(code_of("logs-insights", insights, &groups, "apo"), "unknown-name");
        assert_eq!(code_of("logs-insights", insights, &groups, "aggregation"), "refused");
        assert_eq!(code_of("logs-insights", insights, &groups, "takes"), "arity");
    }
}
