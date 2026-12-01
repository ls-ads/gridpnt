# gridpnt

A terminal-native database tool. Keyboard only. One binary.

Early development. Today it opens **SQLite** and **DuckDB / MotherDuck**
databases (plus local or remote `https://`/`s3://`/`az://` Parquet, CSV, TSV,
JSON and Avro files, and geospatial files), the lakehouse catalogs **DuckLake**,
**Apache Iceberg REST** (Polaris, Lakekeeper, Unity Catalog, AWS Glue, S3
Tables and others) and **Delta Sharing** shares, **Databricks**, **Snowflake**, **ClickHouse**, **Google BigQuery**,
**Trino / Presto**, **Amazon Athena**, **Amazon Redshift** (Data API & wire),
**libSQL / Turso**, **Oracle Database**, **IBM Db2**, **SAP HANA**, **PostgreSQL** (including CockroachDB, TimescaleDB,
Supabase, Neon, AlloyDB, Greenplum, Materialize, RisingWave, CrateDB, Amazon
RDS and Aurora, Aurora DSQL, and Cloud SQL), **SQL Server** (including Azure
SQL, Microsoft Fabric, Synapse, and Microsoft Dataverse), **Firebird** (3, 4
and 5), **Microsoft Access** files, **MySQL / MariaDB** (including TiDB,
StarRocks, Apache Doris, SingleStore, PlanetScale, Vitess, Dolt, and
OceanBase), **Elasticsearch**,
**OpenSearch** (including Amazon OpenSearch Service), **Apache Solr**, **Apache Cassandra**,
**ScyllaDB**, **Neo4j** (including Aura), **Redis**, **Valkey** (and
Dragonfly, Garnet and Kvrocks), **MongoDB** (and FerretDB),
**Amazon DynamoDB**, **Azure Cosmos DB** for NoSQL, **Azure Data Explorer**
(Kusto, including Fabric Eventhouse), **Google Sheets**, **Excel Online**
(OneDrive and SharePoint workbooks), **Salesforce** (SOQL), the **Firebase
Realtime Database**, **Azure Monitor Logs** (Log Analytics,
Microsoft Sentinel and Application Insights), **Google Cloud Spanner**, **Firestore**,
**Cloudflare D1**, **Apache Druid**, **Apache Pinot**, **Dremio** (Software and
Cloud), **Apache Hive**, **Spark Thrift Server**, **Apache Impala**,
**Teradata Vantage**, **InfluxDB** (1.x, 2.x and 3), **QuestDB**,
**Prometheus** (including Grafana Mimir and the managed services of AWS,
Google Cloud and Azure), **VictoriaMetrics**, **Grafana Loki**,
**VictoriaLogs**, **Amazon CloudWatch Logs Insights**, **Splunk** (Enterprise
and Cloud), **Couchbase**, **SurrealDB**,
**ArangoDB**, **Apache CouchDB**, **etcd**, **Azure Table Storage**,
**TDengine**, **rqlite**, **Meilisearch**, **Amazon Neptune**, SPARQL endpoints
(**Jena Fuseki**, **GraphDB**, **Stardog**, **Virtuoso**, **AllegroGraph**,
**QLever**, **Oxigraph** and Neptune's), **YugabyteDB** (YSQL
and YCQL), **Amazon DocumentDB**, and the vector databases **Qdrant**,
**Weaviate**, **Chroma**, **Milvus** (and Zilliz Cloud), and **Pinecone**.
Every connection is read-only by default, with optional guarded write mode
per connection.

![gridpnt demo](docs/demo.gif)

## Install

Download a pre-built single binary from [GitHub Releases](https://github.com/ls-ads/gridpnt/releases)
(Linux, macOS, and Windows on x86-64 and arm64) and place `gridpnt` (or
`gridpnt.exe`) on your `PATH`.

Verify a downloaded archive with `SHA256SUMS.txt` or GitHub build provenance:

```sh
sha256sum -c SHA256SUMS.txt --ignore-missing
gh attestation verify gridpnt-*.tar.gz --repo ls-ads/gridpnt
```

Or build from source (requires Rust and a C compiler for bundled SQLite):

```sh
cargo build --release --locked
./target/release/gridpnt some.db      # a SQLite file
./target/release/gridpnt work         # a connection you defined
```

### DuckDB and data files

Install the DuckDB command-line program **1.2.0 or newer** (older releases do
not allow disabling file read/write functions) and put `duckdb` on your `PATH`.
You can open a DuckDB database directly, regardless of its filename, or query a
single Parquet, CSV, TSV, JSON, JSONL, NDJSON or Avro file, a geospatial file
(GeoJSON, FlatGeobuf, GeoPackage or a shapefile), an Excel workbook (`.xlsx`),
or a Delta Lake or Apache Iceberg table directory. Extensions are
case-insensitive.

```sh
gridpnt analytics.duckdb
gridpnt daily-sales.parquet
gridpnt md:sample_data                     # MotherDuck (uses MOTHERDUCK_TOKEN)
gridpnt s3://bucket/path/sales.parquet     # remote file (requires pre-installed httpfs)
gridpnt budget.xlsx                        # one view per sheet (requires pre-installed excel)
gridpnt lake/orders                        # a Delta Lake or Iceberg table (delta / iceberg)
gridpnt events.avro                        # an Avro file (requires pre-installed avro)
gridpnt cities.gpkg                        # one view per layer (requires pre-installed spatial)
gridpnt az://data/people.parquet           # Azure storage (requires pre-installed azure)
gridpnt mcp events.jsonl
gridpnt lsp orders.csv
```

A data file appears as a view named after its file stem. For example,
`SELECT * FROM "daily-sales"` reads `daily-sales.parquet`. Each sheet of a
workbook is a view named after the sheet (`SELECT * FROM "Q1 budget"`), and
a Delta Lake or Iceberg table is a view named after its directory; these need
the official `excel`, `delta` or `iceberg` extension installed first (Iceberg
also needs `avro`, which it uses to read its manifests), and DuckDB may then
read only that workbook or table directory. Avro files need `avro`. Geospatial
files need `spatial` and read through `ST_Read`, geometries shown as WKT text:
a GeoPackage's layers are views of their own, and a shapefile is read with its
sidecar files (`.shx`, `.dbf`, `.prj`, `.cpg`), which are allowed one by one,
never their whole directory. Azure storage (`az://`, `abfss://`) needs `azure`
and signs in with `AZURE_STORAGE_CONNECTION_STRING`, or else Azure's own
credential chain (environment, managed identity, `az login`) for the account
in the URL or in `AZURE_STORAGE_ACCOUNT`. Use a literal
path without DuckDB glob characters (`*`, `?`, `[`). For remote URLs
(`https://`, `s3://`, `gs://`, `r2://`, `hf://`) and MotherDuck (`md:` /
`motherduck:`), install the official `httpfs` or `motherduck` DuckDB extension
first (`INSTALL httpfs` / `INSTALL motherduck`) — gridpnt never auto-installs
extensions, restricts `allowed_paths` to the exact remote URL before enabling
`.safe_mode`, and refuses embedded tokens (`MOTHERDUCK_TOKEN` comes from the
environment). Each operation starts a fresh CLI process in a private temporary
directory (`0700` on Unix) and releases the file when it finishes. `Ctrl-c`, a
timeout, quitting, or closing the terminal stops the process tree. On DuckDB
2.0+, each process also carries DuckDB's own execution time limit.

DuckDB opens database files read-only, turns off external access, extension
loading, and persistent secrets, locks configuration, and runs every user query
through DuckDB's `system.main.query(...)` read-only wrapper so DuckDB itself
enforces single-`SELECT` execution. Two caveats come with that wrapper and
legacy CLI versions:

- Dynamic `PIVOT` without an explicit `IN (...)` value list is not supported;
  specify the pivot values with `IN (...)`.
- On DuckDB releases older than 1.5.0, CSV output truncates string values at
  embedded NUL (`\0`) bytes.

DuckDB connections reject `write = on`.

## Connections

Use `gridpnt config` to add, inspect, edit, or validate connections without
hand-editing INI files:

```sh
gridpnt config add                  # interactive wizard (auto-detects ~/.databrickscfg and ~/.snowflake profiles)
gridpnt config add sf_free --type snowflake --profile sf_free
gridpnt config list                 # list configured connections
gridpnt config show sf_free         # print one connection block
gridpnt config check                # validate connections.ini and colors.ini
gridpnt config edit                 # open connections.ini in $VISUAL / $EDITOR and validate on save
gridpnt config remove sf_free       # remove a connection
gridpnt config path                 # print path to connections.ini
```

Connections live in `~/.config/gridpnt/connections.ini`
(`%APPDATA%\gridpnt\connections.ini` on Windows):

```ini
[work]
type = databricks
profile = DEFAULT              ; a profile in ~/.databrickscfg, or: host = adb-123.azuredatabricks.net
warehouse = 1234567890abcdef   ; SQL warehouse id
env = prod                     ; shown in the status line
pin = main.sales, main.finance ; the only parts of the catalog to list

[scratch]
type = sqlite
path = /home/me/scratch.db

[sales]
type = duckdb
path = /home/me/data/daily-sales.parquet  ; also accepts a DuckDB database

[sf_prod]
type = snowflake
account = myorg-prod           ; or `profile = prod` in ~/.snowflake/connections.toml
user = analyst_ro              ; required for `auth = keypair`
warehouse = COMPUTE_WH         ; optional; catalog browsing never wakes a warehouse
role = ANALYST_RO              ; optional; use a least-privilege read-only role
; auth = auto | pat | keypair | oauth | azure
; private_key_file = ~/.snowflake/prod.p8 ; PKCS#8 PEM for native RS256 KEYPAIR_JWT
; oauth_resource = api://snowflake-app/session:role:ANALYST ; for `auth = azure`
pin = ANALYTICS.SALES          ; optional DATABASE or DATABASE.SCHEMA pins
env = prod

[ch_prod]
type = clickhouse
host = https://xyz.clickhouse.cloud:8443 ; or 127.0.0.1 for local HTTP
user = analyst                 ; password via CLICKHOUSE_PASSWORD or CLICKHOUSE_API_KEY
database = analytics
pin = analytics.events

[bq_prod]
type = bigquery
project = my-gcp-project       ; optional if in credentials_file or GOOGLE_CLOUD_PROJECT
location = US                  ; optional; auth via gcloud ADC or credentials_file
max_bytes_billed = 10737418240 ; optional hard safety cap (10 GiB)
pin = analytics

[trino_prod]
type = trino                   ; use `type = presto` for X-Presto-* headers
host = https://trino.internal:8443
user = analyst                 ; auth via TRINO_PASSWORD or TRINO_TOKEN
catalog = iceberg
schema = sales

[athena_prod]
type = athena
region = us-east-1             ; auth via ~/.aws/credentials, AWS_* env, or `aws sso login`
profile = analytics            ; optional AWS profile
workgroup = primary            ; optional; controls S3 output & scan cutoff
output_location = s3://my-bucket/athena/
catalog = AwsDataCatalog
database = sales

[turso_prod]
type = libsql                  ; or `turso`; auth via TURSO_AUTH_TOKEN or LIBSQL_AUTH_TOKEN
host = libsql://mydb-org.turso.io
pin = users, orders

[redshift_prod]
type = redshift                ; Amazon Redshift Data API (HTTPS AWS SigV4, Serverless or Provisioned)
database = analytics
workgroup = prod-wg            ; Serverless workgroup (or `cluster = ...` + `db_user` / `secret_arn`)
region = us-east-1             ; auth via ~/.aws/credentials, AWS_* env, or `aws sso login`
pin = public, sales

[oracle_reports]
type = oracle
host = https://ords.example.com
schema = reports
user = report_reader
pin = REPORTS.SALES

[db2_reports]
type = db2
host = https://rest.example.com:50050
db_host = db.example.com
db_port = 50001
database = SAMPLE
user = report_reader
pin = REPORTS

[hana_reports]
type = hana                    ; saphana is also accepted
userstore_key = REPORTING      ; name of an existing hdbuserstore entry
pin = REPORTS

[logs]
type = elasticsearch           ; ES|QL, Elasticsearch 8.11 or newer
host = https://search.example.com ; port 9200 for a bare host name
user = reader                  ; for ELASTIC_PASSWORD; or export ELASTIC_API_KEY / ELASTIC_TOKEN
pin = logs-*, orders           ; optional index, alias or data stream names (patterns allowed)

[aws_search]
type = opensearch              ; OpenSearch SQL
host = https://search-mydomain.eu-west-1.es.amazonaws.com
auth = aws                     ; SigV4 from ~/.aws or the environment; or OPENSEARCH_PASSWORD / OPENSEARCH_TOKEN
; service = aoss               ; for OpenSearch Serverless (default `es`)
; region = eu-west-1

[shop]
type = cassandra               ; or `scylladb`, or `ycql` (YugabyteDB); CQL native protocol, port 9042
host = 10.0.0.5
user = reader                  ; password from CASSANDRA_PASSWORD (SCYLLA_PASSWORD, YCQL_PASSWORD)
keyspace = shop                ; optional: unqualified table names resolve here
pin = shop, sales.orders       ; optional keyspace or keyspace.table pins

[graph]
type = neo4j                   ; Cypher over HTTP(S): Neo4j 4.4+ and Aura
host = localhost               ; or https://<id>.databases.neo4j.io for Aura
user = reader                  ; password from NEO4J_PASSWORD, or a bearer token in NEO4J_TOKEN
database = neo4j               ; optional (default neo4j)
pin = Person, KNOWS            ; optional label or relationship type pins

[cache]
type = redis                   ; or valkey, dragonfly, garnet, kvrocks (port 6666); FalkorDB is `redis`
host = rediss://cache.example.com
port = 6379
user = reader                  ; ACL user
database = 0
pin = user:*, order:*          ; optional SCAN MATCH patterns
; auth = elasticache           ; or memorydb, google, azure: log in with a cloud token over TLS
; cache_name = my-group        ; the ElastiCache or MemoryDB cache the IAM token is for

[documents]
type = mongodb                 ; or `documentdb` (Amazon DocumentDB: TLS unless sslmode = disable)
host = mongo-a.example.com:27017, mongo-b.example.com:27017
user = reader                  ; export MONGODB_PASSWORD
auth_source = admin
database = shop
replica_set = rs0              ; optional
pin = shop.people, archive     ; optional databases or collections

[orders]
type = dynamodb                ; PartiQL over HTTPS, AWS SigV4
region = eu-west-1             ; or AWS_REGION / ~/.aws/config
profile = reader               ; optional; credentials from the AWS environment, ~/.aws, SSO
pin = orders, customers        ; optional table names
; host = http://127.0.0.1:8000 for DynamoDB Local

[docs]
type = cosmos                  ; Azure Cosmos DB for NoSQL (SQL over HTTPS)
host = https://myaccount.documents.azure.com:443/
database = shop                ; optional
container = people             ; queries without a `-- container:` line run here
; key from COSMOS_KEY (use a read-only key), or `az login` (sent only over HTTPS)

[telemetry]
type = kusto                   ; or adx / eventhouse; KQL over HTTPS
host = https://mycluster.westeurope.kusto.windows.net
database = Telemetry           ; queries run here
; token from `az login`, or KUSTO_TOKEN; http://localhost:8080 for the emulator

[lake]
type = ducklake                ; read through DuckDB (pre-installed ducklake)
catalog = /data/lake/shop.ducklake   ; or sqlite:<file>, or postgres:<connection>
; data_path = s3://bucket/lake/      ; where the files are, if not beside the catalog

[ice]
type = iceberg                 ; an Iceberg REST catalog, read through DuckDB
uri = https://catalog.example.com/api/catalog
warehouse = analytics
client_id = reader             ; OAuth2; the secret from ICEBERG_CLIENT_SECRET
storage = s3://bucket/warehouse/     ; where table files are; nothing else is read
namespace = sales              ; optional: for table names without one

[shared]
type = deltasharing            ; a Delta Sharing share, its files read through DuckDB
profile = ~/.delta-sharing/sales.share   ; the provider's profile file
share = sales

[budget]
type = sheets                  ; Google Sheets, read as A1 ranges
spreadsheet = 1AbC...xyz       ; the spreadsheet's ID; token from the Google credential chain

[crm]
type = salesforce              ; SOQL over the REST API
org = my-org                   ; an `sf` CLI alias; or SF_ACCESS_TOKEN with instance_url

[fb]
type = firebird                ; Firebird 3, 4 and 5 over its own wire protocol (port 3050)
host = db.example.com
database = employee            ; an alias or a path on the server
user = READER                  ; or ISC_USER; password from ISC_PASSWORD or FIREBIRD_PASSWORD

[keys]
type = etcd                    ; key ranges through etcd's JSON gateway (port 2379)
host = 127.0.0.1
user = reader                  ; optional: password from ETCD_PASSWORD
pin = /app/                    ; prefixes to list (needed when the user may not list every key)

[tables]
type = azuretable              ; Azure Table Storage or the Cosmos DB Table API
account = mystorage            ; or host = http://127.0.0.1:10002/devstoreaccount1 (Azurite)
; AZURE_TABLE_SAS, AZURE_TABLE_TOKEN, or `az login`

[search-index]
type = meilisearch             ; search requests over HTTP(S), port 7700
host = https://search.example.com
index = movies                 ; for searches that name none; key from MEILISEARCH_API_KEY

[kg]
type = fuseki                  ; or graphdb, stardog, virtuoso, allegrograph, qlever,
                               ; oxigraph, neptune-sparql, or sparql with `endpoint`
host = localhost               ; the preset's port and path are added
dataset = people               ; GraphDB, AllegroGraph: repository; Stardog: database
; token from SPARQL_TOKEN, or `user` with SPARQL_PASSWORD

[siem]
type = splunk                  ; SPL search jobs over the REST API (port 8089, HTTPS)
host = splunk.example.com      ; or https://<stack>.splunkcloud.com:8089
trust_server_certificate = on  ; for splunkd's default self-signed certificate
; token from SPLUNK_TOKEN, or `user` with SPLUNK_PASSWORD

[search]
type = solr                    ; JSON queries over HTTP(S), port 8983; SQL on SolrCloud
host = https://solr.example.com ; `/solr` is added when the URL has no path
collection = products          ; optional: for JSON queries that name none
; token from SOLR_TOKEN, or `user` with SOLR_PASSWORD

[loki]
type = loki                    ; LogQL over HTTP(S), port 3100 (victorialogs: LogsQL, port 9428)
host = https://loki.example.com
; tenant = team-a              ; sent as X-Scope-OrgID (VictoriaLogs: account[:project])
; token from LOKI_TOKEN, or `user` with LOKI_PASSWORD

[cloudwatch]
type = cloudwatchlogs          ; Logs Insights over HTTPS, signed with AWS SigV4
region = eu-west-1             ; or AWS_REGION / ~/.aws/config
log_groups = /aws/lambda/api   ; or a first line `-- log groups: a, b` in the query

[logs]
type = azuremonitor            ; or loganalytics / sentinel / appinsights; KQL over the Logs API
workspace = 00000000-0000-0000-0000-000000000000   ; or app = <Application Insights app ID>
; timespan = P1D               ; optional ISO 8601 time span every query covers
; token from `az login`, or AZURE_MONITOR_TOKEN

[ledger]
type = spanner                 ; Google Cloud Spanner (GoogleSQL or PostgreSQL dialect)
project = my-project           ; optional when the credentials name it
instance = main
database = ledger
; credentials: GOOGLE_APPLICATION_CREDENTIALS, credentials_file, or gcloud
; host = localhost:9020 (or SPANNER_EMULATOR_HOST) for the emulator

[app]
type = firestore               ; Google Cloud Firestore
project = my-project
pin = users, orders            ; optional collection ids

[edge]
type = d1                      ; Cloudflare D1; token from CLOUDFLARE_API_TOKEN
account_id = 0123456789abcdef0123456789abcdef
database_id = 01234567-89ab-cdef-0123-456789abcdef
pin = users, orders            ; optional table names

[events]
type = druid                   ; the Router (or a Broker); SQL over HTTP(S)
host = https://druid.example.com
user = analyst                 ; optional; password from DRUID_PASSWORD (or DRUID_TOKEN)

[metrics]
type = pinot                   ; queries go to a Broker
host = https://broker.example.com
controller = https://pinot.example.com   ; lists tables and schemas
; multistage = on              ; joins and subqueries on the multi-stage engine

[lake]
type = dremio                  ; Dremio Software, or Dremio Cloud with project_id
host = https://dremio.example.com:9047
user = analyst                 ; logs in with DREMIO_PASSWORD, or set DREMIO_TOKEN instead

[warehouse]
type = hive                    ; or spark (Thrift server), or impala
host = hive.example.com        ; TCP 10000 (Impala 21050); an https:// URL uses HTTP
user = analyst                 ; password from HIVE_PASSWORD (SPARK_ / IMPALA_PASSWORD)
database = sales               ; optional

[td]
type = teradata                ; Teradata's Query Service REST API
host = https://qs.example.com:1443
system = tdprod                ; the system's name in the Query Service
user = analyst                 ; password from TERADATA_PASSWORD (or TERADATA_TOKEN)

[telemetry]
type = influxdb                ; InfluxQL on versions 1 and 2, SQL on 3
host = https://influx.example.com
version = 3                    ; 1 (default), 2 or 3
database = telegraf            ; required for version 3; token from INFLUX_TOKEN

[ticks]
type = questdb                 ; QuestDB's HTTP API (type = postgres also works, port 8812)
host = https://questdb.example.com
user = admin                   ; optional; password from QUESTDB_PASSWORD

[monitoring]
type = prometheus              ; or victoriametrics; queried with PromQL
host = https://prometheus.example.com
pin = http_, node_             ; optional metric name prefixes

[travel]
type = couchbase               ; SQL++ on the query service: port 8093, or 18093 over TLS
host = cb.example.com
bucket = travel-sample         ; optional, with `scope`: where names in queries resolve
scope = inventory
user = reader                  ; password from COUCHBASE_PASSWORD

[surreal]
type = surrealdb               ; SurrealQL over HTTP(S), port 8000
host = https://surreal.example.com
namespace = app
database = main
user = reader                  ; password from SURREALDB_PASSWORD (or SURREALDB_TOKEN)
auth_level = database          ; where the user is defined: root (default), namespace or database

[arango]
type = arangodb                ; AQL over HTTP(S), port 8529
host = https://arango.example.com
database = shop                ; default _system
user = reader                  ; password from ARANGO_PASSWORD (or ARANGO_TOKEN)

[couch]
type = couchdb                 ; Mango queries (`_find`) over HTTP(S), port 5984
host = https://couch.example.com
database = people              ; optional: for finds that name no database
user = reader                  ; password from COUCHDB_PASSWORD

[embeddings]
type = qdrant                  ; or weaviate, chroma, milvus, zilliz, pinecone
host = https://qdrant.example.com   ; Pinecone needs none (https://api.pinecone.io)
collection = docs              ; optional: for queries that name none
; key from QDRANT_API_KEY (WEAVIATE_API_KEY, CHROMA_TOKEN, MILVUS_TOKEN, ZILLIZ_API_KEY, PINECONE_API_KEY)

[neptune]
type = neptune                 ; openCypher over HTTPS, port 8182, signed with AWS SigV4
host = db.cluster-ro-abc.us-east-1.neptune.amazonaws.com
region = us-east-1             ; or AWS_REGION / ~/.aws/config
; auth = none                  ; for a cluster without IAM authentication

[pg_prod]
type = postgres                ; also accepts `cockroachdb` (port 26257), `yugabytedb` (YSQL, port 5433), `timescaledb`, `supabase`, `neon`, `alloydb`, `greenplum`, `materialize` (6875), `risingwave` (4566), `cratedb`, `paradedb`, `dsql`
host = db.example.com          ; or a Unix socket dir such as /var/run/postgresql (peer/trust auth)
database = analytics
user = readonly                ; optional (falls back to PGUSER / USER)
; auth = standard | azure | aws | dsql | gcloud ; tokens via `az`, `aws rds`, `aws dsql` or `gcloud sql`
; sslrootcert = ~/rds-global-bundle.pem ; optional CA file to trust instead of the OS store (also `ssl_ca`)
; tls_server_name = db.internal  ; optional name the certificate must carry, when not the host
; sslcert = /path/to/client.crt ; optional mTLS client cert & key (or PGSSLCERT / PGSSLKEY)
; sslkey = /path/to/client.key
; spn = postgres/db.example.com ; optional SPN override for Windows SSPI / Kerberos
pin = public, analytics        ; optional schemas or schema.table pins
env = prod

[mssql_prod]
type = mssql                   ; also accepts `sqlserver`, `azuresql`, `fabric`, `synapse`; named instances (`srv\SQLEXPRESS`) resolve via SQL Browser UDP 1434
host = sql.example.com
database = analytics
user = readonly                ; optional (falls back to MSSQL_USER / SQLCMDUSER / USER)
; auth = sql | windows | ntlm | entra  ; `windows` uses native Windows SSPI/Kerberos (zero-prompt) or NTLMv2 fallback
; spn = MSSQLSvc/sql.example.com:1433  ; optional SPN override for Kerberos / SSPI
; trust_server_certificate = on        ; opt-in only for internal/dev self-signed SQL Server certs (default off)
pin = dbo, sales               ; optional schemas or schema.table pins
env = prod

[mysql_prod]
type = mysql                   ; also accepts `mariadb`, `tidb` (port 4000), `starrocks`/`doris` (port 9030), `singlestore`, `planetscale`, `vitess`, `dolt`, `oceanbase` (2881)
host = db.example.com          ; or a Unix socket path such as /run/mysqld/mysqld.sock
; port = 3306                  ; default 3306
; database = app               ; optional default schema
user = readonly                ; optional (falls back to MYSQL_USER / ~/.my.cnf / USER)
; auth = standard | azure | aws | gcloud ; tokens via `az`, `aws rds` or `gcloud sql`
; ssl_ca = /path/to/server-ca.pem ; optional CA file to trust instead of the OS store
; sslcert = /path/to/client.crt ; optional mTLS client cert & key (or MYSQL_SSL_CERT / MYSQL_SSL_KEY / ~/.my.cnf)
; sslkey = /path/to/client.key
; trust_server_certificate = on ; opt-in only for internal/dev self-signed certificates (default off)
pin = app, billing             ; optional schemas or schema.table pins
env = prod
```

gridpnt stores no credentials; plaintext `password =`, `token =`, or
`client_secret =` entries in `connections.ini` are refused:

- **Databricks:** checks the `.databrickscfg` profile `token`,
  `DATABRICKS_TOKEN`, direct OAuth 2.0 M2M service principal (`client_id` in
  `connections.ini` / `.databrickscfg` / `DATABRICKS_CLIENT_ID` paired with
  `DATABRICKS_CLIENT_SECRET`), or `databricks auth token` — with automatic
  Azure CLI Entra ID fallback (`az login`) on `*.azuredatabricks.net`.
- **Snowflake:** uses the SQL REST API v2 (`/api/v2/statements`) over HTTPS
  with OS trust-store TLS and proxy support. Supports Programmatic Access
  Tokens (`SNOWFLAKE_TOKEN` or `~/.snowflake/connections.toml` / `config.toml`;
  note that Snowflake requires a network policy on the user or account for
  PATs), native RS256 Key-Pair JWTs (`private_key_file` or
  `SNOWFLAKE_PRIVATE_KEY_FILE`, PKCS#8 PEM), OAuth bearer tokens (`auth = oauth`),
  and Microsoft Entra ID External OAuth (`auth = azure` via `az`). Catalog
  browsing (`SHOW` / `DESCRIBE`) runs on Cloud Services without waking a
  suspended warehouse, and gridpnt warns once before a query would resume a
  suspended warehouse. Because the Snowflake SQL REST API has no session
  read-only toggle, use a least-privilege read-only Snowflake role alongside
  gridpnt's guard and engine-enforced `MULTI_STATEMENT_COUNT = 1`.
- **Oracle Database** uses ORDS at `/ords/<schema>/_/sql`. A full endpoint
  also works as `host`. Set `ORACLE_TOKEN` or `ORDS_TOKEN` for bearer auth, or
  set `user` and export `ORACLE_PASSWORD` or `ORA_PASSWORD` for Basic auth.
  For SQLcl, set `connect` to a TNS alias or EZConnect target and provide the
  user and password. `sqlcl_path` overrides the `sql` executable.
- **IBM Db2** accepts a REST service URL in `host`. `db_host`, `database`,
  `db_port` and `is_ssl_connection` describe the REST service's database
  connection. Export `DB2_TOKEN` or set `user` and export `DB2_PASSWORD`.
  A password login can renew an expired token. For a cataloged database
  alias use `mode = cli`, `cli = db2` and `database`. For a network target
  use `cli = clpplus` with `host`, `port` and `database`. Both accept `cli_path`.
- **SAP HANA** accepts a SQL REST gateway at `host`. A bare HTTPS origin uses
  `/v1/statement`. A URL containing a path selects that statement endpoint.
  Export `HANA_TOKEN` or `HDB_TOKEN`, or set `user` and export `HANA_PASSWORD`
  or `HDB_PASSWORD`. For hdbsql, set `userstore_key` or use `host = host:port`
  with a user and password. `database` selects a tenant and `hdbsql_path`
  overrides the executable.

These three REST clients verify TLS with the OS trust store. A remote HTTP
endpoint requires explicit `sslmode = disable`. The optional
`trust_server_certificate = on` skips certificate verification. Use a database
identity with read-only privileges for browsing and agent access. CLI
transports require the corresponding vendor program on the host. Credentials
are passed to those programs through stdin or an existing userstore key.

The PostgreSQL, MySQL, SQL Server, Cassandra, MongoDB and Redis clients also
take `ssl_ca` (PostgreSQL's `sslrootcert` works too): a PEM file of CA
certificates to trust instead of the OS store, such as Amazon RDS's
`global-bundle.pem`, a Cloud SQL instance's `server-ca.pem` or an Aiven
project's CA. `tls_server_name` names the certificate's host when you
connect by address or through a tunnel. Token logins (`auth = aws`, `azure`,
`dsql` or `gcloud`) and clear-text passwords are sent only over TLS, a Unix
socket or loopback.

- **PostgreSQL:** negotiates `SCRAM-SHA-256-PLUS` (TLS channel binding),
  `SCRAM-SHA-256`, `md5`, cleartext, `trust`, `peer` (over Unix domain sockets),
  mTLS client certificates (`sslcert`/`sslkey` or `PGSSLCERT`/`PGSSLKEY`),
  Windows SSPI / Kerberos, Microsoft Entra ID (`auth = azure` via `az`), and
  AWS RDS IAM (`auth = aws` via `aws`). Passwords come from `PGPASSWORD` or
  `~/.pgpass` (`PGPASSFILE`). A server asking for a clear-text password
  (or token) gets one only over TLS, a Unix socket or this machine's
  loopback.
- **SQL Server:** supports SQL authentication (`auth = sql` via `MSSQL_PASSWORD`
  / `SQLCMDPASSWORD`), Windows Integrated Authentication (`auth = windows` /
  `integrated`, using native Windows SSPI Negotiate/Kerberos with your current
  domain logon on Windows and NTLMv2 fallback when `DOMAIN\user` + password are
  supplied), cross-platform NTLMv2 (`auth = ntlm` on Linux, macOS, and Windows),
  and Microsoft Entra ID (`auth = entra` via `AZURE_SQL_TOKEN` or `az login`),
  plus named instances (`server\INSTANCE`) via SQL Server Browser (UDP 1434).
- **Firebird** 3, 4 and 5 is spoken to over its own wire protocol, with no
  client library: SRP login (Srp256, or Srp) and Firebird's wire encryption
  (ChaCha64, ChaCha or Arc4, whichever the server offers), all written in
  gridpnt itself. Encryption is required; `wire_crypt = off` is accepted
  only on this machine. Every statement runs in its own read-only
  transaction and must be a plain SELECT; the guard also refuses what a
  read-only transaction does not stop (`GEN_ID`, `NEXT VALUE FOR`,
  `RDB$SET_CONTEXT`, `WITH LOCK`, `EXECUTE BLOCK` and the like). Selectable
  procedures and stored functions are allowed, since their writes fail in a
  read-only transaction; connect as a user with SELECT only (no EXECUTE on
  procedures or functions, no USAGE on sequences), so the server refuses
  what they could still do. DECFLOAT and time-zone types arrive as text on
  Firebird 4 and 5; text blobs are read up to 32 KiB; a cancelled query
  drops its connection and the next one opens a fresh one. `role` sets a
  role.
- **Microsoft Dataverse** (`type = dataverse`, `host = contoso.crm.dynamics.com`)
  is read through its TDS endpoint: SQL Server's protocol on port 5558, which
  only runs `SELECT`. It signs in with Entra ID only, with a token for the
  environment's own URL from `DATAVERSE_TOKEN` or `az login`, and only to a
  Dataverse host; the database defaults to the environment's name.
- **Microsoft Access** files (`.mdb`, `.accdb`) open directly
  (`gridpnt shop.accdb`) or as `type = access`, read through the mdbtools
  programs (`apt install mdbtools`, `brew install mdbtools`; `mdbtools =
  <dir>` if they are not on `PATH`). A query loads only the tables it names
  into an in-memory SQLite database, every value bound rather than run as
  SQL, so Access data gets full SQL (joins, aggregates, window functions)
  while the file itself is only read. Numbers stay numbers, dates become ISO
  8601 text and binary data hex; a query may load up to 256 MiB of tables.
- **MySQL / MariaDB:** supports `caching_sha2_password` (fast auth and full TLS
  / Unix-socket auth), `mysql_native_password`, `sha256_password` (over TLS or
  Unix socket), `mysql_clear_password` (over TLS or Unix socket only; refused
  on plain TCP), mTLS client certificates (`sslcert`/`sslkey`,
  `MYSQL_SSL_CERT`/`MYSQL_SSL_KEY`, or `~/.my.cnf`), passwordless local
  `unix_socket` / `auth_socket`, Microsoft Entra ID (`auth = azure` via `az`),
  and AWS RDS IAM (`auth = aws` via `aws`). Passwords come from `MYSQL_PWD` or
  an owner-only (`0600`) `~/.my.cnf` `[client]` section. Legacy MySQL 5.7
  builds compiled without modern ECDHE TLS ciphers can connect via Unix socket
  or `sslmode = disable` on trusted local networks.

- **Elasticsearch** is queried with ES|QL (`FROM logs | WHERE status >= 500
  | STATS count(*) BY host`), so it needs Elasticsearch 8.11 or newer. Only
  reading commands run; `COMPLETION`, `RERANK` and `TEXT_EMBEDDING()` are
  refused because they send rows to an inference model. Credentials come from
  `ELASTIC_API_KEY`, `ELASTIC_TOKEN`, or `ELASTIC_PASSWORD` (with `user`,
  default `elastic`).
- **OpenSearch** is queried with OpenSearch SQL. Credentials come from
  `OPENSEARCH_PASSWORD` (with `user`, default `admin`), `OPENSEARCH_TOKEN`, or
  AWS SigV4 (`auth = aws`, `service = es` or `aoss`).
- Both list indices, aliases and data streams (cluster-internal `.` names are
  hidden unless pinned) and read columns from the index mapping. Both stop at
  10,000 rows on their own, so a full 10,000 is shown as cut off; OpenSearch
  also limits joins to 200 rows by its own settings. Profiling tools are not
  offered, since their distinct counts are approximate. Cancel stops the
  query in the cluster when your user may manage tasks; otherwise gridpnt
  stops waiting and the cluster finishes the query, and a timeout closes the
  connection, which stops it either way.
- **Apache Solr** is asked in one of two ways. A JSON request, such as
  `{"collection": "products", "query": "name:ipod", "filter": ["inStock:true"],
  "fields": ["id", "name"], "sort": "price asc"}`, goes to the collection's
  `/select` handler on any Solr; with a `facet` object, the rows are the
  facet buckets (`facet`, `bucket`, `count` and each statistic). SQL
  (`SELECT cat, count(*) FROM products GROUP BY cat`) goes to the SQL
  handler, which needs SolrCloud and, from Solr 9, its `sql` module
  (`SOLR_MODULES=sql`). A JSON request may hold only the keys of a search
  (`query`, `filter`, `fields`, `sort`, `limit`, `offset`, `facet`,
  `queries`, and query-parsing `params` such as `defType`, `qf` and `mm`);
  query parsers, local parameters and result transformers come from
  allowlists, so a request cannot reach another handler, response writer,
  host or file. SQL without a `LIMIT` gets one past the cap, a search asks
  for one past it, and `timeAllowed` stops a search at the timeout. The
  catalog lists collections (or a standalone server's cores) and their
  fields, from the schema and a sample of documents, since fields matched by
  a dynamic pattern such as `*_s` are not declared. Tokens come from
  `SOLR_TOKEN` (the JWT plugin), or `user` with `SOLR_PASSWORD` (the Basic
  plugin); a Solr user with only the `read`, `schema-read` and
  `collection-admin-read` (or `core-admin-read`) permissions is enough.
- **Cassandra / ScyllaDB** speak CQL protocol version 4 (Cassandra 2.2 or
  newer, any ScyllaDB). Only `SELECT` and `DESCRIBE` run, one statement at a
  time, read page by page up to the row cap. A query with `ALLOW FILTERING`
  is refused once with a warning, because it reads every partition on every
  node; run it again to go ahead. Plain TCP is used only for this machine;
  anything else uses TLS unless `sslmode = disable`. The catalog marks
  partition keys and clustering columns.
- **Neo4j** is queried with Cypher over its HTTP API: the Query API on Neo4j
  5.19 and newer (and Aura), and the older transaction API on 4.4 to 5.18,
  found once per connection. Every statement runs in a read transaction,
  so the server refuses writes as well as the guard, which allows only
  reading clauses, `SHOW` of databases, indexes, constraints, procedures and
  functions, built-in functions, and a few schema procedures such as
  `db.labels()` (no APOC or GDS, no `LOAD CSV`). The catalog lists labels and
  relationship types with property types sampled from 100 nodes (names only
  before Neo4j 5.13). Nodes, relationships, paths, lists and maps are shown
  as JSON. Cancel and timeout terminate the transaction on the server;
  Neo4j 4.4 may finish a query that reads no data before it stops.

- **Redis / Valkey** accepts one read command per line, such as `GET "first name"`,
  `HGETALL user:42`, or `SCAN 0 MATCH user:* COUNT 1000`. The password comes
  from `REDIS_PASSWORD` (`VALKEY_PASSWORD` for Valkey) or `REDISCLI_AUTH`.
  A named ACL user with no password is authenticated with an empty password.
  Remote hosts use OS-verified TLS unless you set `sslmode = disable`.
  Use `rediss://` or `sslmode = require` for TLS on loopback. Set
  `trust_server_certificate = on` only to accept an unverified certificate.
  A primary has no read-only session setting. Use a dedicated ACL user with
  `+@read -@dangerous` or narrower command and key permissions. Databases
  other than zero also require the `SELECT` privilege. The guard refuses
  scripts, writes, administrative commands and `KEYS`.
  gridpnt requests `CLIENT NO-TOUCH ON` to preserve LRU/LFU state where the
  server and ACL allow it. Redis 8 and module reads are accepted too (JSON,
  the Query Engine's `FT.SEARCH`/`FT.AGGREGATE`, time series, Bloom, Cuckoo,
  count-min, top-k and t-digest, vector sets), each only after the server's
  own `COMMAND INFO` flags it read-only; `FT.AGGREGATE ... WITHCURSOR` is
  refused, since its cursor stays on the server. FalkorDB graphs answer
  `GRAPH.RO_QUERY` (the server refuses writes inside it), shown as a table
  named by the query's `RETURN`. In a Redis Cluster, a query follows
  `MOVED`/`ASK` redirects to the node that holds the key, and the catalog
  scans every primary. Managed caches log in with a cloud token, only over
  TLS: `auth = elasticache` or `memorydb` (an IAM token gridpnt signs itself;
  `user`, `cache_name`, `region`, and `serverless = on` for ElastiCache
  Serverless), `auth = google` (Memorystore; set `ssl_ca` to its CA) or
  `auth = azure` (Azure Managed Redis; `user` is the identity's object ID).
  The catalog uses `INFO keyspace` for database discovery. If the ACL denies
  it, the configured database is still available. User-entered `INFO` is
  refused because it exposes server configuration. Opening a database scans
  pinned patterns, lists up to 10,000 distinct keys, and marks an incomplete
  listing. Key previews use the selected database. Typed and copied commands
  run in the connection's configured database. SCAN results include a
  `next_cursor` column for continuing the scan. An empty intermediate
  page shows its cursor beside a NULL key. Cancel closes the socket and
  the next query reconnects. A command already executing on the server can
  finish after the disconnect. MCP returns query shape in privacy mode and
  SQL profiling is unavailable. [Redis protocol](https://redis.io/docs/latest/develop/reference/protocol-spec/),
  [Valkey NO-TOUCH](https://valkey.io/commands/client-no-touch/).
- **MongoDB** accepts shell reads such as
  `db.people.find({age: {$gte: 18}}, {name: 1}).sort({name: 1}).limit(20)`
  and Extended JSON commands such as `{"find":"people","$db":"shop"}`.
  Aggregations, document counts, distinct values, collection and index lists,
  and database or collection statistics are available. The parser recognizes
  BSON literals and rejects JavaScript. Expand a collection or view to see
  field names and types sampled from up to 100 documents.
  Use a MongoDB user with only the `read` role on the databases needed.
  MongoDB has no read-only session switch. Reads request `secondaryPreferred`
  and `local` read concern. The client checks the configured seeds and takes
  its password from `MONGODB_PASSWORD`. Remote hosts use OS-verified TLS
  unless `sslmode = disable` is explicit. Use `sslmode = require` for TLS on
  loopback. A self-signed test server requires `trust_server_certificate = on`
  or a locally trusted certificate. Supply explicit hosts for SRV connections.
  Omitting `database` selects `test` and omitting `auth_source` selects `admin`.
  Query results stop at the row or byte limit. Each query carries a
  server-side time limit (`maxTimeMS`) equal to its timeout, and cancel
  closes the connection; either way the server stops the query.
  In MCP privacy mode a pipeline that computes new top-level field names uses
  positional column labels.
- **Amazon DynamoDB** is queried with PartiQL, and only `SELECT` runs. Every
  request is signed with AWS Signature Version 4 using credentials from the
  AWS environment variables, `~/.aws` or the AWS CLI (SSO and roles work);
  `host = http://127.0.0.1:8000` reaches DynamoDB Local without them. DynamoDB
  has no read-only session, so use an IAM policy that allows only
  `dynamodb:PartiQLSelect`, `dynamodb:ListTables` and `dynamodb:DescribeTable`.
  Each page asks DynamoDB to read only the rows still needed plus one, so a
  plain `SELECT * FROM "t"` reads no more than it shows. A `SELECT` that
  filters without the table's (or index's) partition key would make DynamoDB
  read the whole table page by page to find matches; it is refused once with
  a warning and runs when you repeat it. The catalog lists tables with their
  key and index attributes first, then attributes sampled from 20 items.
  Numbers stay exact; nested maps, lists and sets are shown as JSON.
- **Azure Cosmos DB for NoSQL** is queried with Cosmos DB SQL, checked by the
  SQL guard. A query runs in one container: start it with
  `-- container: <database>/<container>` or set `container` on the
  connection. Cosmos DB SQL has no comments, so any other comment is
  refused rather than sent. The key comes from `COSMOS_KEY`; use one of the
  account's read-only keys and the server refuses writes too (an Entra ID
  token from `az login` with the "Cosmos DB Built-in Data Reader" role also
  works). Results page through continuations and stop one item past the
  cap. Cosmos DB's gateway cannot merge ORDER BY, TOP, OFFSET LIMIT,
  aggregates, DISTINCT or GROUP BY across partitions; gridpnt says so
  instead of fanning the query out. In MCP privacy mode, column names that
  come from stored values (such as `SELECT VALUE` of a nested object) are
  replaced by positional names.
- **Grafana Loki** is queried with LogQL and **VictoriaLogs** with LogsQL;
  both languages only read, and their guards still accept one well-formed
  query and refuse anything that reads like another language. A first line
  `# range 6h` (optionally `step 5m`) sets the time range, as for PromQL;
  without it Loki covers the last hour and VictoriaLogs leaves the range to
  the query's own `_time` filter. Log lines become rows (timestamp, labels or
  fields, then the line), newest first, at most one past the cap (Loki
  answers at most 5,000 lines, so its cap stops there); LogQL metric queries
  become rows as PromQL results do. Only the documented read endpoints are
  ever called, never their delete or shutdown neighbours. The catalog lists
  labels (or stream fields) and their values. Tokens come from `LOKI_TOKEN` /
  `VICTORIALOGS_TOKEN`, or `user` with `LOKI_PASSWORD` /
  `VICTORIALOGS_PASSWORD`; `tenant` sets the tenant headers.
- **Amazon CloudWatch Logs Insights** runs its query language through
  StartQuery and GetQueryResults, signed with AWS SigV4; cancel and timeout
  send StopQuery. Logs Insights bills by the data each query scans, so a
  query first returns a warning instead of running; send it again unchanged
  to run it.
  The log groups come from a first line `-- log groups: a, b` or the
  `log_groups` setting, and `# range 6h` sets the time range (one hour by
  default). The catalog lists log groups and their discovered fields.
- **Google Sheets** and **Excel Online** workbooks (`type = sheets` with
  `spreadsheet = <id>`; `type = excelonline` with a OneDrive `path`, a
  `drive` and `item`, or a SharePoint `site`) are queried with an A1 range:
  `People`, `People!A1:D50`, `'Q1 budget'!B:D`. Nothing else is accepted:
  no formulas, no second range. The first row names the columns unless
  `header = off`; in privacy mode those names are cell values, so they show
  by position, in results and in the catalog alike. Only the reads needed
  are made (Sheets API v4; Microsoft Graph's workbook ranges, never a
  session). Tokens come from the Google credential chain with the
  read-only Sheets scope, or from `GRAPH_TOKEN` or `az`, and go only to
  Google's or Microsoft Graph's own hosts.
- **Salesforce** runs one SOQL `SELECT` at a time through the REST API,
  following result pages only until one row past the cap. `FOR UPDATE`,
  `FOR VIEW`, `FOR REFERENCE` and `UPDATE TRACKING`/`VIEWSTAT` (which
  change records' tracking or last-viewed dates), SOSL, DML and Apex are
  refused. Parent fields become dotted columns and child subqueries JSON
  cells. The token comes from the `sf` CLI (`org = <alias>`; only the alias
  is ever an argument) or `SF_ACCESS_TOKEN` with `instance_url`, and goes
  only to Salesforce's own HTTPS hosts. A profile that grants only Read on
  the objects keeps it read-only on the server.
- **Firebase Realtime Database** reads are one JSON object, such as
  `{"path": "users", "orderBy": "age", "startAt": 18, "limitToFirst": 10}`,
  sent as a plain `GET` of `<path>.json` with the documented query
  parameters only. Children become rows (`$key`, then their fields, which
  privacy mode shows by position since keys are often data). Tokens come
  from `credentials_file`, `FIREBASE_DATABASE_TOKEN` or the Google
  credential chain; the emulator works on loopback.
- **etcd** reads are one JSON object: `{"prefix": "/app/"}` or `{"key":
  "/app/name"}`, optionally with `limit`, `revision` and `keys_only`, sent
  as the gateway's range read and nothing else (never a put, delete,
  transaction, lease or watch). Rows hold the key, the value (text, or its
  size when it is not UTF-8), revisions, version and lease. `user` signs in
  with `ETCD_PASSWORD`; an etcd role with `read` on a key prefix keeps it
  read-only on the server, and `pin` lists that prefix when the user may
  not list every key.
- **Azure Table Storage** (and the Cosmos DB Table API) reads are one JSON
  object: `{"table": "people", "filter": "PartitionKey eq 'eu' and Age gt
  30", "select": ["Name"], "top": 100}`. The filter takes only comparisons
  of properties and typed literals joined by `and`, `or` and `not`; pages
  are followed until one row past the cap. Credentials come from
  `AZURE_TABLE_SAS` (a read-only SAS), `AZURE_TABLE_TOKEN` or `az login`,
  and go only to Azure's table hosts (or Azurite on this machine).
- **TDengine** runs its SQL through the REST interface (`POST /rest/sql`,
  port 6041) with `user` and `TDENGINE_PASSWORD`; TDengine's own writing
  statements (streams, topics, TSMAs, `INSERT ... FILE`, `KILL`, `COMPACT`
  and the like) are refused, and a user granted only `READ` keeps it
  read-only. The catalog lists databases, super tables (with their tags)
  and normal tables.
- **rqlite** answers only through `GET /db/query` (never `/db/execute`,
  `/db/request` or `/db/load`), with the SQLite guard, `level` for read
  consistency, and `user` with `RQLITE_PASSWORD`; an rqlite user with only
  the `query` permission cannot write even past gridpnt.
- **Meilisearch** searches are one JSON object such as `{"index": "movies",
  "q": "matrix", "filter": "year > 2000", "limit": 20}`; `limit` is lowered
  to one past the cap, `facets` returns facet rows, and `hybrid`, `vector`
  and `media` (which can call an outside embedder) are refused. Use a key
  with only the `search` action (plus `indexes.get` and `settings.get` for
  the full catalog) in `MEILISEARCH_API_KEY`.
- **SPARQL 1.1 endpoints** run one query (SELECT, ASK, CONSTRUCT or
  DESCRIBE) through the protocol's query operation; SPARQL Update (INSERT,
  DELETE, LOAD, CLEAR, DROP ...), a second operation after `;`, `SERVICE`
  (which would make the endpoint query another host) and Virtuoso's `DEFINE`
  pragmas are refused. Presets add each store's port and path (`type =
  fuseki` with `dataset`, `graphdb` or `allegrograph` with `repository`,
  `stardog` with `database`, `virtuoso`, `qlever`, `oxigraph`,
  `neptune-sparql`), or `type = sparql` takes any `endpoint`. A query
  without a LIMIT gets one past the cap (Virtuoso stops at 10,000, its own
  ceiling for sorted results); SELECT values are typed by their XSD
  datatype, and CONSTRUCT and DESCRIBE answers become subject, predicate,
  object rows. The catalog lists the classes subjects have and, under each,
  the predicates its instances use. Neptune signs with SigV4 (`auth = iam`)
  only to its own hosts.
- **Lakehouse catalogs** are read through the DuckDB command-line program
  with its official extensions installed beforehand (`ducklake`, `iceberg`
  and `avro`, `httpfs`, and `aws` or `azure` for cloud storage). A
  **DuckLake** or an **Iceberg REST catalog** is attached read-only, so
  DuckDB itself refuses every write and maintenance call, and DuckDB may
  reach only the catalog's own directory or URL and the storage named in
  `data_path` or `storage` (nothing else, not even another host). Schemas,
  tables and columns appear in the catalog; names without a catalog resolve
  in a DuckLake, and in an Iceberg catalog's `namespace` when one is set.
  An Iceberg catalog signs in with OAuth2 client credentials
  (`client_id` with `ICEBERG_CLIENT_SECRET`), a token (`auth = token`,
  `ICEBERG_TOKEN`), or, for AWS Glue and S3 Tables (`endpoint_type = glue`
  or `s3_tables`, with `region`), the AWS credential chain. A DuckLake keeps
  its metadata in a DuckDB or SQLite file, or in PostgreSQL
  (`postgres:dbname=lake host=...`, password from `PGPASSWORD` or
  `~/.pgpass`). Secrets reach DuckDB only on its standard input, never on
  its command line, and are cut out of any error. Functions that expire,
  rewrite, clean up or register files (`ducklake_expire_snapshots`,
  `iceberg_rewrite_data_files` and the like) are refused by the guard as
  well.
- **Delta Sharing**: gridpnt lists the share's schemas and tables over the
  protocol with the profile file's token (or `endpoint` with
  `DELTA_SHARING_TOKEN`), and asks for a table's files only when a query
  names it (`SELECT * FROM orders`, or `schema_table` when two schemas
  share a table name). DuckDB then reads those files, allowed exactly
  those presigned URLs, which travel only on DuckDB's standard input and
  never show in an error; partition values become columns. Needs `httpfs`.
- **Splunk** (Enterprise and Cloud) runs SPL as search jobs through the
  REST API on the management port: gridpnt starts a job, waits for it and
  reads its results, and cancel or timeout cancels the job on the server.
  Only commands that read run (`stats`, `table`, `eval`, `lookup`,
  `tstats`, `inputlookup` and about sixty more), in the main search and in
  every subsearch; `collect`, `outputlookup`, `delete`, `sendemail`,
  `script`, `rest`, `map`, saved searches, macros and anything else are
  refused, as is text Splunk could read two ways (a backslash outside
  quotes, a backtick, ambiguous quotes). A first line `# range 6h` sets the
  time range (the last hour by default). The job keeps one result past the
  cap and stops at gridpnt's timeout on its own. `_time` comes first (in
  UTC), `_raw` last, and multivalue fields show as JSON lists. The catalog
  lists indexes, their source types and Splunk's default fields. A token
  from `SPLUNK_TOKEN`, or `user` with `SPLUNK_PASSWORD`; give gridpnt a role
  with only the `search` capability (plus `get_metadata` for the catalog and
  `input_file` for `inputlookup`), limited to the indexes it may read and
  importing no other role, since the `user` role brings `run_collect` and
  other capabilities that write.
- **Azure Monitor Logs** (Log Analytics workspaces, which include Microsoft
  Sentinel's, and Application Insights apps) is queried with KQL through the
  Logs query API, with the same KQL guard as Azure Data Explorer; control
  commands are refused, since the API runs only queries. gridpnt appends
  `| take` one row past the cap, and asks the server to stop at its
  timeout. The catalog lists the workspace's tables and columns. The token
  comes from `az login` or `AZURE_MONITOR_TOKEN` and goes only to
  `api.loganalytics.io` / `api.applicationinsights.io` (or a sovereign
  cloud's equivalent); a reader role such as Log Analytics Reader is enough.
- **Azure Data Explorer / Fabric Eventhouse** is queried with KQL. Every
  request asks the server to run read-only (`request_readonly`), and the KQL
  guard allows `let` statements and one query built from reading operators;
  control commands are refused except `.show databases`, `.show tables`,
  `.show table T schema as json`, `.show table T cslschema`,
  `.show materialized-views` and `.show functions`. `evaluate` runs only
  plugins that compute over the rows they get (no `python`, `r` or
  `*_request` plugins), and `externaldata`, `external_table` and `cluster()`
  are refused. The server is asked for one row past the cap and stops at
  gridpnt's timeout; cancel sends `.cancel query` for the request. Tokens
  come from `az login` (the cluster URI is the resource) or `KUSTO_TOKEN`;
  the local emulator needs none. In MCP privacy mode, `pivot` and
  `bag_unpack` are refused because they name columns after cell values.
- **Google Cloud Spanner** runs every statement in a single-use read-only
  transaction, so Spanner itself refuses writes as well as the SQL guard;
  both GoogleSQL and PostgreSQL-dialect databases work, found once per
  connection, with their own quoting. The catalog lists tables, views and
  primary keys from `INFORMATION_SCHEMA`; results stream and stop one row
  past the cap. Cancel and timeout delete the session, which stops the
  statement on the server.
- **Google Cloud Firestore** is queried with a strict JSON query:
  `{"collection": "users", "select": ["name"], "where": [["age", ">=", 18]],
  "orderBy": [["age", "desc"]], "limit": 10}` (or `"collectionGroup"`, and
  `"parent": "users/alice"` for a sub-collection). Unknown keys, path
  tricks and operators outside the list are refused. Rows are documents:
  `__name__` first, then the fields seen; the query asks for one document
  past the cap. Credentials for both come from
  `credentials_file`, `GOOGLE_OAUTH_ACCESS_TOKEN`,
  `GOOGLE_APPLICATION_CREDENTIALS` or `gcloud`, in that order; an emulator (a loopback `host`,
  or `SPANNER_EMULATOR_HOST` / `FIRESTORE_EMULATOR_HOST`) never receives a
  Google token. A connection's own `credentials_file` is used before
  anything in the environment, and a Google token goes only to Google's
  API hosts (under `googleapis.com`), never to another `host`.
- **Cloudflare D1** is SQLite behind the Cloudflare API, so the SQL guard,
  SQLite quoting and the SQLite catalog apply (tables, views, primary and
  foreign keys). The token comes from `CLOUDFLARE_API_TOKEN`; give it only
  the "D1 Read" permission and Cloudflare refuses writes as well. Results are
  read as they arrive and stop one row past the cap. Cancel stops waiting; D1
  ends a long query by its own time limit.
- **Apache Druid** runs SQL through the Router (or a Broker). The catalog is
  Druid's `INFORMATION_SCHEMA` (`druid`, `lookup`, `sys` and `view`
  schemas). Druid stops one row past the cap (`sqlOuterLimit`), every query
  carries a `timeout`, and cancel asks Druid to stop the query. Druid's own
  SQL API cannot write. `COUNT(DISTINCT ...)` is approximate on Druid by
  default, so whole-table profiling is not offered.
- **Apache Pinot** sends queries to a Broker and reads tables and schemas
  from the Controller (`controller = ...`; without it, browsing the catalog
  says to set it).
  Pinot returns only 10 rows for a query without `LIMIT`, so previews ask for
  100. Each query carries `timeoutMs`; cancel asks the Broker to stop it,
  which works when query cancellation is on in the cluster. `multistage = on`
  uses Pinot's multi-stage engine for joins and subqueries.
- **Dremio** runs each query as a job and reads its result 500 rows at a
  time, only up to the cap; cancel and timeout cancel the job. The catalog
  shows sources and spaces, their folders, and datasets (views as views);
  files that are not datasets yet are left out, since querying one would
  promote it. Use a personal access token (`DREMIO_TOKEN`), or `user` with
  `DREMIO_PASSWORD`; Dremio Cloud needs `project_id` and a token. Dremio has
  no read-only session, so use a user that may only `SELECT`.
- **Apache Hive, Spark Thrift Server and Apache Impala** speak HiveServer2's
  protocol, over TCP (SASL PLAIN login by default; `sasl = off` for NOSASL,
  Impala's default without a user) or over HTTP(S) when `host` is a URL or
  `transport = http` (path `cliservice` unless `http_path` says otherwise).
  TLS is used unless the host is this machine or `sslmode = disable`.
  Statements run asynchronously with a server-side timeout; cancel and
  timeout cancel the operation on the server. Kerberos is not supported.
  HiveServer2 has no read-only session, so grant only `SELECT`.
- **Teradata Vantage** goes through Teradata's Query Service REST API (often
  port 1443; include any path prefix, such as `/api/query`, in `host`).
  `row_limit` makes it return one row past the cap and say when there were
  more; every query carries `query_timeout`, and cancel finds the query by
  its tag and aborts it. The catalog comes from the `DBC` views. Guarded
  write mode works as on Oracle, Db2 and HANA.
- **InfluxDB** 1.x and 2.x are queried with InfluxQL; InfluxDB 3 with SQL (or
  InfluxQL with `language = influxql`). Only reads run: `SELECT` without
  `INTO`, `SHOW`, and `EXPLAIN`. InfluxDB 1.x runs some writes even over a
  read-only GET, so use a user or token that may only read. A regex may not
  hold quotes, `;`, `--` or line breaks (write `\x27` or `\x22` for a
  quote), so it can never be read as anything else. Results are read
  as they stream and stop at the cap; series from `GROUP BY` show their tags
  as columns, and a `name` column appears when several measurements answer.
- **QuestDB** runs SQL through its HTTP API with `limit` and a server-side
  `Statement-Timeout`; cancel and timeout find the query in
  `query_activity()` and run `CANCEL QUERY`. The catalog is `tables()` and
  `table_columns()`. QuestDB also speaks the PostgreSQL protocol (port 8812,
  `type = postgres`); there, whole-table profiling fails on floating-point
  columns, so prefer `type = questdb`.
- **Prometheus and VictoriaMetrics** are queried with PromQL. A query runs at
  the current time; to ask for a range, start it with a line such as
  `# range 1h step 1m` (the step is optional). Each series becomes a row (one
  per sample in a range query) with its labels as columns, then `timestamp`
  and `value`. The catalog lists metric names (with their type) and each
  metric's labels. Managed services take `auth = aws` (SigV4 for Amazon
  Managed Service for Prometheus; `region`, `profile`), `auth = google` (a
  Google token for Google Cloud's managed Prometheus) or `auth = azure` (an
  Entra token from `az` for Azure Monitor); each goes only to its own cloud's
  hosts. `tenant = ...` sends `X-Scope-OrgID` for Grafana Mimir and Cortex.
- **Couchbase** runs SQL++ (N1QL) on the query service, and every request
  carries `readonly: true`, so Couchbase itself refuses writes, sequences
  and `EXECUTE FUNCTION`. Results are read as they arrive and stop at the
  cap; each request carries `timeout`, and cancel also stops the request on
  the server when your user is an administrator. `SELECT *` shows the
  documents' fields as columns. The catalog lists buckets, scopes and
  collections, with fields from `INFER`. `USE KEYS "key"` works; a list of
  keys in `[...]` is refused, since `[...]` names a column in SQL Server.
- **SurrealDB** is queried with SurrealQL. Only `SELECT`, `INFO FOR` and
  `SHOW CHANGES` run, one statement at a time; anything that writes, defines,
  changes the session, calls custom (`fn::`) or network (`http::`) functions,
  embeds JavaScript, or touches files or sequences is refused. A `SELECT`
  carries a `TIMEOUT` for the time gridpnt will wait. A regex literal
  (`/^A/`) may not hold quotes, `;`, `#` or line breaks, since SurrealDB
  could otherwise read the text around it differently. A user defined on the
  database with the `VIEWER` role (`auth_level = database`) is the safest.
- **ArangoDB** is queried with AQL; `INSERT`, `UPDATE`, `REPLACE`, `REMOVE`
  and `UPSERT` are refused, as are user-defined functions, `CALL` and
  `APPLY`. Results come in batches only as far as the cap; every query has a
  `maxRuntime`, and cancel kills it on the server. Use a user with read-only
  (`ro`) access.
- **CouchDB** runs Mango queries: a JSON find such as
  `{"database": "people", "selector": {"age": {"$gt": 40}}, "fields": ["name"]}`
  sent to `_find`, which cannot write. A user who is not a server admin may
  not list databases, so set `database` or `pin` to the ones it may read.
- **Amazon Neptune** is queried with openCypher. Requests are signed with
  your AWS credentials (environment, `~/.aws`, or `aws sso login`); use an
  IAM policy that allows only `neptune-db:ReadDataViaQuery`, or a reader
  endpoint. Each query carries Neptune's `USING QUERY:TIMEOUTMILLISECONDS`
  hint. Labels come from the graph summary when Neptune keeps statistics.
- **YugabyteDB** is reached through its PostgreSQL-compatible YSQL
  (`type = yugabytedb`, port 5433, read-only sessions as on PostgreSQL) or
  its Cassandra-compatible YCQL (`type = ycql`).
- **Amazon DocumentDB** (`type = documentdb`) is MongoDB over TLS. Its
  certificates come from the Amazon RDS certificate authority, so your
  operating system must trust Amazon's `global-bundle.pem`.
- **Vector databases** (Qdrant, Weaviate, Chroma, Milvus and Zilliz Cloud,
  Pinecone) take one JSON object per query, the same for every store:
  `{"collection": "docs", "vector": [0.1, 0.2, 0.3], "limit": 10}` finds the
  nearest records, `"ids": [...]` fetches records, and with neither the
  records are read in the store's order. `filter` is the store's own filter
  (a Milvus expression such as `"year > 1900"`, otherwise an object),
  `fields` picks payload fields, `namespace` names a Pinecone namespace or
  Weaviate tenant, `using` names a vector field, and `include_vectors` adds
  each vector, shown as `<vector 768d>`. Nothing else is accepted, so no
  write can be named. Rows are the record's id, its score or distance, and
  its payload. Use a read-only API key (Qdrant, Pinecone) or role (Milvus)
  where the store has one.

Note on SQL Server read-only defence in depth: gridpnt sets
`ApplicationIntent=ReadOnly`, runs every query inside a rolled-back
transaction with server-side `SET ROWCOUNT`, rejects non-`SELECT` statement
completions, and applies the read-only SQL guard — because SQL Server has no
session-level read-only mode on a writable primary, always use a
least-privilege login (such as `db_datareader`) as the primary boundary.

Certificates are checked against your operating system's trust store, so a
corporate root certificate works with no setup. `HTTPS_PROXY` is honoured.

### What to know about Databricks

- **Pin what you use.** With `pin`, gridpnt lists only those catalogs and
  schemas and never crawls the rest.
- **Browsing is free.** The catalog comes from Unity Catalog, not from a
  warehouse. Only running a query can start a warehouse, and gridpnt warns
  you once before it would.
- **The catalog is remembered** between runs. Press `R` on a schema or
  table to re-read it.
- **Cancel means cancel.** `Ctrl-c`, and the 10-minute timeout, cancel the
  statement on the warehouse.
- **Big results are cut short, not refused.** gridpnt keeps the first
  10,000 rows or about 16 MiB, whichever comes first, and the status line
  says TRUNCATED.
- **Arrays, maps and structs** are shown as JSON with numbers unquoted and
  struct fields in their declared order. Binary values are shown as hex,
  such as `X'DEADBEEF'`.
- **Read-only is gridpnt's rule, not Databricks'.** gridpnt refuses
  anything but a single read statement, but Databricks has no read-only
  session to back that up. Use a token that can only read what you intend.

## Run SQL from your editor

Open gridpnt in one terminal and send SQL from your editor or another terminal.

```
echo 'select 1' | gridpnt run
gridpnt run query.sql
gridpnt run --to work query.sql       # choose a connection by its displayed name
gridpnt run --to pid:12345 query.sql  # choose a particular running copy
```

Press `?` in gridpnt to see the ID for that run. If a connection name itself
starts with `pid:` or `name:`, prefix it with `name:` to use it literally.
When several copies match, `gridpnt run` lists their `--to` choices and
exits without sending SQL. Inside tmux it first checks the caller's window
and sends to a matching copy there if there is exactly one.

For Neovim:

```lua
-- run the paragraph under the cursor
vim.keymap.set("n", "<leader>r", "vip:w !gridpnt run<CR>")
-- run the selected lines
vim.keymap.set("x", "<leader>r", ":w !gridpnt run<CR>")
```

## Completion and hover in your editor (LSP)

`gridpnt lsp <target>` speaks the Language Server Protocol over stdio for
completion and hover (catalogs, schemas, tables, columns, aliases, and CTEs)
using the shared catalog cache. It never starts a warehouse and automatically
picks up refreshes you make in the TUI.

For Neovim (0.11+):

```lua
vim.lsp.config("gridpnt", {
  cmd = { "gridpnt", "lsp", "work" },
  filetypes = { "sql" },
})
vim.lsp.enable("gridpnt")
```

## Use from an AI agent (MCP)

`gridpnt mcp` exposes the same read-only core over stdio using the Model Context
Protocol (MCP), so an agent such as Claude Code or OpenCode can explore schemas,
profile tables, and check SQL without getting raw database access:

```json
{
  "mcpServers": {
    "gridpnt": {
      "command": "gridpnt",
      "args": ["mcp", "work"]
    }
  }
}
```

Tools: `list_catalog`, `search_catalog`, `describe_table`, `profile_table`,
`check_candidate_key`, `check_duplicates`, `propose_statement`, and
`run_query`.

Agents never execute writes directly. An agent can call `propose_statement` to
queue a SQL statement (read, write, or DDL) for human review. Press `a` inside
the gridpnt TUI to inspect agent-proposed and agent-run statements, edit (`e`),
copy (`y`), reject (`x`), or run (`Enter` — with typed confirmation for any
write/DDL on a `write = on` connection).

### Guarded write mode (opt-in)

Every connection is read-only by default. To permit interactive single-statement
writes or DDL in the TUI for a specific connection, add `write = on` to its
section in `connections.ini`:

- The status line switches from `READ-ONLY` to `WRITE-ENABLED`.
- Normal reads still run on the backend's read-only path; multi-statement and
  session commands remain refused.
- Every write or DDL statement opens a confirmation dialog showing the
  connection name, environment label, and statement, requiring you to type the
  connection name to execute (`<connection> ALL ROWS` with a red warning for
  `UPDATE`/`DELETE` without `WHERE`).
- `gridpnt mcp` remains strictly read-only even on `write = on` connections.

### Privacy mode and limits

Privacy mode is **on by default** for every MCP connection and can only be
changed by you in `connections.ini`, never by an agent:

- `run_query` returns only the result shape (column names, types, row count,
  truncation flag, and elapsed time) — never cell values. `PIVOT` is refused.
  Where column names could come from stored values (a document store
  returning a nested object, whose keys may be data such as email
  addresses), columns are named by position instead; names the query writes
  itself, and a collection's own top-level fields, are kept.
- Profiling returns whole-table counts, null rates, distinct counts,
  uniqueness, and duplicate counts — never `min`/`max`, sample rows, or group
  keys.
- Catalog comments are omitted by default.
- Raw database error messages are withheld from both MCP responses and the
  local audit log, so errors that quote offending values cannot leak data.
- Every executed or refused statement is appended to a user-private local audit
  log (`~/.local/state/gridpnt/audit.jsonl`, or `%LOCALAPPDATA%\gridpnt\audit.jsonl`
  on Windows).

**What privacy mode does not stop:** it is not differential privacy. If
free-form SQL (`run_query`) is enabled, a hostile or prompt-injected agent can
still infer individual facts slowly through `WHERE` row-count, error, or timing
oracles. To close that channel on sensitive connections, disable free-form
queries (`agent_queries = off`, leaving only schema and whole-table profiling
tools) and always rely on least-privilege database credentials, views, and
column masks as the primary boundary.

Optional per-connection settings in `connections.ini`:

```ini
agent_privacy = off   ; allow bounded query rows (for non-sensitive dev DBs)
agent_comments = on   ; expose catalog comments in privacy mode
agent_queries = off   ; disable free-form run_query (schema and profiling only)
```

## Keys

Press `?` inside gridpnt for the full list.

| Keys | |
|---|---|
| `j` `k` `h` `l` | move |
| `gg` `G` `Ctrl-d` `Ctrl-u` | first / last row, half page |
| `0` `$` | first / last column |
| `s` | sort the grid by the current column (asc / desc / off, `NULL` last) |
| `f` `F` | filter loaded grid rows live / clear filter |
| `/` `n` `N` | search the focused pane |
| `l` / `h` in the catalog | open / close (columns show types, `pk`, `not null`, and `fk -> target`) |
| `Enter` | preview a table; show a whole cell |
| `y` `Y` | copy cell or name / row or `SELECT` skeleton |
| `R` | re-read part of the catalog |
| `Tab` or `Ctrl-w` `h`/`l` | switch pane |
| `:` | run a query (`:w FILE` exports the visible `.csv`, `.json`, or `.md`) |
| `a` | open the agent review queue (proposed & agent-run SQL: `Enter` run, `e` edit, `x` reject) |
| `Ctrl-c` | cancel a running query |
| `g<` | show a cut-off message, comment, or column detail in full |
| `q` | quit |

Copying uses the terminal's clipboard (OSC 52), so it works over SSH.
Inside tmux, add `set -g set-clipboard on` to your tmux config.

## Colours

Catppuccin Mocha on your terminal's own background is the default. To pick
another built-in theme or override colours, add `~/.config/gridpnt/colors.ini`
(`%APPDATA%\gridpnt\colors.ini` on Windows):

```ini
theme = nord        ; catppuccin-mocha, catppuccin-macchiato, catppuccin-frappe,
                    ; catppuccin-latte, tokyo-night, gruvbox-dark, nord, rose-pine
accent = #88c0d0    ; optional #RRGGBB overrides (text, subtext, overlay,
                    ; surface2, surface0, crust, accent/mauve, red, peach,
                    ; green, teal, blue)
```

Colours degrade automatically on 256-colour terminals and respect `NO_COLOR`.

A [datapnt.com](https://datapnt.com) project. See [SECURITY.md](SECURITY.md),
[CONTRIBUTING.md](CONTRIBUTING.md), and [CHANGELOG.md](CHANGELOG.md).

## License

GPL-3.0-only. See [LICENSE](LICENSE).
