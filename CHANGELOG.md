# Changelog

All notable changes to gridpnt are documented in this file.
This project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- The catalog and ERD now show declared foreign keys when HiveServer2 or
  Spanner supplies the relationship metadata. Both Spanner dialects are
  supported.

- **Register gridpnt once per machine** (IFACE-039): `gridpnt install
  mcp-claude-code` with no connection registers `gridpnt mcp` for you
  (`claude mcp add --scope user`), and every session can use it. Started
  with no connection, `gridpnt mcp` serves each connection with an `allow`
  entry in your own connections.ini; each call names its connection, which
  gets the powers both its allowance and the launch flags hold, and a
  `.gridpnt.ini` in the project folder may name the default. `gridpnt mcp
  CONNECTION` still pins a server to one.

- **`ssl_ca` and `tls_server_name` over HTTPS** (DB-039): every connection
  reached over HTTP now takes the CA file and certificate name the
  PostgreSQL, MySQL, SQL Server, Cassandra, MongoDB and Redis connections
  already took (ClickHouse, Trino, Elasticsearch, Druid, the warehouses,
  the cloud services and the rest), and Hive's binary transport does too.
  Without them the operating system's trust store checks the server, as
  before.
- **A refused certificate says why** (DB-020, DB-039, DIST-003): every TLS
  client, over a database's own protocol or HTTPS, stops in the handshake
  and says `certificate refused:` with the reason (`unknown issuer`,
  `name mismatch`, `expired`, ...), read from the TLS library's error
  type; an agent sees the same reason. PostgreSQL now finishes the
  handshake before sending its startup message.
- **`billed` in `status` is a closed list** (SAFE-008, IFACE-024): `yes`,
  `when a warehouse starts`, `unknown` and `no`, listed in docs/cli.md,
  docs/agents.md and the `status` tool's description, and held to it by
  tests.

- **A byte budget for every result** (PERF-003): PostgreSQL, MySQL,
  SQLite, Access and DuckDB results now stop at 16 MiB of values as well as
  at the row cap, as the other databases already did, and say they were
  cut short.
- **Column comments in the catalog** (CAT-001): a column's comment follows
  its type after `--` on PostgreSQL, MySQL, SQL Server, Snowflake,
  BigQuery, Databricks, DuckDB and ClickHouse.
- **Selecting and copying in the result** (NAV-006): `v` selects a block of
  cells and `y` copies it, a line per row with tabs between cells; `c`
  copies the column's name. Inside tmux the clipboard sequence is also sent
  wrapped for passthrough, so `allow-passthrough on` works as well as
  `set-clipboard on`.
- CI checks that every new commit's author is the project's (ENG-004), and
  tests hold the dependency list to its record (ENG-002) and keep telemetry,
  model clients and behaviour settings out (ENG-008, AGENT-009, ENG-003).
- **`--budget SIZE`** (IFACE-015) on `gridpnt mcp` and every operation: the
  most one statement may bill, where the database can say in advance
  (BigQuery's free dry run). Over it nothing runs, even confirmed with the
  spend power, and BigQuery is given it as `maximumBytesBilled`.
- **The grid's views are numbered** (IFACE-021, IFACE-036): the header shows
  the gridpnt badge and 1 data (with the pane you are in), 2 review; `gt`,
  `gT`, `1gt` and `2gt` move between them, and `Shift-Tab` joins `Tab`. `Ctrl-c` quits when
  nothing is running (IFACE-031); `Ctrl-l` redraws and reads the colours
  and review queue again (IFACE-030); `Ctrl-e` at `:` edits the statement
  in your editor (IFACE-038). A bad `colors.ini` no longer stops the grid:
  it uses the default colours and says why at the bottom.
- **`gridpnt install mcp-claude-code|mcp-opencode CONNECTION`** (IFACE-010)
  prints the registration with and without powers; with `--allow` it
  prints the launch flags and the allowance together, and `--run`
  registers it. Also: `--json` may come before the command (IFACE-005),
  and times in text read `YYYY-MM-DD HH:MM:SS` UTC (IFACE-032).
- **`GRIDPNT_HOME`** (IFACE-011) moves all of gridpnt's files into one
  folder. It never moves trust: powers are still granted only from your
  own `connections.ini` where the operating system says it is.
- **An error is always one line** (IFACE-022): a database error with
  detail lines has them joined with `; `.
- **`gridpnt status [TARGET]`** and the MCP tool `status` (IFACE-024): where
  a connection stands, read from gridpnt's own files without opening it:
  across a network or not, writes on or off, the powers held, the catalog
  cache and the proposals by status. An agent's instructions now say to
  call it first.
- **`gridpnt mcp` speaks the stateless MCP version `2026-07-28`**
  (IFACE-019): no `initialize`, each request carries its version and
  client, and `server/discover` describes the server. A version it does not
  speak is refused with the ones it does. What loads at connect is held
  under about 4,000 tokens by a test (IFACE-029), and an argument a tool
  refuses reads the same over MCP as on the command line (IFACE-033).
- **The audit log names who acted** (IFACE-020): each entry has an `actor`,
  `mcp:CLIENTNAME` for an agent, `cli:terminal` or `cli:script` for the
  command line, `tui` for the grid. Every operation from an agent or the
  command line is logged, without its arguments, and so is each statement
  you run in the grid, writes included, but never a cell value. The log
  moves aside at 10 MB, keeping one older file.
- **`gridpnt query format`, `query check` and `erd show`** (IFACE-002,
  IFACE-003), each an MCP tool too (`format_query`, `check_query`,
  `show_erd`). `query format` and `query check` run the language server's
  formatting and checks without an editor and ask nothing of the database;
  `query check` gives the guard's verdict, syntax errors and unknown names,
  and exits 1 on errors. `erd show` is `gridpnt erd`'s new name, its tables
  written with commas; the old form still works.
- **Proposals on the command line and over MCP** (IFACE-017, IFACE-037):
  `gridpnt proposal list` and `proposal show` (`list_proposals`,
  `show_proposal`) give each proposal's status, pending, executed or
  rejected, never a result; without the content power they leave out the
  statement and reason. `gridpnt proposal apply` and `proposal reject` settle
  one at a terminal, as the grid's review queue does; a write needs
  `write = on` and the connection's name typed. Neither is an MCP tool.
  `add_proposal` now answers `proposal_id` and `status: "pending"`.
- `gridpnt config add --dialect` for Spanner (`postgresql` or `googlesql`),
  which tells the language server which SQL a Spanner database speaks.
- **Every SQL dialect in the language server** (M5, waves L3, L4 and L5): each
  SQL dialect now has its own grammar, so syntax errors,
  formatting, quoting, case folding and row-limit actions follow that
  dialect. T-SQL, Oracle (with PL/SQL), Db2, SAP HANA, Teradata and Firebird
  read their procedural code too; Snowflake, BigQuery and Spanner, Databricks
  and Spark, Trino, Redshift and ClickHouse get their own clause words,
  system views and function lists; the SQL-like languages (Druid, Pinot,
  Dremio, Solr SQL, OpenSearch SQL, InfluxDB 3 SQL, QuestDB, TDengine,
  Couchbase SQL++, Cosmos DB SQL, CQL, DynamoDB PartiQL, InfluxQL and SOQL)
  get full features. Function lists are read from the engine where it can
  list them, and never start a stopped Databricks or Snowflake warehouse.
- **ERD export** (MODEL-001): `gridpnt erd` prints an entity-relationship
  diagram of chosen tables, or of every table in a schema, as Mermaid
  `erDiagram` text, and `E` in the catalog copies one for the table or
  schema under the cursor. Columns carry their types and `PK`/`FK` marks,
  and each declared foreign key between two tables in the diagram is a line
  with its cardinality; keys to tables left out are noted on their columns.
  It reads only the catalog, describes only the tables in the diagram, and
  takes at most 200 tables.
- **A Neovim plugin** (M5, wave L9), in `editors/nvim`: plain Lua for Neovim
  0.10 and newer that starts `gridpnt lsp` for every query language and adds
  only what a language server cannot do. `:GridpntRun` sends the statement
  under the cursor, a range of lines or the selection to the gridpnt for the
  document's connection, and when none is running offers to open one in a
  floating terminal, then sends the statement there. `:GridpntConnection`
  and `:GridpntDialect` choose from lists and can write the choice into the
  `gridpnt:` directive; `:GridpntFind` searches every connection's cached
  catalog, then inserts a name or shows its details. The language server
  grew with it: `gridpnt.run` takes a range, the new `gridpnt.describe`
  describes a catalog object, choosing a connection or dialect answers the
  directive edit, and a failed run says whether any gridpnt was running.
  CI tests it headless on Neovim 0.10, 0.11 and 0.12, on Linux, macOS and
  Windows.
- **SPL, ES|QL, SPARQL, AQL, SurrealQL, Redis commands and A1 ranges in the
  language server** (M5, wave L8): a parser for each, completion from the
  catalog and from what the query has built so far (pipeline fields,
  variables, prefixes, keys and sheets), hover cards, signature help,
  diagnostics, formatting, typo fixes and language-specific code actions
  (declare a SPARQL prefix; use Redis's read-only `_RO` commands). Redis
  `GRAPH.RO_QUERY` strings get the full Cypher features inside the quotes.
- **Cypher, KQL and the metrics and log languages in the language server**
  (M5, wave L7): Cypher, KQL, PromQL and MetricsQL, LogQL, LogsQL and
  CloudWatch Logs Insights each get a parser of their own, completion from
  the catalog and from what the query has built so far, hover, signature
  help, type and arity checks, formatting, quick fixes, and rename for the
  names a query gives (variables, `let` names, fields made in a pipeline).
- **JSON query languages in the language server** (M5, wave L6): MongoDB
  (including the mongosh-style shell form), CouchDB Mango, Firestore, the
  vector stores, Solr JSON, etcd, Azure Table (with its OData filter),
  Meilisearch (with its filter) and Firebase get completion drawn from the
  same allowlists the read-only check enforces, hover, diagnostics, formatting,
  outline, highlighting and code actions; MongoDB also gets signature help,
  inlay hints, and rename for aggregation variables and stage-made fields.
- **A SQL engine for the language server** (M5, wave L2): an error-tolerant
  parser and semantic model shared by every SQL dialect. Generic SQL and the
  PostgreSQL, MySQL, SQLite and DuckDB families get clause-aware completion,
  hover, signature help, syntax errors as you type, warnings for unknown
  tables and columns when the cached catalog is complete, go-to-definition,
  references and rename for CTEs and aliases, formatting, code actions
  (expand `*`, qualify columns, quote names, add a row limit) and inlay hints.
  Every other SQL dialect already gets most of this through the generic
  grammar.
- **A language server for every query language** (M5, first wave): `gridpnt
  lsp` now serves all 27 query languages, with or without a target. Each
  document's connection and dialect come from an editor command, a first-line
  `gridpnt:` directive, the launch target or the file extension. Every
  language gets the read-only check's verdict as diagnostics, an outline,
  folding, selection ranges, highlighting, a Run lens that hands the statement
  to the gridpnt beside the editor, and catalog search across every
  connection. SQL also gets completion, hover and signature help with
  function lists read from the engine itself. Completion stays within 20 ms
  with 100,000 tables.
- **Documentation for every database** (ENG-010): one page per database in
  `docs/databases/`, each covering every sign-in method and setting gridpnt
  supports, and a compact support grid generated from `docs/databases.json`.
  General pages cover installing, connections, safety, your editor, AI agents,
  keys, colours and the command line. The same pages are published at
  https://datapnt.com/tools/gridpnt.
- **A man page**, `man/gridpnt.1`, in every release archive (ENG-012).
- **Firebird 3, 4 and 5** (DB-054): its own wire protocol with SRP login and
  wire encryption (ChaCha64, ChaCha, Arc4) written in-house, read-only
  transactions, typed rows including INT128, DECFLOAT and time zones, and a
  guard that refuses what a read-only transaction does not stop (sequences,
  context variables, `WITH LOCK`). Checked live on Firebird 3.0, 4.0 and 5.0.
- **etcd, Azure Table Storage, TDengine, rqlite and Meilisearch** (DB-052):
  each through only its documented read requests, with a fail-closed guard
  for every new query form (etcd ranges, OData table filters, Meilisearch
  searches) and the SQL guard for TDengine and rqlite, credentials from the
  environment, and server-side read-only principals documented. Checked
  live against each with a read-only user or key.
- **SPARQL 1.1 endpoints** (DB-053): the query operation only, behind a guard
  written corpus-first that refuses SPARQL Update, federation through
  SERVICE and Virtuoso's DEFINE pragmas; presets for Jena Fuseki, GraphDB,
  Stardog, Virtuoso, AllegroGraph, QLever, Oxigraph and Neptune; typed
  SELECT rows, ASK, and CONSTRUCT or DESCRIBE as triples; classes and
  predicates in the catalog. Checked live on Oxigraph, Fuseki and Virtuoso.
- **Google Sheets and Excel Online** (DB-049): spreadsheets and OneDrive or
  SharePoint workbooks queried with A1 ranges through the Sheets API and
  Microsoft Graph, header rows named by position in privacy mode, in the
  catalog too.
- **Salesforce** (DB-049): SOQL `SELECT` through the REST API, with a guard
  that refuses the clauses that update tracking or view dates; tokens from
  the `sf` CLI or the environment, sent only to Salesforce hosts.
- **Firebase Realtime Database** (DB-051): reads as one JSON object, sent
  as plain `GET`s with the documented query parameters only.
- **Microsoft Dataverse** (DB-049): its read-only TDS endpoint through the
  SQL Server backend, with an Entra token for the environment itself, sent
  only to Dataverse hosts.
- **Microsoft Access** (DB-050): `.mdb` and `.accdb` files through the
  mdbtools programs, the tables a query names loaded into a read-only
  in-memory SQLite database with bound values, so queries get full SQL.
  Checked live with mdbtools 1.0.1 on the Northwind sample.
- **Lakehouse sources through DuckDB** (DB-048): DuckLake (DuckDB, SQLite or
  PostgreSQL metadata) and Iceberg REST catalogs (OAuth2, token, AWS Glue and
  S3 Tables) attached read-only, with DuckDB allowed only the catalog's own
  directory or URL and the named storage; Delta Sharing shares, whose
  presigned files DuckDB reads with partition values as columns; Avro and
  geospatial files (GeoJSON, FlatGeobuf, GeoPackage layers, shapefiles with
  their sidecars); `az://` and `abfss://` files. Secrets and presigned URLs
  reach DuckDB only on its standard input and are cut out of errors; the
  guard refuses the lakehouse extensions' maintenance functions. Checked live
  against an Iceberg REST catalog, a PostgreSQL-backed DuckLake and Azurite.
- **Splunk** (DB-046): SPL as search jobs over the REST API (start, poll,
  read, cancel), with an allowlist guard written corpus-first that checks
  every command and subsearch and refuses writing and acting commands,
  saved searches, macros and ambiguous text; results capped one past the
  limit on the server; indexes and source types in the catalog; tokens or
  passwords from the environment. Tested against a loopback mock only: a
  live check needs a Splunk instance.
- **Apache Solr** (DB-047): JSON requests to a collection's `/select`
  handler, checked against allowlists of keys, query-parsing parameters,
  query parsers, local parameters and result transformers, with macros
  turned off; JSON facets as rows; SQL to SolrCloud's SQL handler with a
  `LIMIT` added when it has none; collections or cores and their fields
  (declared and sampled) in the catalog; tokens or passwords from the
  environment. Checked live on Solr 9 and 10, standalone and SolrCloud.
- **Grafana Loki and VictoriaLogs** (DB-044): LogQL and LogsQL, each with
  its own guard written corpus-first, over an allowlist of read endpoints;
  log lines and metric results as rows capped one past the limit, labels or
  stream fields in the catalog, tokens or passwords from the environment, and
  tenant headers.
- **Amazon CloudWatch Logs Insights** (DB-045): queries through StartQuery
  and GetQueryResults (StopQuery on cancel), signed with AWS SigV4, refused
  once with a cost warning before they run; log groups and their fields in
  the catalog. The refuse-once warning is now one shared mechanism, which
  DynamoDB's scan warning and Cassandra's `ALLOW FILTERING` warning also use.
- **Azure Monitor Logs** (DB-043): Log Analytics workspaces (Microsoft
  Sentinel's included) and Application Insights apps, queried with KQL
  through the Logs query API and the existing KQL guard, capped one row past
  the limit, with tables and columns from the metadata API and an Entra
  token from `az` (or `AZURE_MONITOR_TOKEN`) sent only to Azure Monitor's
  hosts.
- **TLS for managed clouds** (DB-039): the PostgreSQL, MySQL, SQL Server,
  Cassandra, MongoDB and Redis clients take a CA file (`ssl_ca`, or
  `sslrootcert`) to trust instead of the OS store and a `tls_server_name`;
  PostgreSQL gains `trust_server_certificate` like the others; token logins
  are refused without TLS before a token is minted.
- **Protocol-compatible engines** (DB-040), each checked against a live
  server: Materialize, RisingWave and CrateDB over PostgreSQL; Dolt,
  OceanBase (MySQL mode) and Vitess over MySQL; FerretDB over MongoDB;
  Dragonfly, Garnet and Kvrocks over RESP. Each is a connection type with its
  own default port and a wizard choice. Materialize's, RisingWave's and
  OceanBase's own catalogs stay hidden, Vitess lists its keyspaces rather
  than one tablet's databases, and FerretDB's catalog works without
  `authorizedDatabases`.
- **Redis Cluster, Redis 8 modules, managed caches and FalkorDB** (DB-042):
  queries follow `MOVED`/`ASK` redirects and the catalog scans every
  primary; JSON, Query Engine, time-series, probabilistic and vector-set
  reads run once the server's `COMMAND INFO` flags them read-only; IAM
  tokens for ElastiCache and MemoryDB (SigV4 presigned here, checked against
  AWS's published example), Google tokens for Memorystore and Entra tokens
  for Azure Managed Redis, each only over TLS and only to its own cloud's
  hosts; FalkorDB's `GRAPH.RO_QUERY` as a table.
- **Cloud logins** (DB-041): Aurora DSQL (`type = dsql`, or `auth = dsql`,
  through `aws dsql`), Cloud SQL IAM for PostgreSQL and MySQL (`auth =
  gcloud`, through `gcloud sql generate-login-token`), and managed Prometheus
  on AWS (SigV4 for `aps`), Google Cloud and Azure, plus a `tenant` sent as
  `X-Scope-OrgID` for Grafana Mimir and Cortex.

### Changed

- The editor reuses catalog lookups across statements and starts checking
  edits sooner. This reduces the wait for completions and diagnostics in
  long files connected to large catalogs.

- **There is no `view` command** (IFACE-007): `gridpnt view X` is refused
  like any unknown command. `gridpnt TARGET` opens the grid as before, and a
  file named like a command opens as a path (`gridpnt ./status`) or after
  `--` (`gridpnt -- status`), which works for any target.

- **One install command, the same in every datapnt tool** (IFACE-041):
  `gridpnt install mcp-claude-code` now registers, running the
  `claude mcp add` line and saying in one sentence what it registered and
  at which scope; `--print` shows what it would do and changes nothing.
  `--run` is gone, refused like any unknown flag. Launch flags are spelled
  as `gridpnt mcp` spells them (`--allow-content`, `--deny-queries`,
  `--deny-spend`, `--budget SIZE`); `--allow LIST` still works. The content
  allowance is printed for you and never run. An identical registration is
  left alone; a different one is refused unless `--replace`; an entry that
  takes precedence in the current folder is named. A connection registers
  for the current folder at project scope. Plain output puts every line to
  paste on its own and the rest after `#`; `--json` has the family's
  fields (`target`, `scope`, `line`, `command`, `allowance`, `status`,
  `existing`, `said`).

- **An agent starts with queries and spending on** (IFACE-040): on a
  connection in your own connections.ini, or a file, `gridpnt mcp` lets an
  agent run read-only queries and billed work (each still with
  `confirm: true`) with no flag or allowance. Deny them with
  `--deny-queries`, `--deny-spend` or `gridpnt config set NAME --deny
  queries,spend`. Cell values still need `--allow-content` and the
  connection's `allow = content`, and an agent still never writes.
  `--allow-queries` and `--allow-spend` are accepted and change nothing. An
  agent now holding a power on a connection binds it as an allowed one: its
  host, files, proxy and catalog cache come from its definition and the
  folders the system reports, not from the environment.
- **Every connection you set up is open to an agent** (IFACE-039,
  IFACE-040): a `gridpnt mcp` started with no connection serves each one in
  your own connections.ini with no further step, and a call naming none is
  told the names. `gridpnt config set NAME --deny all` closes one, which is
  then refused as if it did not exist.

- gridpnt is released as one alpha, `v0.1.0-alpha`, rebuilt from `main` and
  overwritten each time a change passes CI; the release-candidate releases
  are gone. `gridpnt --version` now names the commit and its date, such as
  `gridpnt 0.1.0-alpha (4041ca7 2026-12-12)`, and the archives keep the
  same names across rebuilds.

- **A Redis cluster's other nodes may need `nodes`** (DB-042): gridpnt now
  follows a redirect, or scans a primary, with your credentials only to
  the configured host, a host listed in the new `nodes` setting, or over
  checked TLS. So a plain-TCP cluster whose nodes announce other names or
  addresses than `host` now needs them in `nodes`; so does a TLS cluster
  whose node names are not under the configured name's own domain of
  three labels or more (`cache.prod.example.com` covers
  `node-3.prod.example.com`; `cache.example.com` covers nothing), or whose
  name sits in a cloud's shared domain such as `amazonaws.com` or
  `redis.cache.windows.net`.

- **Apache AGE's `cypher()` refusal** (DB-040): a statement calling
  `cypher(...)` is refused as before, now with one sentence saying gridpnt
  runs Apache AGE for browsing and plain SQL only, and does not run its
  graph queries, rather than the bare dollar-quote refusal.
- **`gridpnt run` is gone** (IFACE-008): `run` means executing in every
  datapnt tool, so the old name of `gridpnt send` is now a usage error that
  names `gridpnt send`. The language server's `gridpnt.run` command, the
  nvim plugin's `:GridpntRun`, `require('gridpnt').run()` and its `run` key
  option go too; use `gridpnt.send`, `:GridpntSend`, `send()` and `send`.
- **The action-pin check is the datapnt family's** (CI): it reads every
  form of `uses` (list item, flow mapping, quoted key) in `.yml` and
  `.yaml` files and anchors the commit SHA to the reference itself, so a
  SHA in a comment no longer passes.

- **Agents start with no power** (IFACE-011, IFACE-012, IFACE-013; D-056):
  `allow = content queries spend` (or `none`) in a connection's section
  replaces `agent_privacy`, `agent_comments` and `agent_queries`, which are
  now refused with the line to write instead. `gridpnt mcp NAME` grants a
  power only with its flag, `--allow-content`, `--allow-queries` or
  `--allow-spend`, and only when `allow` permits it in the
  `connections.ini` of the folder the operating system gives as yours,
  never one an environment variable points to; otherwise it refuses to
  start, naming the flag and the file it read. **Agents no longer run
  queries unless granted `queries`**, which was on before: add
  `--allow-queries` and `gridpnt config set NAME --allow queries` to keep
  them. `run_query` is always listed, and a call without the power is
  refused by the power's name. `gridpnt config set NAME --allow LIST`
  states the whole list and asks for the connection's name, as does a
  `gridpnt config edit` that allows more. A granted connection is defined
  by that same file, so a planted one cannot point its name elsewhere.
- **A statement the database warns about no longer runs when an agent
  sends it again** (IFACE-015; D-057). Starting a stopped warehouse, a
  large scan or a billed query needs the `spend` power and `confirm: true`
  on the call; a query that only loads the server needs `confirm: true`.
  On the command line, `--yes` confirms. Results carrying your data have
  a `data_note`, and the `privacy_mode` field is now `content`.
- `gridpnt query run` prints up to the grid's 10,000 rows, not an agent's
  200.
- **The datapnt command-line convention** (IFACE-001, IFACE-002, IFACE-004 to IFACE-009,
  IFACE-018): every command takes `-h`/`--help`, which prints on standard
  output and exits with 0; wrong arguments exit with 2, as does bare
  `gridpnt`, whose usage now goes to standard error; `--to=TARGET` works as
  well as `--to TARGET`. Command words such as `status`, `query` and `view`
  can no longer be connection names, and `gridpnt view TARGET` opens any
  connection or file. Handing SQL to a running gridpnt is now
  `gridpnt send`, `:GridpntSend`, `require("gridpnt").send()` and the
  language server's `gridpnt.send`; the `run` names still work.
  `gridpnt config set` (formerly `add`, which still works) changes only the
  settings given; a change that gives an agent more asks for the connection's
  name, typed at a terminal; `config remove` asks first or takes `--yes`;
  `config check NAME` checks one connection; `config list` shows every agent
  setting; `ls`, `rm`, `delete`, `validate` and `new` are gone. Every MCP
  tool is also a command, `gridpnt NOUN VERB TARGET`, with the same parameters
  and, with `--json`, the same result (`catalog list`, `catalog search`,
  `table show`, `table profile`, `key check`, `duplicates check`, `query run`,
  `proposal add`), and `gridpnt tools` lists them. Three tools are renamed:
  `describe_table` is `show_table`, `check_candidate_key` is `check_key` and
  `propose_statement` is `add_proposal`; `search_catalog` returns `items`. MCP tools
  carry accurate hints, refuse unknown or out-of-range arguments instead of
  clamping them, and page with an opaque `cursor` and `next_cursor` in place
  of `offset`.
- **`gridpnt config add` offers every database by name:** type a name, or
  pick a kind and then a product; all 116 products and their aliases are
  reachable, and the choice is saved as typed (Presto now saves `presto`).
  Every setting has a flag, including the new `--workspace`, `--app`,
  `--timespan`, `--oauth2-server-uri`, `--oauth2-scope`, `--name`,
  `--protocol`, `--version`, `--language`, `--serverless` and `--mdbtools`.
  The wizard-only shortcuts `dbx` and `sf` are gone; `pg` and `n1ql` are now
  type names everywhere.
- The `Y` key copies a SELECT that uses each dialect's own row limit
  (`TOP`, `FETCH FIRST` or `LIMIT`) instead of `LIMIT` everywhere.
- `neptune-sparql` signs with IAM by default, like `neptune`, and both refuse
  the same credentials in connections.ini. Elasticsearch `auth = aws` and
  VictoriaMetrics' managed-cloud `auth` values, which could never work, are
  refused when the configuration loads.
- The README is now a short landing page; the per-database settings moved to
  `docs/`. Tests keep the docs in step with the code: every connection type
  needs a page and a grid row, every `config add` flag must appear in the
  help, the man page and `docs/cli.md`, and every link must resolve.
- `gridpnt config --help` lists every flag and every connection type, from the
  same tables the parser reads; several working flags were missing from it.
- The SQL guard refuses `q'...'` and `nq'...'` strings for every database:
  Firebird and Oracle read them as one string that a lone quote does not
  end, while other dialects split them elsewhere, so a read could hide a
  write. Write such strings with doubled quotes instead.

### Fixed

- SQL Server, rqlite, TDengine, Azure Monitor, SPARQL and Solr SQL now
  apply the 16 MiB result budget alongside the row limit. As with other
  backends, the first row is kept even if it exceeds the budget.
- Debug builds running with test stand-ins redirect out-of-scope home,
  settings and credential paths to a test directory.

- **A write after common table expressions is refused** (SAFE-010): the
  read-only check let through a `WITH` statement whose main statement was
  Teradata's `INS`, `UPD` or `DEL` or SAP HANA's `UPSERT`, since only words
  it knew as writes were looked for. What follows the common table
  expressions must now start a read (`SELECT`, `VALUES`, `TABLE`, Hive's
  `FROM` or a bracket); anything else is refused.

- **The audit log keeps no setting's value and no key read from data**
  (AGENT-006, IFACE-020, IFACE-023): `SET`, `PRAGMA`, `ATTACH`, `CONNECT`,
  `ALTER SESSION` and `ALTER SYSTEM`, and the `CREATE` or `ALTER` of a
  user, role, login, secret, credential, stage, storage, API or
  notification integration, external data source, server or user mapping
  keep only their kind and the name of what they set or make, in every
  masked dialect: `SET fs.s3a.access.key = ...` is logged as
  `SET fs.s3a.access.key`, `PRAGMA key = ...` as `PRAGMA key`,
  `CONNECT u/p@h` as `CONNECT`. A user, role or login's own name is not
  kept. These, the other statements that carry a credential and data
  loaded inline keep no length either, since a key's length gives a
  little of it away. Before, a value written as a bare word or a
  double-quoted token after a setting whose name did not look like a
  credential was logged. A JSON key is kept as a known field only when
  the catalog is a declared schema (the tables and columns of a SQL
  engine), never a key-value or document store's keys or sampled fields,
  in the agent server and the grid alike; and a `$` key only when it is
  one of the language's own operators, such as MongoDB's `$match`.
- **A Redis cluster cannot send your credentials anywhere it likes**
  (DB-042): a `MOVED` or `ASK` redirect, or a primary in `CLUSTER NODES`,
  used to be followed to whatever host it named, signing in there with the
  password or minted token. Now only the configured host, a host listed in
  the new `nodes` setting, or (over checked TLS) an address whose
  certificate verifies for the configured name or a host whose
  certificate verifies for its own name in the configured name's own,
  non-shared domain of three labels or more is followed. A cloud token stays inside its own cloud's domain, a
  public server never sends the connection to a private address, and a
  sixth redirect in a row stops with an error. Anything else is refused,
  naming the host, before any command or credential is sent to it.
- **Keyspaces finds its nonce between other text** (DB-041): the CQL
  challenge's 32-character nonce may be followed by white space, as in
  AWS's own plugin tests. The signed answer now matches AWS's published
  Keyspaces vector exactly, and the shared signer AWS's `get-vanilla`
  SigV4 test case.

- **The first listing on a billed connection is gated** (SAFE-008,
  IFACE-015): on a connection that is billed, or may be, any listing the
  catalog cache does not hold, not only a refresh, needs the spend power
  and `confirm: true` from an agent, by every tool that lists, and `--yes`
  from the person for a recognised billed service; before, an agent could
  list path after path never opened for free. A cached listing still costs
  nothing, and a document store's field sample keeps its own gate.
- **`billed = off` needs the person at a terminal** (SAFE-008, IFACE-009):
  setting it, through `config set` or `config edit`, asks for the
  connection's name typed whatever the connection allows, so a script
  cannot set it ahead of a grant; and the question that allows an agent
  more shows the connection's `billed` setting.
- **Every billed service is held to `status`** (SAFE-008, IFACE-024): the
  test that compares `gridpnt status` with the gate now finds the billed
  types itself, from every name `type =` accepts and every reason gridpnt
  gives, so Athena, BigQuery, DynamoDB, Firestore, Cosmos DB, D1, Azure
  Table storage, the Firebase Realtime Database, MotherDuck and Redshift
  Serverless are covered, and checks the gate for each: refused without
  the spend power where status says billed, sent where it says no.
- **No tool an agent is offered writes** (AGENT-002): a test calls every
  tool `tools/list` gives with writes in its arguments, confirmed and not,
  with every power and `write = on`, on SQLite and on a PostgreSQL mock
  that records what it receives.
- **`gridpnt status` says what the spend gate will do** (SAFE-008,
  IFACE-024): CloudWatch Logs Insights is `billed: yes`, whatever `billed`
  says, since every query is refused until confirmed with the spend power,
  and Snowflake and Databricks say `billed: when a warehouse starts`. A
  test now builds each backend from the same definition and compares its
  gate with `status`, PostgreSQL, MySQL and SQL Server included.
- **Lowering the spend gate on an allowed connection needs its name typed**
  (SAFE-008, IFACE-009, IFACE-015): `billed` from `on` to unset, `on` to
  `off`, or unset to `off`, through `config set` or `config edit`; before,
  only a change to `off` asked.
- **A catalog refresh on a billed connection is gated** (SAFE-008,
  IFACE-015): `list_catalog` and `show_table` with `refresh` on a
  connection that is billed, or may be, need the spend power and
  `confirm: true` from an agent (`--yes` from the person for a recognised
  billed service) before the listing is sent again. The first listing and
  the cached one need nothing.
- SECURITY.md says the grid, the command line and the language server
  follow the person's own proxy environment, which `gridpnt mcp` on an
  allowed connection ignores (IFACE-023). Tests hold the environment label
  to the header row (SAFE-007) and show, for PostgreSQL, DuckDB,
  ClickHouse, Snowflake and Db2, that the stored function list drops a
  user-defined function's description and keeps a built-in's (CAT-003).
- **The audit log keeps no value hidden in a name, a bare word or a key**
  (AGENT-006, IFACE-020): a double-quoted token is masked in SQLite, MySQL,
  BigQuery, ClickHouse, Databricks and SQL Server, where it can be a string;
  a statement that sets or carries a credential (`CREATE`/`ALTER USER`,
  `ROLE` or `LOGIN`, `IDENTIFIED BY`, `SET PASSWORD`, DuckDB's
  `CREATE SECRET`, `CREATE CREDENTIAL`, `CREDENTIALS` and key clauses,
  Redis `AUTH`, `HELLO`, `ACL`, `CONFIG`, `MIGRATE`) and data loaded inline
  (ClickHouse `INSERT ... FORMAT`, an `INSERT` with no `VALUES`,
  `COPY ... FROM STDIN`) keep only their kind; and a JSON key is kept only
  when it is the language's own or a field the cached catalog knows for the
  collection read.
- An error read with content no longer names the connection's own host
  when its definition writes it inside a URL or with a port, nor another
  host in its domain, whatever the suffix (IFACE-023).
- The refusal on a host that may bill, which names `--billed off`, no
  longer has a run of spaces in the middle (SAFE-008).
- A server certificate the operating system's trust store refuses is reported as a certificate failure, to the person and to an agent, from every HTTP backend; Trino no longer takes it for a network failure and retries it.
- **The audit log keeps no literal a dialect writes its own way**
  (AGENT-006, IFACE-020): a statement keeps its shape with `?` for each
  value only in a dialect gridpnt has a tokenizer for and tests literal by
  literal (PostgreSQL, MySQL, SQLite, DuckDB, SQL Server, Oracle,
  Snowflake, BigQuery, Databricks, Trino, Redshift, ClickHouse, JSON
  queries, Redis commands and cell ranges), read in the connection's own
  dialect, so MySQL's, BigQuery's and Databricks's double-quoted strings
  are values. Anything those cannot be sure of, and every other language,
  keeps only its kind: the first keyword or command word and its length,
  such as `SELECT (63 characters)`. Before, double-quoted strings, `$$`
  strings, a backslash before a quote, `.75` and `1e5`, bare UUIDs,
  Splunk terms, LogQL backtick strings, InfluxQL regexes and `//`, `#` and
  nested comments could be logged as written. `audit_statements = full`
  is unchanged.
- **An error read with the content power names no host in any form**
  (IFACE-023): the connection's own host, port and database are taken out
  in any case (Snowflake upper-cases them), and so are a MySQL DSN's
  `tcp(host:port)`, an address after `@` (full-width too) or `=`, IPv6
  addresses with or without brackets, port or zone, and host names with
  no port: one ending in `.com`, `.internal`, `.localdomain` or `.arpa`,
  one of three or more labels ending in another common suffix such as
  `.net`, `.org` or `.io`, or one in the connection's own domain. Dotted
  names such as `main.hr.salaries`, `orders.net` or `t.id` stay.
- **An allowed connection takes no proxy, target or catalog from the
  environment** (IFACE-009, IFACE-011, IFACE-023, CAT-003): under
  `gridpnt mcp`, a connection with an `allow` setting ignores
  `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY` (either case),
  and starts programs without them, and uses only the proxy
  its new `proxy` setting names (`--proxy URL`; changing it on an allowed
  connection needs the name typed). A definition's `proxy` is followed by
  every connection. An allowed Snowflake connection refuses
  `SNOWFLAKE_ROLE` and `SNOWFLAKE_WAREHOUSE` as it refused
  `SNOWFLAKE_DATABASE`, and no longer takes a database, schema, role or
  warehouse from a profile in `~/.snowflake`; an allowed Athena, Redshift,
  DynamoDB or CloudWatch Logs connection with no `profile` refuses
  `AWS_PROFILE` and `AWS_DEFAULT_PROFILE`. Its catalog cache is read and
  written only in the cache folder the operating system reports, never
  where `GRIDPNT_HOME`, `XDG_CACHE_HOME` or `LOCALAPPDATA` point, so a
  planted catalog cannot feed the agent names.
- **The catalog cache holds no comments** (CAT-001, CAT-003): every
  connection's cache keeps names and types only, and comments in a cache
  written before are dropped when it is read. The grid shows comments from
  the database's own listing; after a restart, `R` brings them back.
- **A billed service under another host name is still gated** (SAFE-008,
  IFACE-015): a PostgreSQL, MySQL, SQL Server, CQL, MongoDB, Redis or
  libSQL connection whose host is not plainly your own (this machine, a
  private address, a name with no dot or under `.localhost`, `.local`,
  `.internal` or `.svc`) is taken to be a service that bills each statement,
  such as Amazon Keyspaces' FIPS or VPC endpoints, Cosmos DB's Cassandra
  and MongoDB APIs, Redshift Serverless over PostgreSQL, Astra's CQL proxy,
  or Turso and Upstash behind a custom domain, so an agent needs the
  `spend` power and `confirm: true` for each statement. `billed = off`
  (`gridpnt config set NAME --billed off`) says a connection bills nothing
  by the statement; on an allowed connection it asks for the name typed at
  a terminal.
- **Only agents are stopped for a host gridpnt does not recognise**
  (SAFE-008, IFACE-015): at the command line, only a recognised billed
  service asks for `--yes`; a remote PostgreSQL, MySQL, SQL Server, CQL,
  MongoDB, Redis or libSQL host gridpnt does not recognise runs without
  asking. Over MCP it is still gated, and the refusal is one sentence
  naming `gridpnt config set NAME --billed off`.
- **`billed = on` gates a billed service on a private address** (SAFE-008):
  `billed` is now unset, `on` or `off`. `on` makes each statement billed
  whatever the host, so a service reached through a private endpoint or an
  internal name asks for `--yes` at the command line and for `spend` and
  `confirm: true` from an agent; it needs nothing typed. `config list`
  shows `billed=on` or `billed=off` when set.
- **`status` says whether a connection is billed** (IFACE-024, SAFE-008):
  `billed: yes`, `no` or `unknown`, from the definition alone.
- **The function list cache keeps no user-defined description** (CAT-003):
  `functions-NAME.json` drops the descriptions of user-defined functions on
  write and on read, as the catalog cache drops comments; for Spark, Hive,
  Databricks, Trino, DataFusion, SQLite, Druid and QuestDB, whose lists
  cannot tell built-in from user-defined, it keeps none of the server's,
  and gridpnt's own built-in descriptions are used again on read.
- **A Snowflake warehouse whose state cannot be told is warned about**
  (SAFE-008): with no `warehouse` in the definition, the session's default
  warehouse is found and checked; a failed or empty `SHOW WAREHOUSES` is
  warned about as a suspended warehouse is, and an agent needs the `spend`
  power and `confirm: true` to go ahead.
- **A Redis key listing sends at most 1,100 commands** (SAFE-008): `SCAN`,
  `TYPE` and `TTL` together, across every primary of a cluster; keys past
  the first 500 are listed as `type not asked`, and a refresh within 30
  seconds reuses the last listing. A cluster listing cut short no longer
  reads the rest of its `SCAN` reply as types.
- **Trino turns read-only off only when START is not supported** (SAFE-004):
  a busy coordinator (HTTP 429, a full queue, too few resources) is
  retried and then refuses the statement; any other failure of `START
  TRANSACTION READ ONLY` refuses the statement and decides nothing.
- **`status` reports the TLS a connection negotiated** (DIST-003): with
  `sslmode = prefer`, PostgreSQL, MySQL and SQL Server may carry on in
  plain text, so status says `may be off` until a connection has been
  made, then `off`, `unverified` or `verified` as negotiated, from a note
  kept beside the catalog cache.
- **An allowed connection's home files come from the operating system**
  (IFACE-009, IFACE-011, IFACE-023): for a connection with an `allow`
  setting, `gridpnt mcp` reads `~/` paths and the default credential files
  (`~/.pgpass`, `~/.my.cnf`, `~/.databrickscfg`, `~/.snowflake`, `~/.aws`,
  gcloud's credentials, and `pgpass.conf` under AppData on Windows) from
  the home folder the operating system reports, never from `HOME`,
  `USERPROFILE` or `APPDATA`, which a project's MCP configuration could
  set to sign the agent in elsewhere. When the system cannot say, the
  server does not start. Other connections, and gridpnt's own folders,
  follow the environment as before.
- **Every billed statement passes the spend gate** (SAFE-008, IFACE-015):
  on a service that bills each statement by what it reads or scans
  (Athena, BigQuery, DynamoDB, Firestore, Cosmos DB, D1, Turso, Redshift
  Serverless, Pinecone, Zilliz Cloud, Chroma Cloud, the Firebase Realtime
  Database, Azure Table storage, MotherDuck, Aurora DSQL, Synapse
  serverless, Amazon Keyspaces, Astra DB), an agent's statement, profiling
  and key and duplicate checks included, needs the spend power and
  `confirm: true` before anything is sent. On the command line,
  `gridpnt query run` and `gridpnt table profile` on these services now
  need `--yes` each time, as CloudWatch Logs already did.
- **Catalog samples on billed document stores pass the spend gate too**
  (SAFE-008, IFACE-015): Firestore, Cosmos DB, DynamoDB, Azure Table
  storage and the Firebase Realtime Database learn a table's fields from a
  few billed documents. `list_catalog`, `search_catalog`, `show_table` and
  `show_erd` take `confirm` (`--yes`) and read that sample only with it
  and the spend power; without them they list what needs no billed read
  (DynamoDB's keys, Azure Table storage's system properties, a Realtime
  Database child's `$key`) with a `fields_note` saying the fields were not
  sampled. The grid still samples, and its footer says the first time
  that browsing reads billed documents. `gridpnt lsp` no longer reads the
  sample at all.
- **ElastiCache Serverless and Upstash Redis bill each command**
  (SAFE-008, IFACE-015): known by their hosts or by `serverless = on`, an
  agent's command there needs the spend power and `confirm: true`.
- **The audit log keeps a statement's shape, not its values** (AGENT-006,
  IFACE-020): each value written in a statement is logged as `?` and its
  comments are left out; `audit_statements = full`, set at a terminal
  with the connection's name typed, keeps whole statements. An error is
  logged as its category only.
- **Certificates and plain text show** (DIST-003): `gridpnt status`
  reports `tls` as `off`, `unverified` or `verified`, and the grid's
  footer shows TLS UNVERIFIED while `trust_server_certificate` is on.
- **Trino's read-only mode is decided once** (SAFE-004): a statement's
  own error never turns it off, and a server error on starting the
  read-only transaction is retried, then refused.
- **A warning's kind is the backend's to say** (SAFE-008): whether a
  warning is about money or load no longer depends on its wording.
- **A warehouse that stopped is warned about again** (SAFE-008): Databricks
  and Snowflake ask the warehouse's state before every statement, so one
  confirmed earlier that has since stopped is not restarted unasked.
- **A large SQLite file opens at once the second time** (PERF-001): its
  list of tables is remembered, and used only while the file is
  unchanged; the grid reads the file again in the background after
  drawing. Opening a file no longer reads its whole schema first. The
  catalog cache is now readable only by you on Linux and macOS.
- **An old agent setting no longer stops `gridpnt mcp`** (convention
  A17): with `agent_privacy`, `agent_comments` or `agent_queries` still in
  `connections.ini`, the server starts and every tool answers with the
  command to run, and that command, `gridpnt config set NAME --allow ...`,
  now replaces the old setting instead of failing on it.
- **`gridpnt proposal apply` asks only that standard input be a terminal**
  (convention A16), so it works with standard error sent to a file.
- **A Redis key listing is bounded** (SAFE-008): it sends at most 100
  `SCAN` calls, so a pattern that matches little in a large keyspace no
  longer walks all of it; past that the list says it is incomplete.
- **`--budget` is refused where it cannot be held** (IFACE-015): for any
  database but BigQuery it is a usage error naming the database, rather
  than silently ignored.

- The Neovim plugin no longer uses `vim.lsp.util.character_offset`, which
  Neovim 0.13 deprecates.
- **Stopped warehouses stay stopped:** `gridpnt lsp` never starts a stopped
  Databricks warehouse or resumes a suspended Snowflake one, even when it
  stops partway through a session; once any function read fails, nothing
  more is sent for functions on that connection.
- **Names follow each database's case folding:** "Quote" and catalog
  completion write the name the database will read (PostgreSQL names with
  capitals complete in quotes; Snowflake quotes in upper case).
- Signature help highlights the right parameter in every language.
- Impala function lists include the current database's functions and the
  built-in aggregate and analytic ones; BigQuery user functions come from
  the connection's `location`, or from both US and EU when none is set.
- The SQL engine reads DuckDB `#1`, MySQL `JOIN (t2, t3)`,
  `xmlelement(name x)`, psql `:'var'` and `:"var"`, psycopg `%s` and
  `%(name)s`, and `a=?` without a space.
- **Language server polish:** on a connection with `pin`, no table, label,
  index, collection, log group or sheet outside the pins is called unknown
  (columns are still checked), in every language. KQL warnings never query
  the database. Renaming a Cypher `YIELD` column writes `YIELD label AS x`;
  LogQL rename follows `line_format` and `label_format` templates. MetricsQL
  completion no longer offers words the read-only check refuses. A SurrealQL
  `LET` affects only its own statement. A statement with a syntax error is
  never reformatted. Typing an opening bracket no longer merges the SPARQL or
  MongoDB statements after it. Vector-store filters complete only the
  connected store's keys; MongoDB completes `foreignField` and `$db`.
  Diagnostics beyond syntax carry truthful codes (`arity`, `type`, `case`,
  `refused`, `unknown-function`), and quick-fix titles read one way
  ("Change to `x`").
- **Firebird:** the read-only check now refuses `RDB$RESET_CONTEXT()`, which
  Firebird 5.0.4 added and which clears a whole context namespace inside a
  read-only transaction, just as `RDB$SET_CONTEXT()` sets one.
- Credential hints name every way each database signs in (OpenSearch API
  keys, CouchDB and Couchbase tokens, the cloud logins for PostgreSQL and
  MySQL), and MySQL's token error names `MYSQL_PWD` rather than `PGPASSWORD`.
- **Where signed requests go:** OpenSearch `auth = aws` and both Neptune
  types now sign only for AWS's own HTTPS hosts (or this machine), checked
  before any credentials are read; any host named in the configuration used
  to receive signed requests.
- **MySQL token logins** (`auth = aws`, `azure` or `gcloud`) are refused
  without TLS before a token is fetched, as PostgreSQL already was.
- **Cut-off results:** a Weaviate, Pinecone or Milvus reply that fills the
  store's own ceiling is now marked cut off; Pinecone scans and fetches by
  id page past 10,000 rows instead of stopping there.
- Azure Monitor and Application Insights name the right service when
  refusing `write = on`.
- **Sequences in the SQL guard:** `nextval()`, `setval()`, `NEXT VALUE FOR`,
  `NEXTVAL FOR` and `s.NEXTVAL` advance a sequence and are now writes in
  every SQL dialect. `USE KEYS` and `USE INDEX` hints inside a read are no
  longer taken for a change of database.

- **Guards:** InfluxQL could read a `/` after a field named `not`, or after
  a `*` wildcard, as the start of a regex where InfluxDB divides, so a quote
  inside could hide `INTO` or a second statement; it now follows InfluxDB's
  parser, and a regex may not hold quotes, `;`, `--` or line breaks.
  SurrealQL regex literals (`/.../`) could hide a second statement the same
  way; a `/` whose regex reading would hold a quote, `;`, `#` or a line
  break is now refused. Quoting a sequence function (`"nextval"('s')`,
  `"S"."NEXTVAL"`) no longer gets it past the SQL guard, and `USE KEYS`
  needs a value and `USE INDEX` an index list, so SQL Server can no longer
  read either as a switch of database.
- **Privacy mode for document stores:** ArangoDB, SurrealDB and Couchbase
  results name their columns by position unless the query writes the names
  or reads whole documents of a collection named directly, since a nested
  object's keys can be data (`RETURN d.emailsByUser`, `SELECT VALUE`,
  `SELECT RAW`, `x.*`).
- **Credentials:** a Google token now goes only to Google's API hosts
  (under `googleapis.com`) over HTTPS, a connection's `credentials_file`
  comes before `GOOGLE_OAUTH_ACCESS_TOKEN` (and must exist), and a local
  BigQuery emulator no longer receives a Google token. Cosmos DB's Entra
  token travels only over HTTPS. PostgreSQL sends a clear-text password only
  over TLS, a Unix socket or loopback. Pinecone index hosts must be plain
  host names.
- **Smaller fixes:** fetching vector records by id asks for no more than one
  record past the cap; a Chroma metadata field named `document` appears as
  `payload.document`; DuckDB binds a workbook's or table's views only after
  safe mode confines what it may read; the README's Pinot catalog note.
- **Server-side cancel after a client-side timeout:** Kusto, Spanner, Neo4j
  and the search engines no longer drop their server-side cancel when
  gridpnt's own request timeout fires a moment before the query's deadline.
- **Privacy mode errors with a vendor prefix:** an error such as
  `[Hive http_401] ... Authentication Error: ...` is now classified by its
  prefix, never by the DuckDB error-class heuristic.

- **Snowflake guard, auth, catalog, skeleton, and `gridpnt config` hardening
  (DB-005, SAFE-002, SAFE-009):**
  - Block Snowflake `SYSTEM$*()` admin/side-effect functions (such as
    `SYSTEM$CANCEL_QUERY()`, `SYSTEM$ABORT_SESSION()`, `SYSTEM$WAIT()`, and
    quoted/bracketed variants) in the SQL guard with a small read-only
    inspection allowlist (`SYSTEM$TYPEOF`, `SYSTEM$CLUSTERING_*`,
    `SYSTEM$EXPLAIN_PLAN_JSON`, `SYSTEM$GET_TAG*`, `SYSTEM$WHITELIST`/
    `ALLOWLIST`, `SYSTEM$STREAM_HAS_DATA`/`GET_TABLE_TIMESTAMP`,
    `SYSTEM$PIPE_STATUS`).
  - Preserve non-`.com` Snowflake endpoints (`.snowflakecomputing.cn`, `.mil`,
    `.privatelink`), accept quoted dotted profile names in
    `~/.snowflake/connections.toml`, support legacy `SNOWFLAKE_PRIVATE_KEY_PATH`,
    and honor an explicit `authenticator` (`programmatic_access_token` /
    `oauth`) even when a profile also lists `private_key_file`.
  - Include cross-database (`DB.SCHEMA.TABLE.COL`) and case-distinct
    cross-schema foreign key targets in Snowflake `SHOW IMPORTED KEYS`, quote
    lowercase/mixed-case columns in Snowflake `SELECT` skeletons (and uppercase
    columns on PostgreSQL), pad short ragged `jsonv2` rows with `NULL`, fail
    immediately on `202 Accepted` missing `statementHandle`, escape `\` in
    `SHOW WAREHOUSES LIKE`, and map Snowflake boolean/JSON cast (`100037`,
    `100069`) and invalid-identifier (`002004`) error codes in MCP privacy mode.
  - Prevent INI key/section injection via `\r`/`\n`/`\0` in `gridpnt config add`
    values, reject `#`/`;` in connection names and additional secret flags
    (`--secret`, `--passphrase`, `--pat`, `--private-key-passphrase`), and catch
    malformed INI lines (unclosed `[section`, stray text, keys before sections)
    in `gridpnt config check` and `gridpnt config edit`.
- **SQL guard hardening against comment-line-ending, non-ASCII dollar-quote, and
  quoted/bracketed function-call bypasses (SAFE-002, SAFE-003):** refuse bare
  `\r`, `U+0085`, `U+2028`, `U+2029`, and trailing `\` before a newline inside
  `--` line comments (closing a confirmed SQL Server and DuckDB comment-end
  smuggling vector), require ASCII whitespace after `--`, reject non-ASCII
  dollar-quote tags (`$☃$`) via lookahead without absorbing non-ASCII characters
  into `$` parameter tokens, and block quoted (`"pg_read_file"(...)`,
  `` `load_file`(...) ``) and bracketed (`ARRAY[pg_read_file(...)]`) dangerous
  function calls.
- **DuckDB engine-level single-SELECT wrapping, legacy 1.2.0–2.0.1 support, and
  hardening (DB-007, D-030):** execute all DuckDB user queries through
  `SELECT * FROM system.main.query('<sql>') LIMIT <cap + 1>` (with `EXPLAIN` /
  `EXPLAIN ANALYZE` handled outside the wrapper and error/plan output scrubbed,
  duplicate and pre-1.5 empty-result headers restored via `DESCRIBE`, and a
  hint for dynamic `PIVOT` without `IN (...)`), lower the minimum DuckDB CLI
  version from 2.0.1 to 1.2.0 with version-adaptive flags (`-no-init` /
  `-init`, `-no-agent`, `logging_level`, `max_execution_time`,
  `lock_configuration`), add a 5 s timeout on version checks, disable
  `hive_partitioning` and persistent secrets, force tab delimiters for `.tsv`,
  use 3-part catalog qualification when a schema collides with the database or
  built-in catalog names, isolate spill files in a private `0700` cache
  subdirectory cleaned on drop, keep DuckDB in the terminal's process group
  while killing full descendant trees on cancel/timeout, and report Linux
  `E2BIG` command-line limits clearly.
- **TUI agent review editing (`e`):** refuse flattening multiline SQL that
  contains `--` comments before trailing code or embedded newlines in string
  literals into the single-line `:` prompt, advising `y` to copy into an editor
  instead of silently altering the query.
- Quitting gridpnt now cancels a read that is still running, on every
  backend. A confirmed write is left to finish.
- **Profiling compatibility on MySQL 5.7:** rewrite `check_candidate_key` and
  `check_duplicates` from a `WITH` CTE to a standard SQL-92 derived table
  (`FROM (...) AS _g`) so whole-table uniqueness checks work identically on
  MySQL 5.7 alongside MySQL 8.0/8.4, MariaDB, PostgreSQL, SQL Server, SQLite,
  and Databricks.
- **SQL Server profiling on legacy LOB / XML / spatial columns:** use
  `SUM(CASE WHEN col IS NOT NULL THEN 1 ELSE 0 END)` for non-comparable columns
  and exclude SQL Server's legacy `text` and `vector` types from `COUNT()` /
  `COUNT(DISTINCT)` / `GROUP BY`, preventing `[MSSQL 8117]` errors on legacy
  and SQL Server 2025 tables.
- **SQL Server Windows-1252 `VARCHAR` and `SQL_VARIANT` decoding:** map
  non-UTF-8 `0x80`–`0x9F` bytes through Windows-1252 (CP1252) instead of raw
  Latin-1 control codes, and decode `MONEY`, `SMALLMONEY`, `SMALLDATETIME`,
  `TIME`, `DATETIME2`, and `DATETIMEOFFSET` inside `SQL_VARIANT` columns.
- **Guard hardening for `write = on`, MySQL `--` comments, and server-filesystem
  functions:** refuse `--` without following whitespace/EOL (which MySQL does
  not treat as a comment), block `LOAD_FILE()`, `INTO OUTFILE`/`INTO DUMPFILE`,
  `FLUSH`, `HANDLER`, `PREPARE`, `DEALLOCATE`, and `UNLOCK` in all modes,
  classify semicolon-less session/admin commands (`SELECT 1 EXEC ...`,
  `SELECT 1 SET ...`) and server-filesystem / extension calls
  (`pg_read_file()`, `pg_ls_dir()`, `lo_export()`, `load_extension()`) as
  `Session`, and embedded DDL (`SELECT 1 DROP TABLE ...`) as `Multiple`, so
  they are refused in read-only mode, `write = on`, and `propose_statement`.

### Added

- **Amazon DynamoDB** (DB-022) queried with PartiQL over HTTPS with AWS
  Signature Version 4 (AWS environment, `~/.aws`, SSO and roles; DynamoDB
  Local on this machine without credentials). A PartiQL guard allows only
  `SELECT`. Browse tables with key and index attributes and sampled
  attribute types; pages read only the rows still needed, and a filter
  without the partition key is refused once with a full-table warning.
  Exact numbers, binary as blobs, and nested values as JSON.
- **Azure Cosmos DB for NoSQL** (DB-023) over its REST API with HMAC master
  or read-only keys from `COSMOS_KEY`, or Entra ID tokens from `az login`.
  Queries pass the SQL guard and run in the container named by a
  `-- container:` line or the connection; results page through
  continuations to the row cap. Databases, containers with partition keys,
  and sampled fields in the catalog; privacy mode hides column names taken
  from stored values.
- **Azure Data Explorer (Kusto) and Microsoft Fabric Eventhouse** (DB-024)
  queried with KQL over HTTPS: a fail-closed KQL guard (reading operators,
  harmless `evaluate` plugins, six `.show` commands), every request run
  read-only on the server, one row past the cap requested and read as it
  streams, server timeouts matching gridpnt's, and `.cancel query` on
  cancel. Databases, tables, materialized views and columns in the
  catalog; tokens from `az login` or `KUSTO_TOKEN`.
- **Google Cloud Spanner and Firestore** (DB-025) over their REST APIs with
  Google credentials (service-account or ADC files, a token, or `gcloud`)
  and emulator support that never sends a token. Spanner reads in
  single-use read-only transactions (GoogleSQL and PostgreSQL dialects,
  `INFORMATION_SCHEMA` catalog, streamed results, session-delete cancel);
  Firestore takes a strict read-only JSON query with collections,
  sub-collections and collection groups, and shows each document as a row.
- **Cloudflare D1** (DB-026) over the Cloudflare API with
  `CLOUDFLARE_API_TOKEN`: the SQL guard, SQLite catalog with primary and
  foreign keys, and results read as they arrive up to the row cap. A token
  with only the D1 Read permission keeps the server read-only too.
- **Apache Druid and Apache Pinot** (DB-027): Druid's SQL API in the
  streaming `arrayLines` format with `sqlOuterLimit`, a per-query `timeout`
  and `sqlQueryId` cancel, and an `INFORMATION_SCHEMA` catalog with bound
  names; Pinot queries on a Broker with `timeoutMs` and `clientQueryId`
  cancel, the catalog from the Controller (dimensions, metrics, date-time
  columns, primary keys), errors from `exceptions` with Pinot's code, and an
  optional multi-stage engine.
- **Dremio** (DB-028), Software and Cloud: SQL as jobs with polling, results
  in 500-row pages up to the cap, job cancel on cancel and timeout, a nested
  catalog of sources, spaces, folders and datasets, personal access tokens or
  login with session renewal, and failures named by kind (parse, not found,
  function ...).
- **Apache Hive, Spark Thrift Server and Apache Impala** (DB-029) over
  HiveServer2's TCLIService, with an in-house Thrift binary protocol: TCP
  with SASL PLAIN or NOSASL, TLS, or HTTP(S); asynchronous statements with a
  server-side timeout, paged fetches up to the cap, CancelOperation on cancel
  and timeout, and a catalog from the metadata operations (with primary keys
  where the server has them).
- **InfluxDB** (DB-031): InfluxQL for versions 1 and 2 (and 3's version 1
  API) with a fail-closed InfluxQL guard (`SELECT` without `INTO`, `SHOW`,
  `EXPLAIN`), chunked replies read to the cap with series flattened into one
  table, and InfluxDB 3 SQL as JSON lines; catalogs from `SHOW` or the
  information schema.
- **QuestDB** (DB-032): SQL over the HTTP API (`/api/v1/sql/execute`, or
  `/exec` on older servers) with `limit`, `Statement-Timeout` and cancel
  through `query_activity()`; the PostgreSQL backend now reads column types
  from servers without `format_type`, such as QuestDB's wire protocol.
- **Prometheus and VictoriaMetrics** (DB-033): PromQL with a fail-closed
  validator, instant and range queries (`# range <d> [step <d>]`), series as
  rows with labels as columns, and a catalog of metrics and their labels.
- **Couchbase** (DB-034): SQL++ on the query service with `readonly: true`
  on every request, results read as they arrive up to the cap, a server
  `timeout` per request, cancel through `/admin/active_requests` for
  administrators, `SELECT *` shown as the documents' fields, and a catalog
  of buckets, scopes, collections and `INFER`red fields.
- **SurrealDB, ArangoDB and CouchDB** (DB-035) over HTTP(S), each with its
  own fail-closed guard: SurrealQL reads (`SELECT`, `INFO FOR`, `SHOW
  CHANGES`) with a `TIMEOUT` added and `auth_level` for users defined on a
  namespace or database; AQL without data modification, user functions,
  `CALL` or `APPLY`, read in cursor batches to the cap with `maxRuntime` and
  server-side kill; and CouchDB Mango finds as strict JSON. Documents become
  rows with the server's column order, and privacy mode names columns by
  position when a query builds field names from values.
- **Amazon Neptune** (DB-035): openCypher over HTTPS signed with AWS SigV4,
  the Cypher guard, Neptune's per-query timeout hint, cancel through
  `/openCypher/status`, and labels from the graph summary or a sample.
- **YugabyteDB and Amazon DocumentDB** (DB-036): `yugabytedb` (YSQL on port
  5433), `ycql`, and `documentdb` (MongoDB over TLS, with DocumentDB 4.0's
  `isMaster` and SCRAM-SHA-1 login) connection types.
- **Vector databases** (DB-037): Qdrant, Weaviate, Chroma, Milvus (and Zilliz
  Cloud) and Pinecone over HTTP(S), queried with one JSON vector query for
  every store (nearest records, records by id, or a scan, with the store's
  own filter), collections and fields in the catalog, vectors shown as
  `<vector Nd>`, keys only from the environment, and every read asking for
  at most one record past the cap.
- **Excel workbooks, Delta Lake and Apache Iceberg tables** (DB-038) open in
  DuckDB with its pre-installed `excel`, `delta` and `iceberg` (with `avro`)
  extensions:
  one view per sheet (the sheet names read from the workbook itself), and
  one view per table directory, with DuckDB's safe mode limited to that
  workbook or directory. A missing extension says how to install it;
  gridpnt never installs extensions.
- **Teradata Vantage** (DB-030) through the Teradata Query Service REST API:
  `row_limit` and `rowLimitExceeded` for the cap, `query_timeout`, cancel by
  client id, Teradata error codes in the error prefix, a `DBC` catalog with
  primary and foreign keys, and guarded write mode.
- **Neo4j** (DB-009), including Aura, queried with Cypher over HTTP(S): the
  Query API with typed JSON on Neo4j 5.19 and newer, and the older
  transaction API on 4.4 to 5.18, found once per connection. Every statement
  runs in a server-side read transaction as well as through a Cypher guard
  that allows reading clauses, read-only `SHOW` commands, built-in functions
  and a short list of schema procedures. Browse labels and relationship
  types with sampled property types; nodes, relationships and paths are
  shown as JSON. Results are read as they arrive and stop one row past the
  cap. Cancel and timeout terminate the transaction on the server. Passwords
  come from `NEO4J_PASSWORD`, tokens from `NEO4J_TOKEN`.
- **Redis and Valkey** (DB-021) through an in-house RESP2/RESP3 client over
  TCP or TLS. One read command per input, checked against an allow-list with
  per-command argument rules (no scripts, writes, admin commands, `KEYS` or
  `INFO`). Browse numbered databases and up to 10,000 keys per scan with
  types and TTLs, preview values by key type, and read results to the row and
  byte caps. Passwords come from `REDIS_PASSWORD`, `VALKEY_PASSWORD` or
  `REDISCLI_AUTH`; a least-privilege ACL user is the server-side read-only
  layer.
- **MongoDB** (DB-008) through an in-house OP_MSG and BSON client over TCP or
  TLS with SCRAM-SHA-256 and SCRAM-SHA-1. Run shell-style reads (`find`,
  `aggregate`, `countDocuments`, `distinct`) or read commands as Extended
  JSON; writes, `$out`, `$merge` and server-side JavaScript are refused.
  Browse databases, collections, views and sampled field types; results page
  through cursors to the row cap under a server-side time limit. The password
  comes from `MONGODB_PASSWORD`; a user with only the `read` role is the
  server-side read-only layer.
- **Elasticsearch and OpenSearch** (DB-019). Elasticsearch 8.11+ is queried
  with ES|QL and OpenSearch with OpenSearch SQL, over HTTPS with OS trust-store
  TLS. Browse indices, aliases and data streams with columns from the index
  mapping; authenticate with an API key, bearer token or password from the
  environment, or AWS SigV4 for Amazon OpenSearch Service and Serverless.
  Results stop one row past the cap and report Elasticsearch's silent
  10,000-row limit as cut off; OpenSearch SQL is never sent `fetch_size`,
  which would cut aggregations to 200 rows without saying so. Cancel stops
  the query's root task on the cluster.
- **Apache Cassandra and ScyllaDB** (DB-020) through an in-house blocking CQL
  native protocol v4 client over TCP or TLS. Browse keyspaces, tables,
  materialized views and columns with partition and clustering key badges,
  page through results to the row cap, decode every CQL type (including
  `varint`, `decimal`, `duration`, collections, tuples, user types and
  vectors), and confirm `ALLOW FILTERING` queries by running them twice.
  Passwords come from `CASSANDRA_PASSWORD` or `SCYLLA_PASSWORD`.
- **A guard for each query language** (D-032). The guard now checks every
  query in the language its backend speaks: ES|QL commands are checked
  against a list of reading commands (inference commands are refused), CQL
  allows only `SELECT` and `DESCRIBE`, Cypher allows only reading clauses and
  allow-listed functions and procedures, Redis commands and their arguments
  are checked against an allow-list, MongoDB input is parsed into one command
  document whose command, options and pipeline stages are checked, and a
  language without a classifier is refused outright. The TUI, `gridpnt run`, MCP and the backends themselves
  all use the same check. LSP falls back to name completion for languages it
  cannot parse as SQL, and MCP profiling explains when a database cannot
  profile.
- **Oracle Database, IBM Db2 and SAP HANA** (DB-016, DB-017, DB-018). Connect
  over ORDS, the Db2 REST Service, or a HANA statement endpoint. Installed
  SQLcl, db2, CLPPlus and hdbsql clients provide a command-line alternative.
  The catalog shows schemas, tables, views, nullability and key references.
  All three support schema/table pins, guarded writes, SQL completion and
  aggregate profiling. MCP uses vendor error codes to withhold server detail.
- The SQL guard rejects Oracle procedural blocks and privileged package calls,
  including calls inside a proposed write.

- **Wave 2 SQLite cloud, Redshift Data API, wire-compatible dialects, and
  DuckDB cloud/remote URLs (DB-015, D-032) — zero new crates:**
  - **libSQL / Turso (`type = libsql` / `turso`):** blocking Hrana v2/v3
    `/v2/pipeline` HTTPS client with `libsql://` endpoint normalization,
    `TURSO_AUTH_TOKEN` / `LIBSQL_AUTH_TOKEN` authentication, atomic
    `BEGIN READONLY` / `ROLLBACK` read-only pipelines with `rows_written` /
    `affected_row_count` write detection, `sqlite_master` + `PRAGMA table_info`
    / `foreign_key_list` catalog browsing with PK/FK badges and pins, 50 ms
    interruptible cancellation, and `[libSQL <code>]` prefix error scrubbing.
  - **Amazon Redshift Data API (`type = redshift`):** blocking AWS SigV4
    (`redshift-data`) JSON-RPC client supporting both Serverless (`workgroup`)
    and Provisioned (`cluster`, `db_user`, Secrets Manager `secret_arn`),
    zero-SQL metadata browsing (`ListSchemas`, `ListTables`, `DescribeTable`),
    paginated `GetStatementResult` typed `Field` decoding, `CancelStatement`
    cancellation, `SUPER` / `HLLSKETCH` non-comparable profiling handling, and
    `[Redshift <code>]` prefix error scrubbing.
  - **PostgreSQL, MySQL, and SQL Server wire-dialect compatibility & aliases:**
    added smart-port connection aliases (`cockroachdb` on `26257`, `tidb` on
    `4000`, `starrocks`/`doris` on `9030`, `timescaledb`, `supabase`, `neon`,
    `alloydb`, `greenplum`, `singlestore`, `planetscale`, `azuresql`, `fabric`,
    `synapse`), graceful fallbacks for PgBouncer/Supavisor startup `options`,
    Redshift PG-wire `SET LOCAL statement_timeout` and `ANY(i.indkey)`,
    TiDB/StarRocks/Doris `ER_NOT_SUPPORTED_YET` (`1235`) on `READ ONLY`
    session toggles and uppercase `INFORMATION_SCHEMA` filtering, and Microsoft
    Fabric / Azure Synapse `sys.foreign_key_columns` / `sys.extended_properties`
    / `sys.indexes` restrictions.
  - **DuckDB MotherDuck (`md:` / `motherduck:`) & remote `https://` / `s3://` /
    `gs://` / `r2://` / `hf://` file URLs:** explicit pre-installed `motherduck`
    (`ATTACH ... (READ_ONLY)`) and `httpfs` loading with `allowed_paths` locked
    to the exact URL before `.safe_mode`, refusing embedded tokens and remote
    plain HTTP while keeping local files strictly offline.
  - Expanded `gridpnt config` wizard/flags, privacy corpus, and shared
    conformance suite to **13 backends**.
- **Wave 1 cloud warehouses & analytical engines (DB-011..DB-014, D-032) — zero
  new crates:**
  - **Shared cloud authentication (`src/backend/cloud_auth.rs`):** pure-Rust
    AWS SigV4 signing (`ring` HMAC-SHA256 + `sha2`) with `~/.aws/credentials`,
    `~/.aws/config`, and `aws configure export-credentials` (SSO/assume-role)
    support, plus GCP OAuth 2.0 Service Account RS256 JWT (`ring`), Application
    Default Credentials, `GOOGLE_OAUTH_ACCESS_TOKEN`, and `gcloud` support.
  - **ClickHouse (`type = clickhouse`, DB-011):** blocking HTTP/HTTPS
    `JSONCompact` client with engine-level `readonly=2` (and automatic retry on
    `Cannot modify` for server profiles locked to `readonly=1`), `KILL QUERY`
    server-side cancellation, `system.*` catalog browsing with PK/nullable
    badges and pins, `[ClickHouse <code>]` prefix scrubbing, and SQL guard
    hardening against ClickHouse admin commands (`SYSTEM`, `KILL`, `OPTIMIZE`,
    `EXCHANGE`, `BACKUP`, `RESTORE`) and external-I/O / SSRF table functions
    (`file()`, `url()`, `s3()`, `gcs()`, `remote()`, `executable()`, etc.).
  - **Google BigQuery (`type = bigquery`, DB-012):** blocking REST API v2
    client with zero-cost metadata browsing (datasets, tables, nested
    `STRUCT`/`ARRAY` schemas, PK/FK constraints), zero-cost `dryRun`
    bytes-scanned cost warnings (1 GiB default) + `maximumBytesBilled`, async
    job polling and pagination, server-side `/jobs/{id}/cancel`, and
    `[BigQuery <reason>]` prefix scrubbing.
  - **Trino & Presto (`type = trino` / `type = presto`, DB-013):** blocking
    `/v1/statement` REST client supporting both `X-Trino-*` and legacy
    `X-Presto-*` headers, same-origin validation on `nextUri` redirects,
    server-side `DELETE <nextUri>` cancellation on `Ctrl-c`/timeout/early cap,
    catalog/schema/table/view/column browsing, and `[Trino <errorName>]` prefix
    scrubbing.
  - **Amazon Athena (`type = athena`, DB-014):** blocking AWS SigV4 HTTPS
    JSON-RPC client with zero-cost Glue/Athena metadata browsing (including
    partition keys), workgroup & S3 output location support, paginated
    `GetQueryResults` with automatic header-row stripping, `StopQueryExecution`
    server-side cancellation, and `[Athena <code>]` prefix scrubbing.
  - Added `QueryLanguage` + capability hooks on `Backend`, `gridpnt config`
    wizard/flag support for all 4 engines, 11-backend shared conformance tests,
    and prefix-scrubbing privacy corpus coverage.
- **`gridpnt config` subcommand:** interactive wizard and flag-based CLI
  (`add`, `list`, `show`, `remove`, `path`, `edit`, `check`) for creating,
  updating, and validating `connections.ini` (and `colors.ini`) while
  preserving existing comments/sections, discovering existing `~/.databrickscfg`
  and `~/.snowflake/connections.toml` profiles, and refusing plaintext secret
  flags (`--password`, `--token`, `--private-key`, `--client-secret`).
- **Snowflake backend (DB-005):** pure-Rust blocking Snowflake SQL REST API v2
  (`/api/v2/statements`) client supporting Programmatic Access Tokens (PAT),
  native `ring` RS256 `KEYPAIR_JWT` signing from PKCS#8 PEM files, OAuth 2.0
  bearer tokens, Microsoft Entra ID External OAuth (`auth = azure` via `az`),
  and `~/.snowflake/connections.toml` / `config.toml` profiles while refusing
  plaintext secrets in `connections.ini`. Browses databases, schemas, tables,
  views, columns, primary keys, and foreign keys on Cloud Services without
  waking a suspended warehouse (with pins and disk catalog caching), warns once
  before resuming a suspended warehouse, enforces `MULTI_STATEMENT_COUNT = 1`
  and `QUERY_TAG = 'gridpnt'`, decodes gzip-compressed multi-partition `jsonv2`
  results (`FIXED`, `REAL`, `DATE`/`TIME`/`TIMESTAMP_*`, `BINARY`, `VARIANT`/
  `OBJECT`/`ARRAY`), cancels server-side via `/cancel`, supports guarded
  `write = on`, hardens the guard against Snowflake `//` line-comment smuggling
  and `UNDROP`/`EXPLAIN USING ...`, scrubs `[Snowflake <code>]` errors by
  prefix in MCP privacy mode, skips non-comparable `VARIANT`/`OBJECT`/`ARRAY`/
  `GEOGRAPHY`/`GEOMETRY`/`VECTOR` columns during profiling, and joins the
  7-backend conformance suite.
- **DuckDB backend (DB-007).** The TUI, MCP, and LSP can open DuckDB databases
  and individual Parquet, CSV, TSV, JSON, JSONL, and NDJSON files through the
  installed DuckDB 1.2.0+ CLI. Queries support cancellation, streaming row
  limits, and exact decimals. The catalog shows primary and foreign keys.
- **MySQL / MariaDB backend:** pure-Rust blocking MySQL wire protocol v10 (4.1)
  client (zero new crates, zero `tokio`, zero `unsafe`) supporting `type = mysql`
  and `type = mariadb` over TCP, OS trust-store TLS (`sslmode = require | prefer
  | disable`, optional mTLS client certs, opt-in `trust_server_certificate = on`),
  and Unix domain sockets. Negotiates `caching_sha2_password`,
  `mysql_native_password`, `sha256_password`, `mysql_clear_password` (TLS/Unix
  only, refused over plain TCP), `unix_socket` / `auth_socket`, plus Azure Entra
  (`auth = azure`) and AWS RDS IAM (`auth = aws`), borrowing credentials from
  `MYSQL_PWD` and owner-only (`0600`) `~/.my.cnf` while refusing plaintext
  `password =` in `connections.ini`. Enforces read-only via
  `SET SESSION transaction_read_only = 1` (with legacy `tx_read_only = 1`
  fallback), `START TRANSACTION READ ONLY` + `sql_select_limit` + `ROLLBACK`,
  omits `CLIENT_MULTI_STATEMENTS` and `CLIENT_LOCAL_FILES`, refuses non-resultset
  `OK_Packet` inside `query()`, cancels server-side via out-of-band
  `KILL QUERY <connection_id>`, supports guarded `write = on` (DML and DDL),
  losslessly decodes `BIGINT UNSIGNED`, `DECIMAL`, `BIT`, `JSON`, `GEOMETRY`,
  `ENUM`/`SET`, and `BLOB`, browses `information_schema` lazily with PK/FK
  annotations, pins, backtick quoting, MySQL error-number privacy scrubbing,
  `gridpnt mcp`, `gridpnt lsp`, and 5-backend conformance suite coverage.
- **Full enterprise authentication across all backends:**
  - **SQL Server:** native Windows Integrated Authentication (`auth = windows` /
    `integrated` via Windows SSPI Negotiate/Kerberos with zero-prompt current
    domain user, optional `spn =`), pure-Rust cross-platform MS-NLMP NTLMv2
    (`auth = ntlm` on Linux, macOS, and Windows), Microsoft Entra ID `FEDAUTH`
    (`auth = entra` via `AZURE_SQL_TOKEN` or `az` CLI), named-instance port
    resolution (`server\INSTANCE`) via SQL Server Browser UDP 1434, opt-in
    `trust_server_certificate = on` for internal/dev self-signed certificates
    (including SQL Server's auto-generated X.509 v1 fallback certificate), and
    full-session `PRELOGIN` TLS flight buffering.
  - **PostgreSQL:** `SCRAM-SHA-256-PLUS` with RFC 5929 `tls-server-end-point`
    channel binding, mTLS client certificates (`sslcert`/`sslkey` or
    `PGSSLCERT`/`PGSSLKEY`), Windows SSPI / Kerberos (`AuthenticationGSS` /
    `AuthenticationSSPI`), Unix domain socket connections (`host = /path/to/dir`)
    for local `peer`/`trust` auth with Unix `CancelRequest` support, and cloud
    IAM token borrowing for Azure Entra ID (`auth = azure`) and AWS RDS IAM
    (`auth = aws`).
  - **Databricks:** direct OAuth 2.0 M2M client-credentials exchange
    (`POST /oidc/v1/token` via `client_id` + `DATABRICKS_CLIENT_SECRET`, with
    automatic refresh on 401 and plaintext secret refusal in `connections.ini`)
    and automatic Azure CLI Entra ID fallback (`az login`) on
    `*.azuredatabricks.net` when the `databricks` CLI is not installed.
- **Guarded write mode (opt-in per connection):** add `write = on` in
  `connections.ini` to enable interactive single-statement writes/DDL in the
  TUI while keeping reads on each backend's read-only path, multi-statement
  input refused, and `gridpnt mcp` strictly read-only. Every write/DDL shows
  the connection name, environment badge, and statement and requires typing the
  connection name (`<connection> ALL ROWS` with a distinct warning for
  `UPDATE`/`DELETE` without a top-level `WHERE`). Supported across SQLite,
  PostgreSQL, SQL Server, and Databricks.
- **Agent statement review queue (`a` in the TUI + MCP `propose_statement`):**
  agents can queue read, write, or DDL statements for human review without
  executing them; pressing `a` in the TUI shows pending proposals alongside
  recent agent-run statements from `audit.jsonl`, letting the human run
  (`Enter`/`r`, gated by typed confirmation for writes), edit in `:` (`e`),
  copy (`y`), or reject (`x`).
- **SQL Server backend:** blocking MS-TDS 7.4 wire client with OS trust-store
  TLS (`sslmode = require | prefer | disable`), SQL auth via `MSSQL_PASSWORD`
  / `SQLCMDPASSWORD` (refusing plaintext `password =` in `connections.ini`),
  `ApplicationIntent=ReadOnly`, Azure SQL / Availability Group login routing,
  rolled-back transactions with `SET ROWCOUNT` and non-`SELECT` completion
  checks, server-side TDS `ATTENTION` cancellation and timeouts, full T-SQL
  type decoding (`DECIMAL`/`NUMERIC`, `MONEY`, `DATE`, `TIME`, `DATETIME2`,
  `DATETIMEOFFSET`, `UNIQUEIDENTIFIER`, `PLP` `MAX`/`XML`, `sql_variant`),
  lazy `sys.*` schema/table/column/PK/FK catalog browsing with pins and disk
  cache, SQL Server error-number privacy scrubbing, plus full `gridpnt mcp`,
  `gridpnt lsp`, and 4-backend conformance suite coverage.
- **Primary & foreign key constraints in catalog, LSP, and MCP:** columns
  annotate `pk` and `fk -> target.column` across SQLite (`pragma_foreign_key_list`),
  Databricks Unity Catalog (`table_constraints`, zero extra API requests), and
  PostgreSQL (`pg_constraint`), surfacing in the catalog tree, status bar / `g<`,
  `gridpnt lsp` hover cards, and `gridpnt mcp` `describe_table`.
- **In-memory grid sort and filter:** press `s` in the result grid to cycle
  typed column sorting (`▲` ascending, `▼` descending, off) with exact
  arbitrary-precision decimals and `NULLS LAST`; press `f` for live incremental
  smartcase row filtering (`Esc` restores the prior filter, `F` clears it);
  `:w FILE` exports the active sorted and filtered view.
- **PostgreSQL backend:** blocking wire protocol v3.0 client with OS
  trust-store TLS (`sslmode = require | prefer | disable`), SCRAM-SHA-256 /
  MD5 / cleartext / trust auth via `PGPASSWORD` and `~/.pgpass`, engine-level
  read-only (`default_transaction_read_only = on` + `BEGIN TRANSACTION READ ONLY`),
  Extended Query single-statement enforcement and row caps, `CancelRequest`
  server-side cancel, `statement_timeout`, lazy schema/table/column browsing
  with pins and disk cache, plus full `gridpnt mcp` and `gridpnt lsp` support.
- **Shared backend conformance suite:** cross-backend test harness verifying
  catalog browsing, quoting, typed values, caps, guard refusal, engine-level
  read-only, cancel, and timeout across SQLite, Databricks, and PostgreSQL.
- **SQLite backend:** engine-level read-only (`SQLITE_OPEN_READ_ONLY`,
  `query_only`, authorizer hook, `stmt.readonly()`), catalog tree, previews,
  query timeouts, and interrupt-based cancellation.
- **Databricks backend:** Unity Catalog REST browsing (lazy pagination via
  `table-summaries`, pin short-circuiting, cold Delta Sharing column retry),
  SQL Statement Execution REST API with 10,000-row and 16 MiB caps, server-side
  cancel and 10-minute timeout, stopped-warehouse confirmation, declared-type
  value formatting (nested arrays/maps/structs, hex binary, tidied timestamps),
  OS trust-store TLS, proxy support, and borrowed credentials via
  `.databrickscfg`, `DATABRICKS_TOKEN`, or `databricks auth token`.
- **Read-only SQL guard:** fail-closed, single-statement dialect-neutral
  classifier backed by a 12-group adversarial test corpus.
- **Terminal UI:** Catppuccin Mocha default on transparent background, 8
  built-in themes, custom `colors.ini`, automatic 256-colour and `NO_COLOR`
  degradation, vim navigation, incremental smartcase `/` search, `?` help,
  whole-cell and `g<` cut-off message overlay, OSC 52 yank (including `Y` in
  the catalog pane for a runnable `SELECT` skeleton), on-disk catalog
  cache (`R` to refresh), environment badge, and off-thread `:w FILE` export to
  CSV, JSON, and Markdown.
- **Editor hand-off (`gridpnt run`):** loopback TCP + private secret file with
  connection-name, `pid:NUMBER`, and tmux same-window targeting.
- **LSP server (`gridpnt lsp`):** stdio completion and hover for catalogs,
  schemas, tables/views, columns, aliases, and CTEs over the shared catalog
  cache with automatic reload on refresh.
- **MCP server (`gridpnt mcp`):** stdio Model Context Protocol server with
  privacy mode on by default (shape-only `run_query`, `PIVOT` refusal,
  count-only profiling via `profile_table` / `check_candidate_key` /
  `check_duplicates`, comment stripping, static-category DB error scrubbing,
  `agent_privacy` / `agent_comments` / `agent_queries` settings), private
  append-only JSONL audit log, and adversarial privacy test corpus.
- **CI & release automation:** Linux, macOS, and Windows CI with release binary
  artifacts (`+crt-static` on Windows) and tag-triggered checksummed, attested
  release builds.
