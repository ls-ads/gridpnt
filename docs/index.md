# gridpnt

A database adapter for people and MCP agents. Query databases and files from a terminal or an LSP editor.

**Built for humans and agents.** Inspect results in the terminal grid as an agent works. Connections start read-only. The goal is any agent, any database and any IDE. LSP works today. Dedicated extensions, including VS Code, are planned.

**Open by default.** Press **a** in the grid to follow active queries and proposals. An agent can run read-only queries by default. Hide cell contents unless explicitly granted. Use --deny-spend to block billed work. BigQuery supports a per-statement byte limit with --budget. Other backends do not offer that ceiling.

**One Rust stack.** [Open the browser grid](https://datapnt.com/playground/gridpnt/) for local SQLite and CSV files. WebAssembly runs the same Rust interface and SQL guard as the [desktop builds](https://github.com/ls-ads/gridpnt/releases) for Linux, macOS and Windows.

**First run** · [Audit a streaming benchmark with SQL](first-run.md)

[Installation](install.md) · [Releases](https://github.com/ls-ads/gridpnt/releases) · [Changes](../CHANGELOG.md)

[![gridpnt: the catalog, a results grid and a query being typed](demo.png)](demo.gif)

Select the picture to watch the demo (an animated GIF, 690 KB).

## The grid in your browser

[Open Gridpnt](https://datapnt.com/playground/gridpnt/) and choose a local
SQLite database or CSV file. The browser runs SQLite locally. The Rust
grid, keyboard controls and SQL guard run in WebAssembly.

1. Focus the grid. Use `j` and `k` to choose a table, `l` to list its columns
   and `h` to close the list. Press `Enter` to preview up to 100 rows.
2. Press `Tab` to move to the result. Press `s` to sort the selected column
   or `f` to filter the loaded rows. Use `y` to copy the current cell.
3. To list the available tables, type
   `:SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name`
   and press `Enter`. The browser returns up to 200 rows per query.
4. Type `:w tables.csv` and press `Enter` to download the displayed result.
   You can also use a `.json` or `.md` extension. Export includes only the
   loaded rows that match your filter.

The browser accepts one read-only SQL statement at a time. Use the desktop
build for remote connections, confirmed writes, external editors, MCP and
the local agent review queue. The browser has no access to your desktop
connection settings or audit log.

## The grid in your terminal

`gridpnt NAME` opens a connection, and `gridpnt FILE` opens a database file
or a data file. The catalog is on the left, results are on the right, and
the status line at the bottom always says whether the connection can write
and which environment it belongs to.

You browse the catalog, preview a table with `Enter`, run a query with `:`,
then sort, filter, copy and export what came back. A query that runs too
long can be cancelled with `Ctrl-c`. Start with
[Getting started](getting-started.md); every key is in [Keys](keys.md).

## Your editor

`gridpnt send` sends the SQL under your cursor to the gridpnt running beside
your editor, which runs it as if you had typed it. `gridpnt lsp` is a
language server for every query language gridpnt connects to. As you
type, it marks each statement the read-only check would refuse, completes
names from the catalog gridpnt has already read, and outlines and folds
your queries. For SQL and the JSON query languages, such as MongoDB's, it
goes further, with completion that knows the clause or key you are in,
hover, syntax errors and formatting. A Run lens above each statement sends it to the gridpnt
beside your editor, and a comment on a file's first line can say which
connection and dialect the file uses. See [Your editor](editor.md).

## AI agents over MCP

`gridpnt mcp` is a Model Context Protocol server for one connection. An
agent can explore the catalog, profile tables, run read-only queries and
propose statements for you to review in the grid. On your own connections
and local files, agents can run read-only queries by default. They see column names, types and counts. Cell values require
an explicit content grant. Use `--deny-queries` to disable agent queries.
An agent can never write. See [AI agents](agents.md).

## Safe by default

- Every connection is read-only unless you turn on
  [write mode](connections.md#write-mode) for it. Then every write waits
  until you type the connection's name.
- Before anything reaches a database, gridpnt's
  [read-only check](safety.md#the-read-only-check) decides what it would do
  and refuses anything but a single read. For many databases the server
  itself refuses writes too, through a read-only mode gridpnt turns on or
  an API that cannot write; the [support grid](databases/README.md) says
  which.
- gridpnt stores no passwords or tokens. It borrows them from the
  environment, your database's own files and the cloud command-line tools
  you are already signed in to. See [Credentials](connections.md#credentials).

[Safety](safety.md) has the details, including what each layer can and
cannot stop.

## How it is built

- **One binary.** No installer, runtime or background service. gridpnt
  speaks most databases' wire protocols and HTTP APIs itself; a few
  connections use a program you install, such as the DuckDB command line.
- **Keyboard only, with vim keys.** `h` `j` `k` `l`, counts such as `5j`,
  `/` to search, `:` to run. The keys are fixed, so they are the same on
  every machine.
- **Quiet.** Nothing polls, so an idle gridpnt uses no CPU. It sends no
  telemetry.
- **Builds for x86-64 and arm64**, on Linux, macOS and Windows.

gridpnt is in early development, so expect changes between releases.

## Databases

gridpnt works with relational databases, warehouses, lakehouses, embedded
databases and data files, document, key-value and wide-column stores, graph
databases, search engines, time series and log stores, vector databases,
and spreadsheets and services such as Salesforce. The
[support grid](databases/README.md) lists every one, with its query
language, ways to sign in and whether it can write.

## Documentation

- [Install](install.md)
- [Getting started](getting-started.md)
- [Connections](connections.md): `connections.ini`, the wizard,
  credentials, TLS and proxies
- [Safety](safety.md): the read-only check, write mode, privacy mode and
  the audit log
- [Your editor](editor.md): `gridpnt send` and `gridpnt lsp`
- [AI agents](agents.md): `gridpnt mcp`
- [Keys](keys.md)
- [Colours](colours.md)
- [Command line](cli.md), also `man gridpnt`
- [Databases](databases/README.md), one page each

gridpnt is a [datapnt.com](https://datapnt.com/tools/gridpnt) project,
under the [GPL-3.0-only](../LICENSE) licence.
