# SingleStore

SingleStore (formerly MemSQL) is a distributed SQL database for
transactions and analytics that speaks MySQL's protocol. gridpnt reaches it
with its MySQL client, so the [MySQL](mysql.md) page applies; this page
covers what differs.

| | |
|---|---|
| Connection type | `singlestore` |
| Query language | SQL (MySQL dialect) |
| Default port | 3306 |
| Read-only on the server | No: SingleStore refuses MySQL's read-only session switch, so use a user that may only read |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type singlestore --host HOST` (flags only: the interactive list does not offer it) |

## Quick start

```ini
[s2]
type = singlestore
host = svc-0a1b2c3d-dml.aws-virginia-1.svc.singlestore.com
database = analytics
user = reader
```

The password comes from `MYSQL_PWD` or the `[client]` section of
`~/.my.cnf`, as for MySQL. `type = singlestore` behaves exactly like
`type = mysql`.

## Sign-in methods

### Password

A user's password, from `MYSQL_PWD` or `~/.my.cnf`
([details](mysql.md#password)). It travels over TLS, which gridpnt uses for
every host other than this machine.

## Settings

Every [MySQL setting](mysql.md#settings) applies, with
`type = singlestore`. gridpnt checks the server's certificate against your
system's store; if that check fails, save SingleStore's CA certificate as a
PEM file and name it in `ssl_ca`.

## What you can query

As on MySQL: databases, then tables and views, then columns with their
keys.

```sql
SELECT product_id, sum(quantity) AS sold
FROM analytics.sales
GROUP BY product_id
ORDER BY sold DESC
LIMIT 20
```

The read-only check is MySQL's ([Safety](../safety.md)). SingleStore has no
read-only session that gridpnt can turn on, so a user granted only
`SELECT` is the real limit.

## Notes

- Limits, cancel and value display work as on MySQL.

## See also

- [MySQL](mysql.md)
- [TiDB](tidb.md)
