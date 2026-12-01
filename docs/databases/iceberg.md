# Apache Iceberg REST catalogs

gridpnt reads Apache Iceberg tables through a catalog that speaks the
Iceberg REST protocol, such as Apache Polaris, Lakekeeper, Unity Catalog,
AWS Glue or Amazon S3 Tables. The DuckDB command-line program attaches the
catalog read-only and reads the tables' files.

| | |
|---|---|
| Connection type | `iceberg` (also `iceberg-rest`) |
| Query language | SQL (DuckDB dialect) |
| Read-only on the server | Yes: DuckDB attaches the catalog read-only |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `iceberg`; or `gridpnt config add NAME --type iceberg --uri URL --warehouse NAME` |

## Quick start

You need the `duckdb` program, version 1.2.0 or newer, on your `PATH` (see
[Install](../install.md)), with its `iceberg`, `avro` and `httpfs`
extensions installed, plus `aws` for S3 or AWS catalogs, or `azure` for
Azure storage. gridpnt never installs extensions itself:

```sh
duckdb -c "INSTALL iceberg; INSTALL avro; INSTALL httpfs; INSTALL aws"
```

```ini
[ice]
type = iceberg
uri = https://catalog.example.com/api/catalog
warehouse = analytics             ; the warehouse or catalog name
client_id = reader                ; OAuth2; the secret from ICEBERG_CLIENT_SECRET
storage = s3://bucket/warehouse/  ; where table files are; nothing else is read
namespace = sales                 ; optional: for table names without one
```

```sh
export ICEBERG_CLIENT_SECRET=your-client-secret
gridpnt ice
```

DuckDB may reach only the catalog's URL, its token endpoint and the
`storage` locations, so set `storage` to where the table files are.

## Sign-in methods

`auth` picks the method: `oauth2`, `token` or `none`. Without it, a
`client_id` means OAuth2 and no `client_id` means none. `endpoint_type`
always means AWS. Secrets reach DuckDB only on its standard input, never
on its command line, and are cut out of any error.

### OAuth2 client credentials

Set `client_id` and export `ICEBERG_CLIENT_SECRET`. DuckDB gets its token
from the catalog's `/v1/oauth/tokens` endpoint, or from `oauth2_server_uri`
when your catalog uses an identity provider of its own. `oauth2_scope` sets
the scope it asks for; Apache Polaris, for example, wants
`PRINCIPAL_ROLE:ALL`.

```ini
[polaris]
type = iceberg
uri = https://polaris.example.com/api/catalog
warehouse = analytics
client_id = reader
oauth2_scope = PRINCIPAL_ROLE:ALL
storage = s3://lake-bucket/analytics/
```

### Bearer token

`auth = token` sends the token in `ICEBERG_TOKEN`. For Unity Catalog, use
a Databricks token, the workspace's Iceberg endpoint as `uri`, and the Unity
Catalog catalog's name as `warehouse`:

```ini
[uc]
type = iceberg
uri = https://dbc-a1b2c3d4-e5f6.cloud.databricks.com/api/2.1/unity-catalog/iceberg-rest
warehouse = main
auth = token
storage = s3://uc-bucket/
```

### AWS Glue and S3 Tables

`endpoint_type = glue` or `s3_tables`, with a `region` and no `uri`, uses
the AWS service's own Iceberg endpoint and signs in with the AWS credential
chain that DuckDB's `aws` extension reads: environment variables, `~/.aws`
profiles, SSO and the like. `warehouse` is your AWS account ID for Glue, or
the table bucket's ARN for S3 Tables, such as
`arn:aws:s3tables:eu-west-1:123456789012:bucket/analytics`. As with any
catalog, list the S3 locations of the tables' files in `storage`.

```ini
[glue]
type = iceberg
endpoint_type = glue
region = eu-west-1
warehouse = 123456789012          ; your AWS account ID
storage = s3://my-lake-bucket/    ; where the tables' files are
```

### No authentication

`auth = none`, or no `client_id`, for a catalog without authentication,
such as a local test catalog.

### Storage credentials

`s3://` locations in `storage` sign in with the AWS credential chain above.
`az://`, `azure://` and `abfss://` locations use Azure's credential chain
(environment variables, a managed identity, or `az login`), with the
account from an `abfss://container@account.dfs.core.windows.net/` URL or
`AZURE_STORAGE_ACCOUNT`. For `https://`, `gs://` and `gcs://` locations
gridpnt adds no credentials.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `iceberg` | required |
| `uri` | The REST catalog's URL | required, except for Glue and S3 Tables |
| `warehouse` | The warehouse or catalog name, AWS account ID, or table bucket ARN | required |
| `auth` | `oauth2`, `token` or `none` | OAuth2 with a `client_id`, else none |
| `client_id` | OAuth2 client ID; the secret comes from `ICEBERG_CLIENT_SECRET` | none |
| `oauth2_server_uri` | OAuth2 token endpoint | the catalog's `/v1/oauth/tokens` |
| `oauth2_scope` | OAuth2 scope to ask for | none |
| `endpoint_type` | `glue` or `s3_tables`, for a catalog on AWS | none |
| `region` | AWS region, with `endpoint_type` | required with `endpoint_type` |
| `storage` | Comma-separated places the table files are: directories, or `s3://`, `az://`, `azure://`, `abfss://`, `gs://`, `gcs://` or `https://` locations | none: only the catalog is reached |
| `namespace` | Namespace that table names without one resolve in (letters, digits and `_`) | none |
| `name` | The name queries use for the catalog (letters, digits and `_`) | `iceberg` |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for `uri` | HTTPS, or plain HTTP for this machine |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads lakehouse catalogs | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Plain `http://` to another machine is refused unless `sslmode = disable`;
a `storage` location with wildcard characters, or plain `http://` to another
machine, is always refused ([TLS](../connections.md#tls)). `password`,
`token`, `client_secret`, `secret` and `bearer` are refused in
`connections.ini` ([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists the namespaces (as schemas), their tables and views, and
each table's columns with their DuckDB types. In SQL, a table is
`iceberg.namespace.table`, with your `name` in place of `iceberg` if you set
one, or just `table` when it is in the connection's `namespace`.

Queries are DuckDB SQL, one statement at a time:

```sql
SELECT order_date, sum(total) AS revenue
FROM iceberg.sales.orders
WHERE order_date >= DATE '2026-01-01'
GROUP BY order_date
ORDER BY order_date
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW`,
`DESCRIBE` and `EXPLAIN`, and also refuses Iceberg's maintenance functions,
such as `iceberg_expire_snapshots`, `iceberg_rewrite_data_files` and
`iceberg_rollback_to_snapshot`. DuckDB refuses every write itself, since the
catalog is attached read-only, and runs each query through its read-only
`query()` wrapper. See
[the read-only check](../safety.md#the-read-only-check).

## Notes

- **One process per query.** Each query starts a fresh DuckDB process in a
  private temporary directory. `Ctrl-c`, the 10-minute timeout, quitting or
  closing the terminal stops it; on DuckDB 2.0 and newer, DuckDB's own time
  limit backs that up.
- **Limits.** A result keeps the first 10,000 rows.
- **Proxies.** DuckDB makes these requests itself and follows its own
  proxy settings, not gridpnt's ([Proxies](../connections.md#proxies)).
- **Missing extensions** are named in the error, with the `INSTALL` command
  to run once.
- **Lakekeeper** and other REST catalogs work the same way: the catalog's
  URL as `uri`, its warehouse as `warehouse`, and whichever of OAuth2, a
  token or no authentication it uses.
- **One table, no catalog.** A single Iceberg table directory on disk opens
  directly, as in `gridpnt lake/orders`; see
  [Delta Lake and Iceberg table directories](delta-lake.md).

## See also

- [DuckLake](ducklake.md) and [Delta Sharing](delta-sharing.md), also read
  through DuckDB.
- [Amazon Athena](athena.md), for Glue tables through Athena.
- [Databricks](databricks.md), for Unity Catalog tables through a SQL
  warehouse.
