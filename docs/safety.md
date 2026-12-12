# Safety

gridpnt is built to fail closed: when it cannot be sure a query only
reads, it refuses it. This page explains the layers that keep a connection
read-only, what write mode and privacy mode change, and what each layer
cannot stop.

## Three layers

1. **gridpnt's read-only check.** Every query passes it on its way to the
   database, whether you typed it, sent it from your editor or an agent
   asked for it. It refuses anything but a single read.
2. **The server's own refusal.** For many databases the server itself
   refuses writes on the path gridpnt uses. Either gridpnt turns on the
   database's read-only mode (it opens SQLite and DuckDB files read-only,
   runs PostgreSQL and Spanner queries in read-only transactions, and asks
   Azure Data Explorer to run each request read-only), or it calls only
   endpoints that cannot write.
3. **Your credentials.** A user, role or key that can only read is the one
   guarantee that holds whatever happens above it. Many databases (Redis,
   MongoDB and Databricks among them) have no read-only session at all, so
   there such credentials are the only layer beyond gridpnt's check. Each
   database page says how to make them.

The "Read-only on the server" column of the
[support grid](databases/README.md) says how far these layers reach for
each database:

- **Yes**: the server itself refuses writes on the path gridpnt uses.
  Either gridpnt turns on the database's read-only mode (a read-only
  transaction, session or file open), or gridpnt only calls endpoints that
  cannot write.
- **Read-only role**: safe once you give gridpnt a user, role or key that
  can only read; gridpnt's own check still applies.
- **No**: gridpnt's read-only check is the only barrier.

If a server refuses the read-only mode gridpnt asks for, gridpnt carries
on with its own check alone, as it does for databases with no such mode,
and says so: the footer shows `SERVER NOT READ-ONLY` beside the
`READ-ONLY` badge, and `gridpnt status` shows `server_read_only` with the
server's reason.

Use every layer you can. The check and the server's read-only mode protect
you from mistakes; only the credentials protect the data from everything
else.

## The read-only check

The check reads a query and decides what kind of statement it is: a read,
a write, a change of structure or permissions, a session or administrative
command, more than one statement, nothing at all, or something it does not
recognise. Only a read runs, unless the connection is in
[write mode](#write-mode). It is not a full parser: it is a small lexer
that finds the real keywords past comments, strings and quoted names, and
it follows two rules.

**Fail closed.** Anything the check does not recognise is refused. A wrongly
refused query is an annoyance; a wrongly allowed one is an incident.

**Refuse what databases read differently.** Databases disagree on how some
strings and comments end. If two of them could read the same text
differently, a statement could hide in the difference, so the check refuses
the text rather than guess. That covers, for example, a backslash before a
quote, nested block comments, `/*!` comments (which MySQL runs), `#` and
`//` (comments in some databases, operators in others), dollar-quoted
strings and Oracle's `q'...'` strings.

For SQL, a read starts with `SELECT`, `WITH`, `VALUES`, `SHOW`, `DESCRIBE`
or `DESC`, or is an `EXPLAIN` of a read (some databases run the statement
they explain). Even then it is refused when it contains:

- anything that changes data, such as `SELECT ... INTO`, a common table
  expression that deletes, or advancing a sequence with `nextval()` or
  `NEXT VALUE FOR`;
- a session or administrative command, such as `SET`, `USE`, `PRAGMA`,
  `ATTACH`, `CALL` or `EXEC`;
- a function that reads the server's files or reaches another system, such
  as `pg_read_file()`, `load_extension()`, ClickHouse's `url()` and `s3()`,
  or Oracle's `UTL_HTTP`;
- a second statement.

Databases that speak another language (MongoDB, Redis, Cassandra, Neo4j,
Elasticsearch, Prometheus, Splunk and the others) each have a check of
their own, built on the same two rules. Each database page says what its
check lets through.

A refusal names the reason, such as
`refused (read-only): DELETE changes data`. If a query you need is
refused, rewrite it as a plain read; if you believe the refusal is wrong,
please report it (see [Reporting a problem](#reporting-a-problem)).

Your editor shows the same verdict before anything runs. The language
server checks each statement with this check, as you type, and marks the
ones the connection would refuse, with the reason; see
[Your editor](editor.md#what-each-language-gets). It is a preview, not
another layer: the statement is checked again wherever it runs.

## Limits

- A result keeps at most 10,000 rows. When there were more, the status line
  says `TRUNCATED`, so a cut-off result is never mistaken for a whole one.
  Some databases stop at a limit of their own without saying whether there
  was more; a result that fills such a limit is marked too, even when
  nothing was left out.
- A table preview reads up to 1,000 rows.
- A query is cancelled after 10 minutes. `Ctrl-c` stops it sooner, and
  quitting stops a read that is still running. Where the database can
  cancel a query, gridpnt cancels it there too; over plain HTTP APIs it can
  only stop waiting, and each database page says which applies.
- A query that would cost money or load the server badly is refused once,
  with a warning; run it again to go ahead. That happens before a query
  would start a stopped Databricks or Snowflake warehouse, before a
  BigQuery query that would scan 1 GiB or more (gridpnt asks BigQuery for a
  free dry-run estimate first), and for DynamoDB scans, Cassandra's
  `ALLOW FILTERING` and CloudWatch Logs Insights queries.

## Write mode

Write mode is off for every connection until you add `write = on` to its
section. Then a single write or change of structure runs only after you
type the connection's name in a confirmation that shows the statement and
its environment, and `UPDATE` or `DELETE` without `WHERE` asks for
`ALL ROWS` as well. Multiple statements, session commands and anything
unrecognised stay refused. Agents and the language server never write,
whatever the setting: a statement you run from your editor goes to the
grid, which asks as above. [Write mode](connections.md#write-mode) has
the details.

## Privacy mode

Privacy mode governs what an AI agent sees through `gridpnt mcp`. An agent
works in it unless you grant the `content` power, both in your own
`connections.ini` and when the server starts (see
[Privacy mode](connections.md#privacy-mode)); an agent cannot change
either. While it is on:

- `run_query` returns the shape of a result (column names and types, the
  row count, whether it was cut short and how long it took), never a cell
  value.
- Database error messages are replaced by fixed ones, both in replies and
  in the audit log, so an error that quotes a value cannot leak it.
- Catalog comments are left out.
- Columns that a database names after stored values, such as a
  spreadsheet's header row or the keys of a document, are named by
  position instead (`column_1`, `column_2` and so on), in results and in
  the catalog alike.
- `PIVOT`, and Kusto's `pivot` and `bag_unpack`, are refused, since they
  turn cell values into column names.

Whatever the setting, the profiling tools return counts only: row counts,
null counts and rates, distinct counts, uniqueness and duplicate groups.
They never return minimums, maximums, sample rows or the duplicated values.

**What privacy mode does not stop.** It is not differential privacy. While
an agent may run its own queries, a hostile or prompt-injected agent can
still learn individual facts slowly, from row counts, errors or timing
(`WHERE salary > 100000` returns a count, after all). On sensitive
connections, grant no `queries` power, leaving only the catalog and
profiling tools, and rely on read-only credentials, views and column masks
as the real boundary. [Privacy mode](connections.md#privacy-mode) lists
the powers, and [AI agents](agents.md) the tools.

## Audit log

gridpnt appends to a local audit log what is done to your databases, and
by whom, whatever the privacy setting: every operation an agent calls and
every one you run with `gridpnt NOUN VERB`, with each statement run,
proposed or refused, including those gridpnt writes for the profiling
tools. The statements you run in the grid are logged too, writes
included: this is new, and stays on your machine. Browsing in the grid,
such as a table's preview, is not logged, and neither is anything the
language server does, since it runs no statement. No entry holds a cell
value, and none of the database's error text: an error is kept as its
category only.

Where gridpnt reads a language's literals for certain, a statement is
kept with every value written in it replaced by `?`, and its comments
left out, so `WHERE ssn = '123-45-6789'` is stored as `WHERE ssn = ?`.
That is the SQL of PostgreSQL, MySQL, SQLite, DuckDB, SQL Server, Oracle,
Snowflake, BigQuery, Databricks and Spark, Trino and Athena, Redshift and
ClickHouse, and the engines that share their dialect; a query written as
one JSON object, whose keys are kept; a Redis command, kept as its
command word with a `?` for each argument; and a spreadsheet's cell
range, which holds no value. Even in those, a statement with something
databases read differently, such as a backslash before a quote, a
`$$`-quoted string or a nested comment, or a string that never ends, is
kept like every other language's: as its kind only, the first keyword or
command word and its length, such as `SELECT (63 characters)`. A Splunk
search keeps `search` or the command after its first `|`, and a
VictoriaLogs query only its length, since their first words may be values.

A statement that may hold a password or a key keeps no length, since how
long it is gives away a little of the key, and nothing after the name of
what it sets or makes. `SET`, `PRAGMA`, `ATTACH`, `ALTER SESSION` and
`ALTER SYSTEM` keep their kind and the setting or database name, such as
`SET fs.s3a.access.key` or `PRAGMA key`, never the value. The `CREATE` or
`ALTER` of a secret, credential, stage, integration, external data
source, server or database link keeps its kind and the object's name,
such as `CREATE STAGE st`. `CONNECT` and the `CREATE` or `ALTER` of a user,
role, login, group or user mapping keep their kind alone, such as
`CREATE USER`: a user's name is half of a login. Any other statement that
carries a credential (`IDENTIFIED BY`, a key clause in `COPY`, a
replication source's password, Redis `AUTH`, `HELLO`, `ACL`, `CONFIG` and
`MIGRATE`) and data loaded inline (`INSERT ... FORMAT`, `COPY ... FROM
STDIN`) keep only their first word. A JSON query keeps a key only when it
is the language's own, such as MongoDB's `$match`, or a column the
catalog of a SQL database knows; a key or field name a key-value or
document store read from your data is masked.
To keep whole statements for a connection, set
`audit_statements = full` with `gridpnt config set NAME
--audit-statements full` at a terminal; it asks you to type the
connection's name, and a script or an agent cannot turn it on.

| System | File |
|---|---|
| Linux, macOS | `$XDG_STATE_HOME/gridpnt/audit.jsonl`, or `~/.local/state/gridpnt/audit.jsonl` when `XDG_STATE_HOME` is not set |
| Windows | `%LOCALAPPDATA%\gridpnt\audit.jsonl` |

Each line is one JSON object:

| Field | What it holds |
|---|---|
| `time` | When, in UTC, such as `2026-11-28T09:14:03Z` |
| `actor` | Who acted: `mcp:` and the name the agent's client gives (`mcp:unknown` without one), `cli:terminal` or `cli:script` for the command line, or `tui` for the grid |
| `connection` | The connection's name |
| `tool` | The operation's MCP tool, such as `run_query` or `list_catalog`; `query` or `write` for the grid |
| `statement` | The statement itself; empty for an operation that runs none, whose arguments are not logged |
| `classification` | What the check made of it: `read`, `write`, `ddl`, `session`, `multiple`, `empty` or `unknown`; `none` with no statement |
| `row_count` | Rows returned, when it ran |
| `truncated` | Whether the result was cut short |
| `elapsed_ms` | How long it took |
| `outcome` | `ok`, `error`, `refused` or `proposed` |
| `error` | Why it failed or was refused, when it did; a fixed message in privacy mode |

On Linux and macOS the file is readable only by you, in a folder only you
can open. When it passes 10 MB gridpnt moves it to `audit.jsonl.1`,
replacing the one before, and starts a new one, so it never holds more
than about 20 MB; delete either when you no longer need it. The grid's
agent review queue (`a`) reads it to show what agents have run on the
connection you have open; nothing gives an agent what you ran.

## Files gridpnt keeps

Besides your settings, gridpnt writes a few files of its own:

- **The catalog cache**, one file per connection for most databases
  reached over the network, and one per SQLite file, so the catalog
  appears at once the next time. It holds names and types, never comments
  or query results; the grid shows comments from the database itself. On
  Linux and macOS it is readable only by you; on Windows it takes the
  permissions of your profile folder. A connection that allows an agent a
  power reads and writes it only in the folder your operating system
  reports, never one an environment variable names. A SQLite
  file's copy is used only while the file is unchanged (see
  [SQLite](databases/sqlite.md#notes)). DuckDB and Access files have none.
- **Function lists**, which the language server keeps beside a
  connection's catalog cache once it has read the database's functions:
  their names, arguments and descriptions, never query results.
- **The audit log** and **agent proposals**, described above and in
  [AI agents](agents.md). On Linux and macOS only you can read them.
- **A file for `gridpnt send`** while the grid is open, holding the port it
  listens on and a random secret. Only you can read it. See
  [Your editor](editor.md).

[Files](cli.md#files) lists where each one lives. Exports go only where you
point `:w`.

## Reporting a problem

If you find a way past the read-only check, a leak in privacy mode or a
problem with how credentials are handled, please report it privately, as
[SECURITY.md](../SECURITY.md) describes, rather than in a public issue.
