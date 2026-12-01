# YugabyteDB

YugabyteDB is a distributed database with two query interfaces. gridpnt
reaches YSQL, which is compatible with PostgreSQL, with its PostgreSQL
client on port 5433, and YCQL, which is compatible with Apache Cassandra,
with its CQL client on port 9042. Each is a connection of its own.

| | |
|---|---|
| Connection type | `yugabytedb` (also `yugabyte`, `ysql`) for YSQL; `ycql` for YCQL |
| Query language | SQL (PostgreSQL dialect) on YSQL; CQL on YCQL |
| Default port | 5433 for YSQL, 9042 for YCQL |
| Read-only on the server | YSQL: yes, as on PostgreSQL. YCQL: no, so use a role that may only `SELECT` |
| Write mode | YSQL: supported with `write = on`. YCQL: not available |
| Wizard | `gridpnt config add`, then choose `yugabytedb` or `ycql`; or `gridpnt config add NAME --type yugabytedb --host HOST --database DB`, or `--type ycql --host HOST` |

## Quick start

```ini
[yb_sql]
type = yugabytedb
host = yb.example.com
database = yugabyte
user = reader

[yb_cql]
type = ycql
host = yb.example.com
user = reader
keyspace = shop
```

The YSQL password comes from `PGPASSWORD` or `~/.pgpass`, as for
PostgreSQL. The YCQL password comes from `YCQL_PASSWORD`. Neither is ever
stored in `connections.ini`.

## Sign-in methods

### YSQL password

A YSQL user's password, from `PGPASSWORD` or `~/.pgpass`
([details](postgresql.md#password)). A cluster that does not turn on YSQL
authentication asks for none.

### YSQL client certificate

`sslcert` and `sslkey`, as on PostgreSQL
([details](postgresql.md#client-certificate)).

### YCQL password

When the cluster asks for a password, gridpnt sends `user` and
`YCQL_PASSWORD` (SASL PLAIN). Without `user`, the name comes from
`YCQL_USER`, else `YCQL_USERNAME`. A cluster that does not turn on YCQL
authentication asks for neither. Password authentication is the only kind
gridpnt supports on YCQL.

## Settings

YSQL takes every [PostgreSQL setting](postgresql.md#settings), with port
5433 as the default.

Clusters whose certificates come from their own certificate authority,
such as YugabyteDB Aeon clusters, need that authority's certificate on
either kind of connection: save it as a PEM file and name it in
`sslrootcert` (or `ssl_ca`).

YCQL takes these:

| Setting | What it does | Default |
|---|---|---|
| `type` | `ycql` | required |
| `host` | Host name or IP address of a node | required |
| `port` | YCQL port | 9042 |
| `user` | Role to sign in as | `YCQL_USER`, else `YCQL_USERNAME` |
| `keyspace` | Keyspace for table names given without one (gridpnt sends `USE` for it) | none |
| `sslmode` | `require` or `disable`; `prefer` means TLS except on this machine; `verify-full` means `require` | TLS, except on `localhost` and loopback addresses |
| `ssl_ca` | PEM file of CA certificates to trust instead of the system store; `sslrootcert` is the same setting, so set only one | the system store |
| `tls_server_name` | Name the node's certificate must carry, when it is not `host` | `host` |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated keyspaces or `keyspace.table` names: the only ones listed | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`write = on` is refused for YCQL, as are `password` and `token`. On YCQL,
gridpnt finishes the TLS handshake before it sends a password, so a bad
certificate never sees one. The shared TLS rules are in
[TLS](../connections.md#tls).

## What you can query

On YSQL, everything works as on PostgreSQL: schemas, tables and views,
columns with their keys, and PostgreSQL SQL.

On YCQL, the catalog shows keyspaces (the `system` ones hidden), then
tables and materialised views, then columns in CQL's order: the partition
key, the clustering columns with their order, then the rest, with `static`
columns marked. Queries are one CQL `SELECT` or `DESCRIBE` at a time:

```sql
SELECT order_id, status, total
FROM shop.orders
WHERE customer_id = 42
```

Writes, `BATCH`, schema and permission changes and `USE` are refused. A
query with `ALLOW FILTERING` gets a warning the first time, because it
reads every partition; run it again to go ahead. YCQL has no read-only
session, so a role that may only read (`GRANT SELECT ON KEYSPACE shop TO
reader`) is the real limit. See [Safety](../safety.md).

## In your editor

`gridpnt lsp` reads a YSQL connection's documents as PostgreSQL, and a
YCQL connection's as CQL, as for [Cassandra](cassandra.md#in-your-editor).

## Notes

- **YSQL** limits, cancel and value display work as on PostgreSQL.
- **YCQL** is spoken to with version 4 of the CQL protocol. Results are
  read page by page and stop at 10,000 rows or about 16 MiB of values.
  `Ctrl-c` closes the connection and the next query opens a new one; after
  10 minutes gridpnt stops waiting the same way.
- **YCQL values.** Numbers keep their exact value, collections and tuples
  show as cqlsh shows them (`['a', 'b']`, `{'k': 1}`), timestamps in UTC,
  and `blob` as `<blob N bytes>`.

## See also

- [PostgreSQL](postgresql.md), for YSQL.
- [Apache Cassandra](cassandra.md), whose CQL client YCQL shares.
- [CockroachDB](cockroachdb.md).
