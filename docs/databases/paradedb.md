# ParadeDB

ParadeDB is PostgreSQL with extensions for full-text search and analytics,
chiefly `pg_search` and its BM25 indexes. gridpnt reaches it with its
PostgreSQL client, so the [PostgreSQL](postgresql.md) page applies; this
page covers what differs.

| | |
|---|---|
| Connection type | `paradedb` |
| Query language | SQL (PostgreSQL dialect) |
| Default port | 5432 |
| Read-only on the server | Yes: the session starts read-only and every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type paradedb --host HOST --database DB` (flags only: the interactive list does not offer it) |

## Quick start

```ini
[search]
type = paradedb
host = localhost
database = paradedb
user = reader
```

The password comes from `PGPASSWORD` or `~/.pgpass`, as for PostgreSQL.
`type = paradedb` behaves exactly like `type = postgres`; the name only
records what the connection points at.

## Sign-in methods

ParadeDB is PostgreSQL, so every
[PostgreSQL sign-in method](postgresql.md#sign-in-methods) works wherever
your server offers it. The usual ones:

### Password

A database user's password, from `PGPASSWORD` or `~/.pgpass`
([details](postgresql.md#password)).

### Client certificate

`sslcert` and `sslkey` ([details](postgresql.md#client-certificate)).

### Trust and peer

A server on this machine may need no password
([details](postgresql.md#trust-and-peer)).

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies, with
`type = paradedb`.

## What you can query

As on PostgreSQL: schemas, tables and views, columns with their keys, and
PostgreSQL SQL, including ParadeDB's search operator `@@@`:

```sql
SELECT id, description
FROM public.products
WHERE description @@@ 'running shoes'
LIMIT 20
```

Building a BM25 index (`CREATE INDEX ... USING bm25`) is DDL, so it needs
`write = on`. See [Safety](../safety.md) for what the read-only check
refuses.

## Notes

- Limits, cancel and value display work as on PostgreSQL.

## See also

- [PostgreSQL](postgresql.md)
