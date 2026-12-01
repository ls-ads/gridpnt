# Materialize

Materialize keeps the results of SQL views up to date as their data
changes. It speaks PostgreSQL's wire protocol on port 6875, and gridpnt
reaches it with its PostgreSQL client, so the [PostgreSQL](postgresql.md)
page applies; this page covers what differs.

| | |
|---|---|
| Connection type | `materialize` |
| Query language | SQL (PostgreSQL dialect) |
| Default port | 6875 |
| Read-only on the server | Yes: every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `materialize`; or `gridpnt config add NAME --type materialize --host HOST --database DB` |

## Quick start

```ini
[mz]
type = materialize
host = abc123.eu-west-1.aws.materialize.cloud
database = materialize
user = you@example.com
```

For Materialize's cloud service, put an app password in `PGPASSWORD` (or
`~/.pgpass`), as for PostgreSQL. `type = materialize` behaves exactly like
`type = postgres` with `port = 6875`.

## Sign-in methods

### Password

An app password, or a self-managed role's password, from `PGPASSWORD` or
`~/.pgpass` ([details](postgresql.md#password)). It travels over TLS for
every host other than this machine.

### No password

A Materialize on this machine that does not ask for a password needs none
([details](postgresql.md#trust-and-peer)).

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies. These differ:

| Setting | What it does | Default |
|---|---|---|
| `type` | `materialize` | required |
| `port` | Materialize's SQL port | 6875 |

## What you can query

As on PostgreSQL: schemas, then tables, views and materialised views, then
columns. Materialize's own catalogs (`mz_catalog`, `mz_internal` and the
other `mz_` schemas) are hidden.

```sql
SELECT region, count(*) AS orders
FROM public.orders_by_region
GROUP BY region
```

`SHOW` and `EXPLAIN` pass the read-only check. `SUBSCRIBE` is refused, as
is `SET`, so a query runs on your role's default cluster; set that in
Materialize itself. See [Safety](../safety.md).

## Notes

- Limits, cancel and value display work as on PostgreSQL.
- Write mode runs each confirmed statement in its own
  `BEGIN TRANSACTION READ WRITE` ... `COMMIT`. A statement Materialize does
  not allow inside a transaction block fails there.

## See also

- [PostgreSQL](postgresql.md)
- [RisingWave](risingwave.md), a streaming database that speaks the same
  protocol.
