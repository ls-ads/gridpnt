# AI agents

`gridpnt mcp TARGET` runs a Model Context Protocol (MCP) server for one
connection or file. Through it, an agent such as Claude Code or OpenCode
can explore the catalog, profile tables, check keys and duplicates, run
read-only queries, and propose statements for you to review. It never gets
raw access to the database: every request goes through the same
[read-only check](safety.md#the-read-only-check) as yours, and through
[privacy mode](#privacy-mode).

## Set it up

Most MCP clients take a block like this one, naming the connection to
open:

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

With Claude Code you can add it from the command line instead:

```sh
claude mcp add gridpnt -- gridpnt mcp work
```

One server serves one connection, so add one entry, under its own name, for
each connection an agent may use.

The client starts the server, so the credentials gridpnt borrows must be
visible from there: environment variables set where the client runs, or
the files and command-line sign-ins in your home folder. The connection
opens when the server starts; if it cannot, the server stops with the
error and status 1.

## Tools

| Tool | Command line | Takes | Gives back |
|---|---|---|---|
| `list_catalog` | `catalog list` | `path` (a list of names, empty for the top), `refresh`, `limit` (100 unless set, at most 500), `cursor` | The catalog entries under the path, from the cache unless `refresh` is true. |
| `search_catalog` | `catalog search` | `pattern`, `path`, `limit` (50 unless set, at most 200), `cursor` | Names containing the pattern, ignoring case unless it has capitals, in the parts of the catalog already read. It never crawls the rest. |
| `show_table` | `table show` | `path`, `refresh` | A table's or view's columns and their types. |
| `profile_table` | `table profile` | `path`, `columns` (up to 100; the first 100 unless set) | The row count and, for each column, the non-null and null counts, the null rate, the distinct count and whether it is unique. |
| `check_key` | `key check` | `path`, `columns` | Whether the columns together identify every row: no nulls and no duplicates. |
| `check_duplicates` | `duplicates check` | `path`, `columns` | How many groups of rows share the same values, how many rows they hold and the size of the largest; never the values. |
| `run_query` | `query run` | `sql` | Runs one read-only query. In privacy mode it returns the shape of the result; otherwise up to 200 rows. Not offered when `agent_queries = off`. |
| `add_proposal` | `proposal add` | `sql`, `reason` | Queues one statement for you to review in the grid. It never runs it. |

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
network they are marked as reaching outside the machine. A tool refuses an
argument it does not take, or a `limit` out of range, and says what it
accepts; it never ignores or changes a value. The profiling tools
(`profile_table`, `check_key`, `check_duplicates`) work where the
database can count exactly with SQL; elsewhere they say profiling is not
available. Queries from agents have the same limits as yours: 10,000 rows
and 10 minutes.

`gridpnt mcp` never writes, even on a connection in
[write mode](connections.md#write-mode). An agent that wants a change made
proposes it, and you decide.

## Privacy mode

Privacy mode is on unless you turn it off for a connection, and only you
can, in `connections.ini`. While it is on, the agent gets the shape of each
result (column names and types, row count, whether it was cut short, time
taken), never a cell value or a database error message, and no catalog
comments unless you allow them. The profiling tools return counts only,
whatever the setting.

On a sensitive connection, set `agent_queries = off` as well: the agent
keeps the catalog, profiling and proposal tools, but cannot run queries of
its own, which closes the slow ways of learning facts from row counts.
[Privacy mode](connections.md#privacy-mode) lists the settings, and
[Safety](safety.md#privacy-mode) says what privacy mode does and does not
stop.

## Proposals and the review queue

`add_proposal` takes one statement, a read, a write or a change of
structure, with an optional reason. gridpnt queues it and tells the agent
its id; it refuses anything the check would refuse even in write mode,
such as several statements at once or a session command.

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
versions `2025-11-25`, `2025-06-18`, `2025-03-26` and `2024-11-05`. When it
starts, it tells the agent which connection it is on, its environment
label, whether privacy mode is on and whether `run_query` is available.
