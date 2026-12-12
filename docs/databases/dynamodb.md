# Amazon DynamoDB

Amazon DynamoDB is AWS's serverless key-value and document database.
gridpnt reads it with PartiQL `SELECT` statements through the DynamoDB API
over HTTPS, signing every request with AWS Signature Version 4.

| | |
|---|---|
| Connection type | `dynamodb` |
| Query language | PartiQL (`SELECT` only) |
| Default port | 443 (HTTPS) |
| Read-only on the server | No: use an IAM policy that allows only `dynamodb:PartiQLSelect`, `dynamodb:ListTables` and `dynamodb:DescribeTable` |
| Write mode | Not available: gridpnt only reads from DynamoDB |
| Wizard | `gridpnt config set`, then choose `dynamodb`; or `gridpnt config set NAME --type dynamodb --region REGION --profile PROFILE` |

## Quick start

```ini
[orders]
type = dynamodb
region = eu-west-1
profile = reader            ; optional AWS profile
pin = orders, customers     ; optional table names
```

gridpnt uses the AWS credentials you already have. With IAM Identity
Center (SSO), sign in first:

```sh
aws sso login --profile reader
gridpnt orders
```

## Sign-in methods

DynamoDB signs in with AWS IAM. gridpnt finds credentials in this order.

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

### DynamoDB Local

DynamoDB Local accepts any signed request. With
`host = http://127.0.0.1:8000`, gridpnt uses your AWS credentials if it
finds them, and otherwise signs with placeholder ones, in `region` or
`us-east-1`.

AWS secrets are refused in `connections.ini`: `aws_access_key_id`,
`aws_secret_access_key`, `aws_session_token` and their short spellings,
`password` and `token`. See [Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `dynamodb` | required |
| `region` | AWS region | `AWS_REGION`, `AWS_DEFAULT_REGION`, else the profile's region |
| `profile` | AWS profile in `~/.aws` | `AWS_PROFILE`, `AWS_DEFAULT_PROFILE`, else `default` |
| `host` | A custom endpoint, written as a URL: `https://` (such as a VPC endpoint), or `http://` on this machine for DynamoDB Local | `https://dynamodb.<region>.amazonaws.com` |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for `host` | HTTPS, or plain HTTP to this machine |
| `trust_server_certificate` | `on` skips the certificate check of `host`, for tests only | `off` |
| `pin` | Comma-separated table names: the only ones listed | every table |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from DynamoDB | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

Certificates are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).

## What you can query

The catalog shows tables (up to 10,000), then each table's attributes:
its partition and sort keys and its indexes' keys first, then the other
attributes and their types, sampled from 20 items.

Queries are PartiQL, one `SELECT` at a time. Table and index names go in
double quotes:

```sql
SELECT order_id, status, total
FROM "orders"
WHERE customer_id = 'C-1042' AND status = 'shipped'
```

```sql
SELECT * FROM "orders"."by_status" WHERE status = 'pending'
```

The read-only check lets through `SELECT` only. It refuses words that
write or manage (`INSERT`, `UPDATE`, `DELETE`, `REMOVE`, `SET`,
`REPLACE`, `UPSERT`, `MERGE`, `CREATE`, `DROP`, `ALTER`, `BEGIN`,
`COMMIT`, `ROLLBACK`, `EXEC`, `EXECUTE`, `VALUE`) anywhere, unless they
are double-quoted or part of an attribute path (`address.set`). It also
refuses `;`, comments, Ion literals in backticks and unquoted non-ASCII
names. An attribute whose name is one of those words goes in double
quotes. See [Safety](../safety.md).

A `SELECT` that filters without the table's (or index's) partition key
makes DynamoDB read the whole table, page by page and using read
capacity, to find matching items. It is refused once with a warning; send
it again unchanged to run it.

## In your editor

In `gridpnt lsp`, completion after a table and a `.`, as in
`FROM "orders".`, offers the table's indexes, and hover on one shows its
keys. When a query's `WHERE` names a key of one of the table's indexes but
not the table's partition key, a code action reads through that index
instead, as in `FROM "orders"."by_status"`. DynamoDB has no `LIMIT`, so
none is offered, and one written is an error; so is a table alias.
Attributes are only sampled, so one missing from the catalog is never
flagged unknown. Functions come from a built-in list: `begins_with`,
`contains`, `attribute_type`, `size` and `exists`. See
[Your editor](../editor.md#sql).

## Notes

- **Cost.** DynamoDB bills each read of an on-demand table, the sample the
  catalog reads to learn attributes included. The grid's footer says so the
  first time browsing reads one. An agent needs the `spend` power and
  `confirm: true` for every query and for that sample; without them the
  catalog lists only the keys and index keys, which DescribeTable gives for nothing, and says the fields were not sampled (see
  [AI agents](../agents.md)). `gridpnt lsp` never reads the sample: it
  offers fields the grid or an agent has already read.
- **Limits.** Each page asks DynamoDB to evaluate only the rows still
  needed plus one (`Limit`), and paging stops one row past the row cap
  (10,000 rows, a preview 1,000). So a plain `SELECT * FROM "orders"`
  reads no more than it shows.
- **Cancel.** `Ctrl-c` and the time limit stop the paging between
  requests; each request is short and has its own deadline.
- **Values.** Key attributes come first, then every other attribute in
  the order first seen. Numbers keep all 38 digits; maps, lists and sets
  show as JSON, and binary values as `<blob N bytes>`.
- **The catalog is remembered** between runs. Press `R` on a table to
  re-read it.

## See also

- [Apache Cassandra](cassandra.md), whose `ALLOW FILTERING` gets the same
  warning.
- [Azure Table Storage](azure-table.md), another key-value store in the
  cloud.
