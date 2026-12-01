# DuckDB

gridpnt opens DuckDB database files through the DuckDB command-line program
installed on your machine, starting a fresh `duckdb` process for each query
and catalog read. Data files and MotherDuck go through the same program and
have pages of their own.

| | |
|---|---|
| Connection type | `duckdb` |
| Query language | SQL (DuckDB dialect) |
| Read-only on the server | Yes: the file is opened read-only, in DuckDB's safe mode, and each query runs through DuckDB's own single-`SELECT` wrapper |
| Write mode | Not available: `write = on` is refused for DuckDB |
| Wizard | `gridpnt config add NAME --type duckdb --path FILE` |

## Quick start

Install the DuckDB command-line program, version 1.2.0 or newer, and put
`duckdb` on your `PATH` ([Install](../install.md)). Then open a database
file by its path:

```sh
gridpnt analytics.duckdb
```

Or give it a name in `connections.ini`:

```ini
[analytics]
type = duckdb
path = /home/me/data/analytics.duckdb
```

gridpnt knows a DuckDB database by the header inside the file, so its name
does not matter. `gridpnt config add` with no flags starts the wizard;
choose `duckdb`.

## Sign-in methods

### None

A database file has no users. gridpnt needs permission to read it. For
MotherDuck's token see [MotherDuck](motherduck.md), and for cloud storage
credentials see [Files](files.md).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `duckdb` (`motherduck` is the same type) | required |
| `path` | The database file. Use a full path: `~` is not expanded, and a relative path is taken from the directory you start gridpnt in. A data file, URL or `md:` name also works here (see [Files](files.md) and [MotherDuck](motherduck.md)) | required |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt does not write to DuckDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`token`, `motherduck_token` and `password` lines are refused, as is a
token written into `path`.

## What you can query

The catalog lists schemas (`main` and your own; DuckDB's internal schemas
are left out), then tables and views with their comments, then columns
with their type, `pk`, `not null` and `fk -> target`.

```sql
SELECT region, sum(amount) AS total
FROM main.orders
GROUP BY region
ORDER BY total DESC
```

The read-only check refuses writes, DDL, `COPY`, `EXPORT DATABASE`,
`ATTACH`, `INSTALL`, `LOAD`, `SET`, `PRAGMA`, `CHECKPOINT`, `CALL`, `USE`,
`PREPARE`, dot commands such as `.tables`, and anything else it does not
recognise, including DuckDB's `FROM`-first queries: write
`SELECT * FROM t`, not `FROM t`. `EXPLAIN` and `EXPLAIN ANALYZE` work. See
[Safety](../safety.md).

DuckDB enforces read-only itself too. gridpnt opens the file with
`-readonly`; turns off automatic loading and installing of extensions,
community extensions and persistent secrets; switches on safe mode, so no
other file can be read or written; locks the configuration; and runs every
query inside `system.main.query(...)`, which accepts a single `SELECT`
only.

## Notes

- **Versions.** gridpnt needs DuckDB 1.2.0 or newer, the first release that
  can turn off its file functions, and checks the version when it opens a
  database. On DuckDB 2.0 and newer, each process also carries DuckDB's own
  time limit, five seconds past gridpnt's.
- **No lock between queries.** Each query is a new process that ends when
  the query does, so an idle gridpnt holds no lock on the file. While
  another program has the file open for writing, DuckDB cannot open it
  read-only.
- **Cancel.** `Ctrl-c`, the timeout, quitting and closing the terminal stop
  the `duckdb` process and anything it started.
- **Temporary files** go in a private directory (`0700` on Unix) under
  gridpnt's cache directory, removed when the process ends.
- **Rows.** gridpnt adds `LIMIT` one past the row cap outside your query,
  so DuckDB stops early. Whole numbers and decimals keep every digit; other
  values show as DuckDB prints them.
- **`PIVOT`** without an explicit `IN (...)` list of values does not work
  inside the read-only wrapper; list the values.
- **Old releases.** Before DuckDB 1.5.0, text holding a NUL character is cut
  short at that character.

## See also

- [MotherDuck](motherduck.md)
- [Files: Parquet, CSV, TSV, JSON, Avro, Excel and geospatial files](files.md)
- [Delta Lake and Iceberg table directories](delta-lake.md)
