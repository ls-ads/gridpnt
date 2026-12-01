# CrateDB

CrateDB is a distributed database for time series, logs and search,
queried with SQL. gridpnt reaches it over its PostgreSQL wire protocol with
its PostgreSQL client, so the [PostgreSQL](postgresql.md) page applies; this
page covers what differs.

| | |
|---|---|
| Connection type | `cratedb` (also `crate`) |
| Query language | SQL (CrateDB's dialect, close to PostgreSQL's) |
| Default port | 5432 |
| Read-only on the server | No: CrateDB has no transactions, so the `READ ONLY` transaction gridpnt asks for does not bind it. Use a user with only `DQL` privileges |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `cratedb`; or `gridpnt config add NAME --type cratedb --host HOST --database doc` |

## Quick start

```ini
[crate]
type = cratedb
host = my-cluster.eu-west-1.aws.cratedb.net
database = doc
user = reader
```

The password comes from `PGPASSWORD` or `~/.pgpass`, as for PostgreSQL.
`type = cratedb` behaves exactly like `type = postgres`; the name only
records what the connection points at.

## Sign-in methods

### Password

A user's password, from `PGPASSWORD` or `~/.pgpass`
([details](postgresql.md#password)). When CrateDB asks for it in clear
text, gridpnt sends it only over TLS or on this machine, so a remote
cluster needs TLS turned on.

### Client certificate

`sslcert` and `sslkey`, for a cluster whose host-based rules use `cert`
([details](postgresql.md#client-certificate)).

### No password

A cluster that trusts your address (as a CrateDB on your own machine does
for its `crate` user) needs no password
([details](postgresql.md#trust-and-peer)).

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies, with
`type = cratedb`. `database` is required; `doc` is CrateDB's usual schema.

## What you can query

As on PostgreSQL: schemas, then tables and views, then columns. CrateDB's
`sys` schema, which describes the cluster, is listed with your own.

```sql
SELECT date_trunc('hour', ts) AS hour, avg(reading) AS avg_reading
FROM doc.sensor_readings
GROUP BY 1
ORDER BY 1 DESC
LIMIT 24
```

The read-only check is PostgreSQL's ([Safety](../safety.md)). It is the
only barrier gridpnt can add here, so give gridpnt a user that may only
query: `GRANT DQL ON SCHEMA doc TO reader`.

## Notes

- Limits and value display work as on PostgreSQL.

## See also

- [PostgreSQL](postgresql.md)
- [TimescaleDB](timescaledb.md), another database for time series.
