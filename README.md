# gridpnt

gridpnt is one safe, fast door to every database: in your terminal, in your
editor, and for your AI agent.

![gridpnt demo](docs/demo.gif)

- **In your terminal**: a keyboard-driven grid. Browse the catalog, preview
  tables and run queries, then sort, filter, copy and export the results.
- **In your editor**: `gridpnt lsp` checks and completes queries in every
  query language gridpnt speaks, and runs them in the gridpnt beside it.
  The [Neovim plugin](docs/editor.md#the-neovim-plugin) adds keys and pickers.
- **For your AI agent**: `gridpnt mcp` lets an agent explore the catalog,
  profile tables and run read-only queries. By default it sees the shape of
  each result, never a cell value. A remote PostgreSQL, MySQL, SQL Server,
  CQL, MongoDB, Redis or libSQL connection may be a service that bills each
  statement, so it needs marking once (`gridpnt config set NAME --billed
  off`) before an agent without the spend power can query it;
  `gridpnt status` says `billed: unknown` for those.

Every connection is read-only unless you turn on write mode for it, and even
then each write waits for you to type the connection's name. gridpnt stores
no passwords or tokens. It is one program, driven from the keyboard with vim
keys, for Linux, macOS and Windows.

Least-privilege credentials are the real guarantee: connect as a user or
with a token that can reach only what you mean to expose. gridpnt's own
checks are defence in depth, a second line behind the database's
permissions, not a replacement for them ([SECURITY.md](SECURITY.md)).

## Install

Download the archive for your platform from
[GitHub Releases](https://github.com/ls-ads/gridpnt/releases), unpack it, and
put `gridpnt` (`gridpnt.exe` on Windows) on your `PATH`. Or build it with
`cargo build --release --locked`.

[Install](docs/install.md) covers checking the download, the man page, and
the programs a few connections use, such as the DuckDB command line.

## Quick start

```sh
gridpnt shop.db           # open a SQLite file
gridpnt sales.parquet     # open a data file, through DuckDB
gridpnt config set        # add a connection with the wizard
gridpnt work              # open the connection you called work
```

In the grid, `j` `k` `h` `l` move, `Enter` previews a table, `:` runs a
query, `?` shows every key and `q` quits.
[Getting started](docs/getting-started.md) walks through a first session.

## Works with

- **Relational**: PostgreSQL, MySQL and MariaDB, SQL Server, Oracle, and the
  databases that speak their protocols
- **Warehouses**: Snowflake, Databricks, BigQuery, Redshift, ClickHouse,
  Trino
- **Lakehouses**: Apache Iceberg, Delta Sharing, DuckLake
- **Embedded and files**: SQLite, DuckDB, Parquet and CSV files, Microsoft
  Access
- **Document**: MongoDB, Couchbase, Cosmos DB, Firestore
- **Key-value**: Redis, Valkey, etcd
- **Wide-column**: Cassandra, ScyllaDB
- **Graph**: Neo4j, Amazon Neptune, SPARQL endpoints
- **Search**: Elasticsearch, OpenSearch, Solr, Meilisearch
- **Time series**: InfluxDB, Prometheus, QuestDB
- **Logs**: Grafana Loki, Splunk, CloudWatch Logs Insights, Azure Monitor
- **Vector**: Qdrant, Weaviate, Milvus, Pinecone
- **Spreadsheets and services**: Google Sheets, Excel Online, Salesforce

The [support grid](docs/databases/README.md) lists every database, with its
query language, its ways to sign in and whether it can write.

## Documentation

- [Overview](docs/index.md)
- [Install](docs/install.md)
- [Getting started](docs/getting-started.md)
- [Connections](docs/connections.md)
- [Safety](docs/safety.md)
- [Your editor](docs/editor.md)
- [AI agents](docs/agents.md)
- [Keys](docs/keys.md)
- [Colours](docs/colours.md)
- [Command line](docs/cli.md), also `man gridpnt`
- [Databases](docs/databases/README.md)

The website is [datapnt.com/tools/gridpnt](https://datapnt.com/tools/gridpnt).
See also [SECURITY.md](SECURITY.md), [CONTRIBUTING.md](CONTRIBUTING.md) and
[CHANGELOG.md](CHANGELOG.md).

## Licence

GPL-3.0-only. See [LICENSE](LICENSE).
