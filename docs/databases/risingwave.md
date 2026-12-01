# RisingWave

RisingWave is a streaming database: it keeps materialised views up to date
as events arrive. It speaks PostgreSQL's wire protocol on port 4566, and
gridpnt reaches it with its PostgreSQL client, so the
[PostgreSQL](postgresql.md) page applies; this page covers what differs.

| | |
|---|---|
| Connection type | `risingwave` |
| Query language | SQL (PostgreSQL dialect) |
| Default port | 4566 |
| Read-only on the server | Yes: every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `risingwave`; or `gridpnt config add NAME --type risingwave --host HOST --database DB` |

## Quick start

A RisingWave on your own machine, with its usual database and user:

```ini
[rw]
type = risingwave
host = localhost
database = dev
user = root
```

A cluster that asks for a password takes it from `PGPASSWORD` or
`~/.pgpass`, as for PostgreSQL. `type = risingwave` behaves exactly like
`type = postgres` with `port = 4566`.

## Sign-in methods

### Password

A user's password, from `PGPASSWORD` or `~/.pgpass`
([details](postgresql.md#password)). It travels over TLS for every host
other than this machine.

### No password

A RisingWave on this machine that does not ask for a password needs none
([details](postgresql.md#trust-and-peer)).

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies. These differ:

| Setting | What it does | Default |
|---|---|---|
| `type` | `risingwave` | required |
| `port` | RisingWave's SQL port | 4566 |

## What you can query

As on PostgreSQL: schemas, then tables, views and materialised views, then
columns. RisingWave's own catalog, `rw_catalog`, is hidden.

```sql
SELECT window_start, clicks
FROM public.clicks_per_minute
ORDER BY window_start DESC
LIMIT 60
```

See [Safety](../safety.md) for what the read-only check refuses.

## Notes

- Limits, cancel and value display work as on PostgreSQL.
- Write mode runs each confirmed statement in its own
  `BEGIN TRANSACTION READ WRITE` ... `COMMIT`. A statement RisingWave does
  not allow inside a transaction block fails there.

## See also

- [PostgreSQL](postgresql.md)
- [Materialize](materialize.md), which also keeps views up to date.
