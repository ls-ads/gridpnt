# MotherDuck

MotherDuck is a cloud service built on DuckDB. gridpnt reaches it through
the DuckDB command-line program on your machine and DuckDB's `motherduck`
extension, which you install beforehand.

| | |
|---|---|
| Connection type | `motherduck` (`duckdb` works the same) |
| Query language | SQL (DuckDB dialect) |
| Read-only on the server | Yes: gridpnt attaches the database with `READ_ONLY`, and DuckDB refuses every write to it |
| Write mode | Not available: `write = on` is refused |
| Wizard | `gridpnt config add`, then choose `motherduck` and give the database's name; or `gridpnt config add NAME --type motherduck --path md:DATABASE` |

## Quick start

Install the DuckDB command-line program, version 1.2.0 or newer, put
`duckdb` on your `PATH`, and install the extension once. gridpnt never
installs extensions itself.

```sh
duckdb -c "INSTALL motherduck"
export MOTHERDUCK_TOKEN='your-motherduck-token'
gridpnt md:sample_data
```

Or give it a name in `connections.ini`:

```ini
[cloud]
type = motherduck
path = md:sample_data
```

`path` is `md:` or `motherduck:` followed by a database name. gridpnt
attaches that database and makes it the current one, so names in queries
resolve there first.

## Sign-in methods

### Token

- Export `MOTHERDUCK_TOKEN` before you start gridpnt. DuckDB's
  `motherduck` extension reads it from the environment; gridpnt never
  handles it.
- gridpnt refuses a token anywhere in `connections.ini`: a `token`,
  `motherduck_token` or `password` line, or `token=` written into `path`
  ([Credentials](../connections.md#credentials)).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `motherduck` or `duckdb` | required |
| `path` | `md:DATABASE` or `motherduck:DATABASE` | required |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt does not write to DuckDB or MotherDuck | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

## What you can query

The catalog lists the attached database's schemas, then tables and views
with their comments, then columns with their type, `pk`, `not null` and
`fk -> target`.

```sql
SELECT passenger_count, avg(fare_amount) AS average_fare
FROM sample_data.nyc.taxi
GROUP BY passenger_count
ORDER BY passenger_count
```

The read-only check and DuckDB's own locks are the same as for a
[DuckDB](duckdb.md#what-you-can-query) file: one `SELECT` at a time, with
`COPY`, `ATTACH`, `INSTALL`, `LOAD`, `SET` and the rest refused. See
[Safety](../safety.md).

## Notes

- Each query starts a fresh `duckdb` process that loads the extension and
  attaches the database again. `Ctrl-c`, the timeout and quitting stop
  that process.
- Rows, values and version notes are as for [DuckDB](duckdb.md#notes).

## See also

- [DuckDB](duckdb.md)
- [Files: Parquet, CSV, TSV, JSON, Avro, Excel and geospatial files](files.md)
