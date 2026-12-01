# Delta Sharing

gridpnt reads a Delta Sharing share, such as one a Databricks workspace
shares with you. It lists the share's schemas and tables over the open
Delta Sharing protocol, and when a query names a table it asks the sharing
server for that table's files, which the DuckDB command-line program reads.

| | |
|---|---|
| Connection type | `deltasharing` (also `delta-sharing`) |
| Query language | SQL (DuckDB dialect) |
| Read-only on the server | Yes: the protocol has no call that writes |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `deltasharing`; or `gridpnt config add NAME --type deltasharing --profile FILE --share NAME` |

## Quick start

You need the `duckdb` program, version 1.2.0 or newer, on your `PATH` (see
[Install](../install.md)), with the `httpfs` extension installed. gridpnt
never installs extensions itself:

```sh
duckdb -c "INSTALL httpfs"
```

```ini
[shared]
type = deltasharing
profile = ~/.delta-sharing/sales.share   ; the profile file the provider gave you
share = sales                            ; the share to read
```

Open it with `gridpnt shared`.

## Sign-in methods

### Profile file

The provider gives each recipient a profile file: JSON holding the sharing
server's `endpoint` and a `bearerToken`. Name the file with `profile`;
gridpnt reads it when it connects, so the token never goes in
`connections.ini`. Keep the file readable only by you. Profiles that sign
in with OAuth client credentials instead of a bearer token are not
supported.

### Token in the environment

Without a profile file, give the server's address as `endpoint` and export
the token as `DELTA_SHARING_TOKEN`:

```ini
[shared]
type = deltasharing
endpoint = https://sharing.example.com/delta-sharing
share = sales
```

```sh
export DELTA_SHARING_TOKEN=your-recipient-token
```

The token goes only to that endpoint. It never reaches DuckDB, which gets
only the presigned file URLs the server hands out.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `deltasharing` | required |
| `profile` | The recipient's profile file (`~/` is expanded) | none; set this or `endpoint` |
| `endpoint` | The sharing server's URL, with the token in `DELTA_SHARING_TOKEN` | none; set this or `profile` |
| `share` | The share to read | required |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for the sharing server | HTTPS, or plain HTTP for this machine |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads lakehouse catalogs | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store, and
plain `http://` to another machine is refused unless `sslmode = disable`
([TLS](../connections.md#tls)). `token`, `bearer_token` and `password` are
refused in `connections.ini` ([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists the share's schemas, their tables, and each table's
columns with their types, read from the table's metadata.

A query names a table by its own name, or as `schema_table` when two
schemas in the share have a table of that name:

```sql
SELECT region, sum(amount) AS total
FROM orders
GROUP BY region
ORDER BY total DESC
```

Queries are DuckDB SQL, one statement at a time. The read-only check lets
through `SELECT`, `WITH`, `VALUES`, `SHOW`, `DESCRIBE` and `EXPLAIN`, and
refuses everything else. See
[the read-only check](../safety.md#the-read-only-check).

## Notes

- **Only what you name is fetched.** gridpnt asks the server for the files
  of the tables a query names, and nothing else.
- **What DuckDB may reach.** Exactly those presigned URLs, no other file and
  no other host. The URLs travel only on DuckDB's standard input and are
  cut out of any error, since anyone holding one can read the file.
- **Partitions.** Partition values, which the files do not hold, become
  columns. A table with no files reads as empty, with its declared columns.
- **Limits.** The server is asked for at most one row past the 10,000-row
  cap (a hint it may ignore), and DuckDB stops one row past it. The
  10-minute timeout covers both the file listing and the read.
- **One process per query.** Each query starts a fresh DuckDB process;
  `Ctrl-c` stops it.
- **Proxies.** gridpnt's own requests to the sharing server honour the
  usual proxy variables; DuckDB, which reads the files, follows its own
  proxy settings ([Proxies](../connections.md#proxies)).

## See also

- [Databricks](databricks.md), which shares tables this way.
- [DuckLake](ducklake.md) and [Apache Iceberg REST catalogs](iceberg.md),
  also read through DuckDB.
- [Delta Lake and Iceberg table directories](delta-lake.md), for a Delta
  table on your own disk.
