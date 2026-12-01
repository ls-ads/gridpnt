# Supabase

Supabase is a hosted platform built on PostgreSQL. gridpnt reaches a
project's database with its PostgreSQL client, directly or through
Supabase's connection pooler, so the [PostgreSQL](postgresql.md) page
applies; this page covers what differs.

| | |
|---|---|
| Connection type | `supabase` |
| Query language | SQL (PostgreSQL dialect) |
| Default port | 5432 |
| Read-only on the server | Yes: every query runs in a `READ ONLY` transaction, and the session starts read-only when the pooler allows it |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type supabase --host HOST --database postgres` (flags only: the interactive list does not offer it) |

## Quick start

Copy the host, port and user from the project's connection settings:

```ini
[app]
type = supabase
host = db.abcdefghijklmnop.supabase.co
database = postgres
user = postgres
```

The database password comes from `PGPASSWORD` or `~/.pgpass`, as for
PostgreSQL. `type = supabase` behaves exactly like `type = postgres`; the
name only records what the connection points at.

## Sign-in methods

### Password

The project's database password, or the password of a role you created,
from `PGPASSWORD` or `~/.pgpass` ([details](postgresql.md#password)). It
travels over TLS. A role that may only read, rather than `postgres`, keeps
mistakes off your data.

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies, with
`type = supabase`.

- **Certificates.** gridpnt checks the server's certificate against your
  system's store. If that check fails, download the project's CA
  certificate from its database settings and name it in `sslrootcert`.
- **The pooler.** To connect through Supabase's pooler, use the host, port
  and user name Supabase shows for it. If the pooler refuses gridpnt's
  request for a read-only session, gridpnt connects again without it;
  every query still runs in a `READ ONLY` transaction.

## What you can query

As on PostgreSQL. Supabase keeps its own schemas (`auth`, `storage` and
others) beside yours; use `pin` to list only the ones you want, such as
`pin = public`.

```sql
SELECT id, email, created_at
FROM public.profiles
ORDER BY created_at DESC
LIMIT 50
```

See [Safety](../safety.md) for what the read-only check refuses.

## Notes

- Limits, cancel and value display work as on PostgreSQL.

## See also

- [PostgreSQL](postgresql.md)
- [Neon](neon.md), another hosted PostgreSQL.
