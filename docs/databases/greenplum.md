# Greenplum

Greenplum is a massively parallel data warehouse built on PostgreSQL.
gridpnt connects to its coordinator (the master, in older releases) with its
PostgreSQL client, so the [PostgreSQL](postgresql.md) page applies; this
page covers what differs.

| | |
|---|---|
| Connection type | `greenplum` |
| Query language | SQL (PostgreSQL dialect) |
| Default port | 5432 |
| Read-only on the server | Yes: the session starts read-only and every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type greenplum --host HOST --database DB` (flags only: the interactive list does not offer it) |

## Quick start

```ini
[gp]
type = greenplum
host = gp-coordinator.example.com
database = warehouse
user = analyst
; sslmode = disable    ; only when the coordinator has no TLS
```

The password comes from `PGPASSWORD` or `~/.pgpass`, as for PostgreSQL.
`type = greenplum` behaves exactly like `type = postgres`; the name only
records what the connection points at.

## Sign-in methods

### Password

A database user's password, from `PGPASSWORD` or `~/.pgpass`
([details](postgresql.md#password)). md5 and SCRAM work over any
connection. A server that asks for the password in clear text, as LDAP
sign-in does, gets it only over TLS or on this machine.

### Client certificate

`sslcert` and `sslkey`, for a coordinator that checks client certificates
([details](postgresql.md#client-certificate)).

### Windows login

On Windows, a coordinator that uses Kerberos signs you in as your Windows
logon, with `spn` when its service name is not `postgres/<host>`
([details](postgresql.md#windows-login)). Kerberos from Linux and macOS is
not supported.

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies, with
`type = greenplum`. Many Greenplum clusters run without TLS; a remote host
then needs `sslmode = disable`, since an unset `sslmode` means `require`
there.

## What you can query

As on PostgreSQL: schemas, tables and views, columns with their keys, and
PostgreSQL SQL. Greenplum's `gp_toolkit` schema is listed with your own.

```sql
SELECT region, sum(amount) AS sales
FROM sales.orders
GROUP BY region
ORDER BY sales DESC
```

See [Safety](../safety.md) for what the read-only check refuses.

## Notes

- Limits, cancel and value display work as on PostgreSQL.

## See also

- [PostgreSQL](postgresql.md)
- [Amazon Redshift](redshift.md), another warehouse with PostgreSQL roots.
