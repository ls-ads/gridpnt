# TiDB

TiDB is a distributed SQL database that is compatible with MySQL. gridpnt
reaches it with its MySQL client on TiDB's own port, 4000, so the
[MySQL](mysql.md) page applies; this page covers what differs.

| | |
|---|---|
| Connection type | `tidb` |
| Query language | SQL (MySQL dialect) |
| Default port | 4000 |
| Read-only on the server | No: TiDB refuses MySQL's read-only session switch, so use a user that may only read |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type tidb --host HOST` (flags only: the interactive list does not offer it) |

## Quick start

```ini
[tidb]
type = tidb
host = gateway01.eu-central-1.prod.aws.tidbcloud.com
database = shop
user = 2abcDEF3ghij.reader
```

The password comes from `MYSQL_PWD` or the `[client]` section of
`~/.my.cnf`, as for MySQL. `type = tidb` behaves exactly like `type = mysql`
with `port = 4000`. TiDB Cloud user names carry a prefix, as above; copy
yours from the cluster's connection details.

## Sign-in methods

### Password

A user's password, from `MYSQL_PWD` or `~/.my.cnf`
([details](mysql.md#password)). It travels over TLS, which gridpnt uses for
every host other than this machine.

### Client certificate

`sslcert` and `sslkey`, for users created with `REQUIRE X509`
([details](mysql.md#client-certificate)).

## Settings

Every [MySQL setting](mysql.md#settings) applies. These differ:

| Setting | What it does | Default |
|---|---|---|
| `type` | `tidb` | required |
| `port` | TiDB's SQL port | 4000 |

## What you can query

As on MySQL: schemas, then tables and views, then columns with their keys.
TiDB's `METRICS_SCHEMA` is hidden along with MySQL's system schemas.

```sql
SELECT status, COUNT(*) AS orders
FROM shop.orders
GROUP BY status
```

TiDB refuses MySQL's read-only session switch (`transaction_read_only`),
so gridpnt runs each read in an ordinary transaction that it rolls back.
The read-only check is MySQL's ([Safety](../safety.md)); a user granted only
`SELECT` is the real limit.

## Notes

- Limits, cancel and value display work as on MySQL.

## See also

- [MySQL](mysql.md)
- [SingleStore](singlestore.md), another distributed database that speaks
  MySQL's protocol.
