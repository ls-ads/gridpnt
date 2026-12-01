//! Every connection type maps to the query language its backend speaks
//! and to a dialect profile, so a document's dialect can follow its
//! connection. (EDIT-006, D-052)

use gridpnt::config::{self, parse_ini};
use gridpnt::guard::QueryLanguage as L;
use gridpnt::lsp::dialect;

/// `(type, other settings, dialect, language)`, one or more for every kind
/// of connection.
const CASES: &[(&str, &str, &str, L)] = &[
    ("sqlite", "path = /tmp/a.db", "sqlite", L::Sql),
    ("duckdb", "path = /tmp/a.duckdb", "duckdb", L::Sql),
    ("motherduck", "path = md:sample", "duckdb", L::Sql),
    (
        "ducklake",
        "catalog = /tmp/lake.ducklake\nstorage = /tmp/lake",
        "duckdb",
        L::Sql,
    ),
    (
        "iceberg",
        "uri = https://ice.example.com\nwarehouse = w\nstorage = s3://bucket",
        "duckdb",
        L::Sql,
    ),
    (
        "deltasharing",
        "profile = /tmp/share.share\nshare = s",
        "duckdb",
        L::Sql,
    ),
    ("access", "path = /tmp/a.accdb", "access", L::Sql),
    ("databricks", "profile = DEFAULT\nwarehouse = abc", "spark", L::Sql),
    ("snowflake", "account = org-acct", "snowflake", L::Sql),
    ("clickhouse", "host = ch.example.com", "clickhouse", L::Sql),
    ("bigquery", "project = p", "googlesql", L::Sql),
    ("trino", "host = trino.example.com", "trino", L::Sql),
    ("presto", "host = presto.example.com", "trino", L::Sql),
    ("athena", "region = eu-west-1", "trino", L::Sql),
    ("libsql", "host = db.turso.io", "sqlite", L::Sql),
    ("redshift", "database = dev\nworkgroup = w", "redshift", L::Sql),
    ("oracle", "host = ords.example.com", "oracle", L::Sql),
    ("db2", "host = db2.example.com\ndatabase = sample", "db2", L::Sql),
    ("hana", "host = hana.example.com", "hana", L::Sql),
    ("teradata", "host = td.example.com\nsystem = prod", "teradata", L::Sql),
    ("elasticsearch", "host = es.example.com", "esql", L::EsQl),
    ("opensearch", "host = os.example.com", "opensearch", L::Sql),
    ("cassandra", "host = cass.example.com", "cql", L::Cql),
    ("scylladb", "host = scylla.example.com", "cql", L::Cql),
    ("ycql", "host = yb.example.com", "cql", L::Cql),
    ("neo4j", "host = neo4j.example.com", "cypher", L::Cypher),
    ("neptune", "host = neptune.example.com", "cypher", L::Cypher),
    ("redis", "host = redis.example.com", "redis", L::Redis),
    ("valkey", "host = valkey.example.com", "redis", L::Redis),
    ("mongodb", "host = mongo.example.com", "mql", L::Mql),
    ("documentdb", "host = docdb.example.com", "mql", L::Mql),
    ("dynamodb", "region = eu-west-1", "partiql", L::PartiQl),
    ("d1", "account_id = a\ndatabase_id = d", "sqlite", L::Sql),
    (
        "kusto",
        "host = https://help.kusto.windows.net\ndatabase = Samples",
        "kql",
        L::Kql,
    ),
    (
        "azuremonitor",
        "workspace = 00000000-0000-0000-0000-000000000000",
        "kql",
        L::Kql,
    ),
    (
        "cosmos",
        "host = https://acct.documents.azure.com\ndatabase = db",
        "cosmos",
        L::Sql,
    ),
    (
        "spanner",
        "project = p\ninstance = i\ndatabase = d",
        "googlesql",
        L::Sql,
    ),
    (
        "spanner",
        "project = p\ninstance = i\ndatabase = d\ndialect = postgresql",
        "postgres",
        L::Sql,
    ),
    ("firestore", "project = p", "firestore", L::Firestore),
    ("druid", "host = druid.example.com", "druid", L::Sql),
    ("pinot", "host = pinot.example.com", "pinot", L::Sql),
    ("dremio", "host = dremio.example.com", "dremio", L::Sql),
    ("hive", "host = hive.example.com", "spark", L::Sql),
    ("spark", "host = spark.example.com", "spark", L::Sql),
    ("impala", "host = impala.example.com", "spark", L::Sql),
    ("prometheus", "host = prom.example.com", "promql", L::PromQl),
    ("victoriametrics", "host = vm.example.com", "metricsql", L::PromQl),
    ("loki", "host = loki.example.com", "logql", L::LogQl),
    ("victorialogs", "host = vl.example.com", "logsql", L::LogsQl),
    ("cloudwatchlogs", "region = eu-west-1", "logs-insights", L::LogsInsights),
    ("splunk", "host = splunk.example.com", "spl", L::Spl),
    ("solr", "host = solr.example.com", "solr", L::Solr),
    (
        "sparql",
        "endpoint = https://query.wikidata.org/sparql",
        "sparql",
        L::Sparql,
    ),
    ("etcd", "host = etcd.example.com", "etcd", L::Etcd),
    ("azuretable", "account = acct", "azuretable", L::AzureTable),
    ("tdengine", "host = td.example.com", "tdengine", L::Sql),
    ("rqlite", "host = rqlite.example.com", "sqlite", L::Sql),
    ("meilisearch", "host = meili.example.com", "meilisearch", L::Meilisearch),
    ("sheets", "spreadsheet = 1AbC", "a1", L::A1),
    ("excelonline", "drive = d\nitem = i", "a1", L::A1),
    ("salesforce", "org = me", "soql", L::Soql),
    (
        "firebase",
        "host = https://p-default-rtdb.firebaseio.com",
        "rtdb",
        L::Rtdb,
    ),
    (
        "firebird",
        "host = fb.example.com\ndatabase = /db/employee.fdb",
        "firebird",
        L::Sql,
    ),
    ("questdb", "host = quest.example.com", "questdb", L::Sql),
    ("influxdb", "host = influx.example.com", "influxql", L::InfluxQl),
    (
        "influxdb",
        "host = influx.example.com\nversion = 3\ndatabase = d",
        "datafusion",
        L::Sql,
    ),
    (
        "surrealdb",
        "host = surreal.example.com\nnamespace = n\ndatabase = d",
        "surrealql",
        L::SurrealQl,
    ),
    ("arangodb", "host = arango.example.com\ndatabase = d", "aql", L::Aql),
    ("couchdb", "host = couch.example.com\ndatabase = d", "mango", L::Mango),
    ("couchbase", "host = cb.example.com", "sqlpp", L::Sql),
    ("qdrant", "host = qdrant.example.com", "vector", L::Vector),
    ("pinecone", "host = index.pinecone.io", "vector", L::Vector),
    ("postgres", "host = pg.example.com\ndatabase = app", "postgres", L::Sql),
    (
        "cockroachdb",
        "host = crdb.example.com\ndatabase = app",
        "postgres",
        L::Sql,
    ),
    (
        "materialize",
        "host = mz.example.com\ndatabase = app",
        "postgres",
        L::Sql,
    ),
    ("mssql", "host = ms.example.com\ndatabase = app", "tsql", L::Sql),
    ("dataverse", "host = contoso.crm.dynamics.com", "tsql", L::Sql),
    ("mysql", "host = my.example.com", "mysql", L::Sql),
    ("mariadb", "host = maria.example.com", "mysql", L::Sql),
    ("tidb", "host = tidb.example.com", "mysql", L::Sql),
];

#[test]
fn every_connection_type_has_a_dialect_in_its_backends_language() {
    let mut problems = Vec::new();
    for (i, (kind, settings, id, language)) in CASES.iter().enumerate() {
        let text = format!("[c{i}]\ntype = {kind}\n{settings}");
        match config::connections(&parse_ini(&text)) {
            Ok(connections) => {
                let found = dialect::for_connection(&connections[0].kind);
                if found.id != *id || found.language != *language {
                    problems.push(format!(
                        "{kind}: {} ({:?}), wanted {id} ({language:?})",
                        found.id, found.language
                    ));
                }
            }
            Err(error) => problems.push(format!("{kind}: {error}")),
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn every_query_language_has_at_least_one_dialect() {
    use L::*;
    for language in [
        Sql,
        Cql,
        EsQl,
        Cypher,
        Mql,
        Redis,
        PartiQl,
        Kql,
        Firestore,
        InfluxQl,
        PromQl,
        SurrealQl,
        Aql,
        Mango,
        Vector,
        LogQl,
        LogsQl,
        LogsInsights,
        Spl,
        Solr,
        Etcd,
        AzureTable,
        Meilisearch,
        Sparql,
        A1,
        Soql,
        Rtdb,
    ] {
        assert!(
            dialect::DIALECTS.iter().any(|d| d.language == language),
            "{language:?} has no dialect"
        );
    }
}
