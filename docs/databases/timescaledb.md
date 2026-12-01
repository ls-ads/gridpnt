# TimescaleDB

TimescaleDB is PostgreSQL with an extension for time series: hypertables,
continuous aggregates and functions such as `time_bucket()`. gridpnt reaches
it with its PostgreSQL client, so the [PostgreSQL](postgresql.md) page
applies; this page covers what differs.

| | |
|---|---|
| Connection type | `timescaledb` |
| Query language | SQL (PostgreSQL dialect) |
| Default port | 5432 |
| Read-only on the server | Yes: the session starts read-only and every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type timescaledb --host HOST --database DB` (flags only: the interactive list does not offer it) |

## Quick start

```ini
[metrics]
type = timescaledb
host = ts.example.com
port = 5432            ; a managed service may give another port
database = tsdb
user = reader
```

The password comes from `PGPASSWORD` or `~/.pgpass`, as for PostgreSQL.
`type = timescaledb` behaves exactly like `type = postgres`; the name only
records what the connection points at.

## Sign-in methods

TimescaleDB lives inside PostgreSQL, so every
[PostgreSQL sign-in method](postgresql.md#sign-in-methods) works wherever
your server offers it.

### Password

A database user's password, from `PGPASSWORD` or `~/.pgpass`
([details](postgresql.md#password)). This is how managed TimescaleDB
services sign you in, over TLS.

### Client certificate

`sslcert` and `sslkey` for a self-hosted server that checks client
certificates ([details](postgresql.md#client-certificate)).

### Trust and peer

A self-hosted server reached over its Unix socket may need no password
([details](postgresql.md#trust-and-peer)).

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies, with
`type = timescaledb`. Managed services often listen on a port other than
5432; copy it from the service's connection details into `port`.

## What you can query

As on PostgreSQL. Hypertables and continuous aggregates appear among the
tables and views, and TimescaleDB's own schemas (`_timescaledb_internal`,
`_timescaledb_catalog`, `_timescaledb_config` and `_timescaledb_cache`) are
hidden.

```sql
SELECT time_bucket('1 hour', time) AS hour, avg(temperature) AS avg_temp
FROM conditions
WHERE time > now() - interval '1 day'
GROUP BY hour
ORDER BY hour
```

TimescaleDB's maintenance functions, such as `drop_chunks()` or
`add_retention_policy()`, are called from a `SELECT`, so the read-only
check sees a read; the read-only transaction is what makes the server
refuse them. Sign in as a user that may only read as well. See
[Safety](../safety.md).

## Notes

- Limits, cancel and value display work as on PostgreSQL.

## See also

- [PostgreSQL](postgresql.md)
- [CrateDB](cratedb.md) and [QuestDB](questdb.md), other databases for
  time series.
