# Delta Lake and Iceberg table directories

gridpnt opens a Delta Lake or Apache Iceberg table stored in a local
directory through the DuckDB command-line program and DuckDB's `delta` or
`iceberg` extension, and shows the table as one view you query with SQL.

| | |
|---|---|
| Connection type | `duckdb`, or no connection at all: open the directory by its path |
| Query language | SQL (DuckDB dialect) |
| Read-only on the server | Yes: DuckDB reads the table in safe mode, allowed that directory and nothing else |
| Write mode | Not available: `write = on` is refused for DuckDB |
| Wizard | `gridpnt config add NAME --type duckdb --path DIRECTORY` |

## Quick start

Install the DuckDB command-line program, version 1.2.0 or newer, and put
`duckdb` on your `PATH` ([Install](../install.md)). Install the extension
the table needs once; gridpnt never installs extensions itself:

```sh
duckdb -c "INSTALL delta"                  # for a Delta Lake table
duckdb -c "INSTALL iceberg; INSTALL avro"  # for an Iceberg table
```

Then open the table's directory:

```sh
gridpnt lake/orders
```

The table is a view named after its directory:

```sql
SELECT * FROM orders LIMIT 20
```

Or give it a name in `connections.ini`:

```ini
[orders]
type = duckdb
path = /home/me/lake/orders
```

## Sign-in methods

### None

The table is read from local disk, so gridpnt needs only permission to
read the directory. For tables kept in cloud storage behind a catalog, see
[Apache Iceberg REST catalogs](iceberg.md) and
[Delta Sharing](delta-sharing.md).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `duckdb` (`motherduck` is the same type) | required |
| `path` | The table's directory. Use a full path: `~` is not expanded, and a relative path is taken from the directory you start gridpnt in | required |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt does not write through DuckDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

gridpnt knows the format from the directory itself:

| The directory holds | Read as | With |
|---|---|---|
| a `_delta_log` directory | a Delta Lake table | `delta_scan` (`delta` extension) |
| `metadata/*.metadata.json` files | an Iceberg table | `iceberg_scan` (`iceberg` extension, which needs `avro`) |

Any other directory is an error. The path may not hold glob characters
(`*`, `?` or `[`).

## What you can query

The catalog lists one view, named after the directory, then its columns
and their types.

```sql
SELECT status, count(*) AS orders
FROM orders
GROUP BY status
```

DuckDB may read files under the table's directory and nothing else. The
read-only check is the same as for a [DuckDB](duckdb.md) database: one
`SELECT` at a time, with `COPY`, `ATTACH`, `INSTALL`, `LOAD`, `SET` and the
rest refused, and the extensions' maintenance functions as well. See
[Safety](../safety.md).

## Notes

- **Iceberg versions.** With a `metadata/version-hint.text` file, DuckDB
  reads the version it names. Without one, gridpnt picks the newest
  `*.metadata.json` by the number at the start of its name, such as
  `v12.metadata.json` or `00012-UUID.metadata.json`. Files that the metadata
  lists under another directory are looked for inside this one, so a table
  copied from elsewhere still opens.
- **Missing extensions.** The error says which extension is missing and the
  `duckdb -c "INSTALL ..."` command that installs it.
- Each query starts a fresh `duckdb` process; rows, values and version
  notes are as for [DuckDB](duckdb.md#notes).

## See also

- [Files: Parquet, CSV, TSV, JSON, Avro, Excel and geospatial files](files.md)
- [DuckDB](duckdb.md)
- [Apache Iceberg REST catalogs](iceberg.md)
- [Delta Sharing](delta-sharing.md)
