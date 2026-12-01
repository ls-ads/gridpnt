# Databases

Every database gridpnt can open, grouped by kind. Each name links to its
page: how to connect, every way to sign in, the settings, and what you can
query.

- **Query language**: what you type at the `:` prompt, with the SQL dialect
  when it is not the database's own.
- **Sign-in**: the ways gridpnt can sign in, most common first. gridpnt
  never stores the secret; see [Credentials](../connections.md#credentials).
- **Read-only on the server**: *Yes* means the server itself refuses
  writes on the path gridpnt uses: either gridpnt turns on the database's
  read-only mode (a read-only transaction, session or file open), or it
  calls only endpoints that cannot write. *Read-only role* means it is safe
  once you give gridpnt a user, role or key that can only read; gridpnt's
  own check still applies. *No* means gridpnt's
  [read-only check](../safety.md#the-read-only-check) is the only barrier.
- **Write mode**: whether [`write = on`](../connections.md#write-mode) can
  turn on confirmed writes for the connection.

This page is generated from [databases.json](../databases.json) by
`GRIDPNT_BLESS_DOCS=1 cargo test --test docs`. Edit that file, not this
one.

## Relational databases

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [AlloyDB](alloydb.md) | SQL (PostgreSQL) | password, Google Cloud | Yes | Yes |
| [Amazon Aurora DSQL](aurora-dsql.md) | SQL (PostgreSQL) | AWS IAM | Yes | Yes |
| [Azure SQL Database and Managed Instance](azure-sql.md) | SQL (T-SQL) | Entra ID, password | Read-only role | Yes |
| [CockroachDB](cockroachdb.md) | SQL (PostgreSQL) | password, certificate, none | Yes | Yes |
| [Dolt](dolt.md) | SQL (MySQL) | password, none | Read-only role | Yes |
| [Firebird](firebird.md) | SQL | password | Yes | No |
| [Google Cloud Spanner](spanner.md) | SQL (GoogleSQL or PostgreSQL) | Google Cloud, service account, token | Yes | No |
| [IBM Db2](db2.md) | SQL | password, token | Read-only role | Yes |
| [MariaDB](mariadb.md) | SQL (MySQL) | password, certificate, AWS IAM, none | Yes | Yes |
| [Microsoft SQL Server](sqlserver.md) | SQL (T-SQL) | password, Windows login, Kerberos, Entra ID | Read-only role | Yes |
| [MySQL](mysql.md) | SQL | password, certificate, AWS IAM, Entra ID, Google Cloud, none | Yes | Yes |
| [Neon](neon.md) | SQL (PostgreSQL) | password | Yes | Yes |
| [OceanBase](oceanbase.md) | SQL (MySQL) | password | Read-only role | Yes |
| [Oracle Database](oracle.md) | SQL | password, token | Yes | Yes |
| [PlanetScale](planetscale.md) | SQL (MySQL) | password | Read-only role | Yes |
| [PostgreSQL](postgresql.md) | SQL | password, certificate, AWS IAM, Entra ID, Google Cloud, Windows login, none | Yes | Yes |
| [SAP HANA](hana.md) | SQL | password, token | Yes | Yes |
| [SingleStore](singlestore.md) | SQL (MySQL) | password | Read-only role | Yes |
| [Supabase](supabase.md) | SQL (PostgreSQL) | password | Yes | Yes |
| [TiDB](tidb.md) | SQL (MySQL) | password, certificate | Read-only role | Yes |
| [Vitess](vitess.md) | SQL (MySQL) | password, none | Read-only role | Yes |
| [YugabyteDB](yugabytedb.md) | SQL (PostgreSQL), CQL | password, certificate, none | Yes | Yes |

## Warehouses and query engines

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [Amazon Athena](athena.md) | SQL (Trino) | AWS IAM | Read-only role | Yes |
| [Amazon Redshift](redshift.md) | SQL (PostgreSQL) | AWS IAM, password | Read-only role | Yes |
| [Apache Doris](doris.md) | SQL (MySQL) | password, none | Read-only role | Yes |
| [Apache Druid](druid.md) | SQL | password, token, none | Yes | No |
| [Apache Hive](hive.md) | SQL (HiveQL) | password, none | Read-only role | No |
| [Apache Impala](impala.md) | SQL | password, none | Read-only role | No |
| [Apache Pinot](pinot.md) | SQL | password, token, none | Yes | No |
| [Apache Spark Thrift Server](spark.md) | SQL (Spark SQL) | password, none | Read-only role | No |
| [Azure Data Explorer (Kusto) and Fabric Eventhouse](kusto.md) | KQL | Entra ID, token | Yes | No |
| [Azure Synapse Analytics](synapse.md) | SQL (T-SQL) | Entra ID, password | Read-only role | Yes |
| [ClickHouse](clickhouse.md) | SQL | password, none | Yes | Yes |
| [Databricks](databricks.md) | SQL | token, CLI login, OAuth, Entra ID | Read-only role | Yes |
| [Google BigQuery](bigquery.md) | SQL (GoogleSQL) | Google Cloud, service account, token | Read-only role | Yes |
| [Greenplum](greenplum.md) | SQL (PostgreSQL) | password, certificate, Windows login | Yes | Yes |
| [Materialize](materialize.md) | SQL (PostgreSQL) | password, none | Yes | Yes |
| [Microsoft Fabric (SQL endpoints and warehouses)](fabric.md) | SQL (T-SQL) | Entra ID | Read-only role | Yes |
| [MotherDuck](motherduck.md) | SQL (DuckDB) | token | Yes | No |
| [Presto](presto.md) | SQL | password, token, none | Read-only role | Yes |
| [RisingWave](risingwave.md) | SQL (PostgreSQL) | password, none | Yes | Yes |
| [Snowflake](snowflake.md) | SQL | token, key pair, OAuth, Entra ID | Read-only role | Yes |
| [StarRocks](starrocks.md) | SQL (MySQL) | password, none | Read-only role | Yes |
| [Teradata](teradata.md) | SQL | password, token | Read-only role | Yes |
| [Trino and Starburst](trino.md) | SQL | password, token, none | Read-only role | Yes |

## Lakehouses

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [Apache Iceberg REST catalogs](iceberg.md) | SQL (DuckDB) | OAuth, token, AWS IAM, Entra ID, none | Yes | No |
| [Delta Lake and Iceberg table directories](delta-lake.md) | SQL (DuckDB) | none | Yes | No |
| [Delta Sharing](delta-sharing.md) | SQL (DuckDB) | token | Yes | No |
| [Dremio](dremio.md) | SQL | token, password | Read-only role | No |
| [DuckLake](ducklake.md) | SQL (DuckDB) | none, password, AWS IAM, Entra ID | Yes | No |

## Embedded databases and files

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [Cloudflare D1](d1.md) | SQL (SQLite) | token | Read-only role | No |
| [DuckDB](duckdb.md) | SQL | none | Yes | No |
| [Files: Parquet, CSV, TSV, JSON, Avro, Excel and geospatial files](files.md) | SQL (DuckDB) | none, Entra ID, SAS | Yes | No |
| [libSQL and Turso](libsql.md) | SQL (SQLite) | token, none | Yes | Yes |
| [Microsoft Access](access.md) | SQL (SQLite) | none | Yes | No |
| [rqlite](rqlite.md) | SQL (SQLite) | password, none | Yes | No |
| [SQLite](sqlite.md) | SQL | none | Yes | Yes |

## Document stores

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [Amazon DocumentDB](documentdb.md) | MQL | password | Read-only role | No |
| [Apache CouchDB](couchdb.md) | Mango | password, token, none | Yes | No |
| [Azure Cosmos DB](cosmosdb.md) | SQL | API key, Entra ID | Yes | No |
| [Couchbase](couchbase.md) | SQL++ | password, token, none | Yes | No |
| [FerretDB](ferretdb.md) | MQL | password, none | Read-only role | No |
| [Firebase Realtime Database](firebase-rtdb.md) | JSON query | Google Cloud, service account, token | Yes | No |
| [Google Cloud Firestore](firestore.md) | JSON query | Google Cloud, service account, token | Yes | No |
| [MongoDB](mongodb.md) | MQL | password, none | Read-only role | No |
| [SurrealDB](surrealdb.md) | SurrealQL | password, token, none | Read-only role | No |

## Key-value stores

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [Amazon DynamoDB](dynamodb.md) | PartiQL | AWS IAM | Read-only role | No |
| [Apache Kvrocks](kvrocks.md) | Redis commands | password, none | No | No |
| [Azure Table Storage](azure-table.md) | JSON query | Entra ID, SAS, token | Yes | No |
| [Dragonfly](dragonfly.md) | Redis commands | password, none | Read-only role | No |
| [etcd](etcd.md) | JSON query | password, none | Yes | No |
| [KeyDB](keydb.md) | Redis commands | password, none | Read-only role | No |
| [Microsoft Garnet](garnet.md) | Redis commands | password, none | Read-only role | No |
| [Redis](redis.md) | Redis commands | password, AWS IAM, Google Cloud, Entra ID, none | Read-only role | No |
| [Valkey](valkey.md) | Redis commands | password, AWS IAM, Google Cloud, none | Read-only role | No |

## Wide-column stores

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [Apache Cassandra](cassandra.md) | CQL | password, none | Read-only role | No |
| [ScyllaDB](scylladb.md) | CQL | password, none | Read-only role | No |

## Graph databases

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [AllegroGraph](allegrograph.md) | SPARQL | password, none, token | Read-only role | No |
| [Amazon Neptune](neptune.md) | openCypher, SPARQL | AWS IAM, none | Read-only role | No |
| [Apache Jena Fuseki](fuseki.md) | SPARQL | none, password, token | Read-only role | No |
| [ArangoDB](arangodb.md) | AQL | password, token, none | Read-only role | No |
| [FalkorDB](falkordb.md) | Cypher | password, none | Read-only role | No |
| [Neo4j](neo4j.md) | Cypher | password, token, none | Yes | No |
| [Ontotext GraphDB](graphdb.md) | SPARQL | password, token, none | Read-only role | No |
| [OpenLink Virtuoso](virtuoso.md) | SPARQL | none, password, token | Read-only role | No |
| [Oxigraph](oxigraph.md) | SPARQL | none, password, token | Read-only role | No |
| [QLever](qlever.md) | SPARQL | none, password, token | Read-only role | No |
| [SPARQL 1.1 endpoints](sparql.md) | SPARQL | none, password, token, AWS IAM | Read-only role | No |
| [Stardog](stardog.md) | SPARQL | password, token, none | Read-only role | No |

## Search engines

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [Apache Solr](solr.md) | JSON query, SQL | password, token, none | Yes | No |
| [Elasticsearch](elasticsearch.md) | ES\|QL | API key, password, token, none | Yes | No |
| [Meilisearch](meilisearch.md) | JSON query | API key, none | Yes | No |
| [OpenSearch](opensearch.md) | SQL | password, AWS IAM, token, API key, none | Read-only role | No |
| [ParadeDB](paradedb.md) | SQL (PostgreSQL) | password, certificate, none | Yes | Yes |

## Time series

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [CrateDB](cratedb.md) | SQL (PostgreSQL) | password, certificate, none | Read-only role | Yes |
| [InfluxDB](influxdb.md) | InfluxQL, SQL | token, password, none | Read-only role | No |
| [Prometheus](prometheus.md) | PromQL | none, token, password, AWS IAM, Google Cloud, service account, Entra ID | Yes | No |
| [QuestDB](questdb.md) | SQL | password, token, none | Read-only role | No |
| [TDengine](tdengine.md) | SQL | password | Read-only role | No |
| [TimescaleDB](timescaledb.md) | SQL (PostgreSQL) | password, certificate, none | Yes | Yes |
| [VictoriaMetrics](victoriametrics.md) | PromQL | none, token, password | Yes | No |

## Logs

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [Amazon CloudWatch Logs Insights](cloudwatch-logs.md) | Logs Insights | AWS IAM | Yes | No |
| [Azure Application Insights](application-insights.md) | KQL | Entra ID, token | Yes | No |
| [Azure Monitor Logs (Log Analytics)](azure-monitor.md) | KQL | Entra ID, token | Yes | No |
| [Grafana Loki](loki.md) | LogQL | none, password, token | Yes | No |
| [Splunk](splunk.md) | SPL | token, password | Read-only role | No |
| [VictoriaLogs](victorialogs.md) | LogsQL | none, password, token | Yes | No |

## Vector databases

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [Chroma](chroma.md) | JSON query | token, none | No | No |
| [Milvus](milvus.md) | JSON query | password, API key, none | Read-only role | No |
| [Pinecone](pinecone.md) | JSON query | API key | Read-only role | No |
| [Qdrant](qdrant.md) | JSON query | API key, none | Read-only role | No |
| [Weaviate](weaviate.md) | JSON query | API key, none | Read-only role | No |
| [Zilliz Cloud](zilliz.md) | JSON query | API key, password | Read-only role | No |

## Spreadsheets and services

| Database | Query language | Sign-in | Read-only on the server | Write mode |
|---|---|---|---|---|
| [Excel Online](excel-online.md) | A1 ranges | Entra ID, token | Read-only role | No |
| [Google Sheets](google-sheets.md) | A1 ranges | service account, Google Cloud, token | Read-only role | No |
| [Microsoft Dataverse](dataverse.md) | SQL (T-SQL) | Entra ID | Yes | No |
| [Salesforce](salesforce.md) | SOQL | CLI login, token | Read-only role | No |
