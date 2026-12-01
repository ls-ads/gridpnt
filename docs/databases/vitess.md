# Vitess

Vitess scales MySQL out by spreading it over many servers behind a router,
vtgate, which speaks MySQL's protocol. gridpnt reaches vtgate with its MySQL
client, so the [MySQL](mysql.md) page applies; this page covers what
differs.

| | |
|---|---|
| Connection type | `vitess` |
| Query language | SQL (MySQL dialect) |
| Default port | 3306 |
| Read-only on the server | Not checked: gridpnt asks for a read-only session and transaction as on MySQL, but does not check that Vitess enforces them. Use a user that may only read |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `vitess`; or `gridpnt config add NAME --type vitess --host HOST` |

## Quick start

Point gridpnt at vtgate's MySQL port:

```ini
[vt]
type = vitess
host = vtgate.example.com
port = 3306            ; vtgate's MySQL port, if not 3306
database = commerce    ; optional: a keyspace for names without one
user = reader
```

The password comes from `MYSQL_PWD` or the `[client]` section of
`~/.my.cnf`, as for MySQL. `type = vitess` behaves exactly like
`type = mysql`.

## Sign-in methods

### Password

A user from vtgate's own authentication, with the password from
`MYSQL_PWD` or `~/.my.cnf` ([details](mysql.md#password)).

### No password

A vtgate that runs without authentication, as test setups often do, takes
any user name and no password.

## Settings

Every [MySQL setting](mysql.md#settings) applies, with `type = vitess`. A
vtgate without TLS needs `sslmode = disable` when it is not on this
machine, since an unset `sslmode` means `require` there.

## What you can query

The catalog lists keyspaces, as `SHOW DATABASES` returns them, rather than
the databases inside one MySQL server (`vt_<keyspace>_0` and `_vt`); then
tables and views, then columns.

```sql
SELECT customer_id, COUNT(*) AS orders
FROM commerce.corder
GROUP BY customer_id
```

The read-only check is MySQL's ([Safety](../safety.md)).

## Notes

- Limits and value display work as on MySQL. `Ctrl-c` sends `KILL QUERY`,
  and if the query has not stopped two seconds later, gridpnt closes the
  connection.

## See also

- [PlanetScale](planetscale.md), a hosted service built on Vitess.
- [MySQL](mysql.md)
