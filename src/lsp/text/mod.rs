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
