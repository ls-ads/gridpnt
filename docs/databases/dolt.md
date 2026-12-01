# Dolt

Dolt is a SQL database with Git-style version control: branches, commits
and diffs of your tables. Its `dolt sql-server` speaks MySQL's protocol,
and gridpnt reaches it with its MySQL client, so the [MySQL](mysql.md) page
applies; this page covers what differs.

| | |
|---|---|
| Connection type | `dolt` |
| Query language | SQL (MySQL dialect) |
| Default port | 3306 |
| Read-only on the server | Not checked: gridpnt asks for a read-only session and transaction as on MySQL, but does not check that Dolt enforces them. Use a user that may only read |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `dolt`; or `gridpnt config add NAME --type dolt --host HOST` |

## Quick start

A `dolt sql-server` on your own machine:

```ini
[dolt]
type = dolt
host = 127.0.0.1
database = inventory
user = root
```

A user with a password takes it from `MYSQL_PWD` or the `[client]` section
of `~/.my.cnf`, as for MySQL. `type = dolt` behaves exactly like
`type = mysql`.

## Sign-in methods

### Password

A Dolt user's password, from `MYSQL_PWD` or `~/.my.cnf`
([details](mysql.md#password)).

### No password

A new `dolt sql-server` lets `root` in from this machine with no password.

## Settings

Every [MySQL setting](mysql.md#settings) applies, with `type = dolt`. A
remote server without TLS needs `sslmode = disable`, since an unset
`sslmode` means `require` there.

## What you can query

As on MySQL: databases, then tables and views, then columns with their
keys. Dolt's system tables can be queried by name:

```sql
SELECT commit_hash, committer, message, date
FROM dolt_log
LIMIT 20
```

Dolt's version-control procedures (`CALL dolt_commit(...)` and the others)
are refused, as is any `CALL`, and so is `USE` to switch branch. See
[Safety](../safety.md).

## Notes

- Limits, cancel and value display work as on MySQL.
- A server started with `dolt sql-server --readonly` refuses writes from
  everyone, which suits a server kept only for reading.

## See also

- [MySQL](mysql.md)
