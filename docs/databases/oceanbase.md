# OceanBase

OceanBase is a distributed relational database. In MySQL mode it speaks
MySQL's protocol, and gridpnt reaches it with its MySQL client on port
2881, so the [MySQL](mysql.md) page applies; this page covers what differs.
OceanBase's Oracle mode is not supported.

| | |
|---|---|
| Connection type | `oceanbase` |
| Query language | SQL (OceanBase's MySQL mode) |
| Default port | 2881 |
| Read-only on the server | Not checked: gridpnt asks for a read-only session and transaction as on MySQL, but does not check that OceanBase enforces them. Use a user that may only read |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `oceanbase`; or `gridpnt config add NAME --type oceanbase --host HOST` |

## Quick start

```ini
[ob]
type = oceanbase
host = ob.example.com
database = sales
user = reader@sales_tenant
```

The password comes from `MYSQL_PWD` or the `[client]` section of
`~/.my.cnf`, as for MySQL. `type = oceanbase` behaves exactly like
`type = mysql` with `port = 2881`.

## Sign-in methods

### Password

A tenant user's password, from `MYSQL_PWD` or `~/.my.cnf`
([details](mysql.md#password)). OceanBase user names carry their tenant:
`user@tenant` when you connect to a server directly, and
`user@tenant#cluster` through OceanBase's proxy, OBProxy.

## Settings

Every [MySQL setting](mysql.md#settings) applies. These differ:

| Setting | What it does | Default |
|---|---|---|
| `type` | `oceanbase` | required |
| `port` | The server's MySQL port; set OBProxy's port when you connect through it | 2881 |

A server without TLS needs `sslmode = disable` when it is not on this
machine, since an unset `sslmode` means `require` there.

## What you can query

As on MySQL: databases, then tables and views, then columns with their
keys. OceanBase's own `oceanbase` database is hidden along with MySQL's
system schemas.

```sql
SELECT region, SUM(amount) AS total
FROM sales.orders
GROUP BY region
```

The read-only check is MySQL's ([Safety](../safety.md)).

## Notes

- Limits, cancel and value display work as on MySQL.

## See also

- [MySQL](mysql.md)
- [TiDB](tidb.md), another distributed database compatible with MySQL.
