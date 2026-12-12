# Amazon Athena

gridpnt reads Amazon Athena through its HTTPS API, signing every request
with AWS Signature Version 4. The catalog comes from Athena's metadata
calls, which cost nothing; queries run as Athena query executions.

| | |
|---|---|
| Connection type | `athena` |
| Query language | SQL (Athena's Trino-based dialect) |
| Read-only on the server | No: use an IAM policy, and Lake Formation permissions, that only read |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config set`, then choose `athena`; or `gridpnt config set NAME --type athena --region REGION` |

## Quick start

```ini
[athena_prod]
type = athena
region = us-east-1
profile = analytics                        ; optional AWS profile
workgroup = primary                        ; optional: its result location and scan limit apply
output_location = s3://my-bucket/athena/   ; optional when the workgroup sets one
catalog = AwsDataCatalog                   ; optional default catalog
database = sales                           ; optional default database
```

Credentials come from your usual AWS setup, such as `aws sso login` or
`~/.aws/credentials`. Nothing secret goes in `connections.ini`.

## Sign-in methods

Athena signs in with AWS IAM. gridpnt finds credentials in this order.

### Access keys in the environment

When the connection names no `profile`, `AWS_ACCESS_KEY_ID` and
`AWS_SECRET_ACCESS_KEY` (with `AWS_SESSION_TOKEN` for temporary keys) are
used first.

### A profile with keys in ~/.aws

Otherwise gridpnt reads the keys of the profile in `~/.aws/credentials` (or
`AWS_SHARED_CREDENTIALS_FILE`). The profile is `profile` on the connection,
else `AWS_PROFILE` or `AWS_DEFAULT_PROFILE`, else `default`.

### AWS CLI: SSO, roles and other sources

When that profile has no keys, gridpnt asks the AWS CLI for them with
`aws configure export-credentials`, which covers IAM Identity Center (SSO),
assumed roles, web identity and `credential_process`. For SSO, run
`aws sso login --profile NAME` first.

### Region

The region is `region` on the connection, else `AWS_REGION` or
`AWS_DEFAULT_REGION`, else the profile's `region` in `~/.aws/config` (or
`AWS_CONFIG_FILE`).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `athena` | required |
| `region` | AWS region | `AWS_REGION`, `AWS_DEFAULT_REGION`, else the profile's |
| `profile` | AWS profile in `~/.aws/credentials` and `~/.aws/config` | `AWS_PROFILE`, `AWS_DEFAULT_PROFILE`, else `default` |
| `workgroup` | Athena workgroup; its settings, such as the result location and the data-scanned limit, apply to every query | Athena's `primary` |
| `output_location` | S3 location for query results, such as `s3://my-bucket/athena/` | the workgroup's |
| `catalog` | Data catalog that unqualified names resolve in | none (Athena uses `AwsDataCatalog`) |
| `database` | Database that unqualified names resolve in | none |
| `host` | API endpoint instead of `https://athena.REGION.amazonaws.com`, such as a VPC endpoint | made from `region` |
| `pin` | Comma-separated `catalog` or `catalog.database` names: the only parts of the catalog gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

`host` must use HTTPS, except for an endpoint on this machine. Certificates
are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).
`secret_access_key`, `session_token` and other secrets are refused in
`connections.ini` ([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists data catalogs, their databases, tables and views, then
columns with their types and comments; partition columns are marked
`partition`. These metadata calls run no query and cost nothing.

Queries are Athena SQL, one statement at a time:

```sql
SELECT status, count(*) AS requests
FROM sales.access_logs
WHERE day = '2026-01-31'
GROUP BY status
ORDER BY requests DESC
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW`,
`DESCRIBE` and `EXPLAIN`. It refuses writes, DDL (including
`CREATE TABLE AS`), `UNLOAD`, `MSCK REPAIR TABLE` and anything it does not
recognise. Athena has no read-only session, so your IAM and Lake Formation
permissions are the real limit. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Athena's SQL with the Trino dialect, as for
[Trino](trino.md#in-your-editor), and reads names in backticks too, as
Athena's Hive DDL writes them.

## Notes

- **Cost.** Athena bills by the data each query scans. A workgroup with a
  data-scanned limit stops a query that would scan too much. An agent needs
  the `spend` power and `confirm: true` for every query, profiling
  included (see [AI agents](../agents.md)).
- **Limits.** Results are read 1,000 rows a page, up to the 10,000-row cap
  or about 16 MiB, and the status line says TRUNCATED when they are cut
  short.
- **Cancel.** `Ctrl-c`, quitting and the 10-minute timeout stop the query
  execution on the server (`StopQueryExecution`).

## See also

- [Trino and Starburst](trino.md).
- [Apache Iceberg REST catalogs](iceberg.md), for AWS Glue and S3 Tables
  read through DuckDB.
