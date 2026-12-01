# Neon

Neon is serverless PostgreSQL. gridpnt reaches a Neon database with its
PostgreSQL client, so the [PostgreSQL](postgresql.md) page applies; this
page covers what differs.

| | |
|---|---|
| Connection type | `neon` |
| Query language | SQL (PostgreSQL dialect) |
| Default port | 5432 |
| Read-only on the server | Yes: every query runs in a `READ ONLY` transaction, and the session starts read-only when the pooler allows it |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type neon --host HOST --database DB` (flags only: the interactive list does not offer it) |

## Quick start

Copy the host, database and role from the project's connection details:

```ini
[neon]
type = neon
host = ep-cool-darkness-123456.eu-central-1.aws.neon.tech
database = neondb
user = reader
```

The role's password comes from `PGPASSWORD` or `~/.pgpass`, as for
PostgreSQL. `type = neon` behaves exactly like `type = postgres`; the name
only records what the connection points at.

## Sign-in methods

### Password

The role's password, from `PGPASSWORD` or `~/.pgpass`
([details](postgresql.md#password)). It travels over TLS, which Neon
requires and which gridpnt uses for every host other than this machine.

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies, with
`type = neon`.

- Neon finds your endpoint from the host name gridpnt sends during the TLS
  handshake, so give `host` as a name, not an address, and leave
  `tls_server_name` unset.
- The pooled host (with `-pooler` in its name) works too. If it refuses
  gridpnt's request for a read-only session, gridpnt connects again without
  it; every query still runs in a `READ ONLY` transaction.

## What you can query

As on PostgreSQL: schemas, tables and views, columns with their keys, and
PostgreSQL SQL. See [Safety](../safety.md) for what the read-only check
refuses.

## Notes

- Limits, cancel and value display work as on PostgreSQL.
- A compute that has scaled to zero starts again on the first connection,
  which can take a moment.

## See also

- [PostgreSQL](postgresql.md)
- [Supabase](supabase.md), another hosted PostgreSQL.
