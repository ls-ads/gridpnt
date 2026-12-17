# <img src="docs/icon.svg" width="36" height="36" alt=""> gridpnt

A database adapter for people and MCP agents. Query databases and files from a terminal or an LSP editor.

**Built for humans and agents.** Inspect results in the terminal grid as an agent works. Connections start read-only. The goal is any agent, any database and any IDE. LSP works today. Dedicated extensions, including VS Code, are planned.

**Open by default.** Press **a** in the grid to follow active queries and proposals. An agent can run read-only queries by default. Hide cell contents unless explicitly granted. Use --deny-spend to block billed work. BigQuery supports a per-statement byte limit with --budget. Other backends do not offer that ceiling.

**One Rust stack.** [Open the browser grid](https://datapnt.com/playground/gridpnt/) for local SQLite and CSV files. WebAssembly runs the same Rust interface and SQL guard as the [desktop builds](https://github.com/ls-ads/gridpnt/releases) for Linux, macOS and Windows.

Part of [datapnt](https://datapnt.com/tools/), with [specpnt](https://github.com/ls-ads/specpnt), [filepnt](https://github.com/ls-ads/filepnt), [webpnt](https://github.com/ls-ads/webpnt), [storypnt](https://github.com/ls-ads/storypnt), [modelpnt](https://github.com/ls-ads/modelpnt).

![gridpnt demo](docs/demo.gif)

## What it does

- A keyboard-driven grid in the terminal: browse the catalog, preview
  tables and run queries, then sort, filter, copy and export the results.
- Every connection is read-only unless the person turns on write mode for
  it, and even then each write waits for them to type the connection's name.
- `gridpnt lsp` checks and completes queries in every query language
  gridpnt speaks, and sends them to the gridpnt beside it; the
  [Neovim plugin](docs/editor.md#the-neovim-plugin) adds keys and pickers.
- `gridpnt mcp` lets an agent explore the catalog, profile tables and run
  read-only queries, seeing the shape of each result and never a cell value
  unless the person grants more.
- One program, driven with vim keys, for Linux, macOS and Windows. It stores
  no passwords or tokens.

## Install

gridpnt is in alpha: download the archive for your platform from the
[v0.1.0-alpha release](https://github.com/ls-ads/gridpnt/releases/tag/v0.1.0-alpha),
rebuilt from `main` on every passing change, unpack it, and put `gridpnt`
(`gridpnt.exe` on Windows) on your `PATH`. Or build and install it with
`cargo install --git https://github.com/ls-ads/gridpnt --locked`.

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

## SQL language server

`gridpnt lsp` speaks the Language Server Protocol to any editor: it checks
queries as you type, completes table and column names from the catalog,
and sends a query to the gridpnt beside it.

```sh
gridpnt lsp           # each document chooses its own connection
gridpnt lsp work      # documents use work unless they choose another
```

[Your editor](docs/editor.md) covers setup for Neovim, VS Code and others.

## For agents

```sh
gridpnt install mcp-claude-code   # once per machine
gridpnt install mcp-claude-code --allow-content   # or this, so agents may see cell values
```

One registration serves every session, and every connection you set up
with `gridpnt config set` is usable at once: each call names one, and an
agent can list the names. `config set NAME --deny all` closes one.
Powers, per connection:

- queries: on from the start; run read-only queries (deny with `--deny-queries` or `config set NAME --deny queries`)
- spend: on from the start; billed work, each with `confirm: true` (deny with `--deny-spend` or `config set NAME --deny spend`)
- content: off until granted; cell values, comments and errors need `--allow-content` and `config set NAME --allow content`

The command line and the MCP server offer the same operations.
[AI agents](docs/agents.md) covers billed services and the review queue.
Open agent review with `a` to follow this connection. The open view checks
local changes once per second. Up to four active MCP queries show their
client labels, elapsed time and content and spending permissions. Labels
are supplied by the client. Queries shorter than a refresh can appear only
in history. Closing review leaves running queries alone.

## Security and privacy

Every connection is read-only by default, and an agent never writes to a
database: it may run read-only queries and billed work unless the person
denies them, and sees no cell value until the person grants content. gridpnt stores no passwords or tokens.
Its checks are defence in depth, a second line behind the
database's own permissions, not a replacement for them: least-privilege
credentials are the real guarantee. See [SECURITY.md](SECURITY.md).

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
