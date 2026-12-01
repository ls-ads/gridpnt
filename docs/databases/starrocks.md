# StarRocks

StarRocks is a massively parallel analytical database that speaks MySQL's
protocol. gridpnt reaches a frontend (FE) on its MySQL query port, 9030,
with its MySQL client, so the [MySQL](mysql.md) page applies; this page
covers what differs.

| | |
|---|---|
| Connection type | `starrocks` |
| Query language | SQL (MySQL dialect) |
| Default port | 9030 |
| Read-only on the server | No: StarRocks refuses MySQL's read-only session switch, so use a user that may only read |
| Write mode | Supported with `write = on`, where the server accepts `START TRANSACTION` |
| Wizard | `gridpnt config add NAME --type starrocks --host HOST` (flags only: the interactive list does not offer it) |

## Quick start

```ini
[olap]
type = starrocks
host = fe.example.com
database = sales       ; optional: the database for names without one
user = analyst
; sslmode = disable    ; when the frontend has no TLS
```

The password comes from `MYSQL_PWD` or the `[client]` section of
`~/.my.cnf`, as for MySQL. `type = starrocks` behaves exactly like
`type = mysql` with `port = 9030`.

## Sign-in methods

### Password

A user's password, from `MYSQL_PWD` or `~/.my.cnf`
([details](mysql.md#password)). A new cluster's `root` user has no
password until you set one. A password that the server asks for in clear
text, as LDAP sign-in does, goes only over TLS or a Unix socket.

## Settings

Every [MySQL setting](mysql.md#settings) applies. These differ:

| Setting | What it does | Default |
|---|---|---|
| `type` | `starrocks` | required |
| `port` | The frontend's MySQL query port | 9030 |

A frontend without TLS needs `sslmode = disable` when it is not on this
machine, since an unset `sslmode` means `require` there. Ordinary
passwords still work then.

## What you can query

The catalog shows the databases of the default catalog (StarRocks's own
`_statistics_` is hidden), then tables and views, then columns. A table in
an external catalog can still be queried by its full name,
`catalog.database.table`.

```sql
SELECT region, sum(revenue) AS revenue
FROM sales.orders
GROUP BY region
ORDER BY revenue DESC
```

The read-only check is MySQL's ([Safety](../safety.md)). StarRocks has no
read-only session, so a user granted only `SELECT` is the real limit.

## Notes

- Limits, cancel and value display work as on MySQL.
- Reads run without a transaction where StarRocks has none. A confirmed
  write runs between `START TRANSACTION` and `COMMIT`, so a version that
  refuses `START TRANSACTION` refuses the write as well.

## See also

- [Apache Doris](doris.md), which StarRocks grew from.
- [MySQL](mysql.md)
