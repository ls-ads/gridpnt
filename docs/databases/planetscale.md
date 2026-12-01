# PlanetScale

PlanetScale is a hosted MySQL service built on Vitess. gridpnt reaches a
PlanetScale MySQL database with its MySQL client over TLS, so the
[MySQL](mysql.md) page applies; this page covers what differs. A
PlanetScale Postgres database is a PostgreSQL connection instead
([PostgreSQL](postgresql.md)).

| | |
|---|---|
| Connection type | `planetscale` |
| Query language | SQL (MySQL dialect) |
| Default port | 3306 |
| Read-only on the server | Not checked: gridpnt asks for a read-only session and transaction as on MySQL, but does not check that PlanetScale enforces them. Use a password with a read-only role |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type planetscale --host HOST --database DB` (flags only: the interactive list does not offer it) |

## Quick start

Create a password for the branch in PlanetScale, then copy its host, user
name and database:

```ini
[ps]
type = planetscale
host = aws.connect.psdb.cloud
database = shop
user = abc123def456
```

Put the password itself in `MYSQL_PWD` or the `[client]` section of
`~/.my.cnf`, as for MySQL. `type = planetscale` behaves exactly like
`type = mysql`.

## Sign-in methods

### Password

A PlanetScale password: its user name in `user`, the password in
`MYSQL_PWD` or `~/.my.cnf` ([details](mysql.md#password)). PlanetScale
requires TLS, which gridpnt uses for every host other than this machine.
Give the password a read-only role, so that PlanetScale itself refuses
writes.

## Settings

Every [MySQL setting](mysql.md#settings) applies, with
`type = planetscale`.

## What you can query

The catalog lists the keyspaces Vitess shows for `SHOW DATABASES`, rather
than the databases inside one of its servers, then tables and views, then
columns.

```sql
SELECT plan, COUNT(*) AS accounts
FROM shop.accounts
GROUP BY plan
```

The read-only check is MySQL's ([Safety](../safety.md)).

## Notes

- Limits and value display work as on MySQL. `Ctrl-c` sends `KILL QUERY`,
  and if the query has not stopped two seconds later, gridpnt closes the
  connection.

## See also

- [Vitess](vitess.md), which PlanetScale runs on.
- [MySQL](mysql.md)
