//! Dialect profiles: the language a document is written in and, within
//! the SQL family, which dialect. Every connection type maps to one, so a
//! document's dialect follows its connection; a profile can also be picked
//! by name, by file extension or by the editor's language name. (EDIT-006,
//! D-052)
//!
//! A profile holds only its name and query language for now; the waves
//! that bring each family's parser fill in quoting, keywords, types and
//! functions.

use crate::config::{DocumentStore, Kind, PromFlavor, SearchEngine, VectorEngine};
use crate::guard::QueryLanguage;

/// Which of the three engines of D-052 reads the dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Sql,
    Json,
    Text,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Dialect {
    /// The name `gridpnt: dialect=` and `gridpnt.useDialect` take.
    pub id: &'static str,
    /// The name shown to people.
    pub name: &'static str,
    /// The language its guard checks.
    pub language: QueryLanguage,
    pub engine: Engine,
    /// Other names accepted for it, such as engine names.
    pub aliases: &'static [&'static str],
}

const fn d(
    id: &'static str,
    name: &'static str,
    language: QueryLanguage,
    engine: Engine,
    aliases: &'static [&'static str],
) -> Dialect {
    Dialect {
        id,
        name,
        language,
        engine,
        aliases,
    }
}

use Engine::{Json, Sql, Text};
use QueryLanguage as L;

/// Every profile. The first is the default for a document with no other
/// clue.
pub static DIALECTS: &[Dialect] = &[
    d("generic", "SQL", L::Sql, Sql, &["sql", "ansi"]),
    // The SQL families of D-052.
    d(
        "postgres",
        "PostgreSQL",
        L::Sql,
        Sql,
        &[
            "postgresql",
            "pg",
            "pgsql",
            "psql",
            "cockroachdb",
            "timescaledb",
            "yugabytedb",
            "materialize",
            "risingwave",
            "cratedb",
        ],
    ),
    d(
        "mysql",
        "MySQL",
        L::Sql,
        Sql,
        &[
            "mariadb",
            "tidb",
            "singlestore",
            "starrocks",
            "doris",
            "planetscale",
            "vitess",
            "oceanbase",
        ],
    ),
    d("sqlite", "SQLite", L::Sql, Sql, &["libsql", "turso", "d1", "rqlite"]),
    d(
        "tsql",
        "T-SQL",
        L::Sql,
        Sql,
        &["mssql", "sqlserver", "azuresql", "synapse", "fabric", "dataverse"],
    ),
    d("oracle", "Oracle SQL", L::Sql, Sql, &["plsql"]),
    d("db2", "Db2 SQL", L::Sql, Sql, &[]),
    d("hana", "SAP HANA SQL", L::Sql, Sql, &["saphana"]),
    d("teradata", "Teradata SQL", L::Sql, Sql, &["vantage"]),
    d("firebird", "Firebird SQL", L::Sql, Sql, &[]),
    d("snowflake", "Snowflake SQL", L::Sql, Sql, &[]),
    d("googlesql", "GoogleSQL", L::Sql, Sql, &["bigquery", "spanner"]),
    d(
        "spark",
        "Spark SQL",
        L::Sql,
        Sql,
        &["databricks", "sparksql", "hive", "hiveql", "impala"],
    ),
    d("trino", "Trino SQL", L::Sql, Sql, &["presto", "athena"]),
    d("redshift", "Redshift SQL", L::Sql, Sql, &[]),
    d("clickhouse", "ClickHouse SQL", L::Sql, Sql, &[]),
    d("duckdb", "DuckDB SQL", L::Sql, Sql, &["motherduck", "ducklake"]),
    d("druid", "Druid SQL", L::Sql, Sql, &[]),
    d("pinot", "Pinot SQL", L::Sql, Sql, &[]),
    d("dremio", "Dremio SQL", L::Sql, Sql, &[]),
    d("questdb", "QuestDB SQL", L::Sql, Sql, &[]),
    d("tdengine", "TDengine SQL", L::Sql, Sql, &["taos"]),
    d("sqlpp", "SQL++", L::Sql, Sql, &["couchbase", "n1ql"]),
    d("cosmos", "Cosmos DB SQL", L::Sql, Sql, &["cosmosdb"]),
    d("cql", "CQL", L::Cql, Sql, &["cassandra", "scylla", "scylladb", "ycql"]),
    d("partiql", "PartiQL", L::PartiQl, Sql, &["dynamodb"]),
    d("influxql", "InfluxQL", L::InfluxQl, Sql, &[]),
    d("soql", "SOQL", L::Soql, Sql, &["salesforce"]),
    d("solr", "Solr SQL and JSON", L::Solr, Sql, &[]),
    // SQL dialects of connection types D-052 does not list by name.
    d("opensearch", "OpenSearch SQL", L::Sql, Sql, &[]),
    d("access", "Access SQL", L::Sql, Sql, &["msaccess"]),
    d("datafusion", "DataFusion SQL", L::Sql, Sql, &["influxdb-sql"]),
    // JSON languages.
    d(
        "mql",
        "MongoDB query",
        L::Mql,
        Json,
        &["mongodb", "mongo", "documentdb", "ferretdb"],
    ),
    d("mango", "CouchDB Mango", L::Mango, Json, &["couchdb"]),
    d("firestore", "Firestore query", L::Firestore, Json, &[]),
    d(
        "vector",
        "Vector search",
        L::Vector,
        Json,
        &["qdrant", "weaviate", "chroma", "milvus", "zilliz", "pinecone"],
    ),
    d("etcd", "etcd range read", L::Etcd, Json, &[]),
    d("azuretable", "Azure Table query", L::AzureTable, Json, &["azure-table"]),
    d("meilisearch", "Meilisearch search", L::Meilisearch, Json, &["meili"]),
    d("rtdb", "Firebase RTDB read", L::Rtdb, Json, &["firebase"]),
    // Text languages with grammars of their own.
    d("cypher", "Cypher", L::Cypher, Text, &["neo4j", "opencypher", "neptune"]),
    d("kql", "KQL", L::Kql, Text, &["kusto", "adx"]),
    d("promql", "PromQL", L::PromQl, Text, &["prometheus"]),
    d("metricsql", "MetricsQL", L::PromQl, Text, &["victoriametrics"]),
    d("logql", "LogQL", L::LogQl, Text, &["loki"]),
    d("logsql", "LogsQL", L::LogsQl, Text, &["victorialogs"]),
    d(
        "logs-insights",
        "Logs Insights",
        L::LogsInsights,
        Text,
        &["cloudwatch", "logsinsights"],
    ),
    d("spl", "SPL", L::Spl, Text, &["splunk"]),
    d("esql", "ES|QL", L::EsQl, Text, &["es|ql", "elasticsearch"]),
    d("sparql", "SPARQL", L::Sparql, Text, &[]),
    d("aql", "AQL", L::Aql, Text, &["arangodb"]),
    d("surrealql", "SurrealQL", L::SurrealQl, Text, &["surrealdb", "surql"]),
    d("redis", "Redis commands", L::Redis, Text, &["valkey"]),
    d("a1", "A1 ranges", L::A1, Text, &["sheets", "excel"]),
];

/// The profile for a document with no other clue.
pub fn generic() -> &'static Dialect {
    &DIALECTS[0]
}

/// The first profile that speaks `language`, for a connection whose
/// dialect is not known: for SQL that is the generic one.
pub fn for_language(language: QueryLanguage) -> &'static Dialect {
    DIALECTS.iter().find(|d| d.language == language).unwrap_or_else(generic)
}

/// A profile by its name or one of its other names, in any case.
pub fn by_name(name: &str) -> Option<&'static Dialect> {
    let name = name.trim().to_ascii_lowercase();
    DIALECTS
        .iter()
        .find(|d| d.id == name || d.aliases.contains(&name.as_str()))
}

/// The profile of a connection type, matching the language its backend
/// speaks (`Backend::query_language`).
pub fn for_connection(kind: &Kind) -> &'static Dialect {
    let id = match kind {
        Kind::Sqlite { .. } | Kind::LibSql(_) | Kind::D1(_) | Kind::Rqlite(_) => "sqlite",
        Kind::DuckDb { .. } | Kind::DuckLake(_) | Kind::Iceberg(_) | Kind::DeltaSharing(_) => "duckdb",
        Kind::Access { .. } => "access",
        Kind::Databricks(_) | Kind::Hive(_) => "spark",
        Kind::Snowflake(_) => "snowflake",
        Kind::ClickHouse(_) => "clickhouse",
        // A PostgreSQL-dialect Spanner database reads as PostgreSQL.
        Kind::Spanner(spanner) if spanner.postgres => "postgres",
        Kind::BigQuery(_) | Kind::Spanner(_) => "googlesql",
        Kind::Trino(_) | Kind::Athena(_) => "trino",
        Kind::Redshift(_) => "redshift",
        Kind::Oracle(_) => "oracle",
        Kind::Db2(_) => "db2",
        Kind::Hana(_) => "hana",
        Kind::Teradata(_) => "teradata",
        Kind::Search(search) => match search.engine {
            SearchEngine::Elasticsearch => "esql",
            SearchEngine::OpenSearch => "opensearch",
        },
        Kind::Cassandra(_) => "cql",
        Kind::Neo4j(_) | Kind::Neptune(_) => "cypher",
        Kind::Redis(_) => "redis",
        Kind::MongoDb(_) => "mql",
        Kind::DynamoDb(_) => "partiql",
        Kind::Kusto(_) | Kind::AzureMonitor(_) => "kql",
        Kind::Cosmos(_) => "cosmos",
        Kind::Firestore(_) => "firestore",
        Kind::Druid(_) => "druid",
        Kind::Pinot(_) => "pinot",
        Kind::Dremio(_) => "dremio",
        Kind::Prometheus(prometheus) => match prometheus.flavor {
            PromFlavor::Prometheus => "promql",
            PromFlavor::VictoriaMetrics => "metricsql",
        },
        Kind::Loki(_) => "logql",
        Kind::Solr(_) => "solr",
        Kind::Sparql(_) => "sparql",
        Kind::VictoriaLogs(_) => "logsql",
        Kind::CloudWatchLogs(_) => "logs-insights",
        Kind::Splunk(_) => "spl",
        Kind::Etcd(_) => "etcd",
        Kind::AzureTable(_) => "azuretable",
        Kind::Tdengine(_) => "tdengine",
        Kind::Meilisearch(_) => "meilisearch",
        Kind::Sheets(_) | Kind::ExcelOnline(_) => "a1",
        Kind::Salesforce(_) => "soql",
        Kind::Firebase(_) => "rtdb",
        Kind::Firebird(_) => "firebird",
        Kind::QuestDb(_) => "questdb",
        Kind::InfluxDb(influx) if influx.sql => "datafusion",
        Kind::InfluxDb(_) => "influxql",
        Kind::Documents(documents) => match documents.store {
            DocumentStore::SurrealDb => "surrealql",
            DocumentStore::ArangoDb => "aql",
            DocumentStore::CouchDb => "mango",
        },
        Kind::Couchbase(_) => "sqlpp",
        Kind::Vector(_) => "vector",
        Kind::Postgres(_) => "postgres",
        Kind::Mssql(_) => "tsql",
        Kind::Mysql(_) => "mysql",
    };
    by_name(id).unwrap_or_else(generic)
}

/// Which of the databases that share a dialect a connection is, where the
/// language server answers differently for each: the vector store, whose
/// `filter` is written in its own words. Zilliz Cloud is Milvus.
pub fn store_for_connection(kind: &Kind) -> Option<&'static str> {
    match kind {
        Kind::Vector(vector) => Some(match vector.engine {
            VectorEngine::Qdrant => "qdrant",
            VectorEngine::Weaviate => "weaviate",
            VectorEngine::Chroma => "chroma",
            VectorEngine::Milvus | VectorEngine::Zilliz => "milvus",
            VectorEngine::Pinecone => "pinecone",
        }),
        _ => None,
    }
}

/// Whether a connection type reads local files, which answer catalog
/// questions at once (`Backend::cache_name` is `None` for them).
pub fn is_local(kind: &Kind) -> bool {
    matches!(kind, Kind::Sqlite { .. } | Kind::DuckDb { .. } | Kind::Access { .. })
}

/// Every file extension that names a profile, with the profile's id. The
/// Neovim plugin starts the language server for each of these
/// (`editors/nvim/lua/gridpnt/filetypes.lua`), and its tests check that.
pub static EXTENSIONS: &[(&str, &str)] = &[
    ("sql", "generic"),
    ("pgsql", "postgres"),
    ("psql", "postgres"),
    ("mysql", "mysql"),
    ("tsql", "tsql"),
    ("plsql", "oracle"),
    ("hql", "spark"),
    ("cql", "cql"),
    ("partiql", "partiql"),
    ("influxql", "influxql"),
    ("soql", "soql"),
    ("n1ql", "sqlpp"),
    ("sqlpp", "sqlpp"),
    ("mql", "mql"),
    ("mongodb", "mql"),
    ("cypher", "cypher"),
    ("cyp", "cypher"),
    ("kql", "kql"),
    ("csl", "kql"),
    ("promql", "promql"),
    ("metricsql", "metricsql"),
    ("logql", "logql"),
    ("logsql", "logsql"),
    ("spl", "spl"),
    ("esql", "esql"),
    ("rq", "sparql"),
    ("sparql", "sparql"),
    ("aql", "aql"),
    ("surql", "surrealql"),
    ("surrealql", "surrealql"),
    ("redis", "redis"),
];

/// The profile a file extension names, for languages and dialects that
/// have extensions of their own.
pub fn for_extension(extension: &str) -> Option<&'static Dialect> {
    let (_, id) = EXTENSIONS.iter().find(|(known, _)| *known == extension)?;
    by_name(id)
}

/// The profile an editor's language name (`languageId`) names, for a
/// document whose extension says nothing, such as an unsaved buffer.
pub fn for_language_id(language_id: &str) -> Option<&'static Dialect> {
    match language_id {
        "" | "plaintext" | "json" | "jsonc" => None,
        other => by_name(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_aliases_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for dialect in DIALECTS {
            for name in std::iter::once(&dialect.id).chain(dialect.aliases) {
                assert!(seen.insert(*name), "{name} is used twice");
                assert_eq!(by_name(&name.to_uppercase()).unwrap().id, dialect.id);
            }
        }
    }

    #[test]
    fn every_family_of_d052_has_a_profile() {
        for id in [
            "postgres",
            "mysql",
            "sqlite",
            "tsql",
            "oracle",
            "db2",
            "hana",
            "teradata",
            "firebird",
            "snowflake",
            "googlesql",
            "spark",
            "trino",
            "redshift",
            "clickhouse",
            "duckdb",
            "druid",
            "pinot",
            "dremio",
            "questdb",
            "tdengine",
            "sqlpp",
            "cosmos",
            "cql",
            "partiql",
            "influxql",
            "soql",
            "solr",
        ] {
            assert_eq!(by_name(id).map(|d| d.engine), Some(Engine::Sql), "{id}");
        }
    }

    #[test]
    fn a_vector_connection_says_which_store_it_is() {
        let kind = |text: &str| {
            let sections = crate::config::parse_ini(text);
            crate::config::connections(&sections).unwrap().remove(0).kind
        };
        let store = |text: &str| store_for_connection(&kind(text));
        assert_eq!(store("[q]\ntype = qdrant\nhost = localhost\n"), Some("qdrant"));
        assert_eq!(store("[z]\ntype = zilliz\nhost = https://z.example\n"), Some("milvus"));
        assert_eq!(store("[s]\ntype = sqlite\npath = a.db\n"), None);
    }

    #[test]
    fn extensions_name_their_languages() {
        assert_eq!(for_extension("cypher").unwrap().language, QueryLanguage::Cypher);
        assert_eq!(for_extension("rq").unwrap().id, "sparql");
        assert_eq!(for_extension("sql").unwrap().id, "generic");
        assert!(for_extension("txt").is_none());
        assert_eq!(for_language_id("kusto").unwrap().id, "kql");
        assert!(for_language_id("json").is_none());
        for (extension, id) in EXTENSIONS {
            assert_eq!(for_extension(extension).map(|d| d.id), Some(*id), "{extension}");
        }
    }
}
