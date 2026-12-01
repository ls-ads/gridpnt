# Files: Parquet, CSV, TSV, JSON, Avro, Excel and geospatial files

gridpnt opens a single data file, on disk or at a URL (`https://`,
`s3://`, `az://` and others), through the DuckDB command-line program, and
shows it as a view you query with SQL. DuckDB may read that one file and
nothing else.

| | |
|---|---|
| Connection type | `duckdb`, or no connection at all: open the file by its path |
| Query language | SQL (DuckDB dialect) |
| Read-only on the server | Yes: DuckDB reads the file in safe mode, allowed that file and nothing else |
| Write mode | Not available: `write = on` is refused for DuckDB |
| Wizard | `gridpnt config add NAME --type duckdb --path FILE` |

## Quick start

Install the DuckDB command-line program, version 1.2.0 or newer, and put
`duckdb` on your `PATH` ([Install](../install.md)). Then open a file by its
path or URL:

```sh
gridpnt daily-sales.parquet
gridpnt s3://bucket/path/sales.parquet
```

The file appears as a view named after its file name without the
extension, so `daily-sales.parquet` is read as:

```sql
SELECT * FROM "daily-sales" LIMIT 20
```

To give a file a name, add it to `connections.ini`:

```ini
[sales]
type = duckdb
path = /home/me/data/daily-sales.parquet
```

`gridpnt mcp FILE` and `gridpnt lsp FILE` take a file the same way. Some
formats and every URL need a DuckDB extension installed first, which
gridpnt never does for you (see the tables below):

```sh
duckdb -c "INSTALL httpfs"
```

## Sign-in methods

### None

A local file needs only permission to read it, and a public URL nothing
at all.

### Azure storage

For `az://`, `azure://` and `abfss://` URLs, gridpnt gives DuckDB one of
these, in this order:

- `AZURE_STORAGE_CONNECTION_STRING`: a storage connection string, holding
  an account key or a SAS, such as Azurite's.
- Otherwise Azure's own credential chain (environment variables, a managed
  identity, or your `az login`), for the storage account named in an
  `abfss://CONTAINER@ACCOUNT.dfs.core.windows.net/` URL, or in
  `AZURE_STORAGE_ACCOUNT` for `az://` and `azure://` URLs.

Either way the setup reaches DuckDB on its standard input, never on its
command line, and a connection string is cut out of any error before it is
shown.

### Other clouds

For `s3://`, `gs://`, `r2://` and `hf://`, gridpnt gives DuckDB no
credentials, and DuckDB's saved secrets are turned off, so only objects
that can be read without signing in work.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `duckdb` (`motherduck` is the same type) | required |
| `path` | The file or URL. Use a full path: `~` is not expanded, and a relative path is taken from the directory you start gridpnt in | required |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt does not write through DuckDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

### What `path` can name

The file's extension, in any case, picks the reader:

| Extension | Read with | Install first |
|---|---|---|
| `.parquet` | `read_parquet` | nothing |
| `.csv` | `read_csv` | nothing |
| `.tsv` | `read_csv`, tab-separated | nothing |
| `.json`, `.jsonl`, `.ndjson` | `read_json` | nothing |
| `.avro` | `read_avro` | `avro` |
| `.xlsx` | `read_xlsx`, one view per sheet | `excel` |
| `.geojson`, `.fgb`, `.gpkg`, `.shp` | `ST_Read`, one view per GeoPackage layer | `spatial` |

And the start of the path picks where it is read from:

| Location | Example | Install first |
|---|---|---|
| A local file | `/home/me/data/sales.parquet` | as above |
| `https://` | `https://example.com/data/sales.csv` | `httpfs` |
| `http://`, for this machine only | `http://127.0.0.1:8080/sales.csv` | `httpfs` |
| `s3://`, `gs://`, `r2://`, `hf://` | `s3://bucket/path/sales.parquet` | `httpfs` |
| `az://`, `azure://`, `abfss://` | `abfss://data@myaccount.dfs.core.windows.net/sales.parquet` | `azure` |

A URL may name a Parquet, CSV, TSV, JSON or Avro file; workbooks and
geospatial files must be local. A path, or the path part of a URL, may not
hold glob characters (`*`, `?` or `[`), and a URL may not carry a user name
or password. A
DuckDB database, a Delta Lake or Iceberg table directory, and MotherDuck
also open through `path`: see [DuckDB](duckdb.md),
[Delta Lake and Iceberg table directories](delta-lake.md) and
[MotherDuck](motherduck.md).

## What you can query

The catalog lists the file's views, then each view's columns and types:

- a data file is one view, named after the file without its extension;
- a workbook has one view per sheet, named after the sheet;
- a GeoPackage has one view per layer, named after the layer, and a
  shapefile is one view, read together with its `.shx`, `.dbf`, `.prj` and
  `.cpg` files.

```sql
SELECT region, sum(amount) AS total
FROM "daily-sales"
GROUP BY region
ORDER BY total DESC
```

For a workbook, name the sheet: `SELECT * FROM "Q1 budget"`. Geometries
show as WKT text.

DuckDB may read only the file you opened, its sheets and layers, and a
shapefile's companion files, each allowed by name, never the directory
around them. You can still call a reader yourself on that same file, by
its full path, to read it with other options:

```sql
SELECT * FROM read_csv('/home/me/data/sales.csv', delim = ';')
```

The read-only check is the same as for a [DuckDB](duckdb.md) database: one
`SELECT` at a time, with `COPY`, `ATTACH`, `INSTALL`, `LOAD`, `SET`,
`PRAGMA` and the rest refused. See [Safety](../safety.md).

## Notes

- **One file per connection.** Another file cannot be read from the same
  connection, even by its path.
- **Workbooks.** gridpnt reads the sheet names from the workbook itself,
  and makes a sheet's view only when a query names it, since making the
  view reads the sheet. A workbook whose sheet list cannot be read still
  shows its first sheet, as a view named after the file.
- **Missing extensions.** The error says which extension is missing and the
  `duckdb -c "INSTALL ..."` command that installs it.
- **Each query starts a fresh `duckdb` process**, which releases the file
  when it ends. `Ctrl-c`, the timeout and quitting stop it.
- Rows, values and version notes are as for [DuckDB](duckdb.md#notes).

## See also

- [DuckDB](duckdb.md)
- [Delta Lake and Iceberg table directories](delta-lake.md)
- [MotherDuck](motherduck.md)
