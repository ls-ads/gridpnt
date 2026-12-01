# DuckLake

gridpnt reads a DuckLake through the DuckDB command-line program, which
attaches the lake read-only. The lake's metadata can live in a DuckDB file,
a SQLite file or PostgreSQL, and its data files on disk or in S3 or Azure
storage.

| | |
|---|---|
| Connection type | `ducklake` |
| Query language | SQL (DuckDB dialect) |
| Read-only on the server | Yes: DuckDB attaches the lake read-only |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `ducklake`; or `gridpnt config add NAME --type ducklake --catalog FILE` |

## Quick start

You need the `duckdb` program, version 1.2.0 or newer, on your `PATH` (see
[Install](../install.md)), with the `ducklake` extension installed. gridpnt
never installs extensions itself:

```sh
duckdb -c "INSTALL ducklake"
```

```ini
[lake]
type = ducklake
catalog = /data/lake/shop.ducklake   ; the lake's metadata file
```

Open it with `gridpnt lake`. Data files beside the metadata file are read
from its directory; when they live elsewhere, add `data_path`.

## Sign-in methods

A lake on local files needs no sign-in. The rest depends on where the
metadata and the data files live. Secrets reach DuckDB only on its standard
input, never on its command line, and are cut out of any error.

### Metadata in PostgreSQL: password

`catalog = postgres:` followed by a libpq connection string. The password
comes from `PGPASSWORD` or `~/.pgpass`, which libpq reads itself; a
connection string holding a password is refused. Install DuckDB's
`postgres` extension too, and give `data_path`, since the files cannot sit
beside a database:

```ini
[lake_pg]
type = ducklake
catalog = postgres:dbname=lake host=db.example.com user=lake_reader
data_path = s3://my-bucket/lake/
```

Metadata in a SQLite file (`catalog = sqlite:/data/lake/meta.sqlite`) needs
the `sqlite` extension and no sign-in.

### Data in S3: AWS credentials

A `data_path` of `s3://...` loads DuckDB's `httpfs` and `aws` extensions and
signs in with the AWS credential chain that the `aws` extension reads:
environment variables, `~/.aws` profiles, SSO and the like.

### Data in Azure storage: Microsoft Entra ID

A `data_path` of `az://`, `azure://` or `abfss://` loads DuckDB's `azure`
extension and signs in with Azure's credential chain: environment
variables, a managed identity, or `az login`. The storage account comes from
an `abfss://container@account.dfs.core.windows.net/` URL, or else from
`AZURE_STORAGE_ACCOUNT`.

### Other locations

A `data_path` of `https://`, `gs://` or `gcs://` loads `httpfs`; gridpnt adds
no credentials for it.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `ducklake` | required |
| `catalog` (or `path`) | The metadata: a DuckDB file, `sqlite:FILE`, or `postgres:CONNECTION` | required |
| `data_path` | Where the data files are: a directory, or an `s3://`, `az://`, `azure://`, `abfss://`, `gs://`, `gcs://` or `https://` location | beside the metadata file; required for PostgreSQL |
| `name` | The name queries use for the lake (letters, digits and `_`) | the metadata file's name without its extension, else `lake` |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads lakehouse catalogs | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`password`, `token` and `secret` are refused in `connections.ini`
([Credentials](../connections.md#credentials)). A `data_path` with wildcard
characters (`*`, `?`, `[`), or plain `http://` to another machine, is
refused.

## What you can query

The catalog lists the lake's schemas, their tables and views, and columns
with their DuckDB types. Names without a catalog resolve in the lake, so
`orders` means the lake's `main.orders`.

Queries are DuckDB SQL, one statement at a time:

```sql
SELECT customer, sum(total) AS spent
FROM orders
GROUP BY customer
ORDER BY spent DESC
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW`,
`DESCRIBE` and `EXPLAIN`, and also refuses the lake's maintenance
functions, such as `ducklake_expire_snapshots`,
`ducklake_merge_adjacent_files` and `ducklake_cleanup_old_files`. DuckDB
then refuses every write and maintenance call itself, since the lake is
attached read-only, and runs each query through its read-only `query()`
wrapper. See [the read-only check](../safety.md#the-read-only-check).

## Notes

- **What DuckDB may reach.** Only the metadata (its file's directory, or
  the PostgreSQL database) and `data_path`: no other file and no other
  host.
- **One process per query.** Each query starts a fresh DuckDB process in a
  private temporary directory. `Ctrl-c`, the 10-minute timeout, quitting or
  closing the terminal stops it; on DuckDB 2.0 and newer, DuckDB's own time
  limit backs that up.
- **Limits.** A result keeps the first 10,000 rows.
- **Proxies.** DuckDB makes these requests itself and follows its own
  proxy settings, not gridpnt's ([Proxies](../connections.md#proxies)).
- **Missing extensions** are named in the error, with the `INSTALL` command
  to run once.

## See also

- [Apache Iceberg REST catalogs](iceberg.md) and
  [Delta Sharing](delta-sharing.md), also read through DuckDB.
- [DuckDB](duckdb.md), for DuckDB database files themselves.
