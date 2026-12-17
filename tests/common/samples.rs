//! A statement in every query language, for the tests that go through
//! every dialect: one each language reads, and one its guard refuses.

#![allow(dead_code)]

use gridpnt::guard::QueryLanguage;

/// A statement each language reads, on one line. The match has no
/// catch-all, so a new language does not compile until it has one.
pub fn read(language: QueryLanguage) -> &'static str {
    match language {
        QueryLanguage::Sql => "SELECT id, amount FROM t_000042 WHERE id = 1",
        QueryLanguage::Cql => "SELECT id FROM t_000042 WHERE id = 1",
        QueryLanguage::PartiQl => "SELECT id FROM t_000042 WHERE id = 1",
        QueryLanguage::Soql => "SELECT Id FROM Account",
        QueryLanguage::InfluxQl => "SELECT mean(value) FROM cpu",
        QueryLanguage::Cypher => "MATCH (n:Person) RETURN n.name",
        QueryLanguage::Mql => "db.people.find({})",
        QueryLanguage::Redis => "GET user:1",
        QueryLanguage::Kql => "StormEvents | take 10",
        QueryLanguage::SurrealQl => "SELECT * FROM person",
        QueryLanguage::Aql => "FOR d IN people RETURN d",
        QueryLanguage::Sparql => "SELECT ?s WHERE { ?s ?p ?o }",
        QueryLanguage::Spl => "search index=main error",
        QueryLanguage::EsQl => "FROM logs | LIMIT 10",
        QueryLanguage::PromQl => "rate(http_requests_total[5m])",
        QueryLanguage::LogQl => "{app=\"api\"} |= \"error\"",
        QueryLanguage::LogsQl => "error",
        QueryLanguage::LogsInsights => "fields @timestamp, @message",
        QueryLanguage::Solr => "SELECT id FROM people",
        QueryLanguage::A1 => "Sheet1!A1:B2",
        QueryLanguage::Rtdb => "{\"path\": \"people\"}",
        QueryLanguage::Firestore => "{\"collection\": \"people\"}",
        QueryLanguage::Mango => "{\"selector\": {}}",
        QueryLanguage::Vector => "{\"collection\": \"people\", \"limit\": 10}",
        QueryLanguage::Etcd => "{\"key\": \"app/\", \"prefix\": true}",
        QueryLanguage::AzureTable => "{\"table\": \"people\"}",
        QueryLanguage::Meilisearch => "{\"index\": \"people\", \"q\": \"ann\"}",
    }
}

/// A statement the guard refuses in `language`: a write where the language
/// has one, else something it cannot read. The match has no catch-all, so
/// a new language does not compile until it has one.
pub fn refused(language: QueryLanguage) -> &'static str {
    match language {
        QueryLanguage::Sql => "DELETE FROM t WHERE id = 1",
        QueryLanguage::Cql => "DELETE FROM t WHERE id = 1",
        QueryLanguage::PartiQl => "DELETE FROM t WHERE id = 1",
        QueryLanguage::Soql => "DELETE FROM Account",
        QueryLanguage::InfluxQl => "DROP MEASUREMENT cpu",
        QueryLanguage::Cypher => "MATCH (n) DETACH DELETE n",
        QueryLanguage::Mql => "db.people.deleteMany({})",
        QueryLanguage::Redis => "SET k v",
        QueryLanguage::Kql => ".drop table StormEvents",
        QueryLanguage::SurrealQl => "DELETE person",
        QueryLanguage::Aql => "FOR d IN people REMOVE d IN people",
        QueryLanguage::Sparql => "DELETE WHERE { ?s ?p ?o }",
        QueryLanguage::Spl => "search index=main | delete",
        QueryLanguage::EsQl => "SELECT * FROM people",
        QueryLanguage::PromQl => "db.people.find({})",
        QueryLanguage::LogQl => "db.people.find({})",
        QueryLanguage::LogsQl => "| delete",
        QueryLanguage::LogsInsights => "db.people.find({})",
        QueryLanguage::Solr => "db.people.find({})",
        QueryLanguage::A1 => "SELECT * FROM people",
        QueryLanguage::Rtdb => "SELECT Id FROM Account",
        QueryLanguage::Firestore
        | QueryLanguage::Mango
        | QueryLanguage::Vector
        | QueryLanguage::Etcd
        | QueryLanguage::AzureTable
        | QueryLanguage::Meilisearch => "MATCH (n) RETURN n",
    }
}
