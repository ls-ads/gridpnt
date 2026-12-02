# Amazon Redshift

Amazon Redshift is AWS's data warehouse. gridpnt reaches it in either of
two ways:

- through the Redshift Data API over HTTPS (`type = redshift`), which needs
  only AWS credentials, not a network path to the cluster;
- over Redshift's PostgreSQL-based wire protocol on port 5439
  (`type = postgres`), with a database user's password.

Both work with Redshift Serverless and with provisioned clusters.

| | |
|---|---|
| Connection type | `redshift` for the Data API; `postgres` for the wire protocol |
| Query language | SQL (Redshift's dialect, based on PostgreSQL) |
| Default port | None for the Data API, which uses HTTPS; over the wire protocol, set `port = 5439`, since `type = postgres` assumes 5432 |
| Read-only on the server | Data API: no, so use a database user that may only read. Wire protocol: every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `redshift`; or `gridpnt config add NAME --type redshift --database DB --workgroup NAME` |

## Quick start

Redshift Serverless through the Data API:

```ini
[warehouse]
type = redshift
database = dev
workgroup = default-workgroup
region = us-east-1
```

gridpnt signs each request with your AWS credentials, found the way the
AWS CLI finds them: the environment, `~/.aws` or `aws sso login`. A
provisioned cluster names `cluster` instead of `workgroup`, and a database
user:

```ini
[warehouse_prov]
type = redshift
database = analytics
cluster = analytics-cluster
db_user = reader
region = eu-west-1
```

Over the wire protocol, Redshift is a PostgreSQL connection on port 5439,
with the password from `PGPASSWORD` or `~/.pgpass`:

```ini
[warehouse_wire]
type = postgres
host = analytics-cluster.abc123xyz.eu-west-1.redshift.amazonaws.com
port = 5439
database = analytics
user = reader
```

## Sign-in methods

### AWS credentials for the Data API

Every Data API request is signed with AWS Signature Version 4. gridpnt
takes the first credentials it finds:

1. `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` (with
   `AWS_SESSION_TOKEN`), unless the connection names a `profile`;
2. the keys of a profile in `~/.aws/credentials` (or the file named in
   `AWS_SHARED_CREDENTIALS_FILE`): the connection's `profile`, else
   `AWS_PROFILE`, else `AWS_DEFAULT_PROFILE`, else `default`;
3. the AWS CLI, through `aws configure export-credentials`, which covers
   SSO, assumed roles and `credential_process`.

The region is `region`, else `AWS_REGION` or `AWS_DEFAULT_REGION`, else the
profile's `region` in `~/.aws/config` (or the file in `AWS_CONFIG_FILE`).

Your AWS identity then reaches the database in one of the three ways
below.

### Serverless workgroup

With `workgroup`, the Data API signs you in to the database as a user
derived from your IAM identity. The connection needs nothing more.

### Provisioned cluster with temporary credentials

With `cluster` and `db_user` (or `user`), the Data API fetches temporary
credentials for that database user. Your IAM identity needs permission to
get credentials for it.

### Secrets Manager secret

`secret_arn` names an AWS Secrets Manager secret that holds a database user
name and password, for a workgroup or a cluster. gridpnt sends only the
ARN and the Data API reads the secret, so your IAM identity must be allowed
to read it. The setting must be an ARN (`arn:aws:secretsmanager:...`),
never the secret itself.

```ini
[warehouse_secret]
type = redshift
database = analytics
cluster = analytics-cluster
secret_arn = arn:aws:secretsmanager:eu-west-1:123456789012:secret:redshift-reader-AbCdEf
```

### Password over the wire protocol

A `type = postgres` connection signs in as on PostgreSQL, with the password
from `PGPASSWORD` or `~/.pgpass` ([details](postgresql.md#password)).
gridpnt has no IAM sign-in for Redshift's wire protocol: `auth = aws` asks
for an Amazon RDS token, which Redshift does not take. For IAM, use the
Data API.

## Settings

For the Data API (`type = redshift`):

| Setting | What it does | Default |
|---|---|---|
| `type` | `redshift` | required |
| `database` | Database that queries run in | required |
| `workgroup` | Redshift Serverless workgroup; set this or `cluster` | none |
| `cluster` | Provisioned cluster identifier; set this or `workgroup` | none |
| `db_user` | Database user for a cluster's temporary credentials; `user` is the same setting | none |
| `secret_arn` | ARN of a Secrets Manager secret holding a database user and password | none |
| `region` | AWS region | `AWS_REGION`, `AWS_DEFAULT_REGION`, then `~/.aws/config` |
| `profile` | AWS profile in `~/.aws/credentials` and `~/.aws/config` | `AWS_PROFILE`, `AWS_DEFAULT_PROFILE`, then `default` |
| `host` | Data API endpoint, for a VPC endpoint or a test server; `https://` is added, and `http://` is allowed only to this machine | `redshift-data.<region>.amazonaws.com` |
| `pin` | Comma-separated schemas or `schema.table` names: the only ones listed | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

The Data API has no TLS settings: it is reached over HTTPS, checked against
your system's trust store ([TLS](../connections.md#tls)), and proxy
variables such as `HTTPS_PROXY` are honoured
([Proxies](../connections.md#proxies)). AWS secret keys, session tokens,
`password`, `token` and `secret` are refused in `connections.ini`
([Credentials](../connections.md#credentials)).

For the wire protocol, every [PostgreSQL setting](postgresql.md#settings)
applies; set `port = 5439`.

## What you can query

Through the Data API, the catalog comes from the API's own metadata calls,
so browsing runs no SQL on the warehouse. It shows schemas, then tables and
views (materialised and late-binding views are listed as views), then
columns with their type and `not null`. `pg_catalog`, `pg_internal`,
`information_schema` and the temporary and TOAST schemas are hidden.

Over the wire protocol, the catalog is read as on PostgreSQL, with
Redshift's internal schemas hidden; Redshift's catalog does not give
gridpnt `pk` or `fk` markers.

```sql
SELECT event_date, count(*) AS events
FROM analytics.events
WHERE event_date >= dateadd(day, -7, current_date)
GROUP BY event_date
ORDER BY event_date
```

The read-only check is PostgreSQL's ([Safety](../safety.md)). The Data API
has no read-only session, so a database user that may only read is the
real limit there.

## In your editor

`gridpnt lsp` reads Redshift's own SQL: PostgreSQL 8's, with `TOP`,
`QUALIFY`, `PIVOT`, `SUPER` navigation such as `c.orders[0].id`,
`APPROXIMATE COUNT(DISTINCT ...)`, and `DISTKEY`, `SORTKEY` and `ENCODE`.
Redshift reads a bare name in lower case, so a catalog name with capitals
completes in double quotes, and a code action that quotes a bare name
writes it in lower case. Its system views, such as `stl_query`,
`svv_table_info` and `sys_query_history`, are offered with what each
holds, and names starting `stl_`, `stv_`, `svl_`, `svcs_`, `svv_`, `sys_`
or `pg_` are never flagged unknown.

Code actions add `LIMIT 100` to a query with no limit, write it as `TOP`
and back, and write `x::type` as `CAST(x AS type)` and back. The functions
users wrote are read from `svv_redshift_functions`, or from `pg_proc`
where that view is missing, and added to the built-in list. See
[Your editor](../editor.md#sql).

## Notes

- **Data API limits.** Each query runs as a Data API statement. gridpnt
  waits for it, then reads the result page by page up to 10,000 rows or
  about 16 MiB, whichever comes first, and marks a cut-off result.
- **Cancel.** `Ctrl-c` and the 10-minute timeout cancel the statement on
  the server through the Data API. Over the wire protocol, cancel works as
  on PostgreSQL.
- **Values.** `DECIMAL` keeps every digit, `BOOLEAN` shows as `true` or
  `false`, and `VARBYTE` as `<blob N bytes>`. Whole-table profiling skips
  distinct counts on `SUPER` and `HLLSKETCH` columns.
- **Wire protocol timeout.** Redshift refuses a timeout set for one
  transaction, so gridpnt sets the 10-minute timeout for the session
  instead.
- **The catalog is remembered** between runs. Press `R` on a schema or
  table to re-read it.

## See also

- [PostgreSQL](postgresql.md), for the wire protocol.
- [Amazon Aurora DSQL](aurora-dsql.md)
- [Greenplum](greenplum.md)
