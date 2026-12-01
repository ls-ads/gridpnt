# ScyllaDB

ScyllaDB is a wide-column database compatible with Apache Cassandra.
gridpnt speaks the CQL native protocol (version 4) itself, over TCP with
TLS, with the same client and checks as for [Cassandra](cassandra.md).

| | |
|---|---|
| Connection type | `scylladb` (also `scylla`) |
| Query language | CQL (`SELECT` and `DESCRIBE`) |
| Default port | 9042 |
| Read-only on the server | No: give gridpnt a role with only `SELECT` permission |
| Write mode | Not available: gridpnt only reads from ScyllaDB |
| Wizard | `gridpnt config add`, then choose `scylladb`; or `gridpnt config add NAME --type scylladb --host HOST --user USER` |

## Quick start

```ini
[scylla]
type = scylladb
host = scylla.example.com
user = reader
keyspace = catalog       ; optional: unqualified table names resolve here
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export SCYLLA_PASSWORD='your-password'
gridpnt scylla
```

A node on this machine is reached over plain TCP; any other uses TLS
unless you set `sslmode = disable`.

## Sign-in methods

### Password

For a cluster with `PasswordAuthenticator`. When the node asks for
credentials, gridpnt sends the user and the password with SASL PLAIN.

- The user is `user`, else `SCYLLA_USER`, else `SCYLLA_USERNAME`.
- The password comes from `SCYLLA_PASSWORD`, which is required once the
  node asks for one.
- A node that asks for more than a password is refused with an error that
  says so.

A role that may only read keeps gridpnt read-only on the server too, for
example `GRANT SELECT ON KEYSPACE catalog TO reader`.

### No authentication

A cluster with `AllowAllAuthenticator` asks for nothing, and gridpnt sends
nothing.

Client certificates are not supported. `password =` and `token =` in
`connections.ini` are refused. See
[Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `scylladb` or `scylla` | required |
| `host` | One node's host name or IP address; the port goes in `port` | required |
| `port` | TCP port | 9042 |
| `user` | Role to sign in as | `SCYLLA_USER`, else `SCYLLA_USERNAME` |
| `keyspace` | Keyspace for table names without one; gridpnt sends `USE` for it when it connects | none |
| `sslmode` | `require` (TLS everywhere, checked), `disable` (plain TCP) or `prefer` (the same as leaving it out); `verify-full` means `require` | TLS, except plain TCP to this machine |
| `ssl_ca` | PEM file of CA certificates to trust instead of the system store; `sslrootcert` is the same setting, so set only one | the system store |
| `tls_server_name` | Name the node's certificate must carry, when it is not the host | `host` |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test clusters only | `off` |
| `pin` | Comma-separated keyspaces or `keyspace.table` names: the only ones listed | every keyspace but the `system` ones |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from ScyllaDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

The shared TLS rules are in [TLS](../connections.md#tls). gridpnt connects
straight to the node, so proxy variables such as `HTTPS_PROXY` do not
apply.

## What you can query

As on [Cassandra](cassandra.md#what-you-can-query): keyspaces, tables and
materialised views, and columns with their partition key and clustering
columns marked. Queries are CQL, one statement at a time:

```sql
SELECT sku, name, price
FROM catalog.products
WHERE category = 'books'
LIMIT 50
```

Only `SELECT` and `DESCRIBE` run; writes, `BATCH`, schema and permission
changes, `USE` and a second statement are refused, and a query with
`ALLOW FILTERING` gets a warning the first time, then runs when you send
it again. See [Safety](../safety.md).

## In your editor

`gridpnt lsp` reads ScyllaDB's CQL as for
[Cassandra](cassandra.md#in-your-editor), ScyllaDB's `BYPASS CACHE`
included.

## Notes

- **Limits, consistency, cancel and values** are as on
  [Cassandra](cassandra.md#notes): pages of up to 5,000 rows, `LOCAL_ONE`
  reads through the node in `host`, and `Ctrl-c` closes the connection.
- **The catalog is remembered** between runs. Press `R` on a keyspace or
  table to re-read it.

## See also

- [Apache Cassandra](cassandra.md) and [YugabyteDB](yugabytedb.md)
  (YCQL), which speak the same protocol.
