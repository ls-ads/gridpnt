//! Which database `gridpnt config add` sets up: a name typed at either
//! question, or a kind of database and then one of its products.
//!
//! Every name `type =` accepts is offered, and the wizard saves the name
//! typed (a product chosen by number saves its own name), so a choice made
//! here never changes how the connection behaves. The kinds are the ones
//! the support grid in docs/databases uses.

use std::io::{BufRead, Write};

use super::{prompt_optional, prompt_required};
use crate::config;

/// The questions the wizard asks after the type: one form for each way of
/// connecting, shared by the products that connect the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    Access,
    Athena,
    AzureMonitor,
    AzureTable,
    BigQuery,
    ClickHouse,
    CloudWatchLogs,
    Cosmos,
    Couchbase,
    Cql,
    D1,
    Databricks,
    Dataverse,
    DeltaSharing,
    Documents,
    Dremio,
    Druid,
    Dsql,
    DuckDb,
    DuckLake,
    DynamoDb,
    Enterprise,
    Etcd,
    ExcelOnline,
    Firebase,
    Firebird,
    Firestore,
    Hive,
    Iceberg,
    InfluxDb,
    Kusto,
    LibSql,
    Loki,
    Meilisearch,
    MongoDb,
    Mssql,
    Mysql,
    Neo4j,
    Neptune,
    Pinot,
    Postgres,
    Prometheus,
    QuestDb,
    Redis,
    Redshift,
    Rqlite,
    Salesforce,
    Search,
    Sheets,
    Snowflake,
    Solr,
    Spanner,
    Sparql,
    Splunk,
    Sqlite,
    Tdengine,
    Teradata,
    Trino,
    Vector,
    VictoriaLogs,
}

impl Form {
    /// Whether these databases take `write = on`, so the wizard asks about
    /// write mode. gridpnt only ever reads the others.
    pub(super) fn writes(self) -> bool {
        matches!(
            self,
            Form::Athena
                | Form::BigQuery
                | Form::ClickHouse
                | Form::Databricks
                | Form::Dsql
                | Form::Enterprise
                | Form::LibSql
                | Form::Mssql
                | Form::Mysql
                | Form::Postgres
                | Form::Redshift
                | Form::Snowflake
                | Form::Sqlite
                | Form::Teradata
                | Form::Trino
        )
    }
}

/// One database the menu offers.
pub(super) struct Product {
    /// The `type` saved when it is chosen by number.
    pub(super) name: &'static str,
    /// Other names `type =` accepts for the same database.
    aliases: &'static [&'static str],
    pub(super) form: Form,
    about: &'static str,
}

/// A kind of database, with the products the menu lists under it.
struct Family {
    name: &'static str,
    /// Well-known names in it, shown beside the kind.
    examples: &'static [&'static str],
    products: &'static [Product],
}

const fn p(name: &'static str, aliases: &'static [&'static str], form: Form, about: &'static str) -> Product {
    Product {
        name,
        aliases,
        form,
        about,
    }
}

use Form as F;

/// Every database the wizard offers, by kind, each kind's products in name
/// order. Together the names and aliases are exactly `config::type_names()`.
#[rustfmt::skip]
static FAMILIES: &[Family] = &[
    Family {
        name: "Relational databases",
        examples: &["postgres", "mysql", "mssql", "oracle"],
        products: &[
            p("alloydb", &[], F::Postgres, "AlloyDB for PostgreSQL (PostgreSQL protocol)"),
            p("azuresql", &[], F::Mssql, "Azure SQL Database and Managed Instance (Entra ID)"),
            p("cockroachdb", &["cockroach"], F::Postgres, "CockroachDB (PostgreSQL protocol, port 26257)"),
            p("db2", &[], F::Enterprise, "IBM Db2 (REST service, db2 or CLPPlus)"),
            p("dolt", &[], F::Mysql, "Dolt (MySQL protocol)"),
            p("dsql", &["aurora-dsql"], F::Dsql, "Amazon Aurora DSQL (PostgreSQL protocol, IAM token)"),
            p("firebird", &[], F::Firebird, "Firebird 3, 4 and 5 (its own wire protocol, encrypted)"),
            p("hana", &["saphana"], F::Enterprise, "SAP HANA (SQL REST or hdbsql)"),
            p("mariadb", &[], F::Mysql, "MariaDB (MySQL protocol, TCP or Unix socket)"),
            p("mssql", &["sqlserver"], F::Mssql, "Microsoft SQL Server (TDS over TCP)"),
            p("mysql", &[], F::Mysql, "MySQL (TCP or Unix socket)"),
            p("neon", &[], F::Postgres, "Neon (PostgreSQL protocol)"),
            p("oceanbase", &[], F::Mysql, "OceanBase, MySQL mode (port 2881)"),
            p("oracle", &[], F::Enterprise, "Oracle Database (ORDS or SQLcl)"),
            p("planetscale", &[], F::Mysql, "PlanetScale (MySQL protocol)"),
            p("postgres", &["postgresql", "pg"], F::Postgres, "PostgreSQL (TCP or Unix socket)"),
            p("singlestore", &[], F::Mysql, "SingleStore (MySQL protocol)"),
            p("spanner", &[], F::Spanner, "Google Cloud Spanner (SQL over HTTPS)"),
            p("supabase", &[], F::Postgres, "Supabase (PostgreSQL protocol)"),
            p("tidb", &[], F::Mysql, "TiDB and TiDB Cloud (MySQL protocol, port 4000)"),
            p("vitess", &[], F::Mysql, "Vitess (MySQL protocol)"),
            p("yugabytedb", &["yugabyte", "ysql"], F::Postgres, "YugabyteDB YSQL (PostgreSQL protocol, port 5433)"),
        ],
    },
    Family {
        name: "Warehouses and query engines",
        examples: &["snowflake", "databricks", "bigquery", "trino"],
        products: &[
            p("athena", &[], F::Athena, "Amazon Athena (AWS SigV4 HTTPS + Glue catalog)"),
            p("bigquery", &["bq"], F::BigQuery, "Google BigQuery REST API v2"),
            p("clickhouse", &["ch"], F::ClickHouse, "ClickHouse HTTP/HTTPS interface"),
            p("databricks", &[], F::Databricks, "Databricks SQL warehouse + Unity Catalog"),
            p("doris", &[], F::Mysql, "Apache Doris (MySQL protocol, port 9030)"),
            p("druid", &[], F::Druid, "Apache Druid (SQL over HTTP/HTTPS)"),
            p("fabric", &[], F::Mssql, "Microsoft Fabric warehouse or SQL analytics endpoint (Entra ID)"),
            p("greenplum", &[], F::Postgres, "Greenplum (PostgreSQL protocol)"),
            p("hive", &["hiveserver2"], F::Hive, "Apache Hive (HiveServer2 over TCP or HTTP)"),
            p("impala", &[], F::Hive, "Apache Impala (HiveServer2 protocol)"),
            p("kusto", &["adx", "eventhouse"], F::Kusto, "Azure Data Explorer / Fabric Eventhouse (KQL over HTTPS)"),
            p("materialize", &[], F::Postgres, "Materialize (PostgreSQL protocol, port 6875)"),
            p("motherduck", &[], F::DuckDb, "MotherDuck (through the DuckDB program)"),
            p("pinot", &[], F::Pinot, "Apache Pinot (SQL on a Broker, tables from the Controller)"),
            p("presto", &[], F::Trino, "Presto SQL REST API (/v1/statement)"),
            p("redshift", &[], F::Redshift, "Amazon Redshift Data API (Serverless & Provisioned)"),
            p("risingwave", &[], F::Postgres, "RisingWave (PostgreSQL protocol, port 4566)"),
            p("snowflake", &[], F::Snowflake, "Snowflake SQL REST API v2"),
            p("spark", &["sparksql", "spark-thrift"], F::Hive, "Apache Spark Thrift Server (HiveServer2 protocol)"),
            p("starrocks", &[], F::Mysql, "StarRocks (MySQL protocol, port 9030)"),
            p("synapse", &[], F::Mssql, "Azure Synapse Analytics SQL pools (Entra ID)"),
            p("teradata", &["vantage"], F::Teradata, "Teradata Vantage (Query Service REST API)"),
            p("trino", &[], F::Trino, "Trino / Starburst SQL REST API (/v1/statement)"),
        ],
    },
    Family {
        name: "Lakehouses",
        examples: &["iceberg", "ducklake", "deltasharing", "dremio"],
        products: &[
            p("deltasharing", &["delta-sharing"], F::DeltaSharing, "Delta Sharing share (its files read through DuckDB)"),
            p("dremio", &[], F::Dremio, "Dremio Software or Dremio Cloud (SQL jobs over HTTPS)"),
            p("ducklake", &[], F::DuckLake, "DuckLake (read through DuckDB)"),
            p("iceberg", &["iceberg-rest"], F::Iceberg, "Apache Iceberg REST catalog, AWS Glue or S3 Tables (read through DuckDB)"),
        ],
    },
    Family {
        name: "Embedded databases and files",
        examples: &["sqlite", "duckdb", "access", "libsql"],
        products: &[
            p("access", &["msaccess"], F::Access, "Microsoft Access file (.mdb/.accdb, via mdbtools)"),
            p("d1", &["cloudflare-d1"], F::D1, "Cloudflare D1 (SQLite over the Cloudflare API)"),
            p("duckdb", &[], F::DuckDb, "DuckDB database or Parquet/CSV/TSV/JSON file"),
            p("libsql", &["turso"], F::LibSql, "libSQL / Turso (Hrana HTTPS /v2/pipeline)"),
            p("rqlite", &[], F::Rqlite, "rqlite (SQLite over HTTP, query endpoint only)"),
            p("sqlite", &[], F::Sqlite, "SQLite database file"),
        ],
    },
    Family {
        name: "Document stores",
        examples: &["mongodb", "cosmos", "couchbase", "firestore"],
        products: &[
            p("cosmos", &["cosmosdb"], F::Cosmos, "Azure Cosmos DB for NoSQL (SQL over HTTPS)"),
            p("couchbase", &["cb", "n1ql"], F::Couchbase, "Couchbase (SQL++ on the query service)"),
            p("couchdb", &["couch"], F::Documents, "Apache CouchDB (Mango queries over HTTP/HTTPS)"),
            p("documentdb", &["docdb"], F::MongoDb, "Amazon DocumentDB (MongoDB protocol over TLS)"),
            p("ferretdb", &[], F::MongoDb, "FerretDB (MongoDB protocol)"),
            p("firebase", &["rtdb", "firebase-rtdb"], F::Firebase, "Firebase Realtime Database (REST, reads only)"),
            p("firestore", &[], F::Firestore, "Google Cloud Firestore (structured queries over HTTPS)"),
            p("mongodb", &[], F::MongoDb, "MongoDB (MQL over OP_MSG)"),
            p("surrealdb", &["surreal"], F::Documents, "SurrealDB (SurrealQL over HTTP/HTTPS)"),
        ],
    },
    Family {
        name: "Key-value stores",
        examples: &["redis", "valkey", "dynamodb", "etcd"],
        products: &[
            p("azuretable", &["azure-table", "azuretables"], F::AzureTable, "Azure Table Storage or Cosmos DB for Table (OData over HTTPS)"),
            p("dragonfly", &["dragonflydb"], F::Redis, "Dragonfly (RESP)"),
            p("dynamodb", &[], F::DynamoDb, "Amazon DynamoDB (PartiQL over HTTPS, AWS SigV4)"),
            p("etcd", &[], F::Etcd, "etcd v3 (key ranges through its JSON gateway)"),
            p("garnet", &[], F::Redis, "Microsoft Garnet (RESP)"),
            p("keydb", &[], F::Redis, "KeyDB (RESP)"),
            p("kvrocks", &[], F::Redis, "Apache Kvrocks (RESP, port 6666)"),
            p("redis", &[], F::Redis, "Redis (RESP over TCP or TLS)"),
            p("valkey", &[], F::Redis, "Valkey (RESP over TCP or TLS)"),
        ],
    },
    Family {
        name: "Wide-column stores",
        examples: &["cassandra", "scylladb", "ycql"],
        products: &[
            p("cassandra", &[], F::Cql, "Apache Cassandra (CQL native protocol)"),
            p("scylladb", &["scylla"], F::Cql, "ScyllaDB (CQL native protocol)"),
            p("ycql", &[], F::Cql, "YugabyteDB YCQL (CQL native protocol)"),
        ],
    },
    Family {
        name: "Graph databases",
        examples: &["neo4j", "neptune", "arangodb", "sparql"],
        products: &[
            p("allegrograph", &[], F::Sparql, "AllegroGraph (SPARQL, port 10035)"),
            p("arangodb", &["arango"], F::Documents, "ArangoDB (AQL over HTTP/HTTPS)"),
            p("fuseki", &["jena"], F::Sparql, "Apache Jena Fuseki (SPARQL, port 3030)"),
            p("graphdb", &[], F::Sparql, "Ontotext GraphDB (SPARQL, port 7200)"),
            p("neo4j", &[], F::Neo4j, "Neo4j 4.4+ and Aura (Cypher over HTTPS)"),
            p("neptune", &[], F::Neptune, "Amazon Neptune (openCypher over HTTPS, AWS SigV4)"),
            p("neptune-sparql", &[], F::Sparql, "Amazon Neptune (SPARQL over HTTPS, AWS SigV4)"),
            p("oxigraph", &[], F::Sparql, "Oxigraph (SPARQL, port 7878)"),
            p("qlever", &[], F::Sparql, "QLever (SPARQL, port 7001)"),
            p("sparql", &[], F::Sparql, "Any SPARQL 1.1 endpoint, by its URL"),
            p("stardog", &[], F::Sparql, "Stardog (SPARQL, port 5820)"),
            p("virtuoso", &[], F::Sparql, "OpenLink Virtuoso (SPARQL, port 8890)"),
        ],
    },
    Family {
        name: "Search engines",
        examples: &["elasticsearch", "opensearch", "solr", "meilisearch"],
        products: &[
            p("elasticsearch", &["elastic", "es"], F::Search, "Elasticsearch 8.11+ (ES|QL over HTTPS)"),
            p("meilisearch", &["meili"], F::Meilisearch, "Meilisearch (search requests over HTTP/HTTPS)"),
            p("opensearch", &[], F::Search, "OpenSearch (SQL plugin over HTTPS, incl. Amazon OpenSearch)"),
            p("paradedb", &[], F::Postgres, "ParadeDB (PostgreSQL protocol)"),
            p("solr", &[], F::Solr, "Apache Solr (JSON queries; SQL on SolrCloud)"),
        ],
    },
    Family {
        name: "Time series",
        examples: &["influxdb", "prometheus", "timescaledb", "questdb"],
        products: &[
            p("cratedb", &["crate"], F::Postgres, "CrateDB (PostgreSQL protocol)"),
            p("influxdb", &["influx"], F::InfluxDb, "InfluxDB 1.x / 2.x (InfluxQL) or 3 (SQL)"),
            p("prometheus", &[], F::Prometheus, "Prometheus (PromQL over HTTP/HTTPS)"),
            p("questdb", &[], F::QuestDb, "QuestDB (SQL over its HTTP API)"),
            p("tdengine", &["taos"], F::Tdengine, "TDengine (SQL over its REST interface)"),
            p("timescaledb", &[], F::Postgres, "TimescaleDB (PostgreSQL protocol)"),
            p("victoriametrics", &["victoria-metrics"], F::Prometheus, "VictoriaMetrics (PromQL over HTTP/HTTPS)"),
        ],
    },
    Family {
        name: "Logs",
        examples: &["loki", "splunk", "cloudwatchlogs", "azuremonitor"],
        products: &[
            p("appinsights", &["applicationinsights"], F::AzureMonitor, "Azure Application Insights (KQL)"),
            p("azuremonitor", &["azure-monitor", "loganalytics", "log-analytics", "sentinel"], F::AzureMonitor,
              "Azure Monitor Logs: Log Analytics and Sentinel workspaces (KQL)"),
            p("cloudwatchlogs", &["cloudwatch", "logs-insights"], F::CloudWatchLogs, "Amazon CloudWatch Logs Insights (HTTPS, AWS SigV4)"),
            p("loki", &[], F::Loki, "Grafana Loki (LogQL over HTTP/HTTPS)"),
            p("splunk", &[], F::Splunk, "Splunk Enterprise or Splunk Cloud (SPL search jobs over the REST API)"),
            p("victorialogs", &[], F::VictoriaLogs, "VictoriaLogs (LogsQL over HTTP/HTTPS)"),
        ],
    },
    Family {
        name: "Vector databases",
        examples: &["qdrant", "weaviate", "pinecone", "milvus"],
        products: &[
            p("chroma", &["chromadb"], F::Vector, "Chroma (vector search over HTTP/HTTPS)"),
            p("milvus", &[], F::Vector, "Milvus (vector search over HTTP/HTTPS)"),
            p("pinecone", &[], F::Vector, "Pinecone (vector search over HTTPS)"),
            p("qdrant", &[], F::Vector, "Qdrant (vector search over HTTP/HTTPS)"),
            p("weaviate", &[], F::Vector, "Weaviate (vector search over HTTP/HTTPS)"),
            p("zilliz", &[], F::Vector, "Zilliz Cloud (managed Milvus)"),
        ],
    },
    Family {
        name: "Spreadsheets and services",
        examples: &["sheets", "excelonline", "salesforce", "dataverse"],
        products: &[
            p("dataverse", &[], F::Dataverse, "Microsoft Dataverse (its read-only TDS endpoint, Entra ID)"),
            p("excelonline", &["excel-online"], F::ExcelOnline, "Excel workbook in OneDrive or SharePoint (A1 ranges, Microsoft Graph)"),
            p("salesforce", &["sfdc"], F::Salesforce, "Salesforce (SOQL over the REST API)"),
            p("sheets", &["googlesheets", "google-sheets", "gsheets"], F::Sheets, "Google Sheets spreadsheet (A1 ranges, Sheets API)"),
        ],
    },
];

/// What was chosen: the `type` to save, and the product it names.
pub(super) struct Choice {
    pub(super) ty: String,
    pub(super) product: &'static Product,
}

fn products() -> impl Iterator<Item = &'static Product> {
    FAMILIES.iter().flat_map(|family| family.products)
}

/// The product a typed name names, in any case. The name is kept as typed,
/// since every name offered is one `type =` accepts.
fn find(answer: &str) -> Option<Choice> {
    let ty = answer.trim().to_ascii_lowercase();
    let product = products().find(|product| product.name == ty || product.aliases.contains(&ty.as_str()))?;
    Some(Choice { ty, product })
}

/// Why a typed name was not taken, with the names it may have been meant
/// as: those that start with it.
fn unknown(answer: &str) -> String {
    let typed = answer.trim().to_ascii_lowercase();
    let close: Vec<&str> = config::type_names()
        .iter()
        .copied()
        .filter(|name| typed.len() > 1 && name.starts_with(&typed))
        .collect();
    match close.as_slice() {
        [] => format!("no database is called `{typed}`; choose a number, or type a name from `gridpnt config --help`"),
        [one] => format!("no database is called `{typed}`; did you mean {one}?"),
        [first @ .., last] => format!(
            "no database is called `{typed}`; did you mean {} or {last}?",
            first.join(", ")
        ),
    }
}

/// One line of the menu, or a note under a question.
fn say(out: &mut dyn Write, line: &str) -> Result<(), String> {
    writeln!(out, "{line}").map_err(|e| e.to_string())
}

/// Ask which database: a name, or a kind and then one of its products.
pub(super) fn ask(input: &mut dyn BufRead, out: &mut dyn Write) -> Result<Choice, String> {
    let kinds = FAMILIES.len();
    loop {
        say(
            out,
            "\nWhich database? Type its name, such as postgres, or choose a kind:",
        )?;
        for (n, family) in FAMILIES.iter().enumerate() {
            let more = if family.products.len() > family.examples.len() {
                ", ..."
            } else {
                ""
            };
            let examples = family.examples.join(", ");
            say(out, &format!("  {:>2}) {:<30} {examples}{more}", n + 1, family.name))?;
        }
        let family = loop {
            let answer = prompt_required(input, out, &format!("Database name or kind (1-{kinds})"))?;
            match answer.parse::<usize>() {
                Ok(n) if (1..=kinds).contains(&n) => break &FAMILIES[n - 1],
                Ok(_) => say(
                    out,
                    &format!("  choose a kind from 1 to {kinds}, or type a database's name"),
                )?,
                Err(_) => match find(&answer) {
                    Some(choice) => return Ok(choice),
                    None => say(out, &format!("  {}", unknown(&answer)))?,
                },
            }
        };
        if let Some(choice) = ask_in(family, input, out)? {
            return Ok(choice);
        }
    }
}

/// Ask for one of `family`'s products, or any database by name. `None`
/// means the answer was empty: go back to the kinds.
fn ask_in(family: &Family, input: &mut dyn BufRead, out: &mut dyn Write) -> Result<Option<Choice>, String> {
    say(out, &format!("\n{}:", family.name))?;
    for (n, product) in family.products.iter().enumerate() {
        say(out, &format!("  {:>2}) {:<15} {}", n + 1, product.name, product.about))?;
    }
    let count = family.products.len();
    loop {
        let question = format!("Database (1-{count} or its name; Enter to go back)");
        let Some(answer) = prompt_optional(input, out, &question)? else {
            return Ok(None);
        };
        match answer.parse::<usize>() {
            Ok(n) if (1..=count).contains(&n) => {
                let product = &family.products[n - 1];
                let ty = product.name.to_string();
                return Ok(Some(Choice { ty, product }));
            }
            Ok(_) => say(out, &format!("  choose 1 to {count}, or type a database's name"))?,
            Err(_) => match find(&answer) {
                Some(choice) => return Ok(Some(choice)),
                None => say(out, &format!("  {}", unknown(&answer)))?,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::Cursor;

    use super::*;

    fn choose(answers: &str) -> (Result<Choice, String>, String) {
        let mut out = Vec::new();
        let choice = ask(&mut Cursor::new(answers.as_bytes()), &mut out);
        (choice, String::from_utf8(out).unwrap())
    }

    #[test]
    fn every_type_name_is_offered_once() {
        let mut offered: BTreeMap<&str, usize> = BTreeMap::new();
        for product in products() {
            for name in std::iter::once(&product.name).chain(product.aliases) {
                *offered.entry(name).or_default() += 1;
            }
        }
        let twice: Vec<&str> = offered.iter().filter(|(_, n)| **n > 1).map(|(name, _)| *name).collect();
        assert!(twice.is_empty(), "offered more than once: {twice:?}");
        let accepted: Vec<&str> = {
            let mut names = config::type_names().to_vec();
            names.sort_unstable();
            names
        };
        assert_eq!(offered.keys().copied().collect::<Vec<_>>(), accepted);
    }

    #[test]
    fn every_type_name_typed_is_saved_as_typed() {
        for name in config::type_names() {
            let (choice, out) = choose(&format!("{}\n", name.to_uppercase()));
            let choice = choice.unwrap_or_else(|e| panic!("{name}: {e}\n{out}"));
            assert_eq!(choice.ty, *name);
            assert!(
                choice.product.name == *name || choice.product.aliases.contains(name),
                "{name}"
            );
        }
    }

    #[test]
    fn a_kind_then_a_number_saves_the_products_own_name() {
        // Presto is its own product, so it keeps Presto's headers.
        let (choice, out) = choose("2\n15\n");
        assert_eq!(choice.unwrap().ty, "presto", "{out}");
        assert!(out.contains("2) Warehouses and query engines"), "{out}");
        assert!(out.contains("15) presto"), "{out}");
        let (choice, _) = choose("8\n7\n");
        assert_eq!(choice.unwrap().ty, "neptune-sparql");
        // A name works at the second question too, from any kind.
        let (choice, _) = choose("1\nkeydb\n");
        assert_eq!(choice.unwrap().ty, "keydb");
    }

    #[test]
    fn an_empty_answer_goes_back_and_wrong_answers_ask_again() {
        let (choice, out) = choose("1\n\n99\npost\ncockroach-db\n6\n0\n5\n");
        assert_eq!(choice.unwrap().ty, "garnet", "{out}");
        assert!(out.contains("choose a kind from 1 to 13"), "{out}");
        assert!(out.contains("did you mean postgres or postgresql?"), "{out}");
        assert!(out.contains("no database is called `cockroach-db`"), "{out}");
        assert!(out.contains("choose 1 to 9"), "{out}");
        // The input running out is an error, not a loop.
        let (choice, _) = choose("nosuchdb\n");
        assert!(choice.is_err());
    }

    #[test]
    fn each_kinds_examples_are_its_own_products() {
        for family in FAMILIES {
            for example in family.examples {
                assert!(
                    family.products.iter().any(|p| p.name == *example),
                    "{}: {example}",
                    family.name
                );
            }
            let names: Vec<&str> = family.products.iter().map(|p| p.name).collect();
            let mut sorted = names.clone();
            sorted.sort_unstable();
            assert_eq!(names, sorted, "{} is not in name order", family.name);
        }
    }
}
