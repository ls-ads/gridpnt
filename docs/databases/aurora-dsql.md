# Amazon Aurora DSQL

Aurora DSQL is Amazon's serverless, distributed SQL database. It speaks
PostgreSQL's wire protocol, and gridpnt reaches it with its PostgreSQL
client, signing in with a token from the AWS CLI. The
[PostgreSQL](postgresql.md) page applies; this page covers what differs.

| | |
|---|---|
| Connection type | `dsql` (also `aurora-dsql`) |
| Query language | SQL (PostgreSQL dialect) |
| Default port | 5432 |
| Read-only on the server | Yes: every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `dsql`; or `gridpnt config add NAME --type dsql --host ENDPOINT` |

## Quick start

The cluster's endpoint is all gridpnt needs:

```ini
[ledger]
type = dsql
host = abc123example.dsql.us-east-1.on.aws
```

With `type = dsql`, gridpnt signs in as the `admin` role to the `postgres`
database, with a token from the AWS CLI. Install the AWS CLI and sign in to
it (for example with `aws sso login`) first.

## Sign-in methods

### IAM token from the AWS CLI

This is the only sign-in DSQL offers, and the default for `type = dsql`
(`auth = dsql`). For the `admin` role, gridpnt runs

```sh
aws dsql generate-db-connect-admin-auth-token --hostname HOST --region REGION
```

and for any other role `aws dsql generate-db-connect-auth-token` with the
same arguments. It sends the token as the password.

- The region comes from the host name (`<id>.dsql.<region>.on.aws`); for
  another host, the AWS CLI's own setting is used.
- The AWS CLI finds your credentials its own way: `AWS_PROFILE`, the
  environment, `~/.aws` or `aws sso login`.
- If `PGPASSWORD` is set, gridpnt sends that as the token and does not run
  the CLI.
- The token needs TLS. On a host other than this machine, gridpnt refuses
  to ask for a token unless `sslmode` is `require`, which is what an unset
  `sslmode` means there.

To sign in as a role other than `admin`, set `user` to a database role that
your IAM identity may connect as:

```ini
[ledger_reader]
type = dsql
host = abc123example.dsql.us-east-1.on.aws
user = reader
```

A role that may only read is the safer choice for browsing and for AI
agents.

### From a `postgres` connection

`auth = dsql` works on a `type = postgres` connection too. There, set
`database` and `user` yourself; only `type = dsql` fills them in.

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies. These differ:

| Setting | What it does | Default |
|---|---|---|
| `type` | `dsql` or `aurora-dsql` | required |
| `host` | The cluster's endpoint | required |
| `auth` | How to sign in | `dsql` |
| `user` | Database role | `admin` |
| `database` | Database to open | `postgres` |

## What you can query

As on PostgreSQL: schemas, tables and views, columns with their keys, and
PostgreSQL SQL.

```sql
SELECT account_id, sum(amount) AS balance
FROM public.entries
GROUP BY account_id
ORDER BY balance DESC
LIMIT 20
```

See [Safety](../safety.md) for what the read-only check refuses.

## Notes

- Limits and value display work as on PostgreSQL.
- gridpnt asks for a fresh token each time it connects.

## See also

- [PostgreSQL](postgresql.md), including IAM sign-in for Amazon RDS and
  Aurora PostgreSQL.
- [Amazon Redshift](redshift.md)
