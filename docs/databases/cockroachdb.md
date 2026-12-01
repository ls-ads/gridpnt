# CockroachDB

CockroachDB is a distributed SQL database that speaks PostgreSQL's wire
protocol. gridpnt reaches it with its PostgreSQL client on CockroachDB's own
port, 26257, so the [PostgreSQL](postgresql.md) page applies; this page
covers what differs.

| | |
|---|---|
| Connection type | `cockroachdb` (also `cockroach`) |
| Query language | SQL (CockroachDB's PostgreSQL-compatible dialect) |
| Default port | 26257 |
| Read-only on the server | Yes: the session starts read-only and every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type cockroachdb --host HOST --database DB` (flags only: the interactive list does not offer it) |

## Quick start

```ini
[crdb]
type = cockroachdb
host = my-cluster-1234.abc.cockroachlabs.cloud
database = defaultdb
user = reader
```

The password comes from `PGPASSWORD` or `~/.pgpass`, as for PostgreSQL.
`type = cockroachdb` behaves exactly like `type = postgres` with
`port = 26257`.

## Sign-in methods

### Password

A SQL user's password, from `PGPASSWORD` or `~/.pgpass`
([details](postgresql.md#password)). It travels over TLS, which gridpnt
uses for every host other than this machine.

### Client certificate

CockroachDB's own client certificates work. Set `sslcert` and `sslkey` to
the user's certificate and key (`client.<user>.crt` and `client.<user>.key`,
as `cockroach cert create-client` makes them) and `sslrootcert` to the
cluster's `ca.crt` ([details](postgresql.md#client-certificate)):

```ini
[crdb_cert]
type = cockroachdb
host = node1.example.com
database = defaultdb
user = reader
sslcert = /home/me/certs/client.reader.crt
sslkey = /home/me/certs/client.reader.key
sslrootcert = ~/certs/ca.crt
```

### Insecure clusters

A cluster started with `--insecure` asks for no password and offers no
TLS. On this machine that works as it is; for another host, set
`sslmode = disable`.

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies. These differ:

| Setting | What it does | Default |
|---|---|---|
| `type` | `cockroachdb` or `cockroach` | required |
| `port` | CockroachDB's SQL port | 26257 |

## What you can query

As on PostgreSQL: the schemas of the database you opened, their tables and
views, and columns with their keys. `crdb_internal` is hidden along with
PostgreSQL's own catalog schemas.

```sql
SELECT city, count(*) AS rides
FROM public.rides
GROUP BY city
ORDER BY rides DESC
```

`SHOW` statements such as `SHOW TABLES` and `SHOW CREATE TABLE` pass the
read-only check, which is otherwise PostgreSQL's ([Safety](../safety.md)).

## Notes

- Limits, cancel and value display work as on PostgreSQL.
- The catalog lists only the database named in `database`. Give another
  database a connection of its own to browse it.

## See also

- [PostgreSQL](postgresql.md)
- [YugabyteDB](yugabytedb.md), another distributed database that speaks
  PostgreSQL's protocol.
