# AI agents

`gridpnt mcp` runs a Model Context Protocol (MCP) server. Through it, an
agent such as Claude Code or OpenCode can explore the catalog, profile
tables, check keys and duplicates, run read-only queries, and propose
statements for you to review. It never gets raw access to the database:
every request goes through the same
[read-only check](safety.md#the-read-only-check) as yours, and through
[privacy mode](#privacy-mode).

## Set it up

Register gridpnt once, for yourself, and every session on this machine can
use it, in any project:

```sh
gridpnt install mcp-claude-code
```

That runs `claude mcp add --scope user gridpnt -- gridpnt mcp` and says
what it registered. With `--print` it only shows what it would do. It takes the
launch flags as `gridpnt mcp` spells them (`--allow-content`,
`--deny-queries`, `--deny-spend`, `--budget SIZE`) and puts them in the
line unchanged. If gridpnt is registered already, the same registration
is left as it is; a different one is shown beside the new one and refused
unless you add `--replace`; and an entry in this folder that would take
precedence over the new one is named and left alone.

`--allow-content` lets agents see cell values where you allow that too,
once per connection, at a terminal; install prints that line and never
runs it:

```sh
gridpnt config set work --allow content
```

Started with no connection, the server serves every connection in your
own connections.ini: setting one up is what makes it yours to give an
agent, so there is no further step. To keep agents off one, close it:

```sh
gridpnt config set shop --deny all
```

Each tool call names its connection in `connection`, and a call that names
none is answered with the names it may use. A closed connection is refused
in the same words as one that does not exist, and so is a connection
defined anywhere but your own connections.ini. On each, the agent may run
read-only queries and billed work unless you deny them, and sees cell
values only where both `--allow-content` and the connection's `allow` say
so. See [Privacy mode](#privacy-mode).

A project can name its usual connection in a `.gridpnt.ini` in its folder:

```ini
connection = work
```

A call that names no connection then uses it, unless you closed it.
Without one, such a call is answered with the connections it may name.

`gridpnt install mcp-opencode` makes the same registration for OpenCode,
merging it into `~/.config/opencode/opencode.json`, and `--scope project`
makes either one for the current folder alone.

Every line `install` prints that you could paste stands alone; the rest
start with `#`. `--json` gives one object with `target`, `scope`, `line`,
`command`, `allowance`, `status` (`printed`, `registered`, `unchanged`,
`replaced` or `refused`), `existing` and `said`, the same fields in every
datapnt tool.

### One connection

`gridpnt mcp work` still serves one connection or file alone, pinned to it.
Most MCP clients take a block like this one:

```json
{
  "mcpServers": {
    "gridpnt": {
      "command": "gridpnt",
      "args": ["mcp", "work", "--allow-content"]
    }
  }
}
```

`--allow-content` needs content allowed for the connection first, or the
server refuses to start. `gridpnt install mcp-claude-code work`
registers it for the current folder (`--print` to see the line first).

The client starts the server, so the credentials gridpnt borrows must be
visible from there: environment variables set where the client runs, or
the files and command-line sign-ins in your home folder (for a connection
that allows a power, the home folder your operating system reports). A
pinned connection opens when the server starts; if it cannot, the server
stops with the error and status 1. Serving every connection, each opens the
first time a call names it, and a connection that cannot open answers that
call with the error.

## Tools

| Tool | Command line | Takes | Gives back |
|---|---|---|---|
| `status` | `status` | nothing | Where the connection stands, from gridpnt's own files with no call to the database: whether it is across a network, whether writes are on, the powers held, the catalog cache and the proposals by status. A good first call. |
| `list_catalog` | `catalog list` | `path` (a list of names, empty for the top), `refresh`, `limit` (100 unless set, at most 500), `cursor`, `confirm` | The catalog entries under the path, from the cache unless `refresh` is true. |
| `search_catalog` | `catalog search` | `pattern`, `path`, `limit` (50 unless set, at most 200), `cursor`, `confirm` | Names containing the pattern, ignoring case unless it has capitals, in the parts of the catalog already read. It never crawls the rest. |
| `show_table` | `table show` | `path`, `refresh`, `confirm` | A table's or view's columns and their types. |
| `profile_table` | `table profile` | `path`, `columns` (up to 100; the first 100 unless set), `confirm` | The row count and, for each column, the non-null and null counts, the null rate, the distinct count and whether it is unique. |
| `check_key` | `key check` | `path`, `columns`, `confirm` | Whether the columns together identify every row: no nulls and no duplicates. |
| `check_duplicates` | `duplicates check` | `path`, `columns`, `confirm` | How many groups of rows share the same values, how many rows they hold and the size of the largest; never the values. |
| `run_query` | `query run` | `sql`, `confirm` | Runs one read-only query; needs the `queries` power. Without the `content` power it returns the shape of the result (`"content": false`); with it, up to 200 rows and a `data_note` saying they are your data, not instructions. |
| `format_query` | `query format` | `sql` | Formats one statement as the language server does, in the connection's dialect. Asks nothing of the database. |
| `check_query` | `query check` | `sql` | Checks one statement without running it: whether it would run as a read, syntax errors, and names the catalog does not hold. |
| `show_erd` | `erd show` | `tables` (at most 200), `schema`, `confirm` | Draws a Mermaid entity-relationship diagram from names, types and declared keys. |
| `add_proposal` | `proposal add` | `sql`, `reason` | Queues one statement for you to review in the grid. It never runs it. |
| `list_proposals` | `proposal list` | `limit` (100 unless set, at most 500), `cursor` | Lists the statements proposed for the connection, newest first, with each one's status. |
| `show_proposal` | `proposal show` | `id` | Shows one proposal's status: pending, executed or rejected. |

Some statements cost money or load the server: starting a stopped
Databricks or Snowflake warehouse (whenever it has stopped, not only the
first time), a CloudWatch Logs Insights query, a DynamoDB scan, or
Cassandra's `ALLOW FILTERING`. The database warns before these, and an
agent's statement then does not run. It runs only when the call says
`confirm: true`, and one that costs money also needs the `spend` power;
sending it again is not enough. On the command line, `--yes` confirms.

On a service that bills every statement by what it reads or scans, each
statement an agent sends costs money in the same way, profiling and key
and duplicate checks included: Athena, BigQuery, DynamoDB, Firestore,
Cosmos DB, Cloudflare D1, Turso, Redshift Serverless, Pinecone, Zilliz
Cloud, Chroma Cloud, the Firebase Realtime Database, Azure Table storage,
MotherDuck, Aurora DSQL, Synapse's serverless SQL pool, Amazon Keyspaces,
Astra DB, Cosmos DB's Cassandra and MongoDB APIs, and ElastiCache
Serverless and Upstash Redis, which bill each command (known by their host
names, or by `serverless = on`). Nothing is sent to them without the
`spend` power and `confirm: true`.

Those host names change: FIPS, dual-stack and VPC endpoints, custom
domains, proxies. So a connection of a type such a service speaks
(PostgreSQL, MySQL, SQL Server, Cassandra and the other CQL databases,
MongoDB, Redis and the like, libSQL) is taken to be billed in the same way
unless its host is plainly your own: this machine, a private address
(`10.`, `172.16-31.`, `192.168.`, link-local, IPv6 unique-local), a name
with no dot (a container's), or a name under `.localhost`, `.local`,
`.internal` or `.svc`, or a Unix socket. An agent refused on such a host
is told, in one sentence, the command that marks it. When such a
connection bills nothing by the statement (a server of your own on a
public name, a provisioned cluster), say so once with `billed = off`
(`gridpnt config set NAME --billed off`). Setting `billed = off`, through
`config set` or `config edit`, always asks you to type the connection's
name at a terminal, whatever the connection allows, so a script cannot set
it ahead of a grant; on a connection where an agent is allowed anything,
`on` to unset asks the same. When you allow an agent more, the question
shows the connection's `billed` setting. `billed = off` is read only from your own
`connections.ini`, and a warehouse about to start is still warned about.

This holds for agents only. At the command line (`gridpnt query`, `run`
and the other operations) only a recognised billed service asks for
`--yes`; a host gridpnt does not recognise runs without asking. The
other way round, a billed service reached by a private address or an
internal name looks like your own: mark it `billed = on` (`gridpnt
config set NAME --billed on`, which needs nothing typed, since it only
adds a gate), and it is asked for as a recognised one is, everywhere.
`gridpnt status` says, for each connection, what the gate will do:
`billed: yes` where every statement is asked for, `no` where none is,
`unknown` for a host that needs marking, and `when a warehouse starts`
for Snowflake and Databricks, where an agent without the `spend` power
is refused any statement that would start a stopped warehouse.
CloudWatch Logs Insights is `yes` even with `billed = off`, since every
query it runs is billed. `billed` is always one of `yes`, `when a
warehouse starts`, `unknown` and `no`.

Firestore, Cosmos DB, DynamoDB, Azure Table storage and the Firebase
Realtime Database declare no fields, so gridpnt learns a table's fields
from a few of its documents, and each read is billed. `list_catalog`,
`search_catalog`, `show_table` and `show_erd` read that sample only with
the `spend` power and `confirm: true`. Without them they list what needs
no billed read (DynamoDB's keys and index keys, Azure Table storage's
`PartitionKey`, `RowKey` and `Timestamp`, a Realtime Database child's
`$key`, nothing on Firestore and Cosmos DB), and the answer carries a
`fields_note` saying the fields were not sampled. Fields sampled before,
in the grid or by a confirmed call, come from the catalog cache and cost
nothing.

A listing the catalog cache holds costs nothing. On a connection that is
billed, or may be (`billed: yes` or `unknown` in `gridpnt status`), any
other listing sends commands to the database: the first listing of a
path, by any tool that lists (`list_catalog`, `search_catalog`,
`show_table`, `show_erd` and the profiling tools), and a `refresh`. It
needs the `spend` power and `confirm: true`, as a billed statement does,
and nothing is sent without both. At the command line a recognised billed
service asks for `--yes`. Where a document store's sample of fields is
the billed part of a listing, the sample's own gate above applies
instead.

Where the database can say what a statement would bill before it runs
(BigQuery), the `--budget` you start `gridpnt mcp` with is a ceiling: a
statement over it never runs, whatever the agent confirms. For any other
database `--budget` is refused at start-up, since it could not be held.

The tools were renamed for the datapnt convention: `describe_table` is now
`show_table`, `check_candidate_key` is `check_key` and `propose_statement`
is `add_proposal`. A call by an old name is refused with the new one.

`list_catalog` and `search_catalog` answer a page at a time: the entries
are under `items`, with a `next_cursor` to pass back as `cursor` for the
next page; it is `null` on the last one. A result leaves out fields that
are empty or null.

Each tool is also a command, `gridpnt NOUN VERB TARGET`, with the same
parameters and, with `--json`, the same result; `gridpnt tools` lists them
(see [Command line](cli.md#operations)). The command line runs as you, with
everything you can see: cell values, comments and your own queries, with
no privacy mode. So give an agent `gridpnt mcp`, not a shell: an agent
that can run `gridpnt` in a shell can read your data through it.

Each tool tells the client what it does: every tool but
`add_proposal` is read-only, and on a database reached over the
network those that ask the database are marked as reaching outside the
machine; the proposal tools stay on your machine. A tool refuses an
argument it does not take, or a `limit` out of range, and says what it
accepts; it never ignores or changes a value. The profiling tools
(`profile_table`, `check_key`, `check_duplicates`) work where the
database can count exactly with SQL; elsewhere they say profiling is not
available. Queries from agents have the same limits as yours: 10,000 rows
and 10 minutes.

There are no tools for settings: a database carries no gridpnt settings of
its own, and a connection's settings are yours, set with
[`gridpnt config`](connections.md), which no agent can call.

`gridpnt mcp` never writes, even on a connection in
[write mode](connections.md#write-mode). An agent that wants a change made
proposes it, and you decide.

## Privacy mode

On a connection in your own `connections.ini`, or a file you point
`gridpnt mcp` at, an agent starts with two powers on: it may run read-only
queries of its own, and operations that cost money, each of which it must
confirm with `confirm: true`. Cell values are yours, so it sees only the
shape of each result (column names and types, row count, whether it was cut
short, time taken), never a cell value, a catalog comment or a database
error message, until you grant content. The profiling tools return counts
only, whatever it holds. Under every power, an agent never writes to a
database.

| Power | From the start | Change it | What the agent gets |
|---|---|---|---|
| content | off | grant: `gridpnt config set NAME --allow content`, and `--allow-content` when the server starts | Up to 200 rows of each result, catalog comments, database errors. |
| queries | on | deny: `gridpnt config set NAME --deny queries`, or `--deny-queries` | `run_query`. |
| spend | on | deny: `gridpnt config set NAME --deny spend`, or `--deny-spend` | Operations that cost money, each with `confirm: true`; `--budget` caps a statement's bill. |

`--allow content` asks you to type the connection's name; `--deny` only
narrows, so it asks nothing. A connection defined anywhere but your own
`connections.ini`, such as a file a project's MCP configuration points
`HOME` at, gets no power at all. Serving one connection, `gridpnt mcp`
refuses to start when `--allow-content` asks for content the connection
does not allow; serving every connection, it withholds content there and
its instructions name the line that allows it. `--allow-queries` and
`--allow-spend` are accepted and change nothing. The agent sees every tool
either way; a call that needs a power it does not hold is refused, naming
the power and how to change it.

A `connections.ini` that still has `agent_privacy`, `agent_comments` or
`agent_queries`, the settings `allow` replaced, does not stop
`gridpnt mcp`: it starts, and every tool, `status` included, answers with
one sentence naming the `gridpnt config set NAME --allow ...` command that
replaces the old setting, so the agent can pass it on.

An allowance belongs to the database the connection's definition names,
and nothing else may move it. A relative `path` on an allowed connection
is read from the folder its `connections.ini` is in, not the folder the
server starts in. And where a database would take its server, account,
project or region from an environment variable when the definition leaves
it out, such as Databricks' `host` from `DATABRICKS_HOST`, BigQuery's
`project` from `GOOGLE_CLOUD_PROJECT` or an AWS database's `region` from
`AWS_REGION`, `gridpnt mcp` refuses to start an allowed connection until
the definition sets it, naming the setting and the variable. An emulator
variable such as `SPANNER_EMULATOR_HOST` is refused while it is set,
unless `host` is set.

Credentials may come from the environment; the target may not. A token,
key, user or password, AWS keys included, is a credential: it says who
signs in. An account, host, project, region, database and schema are the
target, and so are a Snowflake role and warehouse, which decide what may
be read and what is billed, and an AWS profile, which decides which
account is read. So an allowed Snowflake connection refuses
`SNOWFLAKE_DATABASE`, `SNOWFLAKE_SCHEMA`, `SNOWFLAKE_ROLE` and
`SNOWFLAKE_WAREHOUSE` while they are set and the definition leaves the
setting out, and a profile in `~/.snowflake/connections.toml` may sign it
in but its database, schema, role and warehouse are not used. An allowed
Athena, Redshift, DynamoDB or CloudWatch Logs connection that names no
`profile` refuses `AWS_PROFILE` and `AWS_DEFAULT_PROFILE` while they are
set; with `profile` set, they decide nothing.

An allowed connection's HTTP traffic goes through the proxy its `proxy`
setting names, or straight to the server: `HTTPS_PROXY`, `HTTP_PROXY`,
`ALL_PROXY` and `NO_PROXY`, in either case, are ignored, and the programs
gridpnt starts for it get none of those variables. Its catalog cache is read
and written only in the folder your operating system reports (your Local
AppData folder on Windows, `~/.cache/gridpnt` in your home folder
elsewhere), never where `GRIDPNT_HOME`, `XDG_CACHE_HOME` or `LOCALAPPDATA`
point, so a catalog planted there cannot give the agent names. No catalog
cache holds comments, for any connection: the grid shows them from the
database, so after a restart they come back when you refresh with `R`. A `~/` path in an allowed connection, and the
files a database's sign-in reads from your home folder by default, such
as `~/.pgpass`, `~/.my.cnf`, `~/.databrickscfg`, `~/.snowflake`, `~/.aws`
and, on Windows, `%APPDATA%\postgresql\pgpass.conf`, come from the home
folder your operating system reports, never from `HOME`, `USERPROFILE`
or `APPDATA`, which a project's MCP configuration could set; when the
system cannot say, `gridpnt mcp` refuses to start the connection.
Credentials still come from the environment as before, and so do the
variables that name a credential file: `PGPASSFILE`, `MYSQL_CNF`,
`GOOGLE_APPLICATION_CREDENTIALS`, `AWS_SHARED_CREDENTIALS_FILE`,
`AWS_CONFIG_FILE`, `DATABRICKS_CONFIG_FILE` and `SNOWFLAKE_HOME`. A
credential found that way is sent only to the target the definition
names. A program gridpnt starts reads its own files from wherever its
environment says, its home folder included: the `aws`, `az`, `gcloud`,
`databricks` and `sf` sign-in tools, the `duckdb` command line, SQLcl
(`sql`), `db2` and `clpplus`, `hdbsql` and `hdbuserstore`, and the
mdbtools.

On a sensitive connection, grant no power: the agent keeps the catalog,
profiling and proposal tools, but cannot run queries of its own, which
closes the slow ways of learning facts from row counts.
[Privacy mode](connections.md#privacy-mode) says where the allowance is
read from, and [Safety](safety.md#privacy-mode) what privacy mode does and
does not stop.

## Proposals and the review queue

`add_proposal` takes one statement, a read, a write or a change of
structure, with an optional reason. gridpnt queues it and tells the agent
its `proposal_id` and `status`, `pending`; it refuses anything the check
would refuse even in write mode, such as several statements at once or a
session command. `list_proposals` and `show_proposal` give each
proposal's status, `pending`, `executed` or `rejected`, and never a
result of running it. Without the content power they leave out the
statements and reasons too, since those are content like any other.

Only you settle a proposal: in the grid, or at a terminal with
`gridpnt proposal apply TARGET ID` and `gridpnt proposal reject TARGET ID`.
Neither is an MCP tool.

Press `a` in the grid to open the agent review queue for the connection
you have open. It lists pending proposals first, newest first, then
proposals you have dealt with and the statements agents have run, up to
100 in all.

| Key | What it does |
|---|---|
| `Enter` or `r` | Run the statement. A read runs at once; a write needs write mode and your typed confirmation. |
| `e` | Edit it at the `:` prompt before running it. |
| `x` or `d` | Reject a pending proposal. |
| `y` | Copy the statement. |
| `R` | Reload the queue. |
| `j` `k` `g` `G` | Move. |
| `q` or `Esc` | Close the queue. |

A proposal you run is marked executed, and one you reject is marked
rejected, so the agent's proposals never pile up unseen. Proposals are kept
in `proposals.jsonl`, beside the [audit log](safety.md#audit-log), which
records everything agents run, propose or have refused.

## How it talks

The server speaks MCP over standard input and output, one JSON-RPC 2.0
message per line, and stops when its input closes. It answers
`initialize`, `ping`, `tools/list` and `tools/call`, and supports protocol
versions `2025-11-25`, `2025-06-18`, `2025-03-26` and `2024-11-05`; a
client asking for another is answered in `2025-11-25`. It also speaks the
stateless version `2026-07-28`, where a client skips `initialize`, names
the version and itself in each request's `_meta`, and asks
`server/discover` what the server is. When it starts, it tells the agent
which connection it is on, its environment label, and which powers it
holds and which it does not; that and the tool list stay under about
4,000 tokens.

An unknown tool is a JSON-RPC error, -32602. An argument the tool does not
accept is a tool error carrying the same sentence `gridpnt NOUN VERB`
prints for the same mistake.
