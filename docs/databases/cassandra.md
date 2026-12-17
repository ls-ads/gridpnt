# Apache Cassandra

Apache Cassandra is the distributed wide-column database. gridpnt speaks
its native protocol (CQL protocol version 4) itself, over TCP with TLS, so
there is no driver to install.

The same client opens [ScyllaDB](scylladb.md) and YugabyteDB's YCQL
([YugabyteDB](yugabytedb.md)), which have connection types of their own.

| | |
|---|---|
| Connection type | `cassandra` |
| Query language | CQL (`SELECT` and `DESCRIBE`) |
| Default port | 9042 |
| Read-only on the server | No: give gridpnt a role with only `SELECT` permission |
| Write mode | Not available: gridpnt only reads from Cassandra |
| Wizard | `gridpnt config set`, then choose `cassandra`; or `gridpnt config set NAME --type cassandra --host HOST --user USER --keyspace KEYSPACE` |

## Quick start

```ini
[shop]
type = cassandra
host = 10.0.0.5
user = reader
keyspace = shop          ; optional: unqualified table names resolve here
pin = shop, sales.orders ; optional keyspaces or keyspace.table names
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export CASSANDRA_PASSWORD='your-password'
gridpnt shop
```

A node on this machine is reached over plain TCP; any other uses TLS
unless you set `sslmode = disable`.

## Sign-in methods

### Password

For a cluster with `PasswordAuthenticator`. When the node asks for
credentials, gridpnt sends the user and the password with SASL PLAIN.

- The user is `user`, else `CASSANDRA_USER`, else `CASSANDRA_USERNAME`.
- The password comes from `CASSANDRA_PASSWORD`, which is required once the
  node asks for one.
- A node that asks for more than a password (a Kerberos or LDAP plugin
  with several steps) is refused with an error that says so.

A role that may only read keeps gridpnt read-only on the server too, for
example `GRANT SELECT ON KEYSPACE shop TO reader`.

### Amazon Keyspaces (`auth = sigv4`)

`auth = sigv4` (also `aws`, `iam` or `keyspaces`) signs in to Amazon
Keyspaces with an AWS Signature Version 4 login instead of a password:

```ini
[keyspaces]
type = cassandra
host = cassandra.us-east-1.amazonaws.com
port = 9142
auth = sigv4
region = us-east-1       ; optional: else AWS_REGION or ~/.aws/config
profile = reader         ; optional: else AWS_PROFILE or the default
keyspace = shop
```

The credentials come from your AWS setup, as for the other AWS
databases: `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and
`AWS_SESSION_TOKEN`, else the profile in `~/.aws/credentials` and
`~/.aws/config`, else `aws configure export-credentials` (for SSO and
assumed roles). gridpnt signs a login only for a host under
`amazonaws.com`, and sends it only over TLS: `sslmode = disable` is
refused with `auth = sigv4` for any host but this machine.

### No authentication

A cluster with `AllowAllAuthenticator` asks for nothing, and gridpnt sends
nothing.

Client certificates are not supported. `password =` and `token =` in
`connections.ini` are refused. See
[Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `cassandra` | required |
| `host` | One node's host name or IP address (IPv6 with or without brackets); the port goes in `port` | required |
| `port` | TCP port | 9042 |
| `user` | Role to sign in as | `CASSANDRA_USER`, else `CASSANDRA_USERNAME` |
| `auth` | `password`, or `sigv4` (also `aws`, `iam` or `keyspaces`) for Amazon Keyspaces (see [Sign-in methods](#sign-in-methods)) | `password` |
| `region` | For `auth = sigv4`: the AWS region | `AWS_REGION`, else `~/.aws/config` |
| `profile` | For `auth = sigv4`: the AWS profile | `AWS_PROFILE`, else the default profile |
| `keyspace` | Keyspace for table names without one; gridpnt sends `USE` for it when it connects | none |
| `sslmode` | `require` (TLS everywhere, checked), `disable` (plain TCP) or `prefer` (the same as leaving it out); `verify-full` means `require` | TLS, except plain TCP to this machine |
| `ssl_ca` | PEM file of CA certificates to trust instead of the system store; `sslrootcert` is the same setting, so set only one | the system store |
| `tls_server_name` | Name the node's certificate must carry, when it is not the host | `host` |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test clusters only | `off` |
| `pin` | Comma-separated keyspaces or `keyspace.table` names: the only ones listed | every keyspace but the `system` ones |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Cassandra | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

`~/` at the start of `ssl_ca` is your home directory. The shared TLS rules
are in [TLS](../connections.md#tls). gridpnt connects straight to the
node, so proxy variables such as `HTTPS_PROXY` do not apply.

## What you can query

The catalog shows keyspaces (not the `system` ones), then their tables and
materialised views, with each table's comment, then columns in the order
CQL shows them: the partition key, the clustering columns (with their
order), then the rest. `pin` narrows the list.

Queries are CQL, one statement at a time:

```sql
SELECT order_id, status, total
FROM shop.orders
WHERE customer_id = 1042
LIMIT 50
```

The read-only check lets through `SELECT` and the server-side `DESCRIBE`
(or `DESC`). It refuses writes (`INSERT`, `UPDATE`, `DELETE`, `BATCH`),
schema and permission changes (`CREATE`, `ALTER`, `DROP`, `TRUNCATE`,
`GRANT`, `REVOKE`), `USE`, `LIST`, cqlsh's own commands such as `COPY`,
and a second statement. As with SQL, text the server could split
differently is refused, such as nested block comments. See
[Safety](../safety.md).

A query with `ALLOW FILTERING` makes every node read every partition. It
is refused once with a warning; send it again unchanged to run it.

## In your editor

`gridpnt lsp` reads CQL: completion offers keyspaces, after `USE` too,
then tables and columns, each column with its place in the key, such as
`partition key`, `clustering desc` or `static`, which hover shows too.
When a query's `WHERE` filters on a column outside the key, a quick fix
adds `ALLOW FILTERING`, which gridpnt still warns about once when you run
it.

CQL reads a bare name in lower case, so a name with a capital letter
completes in double quotes, and a code action that quotes a bare name
writes it in lower case. CQL has no table aliases, so one is an error.
Durations such as `1h30m`, UUIDs and `//` comments read as such. The
functions users created are read from `system_schema.functions` and added
to the built-in list. ScyllaDB and YugabyteDB's YCQL are read the same
way. See [Your editor](../editor.md#sql).

## Notes

- **Limits.** Results are read page by page (5,000 rows a page, fewer near
  the end), and reading stops one row past the row cap (10,000 rows, a
  preview 1,000) or at 16 MiB of values.
- **Consistency.** Reads use `LOCAL_ONE`, through the one node named in
  `host`.
- **Cancel.** CQL has no cancel message. `Ctrl-c` closes the connection,
  and the next query opens a new one.
- **Values.** `varint` and `decimal` keep every digit. Collections, tuples
  and user types show as cqlsh shows them (`['a', 'b']`, `{'k': 1}`), blobs
  as `<blob N bytes>`, and a value that does not decode as hex.
- **Versions.** Protocol version 4 is spoken by Cassandra 2.2 and later.
  The catalog reads the `system_schema` tables, which Cassandra 3.0 added,
  and `DESCRIBE` needs a server that answers it itself (Cassandra 4.0 and
  later).
- **The catalog is remembered** between runs. Press `R` on a keyspace or
  table to re-read it.

## See also

- [ScyllaDB](scylladb.md) and [YugabyteDB](yugabytedb.md) (YCQL), which
  speak the same protocol.
- [Amazon DynamoDB](dynamodb.md), whose table scans get the same warning.
