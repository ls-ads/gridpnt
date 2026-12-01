# MariaDB

MariaDB is a community-developed relational database that began as a fork
of MySQL. gridpnt reaches it with its MySQL client, over TCP with TLS or
over a Unix socket, so the [MySQL](mysql.md) page applies; this page covers
what differs.

| | |
|---|---|
| Connection type | `mariadb` |
| Query language | SQL (MariaDB's MySQL-compatible dialect) |
| Default port | 3306 |
| Read-only on the server | Yes: the session is read-only and every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then type `mariadb` (saved as `type = mysql`); or `gridpnt config add NAME --type mariadb --host HOST` |

## Quick start

```ini
[shop]
type = mariadb
host = db.example.com
database = shop        ; optional: the schema for names without one
user = readonly
```

The password comes from `MYSQL_PWD` or the `[client]` section of
`~/.my.cnf`, as for MySQL. `type = mariadb` behaves exactly like
`type = mysql`.

## Sign-in methods

### Password

An account that uses `mysql_native_password`, with the password from
`MYSQL_PWD` or `~/.my.cnf` ([details](mysql.md#password)). Accounts that
use MariaDB's `ed25519`, `parsec` or `gssapi` plugins cannot sign in: gridpnt
refuses those plugins with an error that names them.

### Unix socket login

On many Linux installs, MariaDB's `root` and other local accounts use the
`unix_socket` plugin: you sign in as your operating-system user, with no
password, through the socket file ([details](mysql.md#unix-socket-login)).

```ini
[local]
type = mariadb
host = /run/mysqld/mysqld.sock
```

### Client certificate

`sslcert` and `sslkey`, for accounts created with `REQUIRE X509` or
`REQUIRE SUBJECT` ([details](mysql.md#client-certificate)).

### AWS IAM for Amazon RDS

Amazon RDS for MariaDB takes IAM tokens: `auth = aws`. The token goes
only over TLS, so leave `sslmode` unset or set it to `require`
([details](mysql.md#aws-iam-for-amazon-rds-and-aurora)).

## Settings

Every [MySQL setting](mysql.md#settings) applies, with `type = mariadb`.

## What you can query

As on MySQL: schemas, then tables and views, then columns with their keys.
System-versioned tables are listed as tables. MariaDB's own sequences are
not listed, and `nextval()` is refused, since it changes the sequence.

```sql
SELECT status, COUNT(*) AS orders
FROM shop.orders
GROUP BY status
```

See [Safety](../safety.md) for what the read-only check refuses.

## Notes

- Limits, cancel and value display work as on MySQL. gridpnt picks
  MariaDB's `tx_read_only` session switch by itself when the server does
  not know `transaction_read_only`.

## See also

- [MySQL](mysql.md)
