# Command line

This page is the manual page, `gridpnt(1)`, in Markdown. Release archives
include the manual page itself; see [Install](install.md#install-the-man-page).

## Synopsis

```
gridpnt CONNECTION
gridpnt FILE
gridpnt -- TARGET
gridpnt config [COMMAND] [ARGUMENTS]
gridpnt mcp [TARGET]
gridpnt lsp [TARGET]
gridpnt send [--to TARGET] [FILE]
gridpnt NOUN VERB TARGET [ARGUMENTS] [--json]
gridpnt tools [TARGET] [--json]
gridpnt status [TARGET] [--json]
gridpnt install TARGET [CONNECTION] [--scope user|project] [LAUNCH FLAGS] [--print] [--replace] [--json]
gridpnt help
gridpnt --help
gridpnt --version
```

## Description

gridpnt is one safe, fast door to every database: in your terminal, in your
editor, and for your AI agent. It opens a connection in a keyboard-driven
grid, serves your connections to an editor as a language server and one
to an AI agent as an MCP server, and accepts SQL sent from an editor.

Every connection is read-only unless its section in `connections.ini` says
`write = on`, and even then each write waits for you to type the
connection's name. gridpnt stores no passwords or tokens: it borrows them
from the environment, your database's own client files and the cloud
command-line tools you are signed in to.

`TARGET` is a connection's name or a file. A connection's name always comes
before a file with the same name. Anything that is not one of the commands
below is taken as a `CONNECTION` or a `FILE`. Command words (`catalog`,
`check`, `config`, `duplicates`, `erd`, `format`, `help`, `install`, `key`,
`lsp`, `mcp`, `proposal`, `query`, `run`, `send`, `settings`, `status`,
`table`, `tools` and `version`) cannot be connection names; a file with
such a name opens as a path, `gridpnt ./status`, or after `--`,
`gridpnt -- status`.

Every command takes `-h` or `--help`, and every option takes its value as
`--name value` or `--name=value`.

## Commands

### `gridpnt CONNECTION`

Opens the connection called `CONNECTION`, a section of `connections.ini`,
in the grid.

### `gridpnt FILE`

Opens a file, always read-only. `.mdb` and `.accdb` files open as Microsoft
Access files, through the mdbtools programs. DuckDB databases, Parquet,
CSV, TSV, JSON, Avro, Excel and geospatial files, Delta Lake and Iceberg
table folders, `md:` (MotherDuck) and remote `https://` or `s3://` URLs
open through the DuckDB command-line program. Anything else opens as a
SQLite database.

### `gridpnt -- TARGET`

`--` ends the command words: `gridpnt -- TARGET` opens a connection or a
file in the grid, whatever its name. There is no `view` command.

### `gridpnt help`

Shows the usage, the main keys and your connections, as `gridpnt --help`
does.

### `gridpnt config`

Prints where `connections.ini` and `colors.ini` are, then lists the
connections. Its commands below never store a password or token.

### `gridpnt config set`

`gridpnt config set [NAME] [OPTIONS]` adds a connection, or changes one.

Without options, at a terminal, it runs the wizard: it asks for `NAME`
(unless given), the database, then only what that database needs, an
environment label, write mode and the powers an agent may be granted. Type the database's name,
any name `--type` takes, or choose a kind of database by number and then
one of its databases. The wizard saves the name you type. Away from a
terminal, it needs options.

With options, `NAME` must come first and nothing is asked. For an existing
connection, the settings given replace those of the same name and the rest
stay; `--force` replaces all of them with the ones given.

A change that allows an agent more of a connection (`--allow` naming a
power the connection did not allow) asks you to type the connection's
name, and is refused away from a terminal, so an agent with a shell cannot
grant itself more. `--allow` is refused when gridpnt's `connections.ini`
is not in the folder your operating system gives as yours, since
`gridpnt mcp` reads allowances only from there.

Either way, it checks the connection as `gridpnt config check` would,
saves it without touching the rest of the file, and prints the
new section, how to open it and where its credentials come from. `add` is
its old name and still works.

### `gridpnt config list`

Lists the connections: name, type, where each points, its `env` and
`write` settings, and the powers an agent may be granted there (`allow`),
`none` included.

### `gridpnt config show`

`gridpnt config show NAME` prints one connection's section.

### `gridpnt config edit`

Opens a private copy of `connections.ini` in `$VISUAL`, or `$EDITOR`, or
else `vi` (`notepad` on Windows). The file is saved only if what you wrote
is valid and `connections.ini` did not change while you edited; then it is
checked as by `gridpnt config check`. A new file starts from a short,
commented example.

### `gridpnt config check`

`gridpnt config check` checks `connections.ini`: its syntax (stray lines,
broken section headers, settings outside a section), then every
connection. Checks `colors.ini` as well when it exists.
`gridpnt config check NAME` checks one connection.

### `gridpnt config remove`

`gridpnt config remove NAME` asks, then removes a connection, keeping the
rest of the file as it was. `--yes` removes it without asking, and is
needed away from a terminal.

The old names `ls`, `rm`, `delete`, `validate` and `new` are refused with
the name that replaced them.
### `gridpnt config path`

Prints the path of `connections.ini`.

### `gridpnt mcp`

`gridpnt mcp [TARGET] [--allow-content] [--deny-queries] [--deny-spend] [--budget SIZE]`
runs a Model Context Protocol server on standard input and output, for an
AI agent. With no `TARGET` it serves every connection in your own connections.ini
except those closed with `deny = all`, each call naming its connection in
`connection` (or the `connection = NAME` a `.gridpnt.ini` in its folder
gives); any other name, existing or not, is refused in the same words. With
a `TARGET` it serves that connection or file alone. It is read-only even on
a connection in write mode: an agent never writes. On a connection in your
own connections.ini, or a file, the agent may run read-only queries and
operations that cost money, each confirmed, unless `--deny-queries`,
`--deny-spend` or the connection's `deny` says otherwise; `--allow-queries`
and `--allow-spend` are accepted and change nothing. It sees cell values
only with `--allow-content` where the connection's `allow` names content:
with a `TARGET`, the server otherwise refuses to start, naming the flag and
the file it read; without one, content is withheld on that connection. `--budget SIZE` (`10GB`, `2GiB`, or bytes) is the most one
statement may bill where the database can say so in advance, which today
is BigQuery: a statement over it never runs, confirmed or not, and
BigQuery is given it as its own cap. For any other database it is a usage
error, since it could not be held. Every operation takes `--budget` on the
command line too. See [Privacy mode](connections.md#privacy-mode). Every statement an agent runs, proposes
or has refused goes to the audit log. See [AI agents](agents.md).

### `gridpnt lsp`

`gridpnt lsp [TARGET]` runs the language server on standard input and
output, for every query language gridpnt connects to. It marks the
statements gridpnt would refuse, outlines and completes queries, and
hands a statement to a running gridpnt when you run it from the editor.
A document uses the connection you choose for it from the editor, or else
the one a `gridpnt:` comment on its first line names, or else `TARGET`
when the document is in the target's query language. When `TARGET` is a
connection, the server starts even if the database cannot be reached, and
answers from the catalog cache. See
[Your editor](editor.md#the-language-server).

### `gridpnt send`

`gridpnt send [--to TARGET] [FILE]` sends SQL from `FILE`, or from standard
input when there is no `FILE` or it is `-`, to a gridpnt running on this
machine. That gridpnt checks it and runs it as if it had been typed at its
`:` prompt; the results stay on its screen. See [Your editor](editor.md#run-sql-from-your-editor).

### Operations

Each operation is also a tool of the MCP server (see
[AI agents](agents.md)), with the same parameters, defaults, limits and
result; `gridpnt tools` lists them. On the command line they run for you,
with everything you can see: cell values, comments and your own queries.
That is why an agent should be given `gridpnt mcp`, not a shell.

| Command | MCP tool | What it does |
|---|---|---|
| `gridpnt status [TARGET]` | `status` | Says where a connection stands, or every connection without `TARGET`, from gridpnt's own files; the connection is never opened. |
| `gridpnt catalog list TARGET [PATH] [--refresh] [--limit LIMIT] [--cursor CURSOR] [--yes]` | `list_catalog` | Lists what the catalog holds under `PATH`, one level down. |
| `gridpnt catalog search TARGET PATTERN [--path PATH] [--limit LIMIT] [--cursor CURSOR] [--yes]` | `search_catalog` | Finds names containing `PATTERN` in the parts of the catalog already read. |
| `gridpnt table show TARGET PATH [--refresh] [--yes]` | `show_table` | Shows a table's or view's columns and their types and keys. |
| `gridpnt table profile TARGET PATH [--columns COLUMNS] [--yes]` | `profile_table` | Profiles a whole table: row count, and nulls and distinct values per column. |
| `gridpnt key check TARGET PATH --columns COLUMNS [--yes]` | `check_key` | Checks whether the columns form a candidate key. |
| `gridpnt duplicates check TARGET PATH --columns COLUMNS [--yes]` | `check_duplicates` | Counts the duplicate combinations of the columns. |
| `gridpnt query run TARGET [SQL] [--yes]` | `run_query` | Runs one read-only statement, from `SQL` or standard input, and prints its rows. |
| `gridpnt query format TARGET [SQL]` | `format_query` | Prints the statement formatted as the language server formats it. |
| `gridpnt query check TARGET [SQL]` | `check_query` | Checks a statement without running it; exits 1 when it has errors. |
| `gridpnt erd show TARGET [TABLES] [--schema SCHEMA] [--yes]` | `show_erd` | Prints a Mermaid ERD of tables from their declared keys. |
| `gridpnt proposal add TARGET [SQL] [--reason REASON]` | `add_proposal` | Queues a statement for you to review in the grid. |
| `gridpnt proposal list TARGET [--limit LIMIT] [--cursor CURSOR]` | `list_proposals` | Lists the proposals for the connection, newest first, with each one's status. |
| `gridpnt proposal show TARGET ID` | `show_proposal` | Shows one proposal and its status. |
| `gridpnt proposal apply TARGET ID` | none: yours alone | Runs a pending proposal through the same check as the grid; a write needs `write = on` and the connection's name typed. |
| `gridpnt proposal reject TARGET ID` | none: yours alone | Rejects a pending proposal without running it. |

`PATH` is written with dots (`main.sales.orders`) and `COLUMNS` with
commas (`id,email`). `--limit` is 100 unless set and at most 500 for
`catalog list` and `proposal list`, 50 unless set and at most 200 for `catalog search`; a page ends with
a `next_cursor` to pass back as `--cursor`. `--refresh` reads from the
database instead of the catalog cache; on a recognised billed service any
listing the cache does not hold, the first of a path or a refresh, needs
`--yes`. `--yes` goes ahead with a statement
the database warns about, such as one that starts a stopped warehouse;
without it such a statement does not run. On a service that bills each
document read (Firestore, Cosmos DB, DynamoDB, Azure Table storage, the
Firebase Realtime Database), `--yes` on `catalog list`, `catalog search`,
`table show` and `erd show` lets them read a few documents to learn a
table's fields; without it they list only what needs no billed read and
say the fields were not sampled. The MCP tools call it `confirm`. `--json` prints the result exactly
as the MCP tool returns it; without it, the result is printed as text.
`gridpnt NOUN VERB --help` shows one operation's parameters.
`proposal apply` and `proposal reject` work only at a terminal, and are
not MCP tools: settling a proposal is yours alone.

### `gridpnt tools`

`gridpnt tools` lists the operations, each with its MCP tool's name.
`gridpnt tools TARGET --json` prints them exactly as the MCP server's
`tools/list` does for `TARGET`.

### `gridpnt install`

`gridpnt install TARGET` registers `gridpnt mcp` with an agent harness
once, for you, so every session can use it, and says in one sentence what
it registered and at which scope: `mcp-claude-code` runs
`claude mcp add --scope user gridpnt -- gridpnt mcp`, `mcp-opencode` merges
the server into your own `opencode.json` in `~/.config/opencode`.
`--scope project` registers for the current folder instead.
`gridpnt install TARGET CONNECTION` registers `gridpnt mcp CONNECTION`,
pinned to it, for the current folder; with `--scope user` every session of
yours serves that one connection. `--print` shows what it would do and
changes nothing. The launch flags are spelled as `gridpnt mcp` spells them and go
into the line unchanged: `--allow-content`, `--deny-queries`,
`--deny-spend` and `--budget SIZE`.
With `--allow-content` it also prints the
`gridpnt config set CONNECTION --allow content` you run once at a terminal,
typing the connection's name (once per connection, when it names none);
install never runs it. If `claude` cannot be started it says so, prints
the line and fails. A registration of
the same name at that scope, read from Claude Code's own files, is left
alone when it is the same; a different one is shown beside the new one and
refused unless `--replace`, which removes it and adds the new one at that
scope only; with `--print` a different one is noted and the exit is 0. An
entry in a scope that takes precedence in the current folder is named and
left alone. Every line you could paste stands alone and the rest start with
`#`; `--json` gives one object with `target`, `scope`, `line`, `command`,
`allowance`, `status`, `existing` and `said`.

### `gridpnt status`

`gridpnt status TARGET` says where a connection stands without opening
it: whether it is across a network, whether writes are on, how much of
its catalog is cached and when that was read, its proposals by
status, and `billed`: `yes` for a recognised billed service or
`billed = on`, `no` for your own host, `billed = off` or a type no billed
service speaks, and `unknown` for a type a billed service speaks on a
remote host gridpnt does not recognise, which an agent cannot query
without the `spend` power until you mark it `billed = off`. CloudWatch
Logs Insights is `yes` whatever `billed` says, since its backend warns
before every query, and Snowflake and Databricks say `when a warehouse
starts`: what `status` says is what the gate does. `billed` is always
one of `yes`, `when a warehouse starts`, `unknown` and `no`. Without
`TARGET` it covers every connection. With `--json` it
prints what the MCP tool `status` returns; an agent gets its own powers
there, and you, at the command line, hold them all.
### `gridpnt erd show`

`gridpnt erd show TARGET [TABLES] [--schema NAME]` prints an
entity-relationship diagram (ERD) of tables as Mermaid `erDiagram` text,
drawn from the primary and foreign keys the database declares. Name the
`TABLES`, with commas between them, the way the catalog's `y` key copies
each, such as `public.orders`; with `--schema`, name them inside that
schema. With no `TABLES`, it draws
every table in the schema `--schema` names, or every table of a database
without schemas, such as a SQLite file. Views are left out unless you
name them.

Each table lists its columns with their types, with `PK` and `FK` beside
its keys. Each foreign key between two tables in the diagram is drawn as a
line; a foreign key to a table left out is noted on its column instead.
When the tables declare no foreign keys, the diagram has no lines and a
comment says so. One diagram takes at most 200 tables.

It opens the connection read-only and reads only what the catalog pane
reads: it runs no query, and describes only the tables in the diagram.
See [Export an ERD](getting-started.md#export-an-erd). With `--json` it
prints the diagram as `show_erd` gives it. `gridpnt erd TARGET [--schema
NAME] [TABLE...]`, its old form, still works.

### `gridpnt query format` and `gridpnt query check`

Both read a statement from `SQL` or standard input and ask nothing of the
database: they run the language server's own formatting and checks, in
the connection's dialect. `query format` prints the statement formatted.
`query check` says whether it would run as a read, and lists every
problem an editor would underline: the check's reason for refusing it,
syntax errors, and tables and columns the catalog does not hold (the
cached catalog, or a local file's catalog read for the check). It exits 1
when there is an error; unknown names are warnings, as in an editor.

## Options

### General

| Option | What it does |
|---|---|
| `-h`, `--help` | Show the usage, the main keys and your connections. |
| `-V`, `--version` | Print `gridpnt` and its version. |

`gridpnt config --help` (or `-h`, or `help`) shows the commands of
`gridpnt config`, every option of `gridpnt config set`, and every type
name; so does `--help` after any `gridpnt config` command. `--help` after
`mcp`, `lsp`, `run` or `erd` shows that command's usage. Help goes
to standard output and exits with 0.

### Options for gridpnt send

| Option | What it does |
|---|---|
| `--to TARGET` | Which running gridpnt to send to: a connection's name (or a file's name), `name:NAME` for a name taken as it is, or `pid:NUMBER` for one process. Without it, the only one running, or the only match in your tmux window. Also `--to=TARGET`. |

### Options for gridpnt erd show

| Option | What it does |
|---|---|
| `--schema NAME` | The schema to draw, or to find the `TABLES` in: `public`, or `main.sales` when a catalog holds the schema. Also `--schema=NAME`. |

### Options for gridpnt config set

Each option sets the connection setting of the same name, with hyphens for
underscores, unless the table says otherwise. All but `--force` take a
value, as `--host db.example.com` or `--host=db.example.com`. Options with hyphens
also take underscores, as `--db_host`. Options that would hold a secret,
such as a password or a token, are refused. The tables say which databases
read each setting; each database's page in the
[support grid](databases/README.md) lists all of its own.

**Every connection**

| Option | What it sets |
|---|---|
| `--type TYPE` | Which database. Required. Each database page lists its type names, and `gridpnt config --help` lists them all. |
| `--env LABEL` | The environment label shown in the status line, such as `prod`. |
| `--pin LIST` | The only parts of the catalog to list, separated by commas. Most network databases. |
| `--write on\|off` | Write mode in the grid, for the SQL databases that offer it. Off unless set. |
| `--allow LIST` | `content` lets `gridpnt mcp --allow-content` give an agent cell values, comments and database errors here. `queries` and `spend` are on by default, so naming them changes nothing. The whole list, separated by commas, or `none`. |
| `--deny LIST` | The powers on by default that an agent does not get here: `queries`, `spend`, separated by commas, `all` to close the connection to agents (an unpinned `gridpnt mcp` then refuses it as unknown), or `none`. It only narrows, so it asks nothing. |
| `--billed on\|off` | `off` says this connection bills nothing by the statement, so an agent's statements there need no `spend` power (see [AI agents](agents.md)). Setting `off`, here or in `config edit`, always asks you to type the connection's name at a terminal, whatever the connection allows; on a connection where an agent is allowed anything, `on` to unset asks the same. `--allow`'s question shows the connection's `billed` setting. `on` says each statement is billed whatever the host, so a billed service reached by a private address or an internal name asks for `--yes` here, and for `spend` and `confirm: true` from an agent; it needs nothing typed. Unset, only a recognised billed service asks at the command line. `config list` shows `billed=on` or `billed=off` when set. |
| `--audit-statements placeholders\|full` | How the audit log keeps this connection's statements: with each value written in them as `?` (the default), or whole. `full` asks you to type the connection's name at a terminal. |
| `--proxy URL` | The `http://` or `https://` proxy for this connection's HTTP traffic, in place of the one `HTTPS_PROXY` and the like name. A connection with an allowance uses this one or none. See [Proxies](connections.md#proxies). |
| `-f`, `--force` | Replace an existing connection without asking. Takes no value. |

**Where the database is**

| Option | What it sets |
|---|---|
| `--host HOST` | A host name, an `https://` URL, or a Unix socket path. Most network databases. |
| `--port PORT` | The TCP port, when not the database's usual one. Most network databases. |
| `--path FILE` | A SQLite, DuckDB, Access or data file, a MotherDuck `md:` name, or a remote file's URL; an Excel Online workbook's OneDrive path; a DuckLake's catalog. |
| `--uri URL` | An Iceberg REST catalog. |
| `--endpoint URL` | A SPARQL endpoint, or a Delta Sharing server used with a token in `DELTA_SHARING_TOKEN`. |
| `--account NAME` | A Snowflake account, or an Azure Table Storage account. |
| `--account-id ID` | Cloudflare D1: the account. |
| `--database-id ID` | Cloudflare D1: the database. |
| `--project ID` | A Google Cloud project: BigQuery, Spanner, Firestore. |
| `--project-id ID` | A Dremio Cloud project. |
| `--instance NAME` | A Spanner instance. |
| `--location NAME` | Where BigQuery runs queries, such as `US` or `EU`. |
| `--region NAME` | An AWS region (Athena, Redshift, DynamoDB, CloudWatch Logs, Neptune, OpenSearch, ElastiCache, MemoryDB, Prometheus, Iceberg on AWS), or a Firebase Realtime Database's region. |
| `--cluster NAME` | A provisioned Redshift cluster. |
| `--workgroup NAME` | An Athena workgroup, or a Redshift Serverless workgroup. |
| `--warehouse NAME` | A Databricks SQL warehouse's id, a Snowflake warehouse, or an Iceberg catalog's warehouse. |
| `--controller URL` | An Apache Pinot controller, which lists tables and schemas. |
| `--system NAME` | Teradata: the Query Service's name for the database. |
| `--org ALIAS` | A Salesforce CLI org alias or user name. |
| `--target-org ALIAS` | The same as `--org`. |
| `--instance-url URL` | A Salesforce instance, for a token in `SF_ACCESS_TOKEN`. |
| `--spreadsheet ID` | A Google Sheets spreadsheet: the id in its URL. |
| `--drive ID` | Excel Online: the OneDrive or SharePoint drive holding the workbook. |
| `--item ID` | Excel Online: the workbook's drive item. |
| `--site ID` | Excel Online: the workbook's SharePoint site. |
| `--share NAME` | A Delta Sharing share. |
| `--storage LIST` | Iceberg: where the table files are; nothing else is read. |
| `--data-path PATH` | DuckLake: where the data files are, when not beside the catalog. |
| `--endpoint-type TYPE` | Iceberg on AWS: `glue` or `s3_tables`. |
| `--replica-set NAME` | MongoDB, DocumentDB, FerretDB: the replica set. |
| `--db-host HOST` | Db2 through its REST service: the database host the service reaches. |
| `--db-port PORT` | Db2 through its REST service: the database port the service reaches. |
| `--workspace ID` | Azure Monitor: a Log Analytics workspace, Microsoft Sentinel's included. |
| `--app ID` | Azure Monitor: an Application Insights app, by its application ID, instead of a workspace. |

**What to read**

| Option | What it sets |
|---|---|
| `--database NAME` | The database. Most databases. |
| `--schema NAME` | The default schema (Snowflake, Trino), or the ORDS schema (Oracle). |
| `--catalog NAME` | The default catalog (Trino, Athena), or a DuckLake's catalog: a `.ducklake` file, `sqlite:FILE` or `postgres:CONNECTION`. |
| `--keyspace NAME` | Cassandra, ScyllaDB, YugabyteDB YCQL: the keyspace that names without one resolve in. |
| `--namespace NAME` | A SurrealDB namespace, or the Iceberg namespace that names without one resolve in. |
| `--bucket NAME` | A Couchbase bucket. |
| `--bucket-scope NAME` | Couchbase: a scope in that bucket. Sets `scope`. |
| `--collection NAME` | Qdrant, Weaviate, Chroma, Milvus, Zilliz, Pinecone or Solr: the collection for queries that name none. |
| `--container NAME` | Cosmos DB: the container for queries with no `-- container:` line. |
| `--table NAME` | Azure Table Storage: the table for queries that name none. |
| `--index NAME` | Meilisearch: the index for searches that name none. |
| `--dataset NAME` | A SPARQL store's dataset, such as Jena Fuseki's. |
| `--repository NAME` | A SPARQL store's repository, such as GraphDB's or AllegroGraph's. |
| `--log-groups LIST` | CloudWatch Logs Insights: the log groups for queries that name none, separated by commas. |
| `--tenant NAME` | A Chroma tenant, the `X-Scope-OrgID` for Prometheus, Mimir or Loki, or `AccountID[:ProjectID]` for VictoriaLogs. |
| `--name NAME` | DuckLake, Iceberg: the name queries use for the lake or the catalog. It is not the connection's name. |

**Signing in**

| Option | What it sets |
|---|---|
| `--user USER` | The user name. Most databases. |
| `--auth MODE` | The sign-in method, where a database has several, such as `pat`, `keypair`, `oauth`, `azure`, `aws`, `gcloud`, `windows` or `ntlm`; each database page lists its own. |
| `--profile NAME` | A Databricks profile in `~/.databrickscfg`, a Snowflake connection in `~/.snowflake/connections.toml`, an AWS profile, or a Delta Sharing profile file. |
| `--role ROLE` | A Snowflake, Trino or Firebird role. |
| `--client-id ID` | An OAuth client: a Databricks service principal, or an Iceberg catalog's client. Its secret comes from the environment. |
| `--oauth2-server-uri URL` | Iceberg: the OAuth2 token endpoint, when it is not the catalog's own. |
| `--oauth2-scope SCOPE` | Iceberg: the scope the OAuth2 token is asked for. |
| `--private-key-file FILE` | Snowflake: a PKCS#8 PEM private key for key-pair sign-in. |
| `--private-key-path FILE` | The same as `--private-key-file`. |
| `--oauth-resource URI` | The Entra ID scope or resource URI, for Snowflake's `auth = azure` and Azure Data Explorer. |
| `--scope URI` | The same as `--oauth-resource`. |
| `--credentials-file FILE` | A Google service account or application default credentials file: BigQuery, Spanner, Firestore, Firebase, Sheets, Google Cloud's managed Prometheus. |
| `--userstore-key KEY` | SAP HANA through hdbsql: an `hdbuserstore` key. |
| `--db-user USER` | Redshift: the database user, for a provisioned cluster. |
| `--secret-arn ARN` | Redshift: an AWS Secrets Manager secret, by its ARN. |
| `--auth-source NAME` | MongoDB, DocumentDB, FerretDB: the authentication database (`admin` unless set). |
| `--auth-level LEVEL` | SurrealDB: where the user is defined, `root`, `namespace` or `database`. |
| `--spn SPN` | PostgreSQL, SQL Server: the Kerberos or SSPI service principal name. |
| `--service NAME` | OpenSearch with `--auth aws`: the signing service, `es` or `aoss`. |
| `--cache-name NAME` | The Redis family on ElastiCache or MemoryDB: the cache whose IAM token to make. |
| `--nodes LIST` | The Redis family: a cluster's other nodes, `host[:port]` separated by commas, that redirects may reach with the login. See [Cluster nodes](databases/redis.md#cluster-nodes). |
| `--serverless on\|off` | The Redis family on ElastiCache: whether the cache is an ElastiCache Serverless cache. Off unless set. |
| `--log-mech MECH` | Teradata: the logon mechanism, `DEFAULT`, `TD1`, `TD2`, `LDAP`, `KRB5` or `JWT`. |

**TLS**

| Option | What it sets |
|---|---|
| `--sslmode MODE` | `require`, `prefer` or `disable`. Most network databases. |
| `--ssl-ca FILE` | A PEM file of CA certificates to trust instead of the operating system's: PostgreSQL, MySQL, SQL Server, Cassandra, MongoDB, Redis. |
| `--sslrootcert FILE` | The same as `--ssl-ca`, by PostgreSQL's name. |
| `--tls-server-name NAME` | The name the server's certificate must carry, when it is not the host: PostgreSQL, MySQL, SQL Server, Cassandra, MongoDB, Redis. |
| `--sslcert FILE` | PostgreSQL, MySQL: a client certificate. |
| `--sslkey FILE` | PostgreSQL, MySQL: the client certificate's private key. |
| `--trust-server-certificate on\|off` | Skip the certificate check, for a test server only. Most network databases. Off unless set. |
| `--wire-crypt on\|off` | Firebird's wire encryption. On unless set; off only for a server on this machine. |
| `--is-ssl-connection on\|off` | Db2 through its REST service: whether the service reaches its database over TLS. |

**Transport and client programs**

| Option | What it sets |
|---|---|
| `--mode MODE` | `ords` or `sqlcl` (Oracle), `rest` or `cli` (Db2), `rest` or `hdbsql` (SAP HANA), `rest` (Teradata). |
| `--connect TARGET` | Oracle through SQLcl: the service, TNS alias or EZConnect target. |
| `--sqlcl-path FILE` | Oracle: the SQLcl program, when not `sql` on your `PATH`. |
| `--cli NAME` | Db2: the command line, `db2` or `clpplus`. |
| `--cli-path FILE` | Db2: the command-line program, when not on your `PATH`. |
| `--hdbsql-path FILE` | SAP HANA: the hdbsql program, when not on your `PATH`. |
| `--transport MODE` | Hive, Spark, Impala: `binary` or `http`. |
| `--http-path PATH` | Hive, Spark, Impala: the HiveServer2 HTTP path (`cliservice` unless set). |
| `--sasl on\|off` | Hive, Spark, Impala: SASL PLAIN sign-in on the binary transport. |
| `--api-version N` | Salesforce: the REST API version, such as `62.0`. |
| `--version N` | InfluxDB: the server's version, `1`, `2` or `3`. `1` unless set. |
| `--protocol NAME` | Trino: `presto` sends Presto's headers, as `--type presto` does. |
| `--mdbtools DIR` | Access: the folder holding the mdbtools programs, when they are not on your `PATH`. |

**Query behaviour**

| Option | What it sets |
|---|---|
| `--header on\|off` | Sheets, Excel Online: whether the first row of a range names the columns. On unless set. |
| `--level LEVEL` | rqlite: the read consistency, `none` (the default), `weak`, `linearizable` or `strong`. |
| `--multistage on\|off` | Apache Pinot: the multi-stage engine, for joins and subqueries. |
| `--multi-stage on\|off` | The same as `--multistage`. |
| `--max-bytes-billed N` | BigQuery: the most bytes a query may bill; a hard cap. |
| `--output-location URL` | Athena: where query results are written, such as `s3://bucket/prefix/`. |
| `--language NAME` | InfluxDB 3: `sql` (the default) or `influxql`. |
| `--dialect NAME` | Spanner: `postgresql` for a database in Spanner's PostgreSQL dialect, else `googlesql` (the default). The language server reads the connection's queries in this dialect; gridpnt itself asks the database when it connects. |
| `--timespan SPAN` | Azure Monitor: the ISO 8601 duration every query covers, such as `P1D`. |

## Files

| File | Linux and macOS | Windows |
|---|---|---|
| Connections | `$XDG_CONFIG_HOME/gridpnt/connections.ini`, by default `~/.config/gridpnt/connections.ini` | `%APPDATA%\gridpnt\connections.ini` |
| Colours | `colors.ini` beside `connections.ini` | `%APPDATA%\gridpnt\colors.ini` |
| Catalog cache | `$XDG_CACHE_HOME/gridpnt/catalog-NAME.json`, by default in `~/.cache/gridpnt` | `%LOCALAPPDATA%\gridpnt\catalog-NAME.json` |
| Function lists, for `gridpnt lsp` | `functions-NAME.json` beside the catalog cache | `%LOCALAPPDATA%\gridpnt\functions-NAME.json` |
| Audit log | `$XDG_STATE_HOME/gridpnt/audit.jsonl`, by default in `~/.local/state/gridpnt` | `%LOCALAPPDATA%\gridpnt\audit.jsonl` |
| Agent proposals | `proposals.jsonl` beside the audit log | `%LOCALAPPDATA%\gridpnt\proposals.jsonl` |
| Running grids, for `gridpnt send` | `$XDG_RUNTIME_DIR/gridpnt/PID.ini`, or `run/PID.ini` in the cache folder when `XDG_RUNTIME_DIR` is not set | `%LOCALAPPDATA%\gridpnt\run\PID.ini` |

In the name of a catalog cache or function list, `NAME` is the
connection's name (for a SQLite file, `file-` and the file's name and a
hash of its full path) with every character other than a letter, a digit, `-`
or `_` replaced by `_`. On Linux and macOS, the audit log, proposals and
running-grid files are readable only by you. `GRIDPNT_HOME` moves all of
them; see [Environment](#environment).
[Safety](safety.md#files-gridpnt-keeps) says what each one holds.

## Environment

| Variable | What it does |
|---|---|
| `GRIDPNT_HOME` | One folder for all of gridpnt's files, on every system: `connections.ini` and `colors.ini` in it, the catalog cache in `cache` and the audit log and proposals in `state` inside it. It moves files, never trust: an agent's power is granted only from the `connections.ini` in the folder your operating system gives as yours, and a connection a power is granted for is defined only there. |
| `XDG_CONFIG_HOME` | The folder for `connections.ini` and `colors.ini` (Linux, macOS). |
| `XDG_CACHE_HOME` | The folder for the catalog cache (Linux, macOS). A connection that allows an agent a power keeps its cache in the folder your operating system reports instead, whatever this, `GRIDPNT_HOME` or `LOCALAPPDATA` say. |
| `XDG_STATE_HOME` | The folder for the audit log and proposals (Linux, macOS). |
| `XDG_RUNTIME_DIR` | The folder for running-grid files (Linux, macOS). |
| `HOME` | The base of the default folders, and of `~` in settings. |
| `APPDATA`, `LOCALAPPDATA`, `USERPROFILE` | On Windows: the folder for settings; the folder for the cache, audit log, proposals and running-grid files; and the home folder. |
| `VISUAL`, `EDITOR` | The editor `gridpnt config edit` opens. |
| `NO_COLOR`, `TERM`, `COLORTERM`, `WT_SESSION` | How many colours to use; see [Colours](colours.md#fewer-colours). |
| `TMUX`, `TMUX_PANE` | Let `gridpnt send` prefer the gridpnt in your tmux window. |
| `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY` | The proxy for connections over HTTP; see [Proxies](connections.md#proxies). |
| `DATABRICKS_CONFIG_FILE`, `SNOWFLAKE_HOME` | Where Databricks and Snowflake profiles are, for those connections and the wizard. |
| `PATH` | Where gridpnt finds the programs some connections use, such as `duckdb`, the mdbtools programs, `az`, `aws` and `gcloud`. |

Credentials come from variables of each database's own, such as
`PGPASSWORD`; each page in the [support grid](databases/README.md) lists
them.

## Exit status

- **0**: success. For the grid, you quit.
- **1**: an error: the connection could not be opened, `connections.ini`
  is not valid, `gridpnt send` was refused or found no
  gridpnt, or `gridpnt erd` found no such table or schema.
- **2**: the arguments were wrong: an unknown command or option, a
  missing or extra argument. `gridpnt` with no arguments prints its usage
  on standard error and exits with 2.
- `gridpnt lsp` exits with 0 when the editor sends `shutdown` before
  `exit`, or closes its input, and with 1 when `exit` comes without
  `shutdown`.

## Examples

```sh
gridpnt shop.db                    # a SQLite file
gridpnt sales.parquet              # a data file, through DuckDB
gridpnt config set                 # the wizard
gridpnt config set shop --type postgres --host db.example.com --database shop --user reader --env prod
gridpnt shop                       # open it
gridpnt send --to shop query.sql    # send a file of SQL to it
gridpnt erd show shop --schema public   # an ERD of one schema, in Mermaid
gridpnt erd show shop.db > shop.mmd     # every table of a SQLite file
gridpnt mcp shop                   # serve it to an AI agent
gridpnt lsp shop                   # serve it to an editor
gridpnt lsp                        # serve every connection to an editor
```

## See also

- The documentation: [Overview](index.md), [Connections](connections.md),
  [Safety](safety.md) and the [support grid](databases/README.md).
- The gridpnt website:
  [datapnt.com/tools/gridpnt](https://datapnt.com/tools/gridpnt)
